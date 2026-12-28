"""The stand keeps what belongs to a person, cleans up all of its own and loses no result."""
import contextlib
import ctypes
import importlib.util
import os
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
from types import SimpleNamespace
import unittest
from unittest.mock import patch

from access import common, macos, owned, probe, stand as stand_module
from access.common import DENIED, GRANTED, SYSTEM

STREAM = Path(__file__).resolve().parent
sys.path.insert(0, str(STREAM / "ci"))
import probes

TOOLS = os.environ.get("ACCESS_TOOLS")
FOREIGN = b"a person's work"


class FakeWindows:
    """The system calls behind the Windows clipboard, each of which can be made to fail."""

    TEXT, TOKEN = 13, 0xC001

    def __init__(self, content=()):
        self.content, self.number, self.open = dict(content), 7, False
        self.memory, self.error = {}, 0
        self.calls, self.broken = [], lambda name, index: False

    def library(self, name, use_last_error=False):
        return FakeLibrary(self)

    def call(self, name, *arguments):
        self.calls.append(name)
        if self.broken(name, len(self.calls) - 1):
            self.error = 5
            return arguments[0] if name == "GlobalFree" else 0  # Freeing succeeds with zero.
        return getattr(self, name)(*arguments)

    def set_error(self, code):
        self.error = code

    def RegisterClipboardFormatW(self, name):
        return self.TOKEN

    def OpenClipboard(self, window):
        self.open = True
        return 1

    def CloseClipboard(self):
        self.open = False
        return 1

    def GetClipboardSequenceNumber(self):
        return self.number

    def EnumClipboardFormats(self, kind):
        assert self.open
        kinds = [0, *self.content, 0]
        return kinds[kinds.index(kind) + 1]

    def EmptyClipboard(self):
        assert self.open
        self.content, self.number = {}, self.number + 1
        return 1

    def SetClipboardData(self, kind, memory):
        assert self.open
        self.content[kind], self.number = self.memory[memory].raw, self.number + 1
        return memory

    def GetClipboardData(self, kind):
        assert self.open
        return self.allocate(self.content[kind])

    def allocate(self, data):
        self.memory[len(self.memory) + 1] = ctypes.create_string_buffer(data, len(data))
        return len(self.memory)

    def GlobalAlloc(self, flags, size):
        return self.allocate(b"\0" * size)

    def GlobalLock(self, memory):
        return ctypes.addressof(self.memory[memory])

    def GlobalSize(self, memory):
        return len(self.memory[memory])

    def GlobalUnlock(self, memory):
        return 0  # As in Windows once the memory is no longer locked.

    def GlobalFree(self, memory):
        return 0

    def CredDeleteW(self, target, kind, flags):
        return 1


class FakeLibrary:
    def __init__(self, system):
        self.system = system

    def __getattr__(self, name):
        class Call:
            def __call__(call, *arguments):
                return self.system.call(name, *arguments)
        setattr(self, name, Call())
        return getattr(self, name)


class WindowsClipboardTests(unittest.TestCase):
    """RB-46: an unanswered question about the clipboard is not an empty clipboard.

    The real module runs on every platform against fake system calls.
    """

    COPY = {FakeWindows.TEXT: FOREIGN}

    @contextlib.contextmanager
    def windows(self, content=()):
        system = FakeWindows(content)
        with patch.multiple(ctypes, create=True, WinDLL=system.library,
                            WINFUNCTYPE=ctypes.CFUNCTYPE, set_last_error=system.set_error,
                            get_last_error=lambda: system.error,
                            WinError=lambda code: OSError(code, "synthetic")):
            spec = importlib.util.spec_from_file_location(
                "windows_under_test", STREAM / "access" / "windows.py")
            module = importlib.util.module_from_spec(spec)
            spec.loader.exec_module(module)
            with patch.object(module, "time", SimpleNamespace(sleep=lambda seconds: None)):
                yield system, module

    @staticmethod
    def session(module, replace=False):
        """Everything a stand does with the clipboard. Return the errors."""
        errors = []
        for action in (lambda: module.clipboard_put("marker", "token", replace),
                       lambda: module.clipboard_clear("token")):
            try:
                action()
            except (OSError, common.Unavailable) as error:
                errors.append(error)
        return errors

    def names(self):
        """Every call of a complete session on an empty clipboard."""
        with self.windows() as (system, module):
            self.assertEqual(self.session(module), [])
            self.assertEqual(system.content, {})
            names = set(system.calls)
        self.assertLessEqual({"OpenClipboard", "EnumClipboardFormats", "EmptyClipboard",
                              "SetClipboardData", "GetClipboardData", "GlobalLock"}, names)
        return names

    def test_no_failure_touches_an_occupied_clipboard(self):
        names = self.names() | {"GlobalFree"}
        failures = [lambda name, index, broken=broken: name == broken for broken in names]
        failures += [lambda name, index, broken=broken: index == broken for broken in range(20)]
        for broken in [lambda name, index: False, *failures]:
            with self.windows(self.COPY) as (system, module):
                system.broken = broken
                self.assertTrue(self.session(module))
                self.assertEqual((system.content, system.number), (self.COPY, 7))

    def test_unknown_occupancy_stops_even_a_permitted_replacement(self):
        with self.windows(self.COPY) as (system, module):
            system.broken = lambda name, index: name == "EnumClipboardFormats"
            self.assertEqual(len(self.session(module, replace=True)), 2)
            self.assertEqual(system.content, self.COPY)

    def test_copy_made_after_a_failed_write_survives(self):
        for broken in range(30):
            with self.windows() as (system, module):
                system.broken = lambda name, index, broken=broken: index == broken
                with contextlib.suppress(OSError, common.Unavailable):
                    module.clipboard_put("marker", "token", False)
                system.content = dict(self.COPY)
                with contextlib.suppress(OSError):
                    module.clipboard_clear("token")
                self.assertEqual(system.content, self.COPY)

    def fail_each_call(self, prepare, act):
        """Let each call of an operation fail in turn. Return the names of the failed calls."""
        failed = []
        for turn in range(100):
            with self.windows() as (system, module):
                prepare(module)
                start = len(system.calls)
                system.broken = lambda name, index, turn=turn, start=start: index == start + turn
                before = dict(system.content), system.number
                error = None
                try:
                    act(module)
                except (OSError, common.Unavailable) as raised:
                    error = raised
                calls = system.calls[start:]
                if turn >= len(calls):
                    return failed
                failed.append(calls[turn])
                if calls[turn] == "OpenClipboard":
                    continue  # Asked again until it answers. Only an open clipboard is touched.
                with self.subTest(turn=turn, call=calls[turn]):
                    self.assertIsNotNone(error)
                    self.assertFalse({"EmptyClipboard", "SetClipboardData"}
                                     & set(calls[turn + 1:]))
                    if not {"EmptyClipboard", "SetClipboardData"} & set(calls[:turn]):
                        self.assertEqual((system.content, system.number), before)
        self.fail("The operation never ends")

    def test_each_failed_call_ends_the_operation(self):  # F-5
        def put(module):
            module.clipboard_put("marker", "token", False)

        def clear(module):
            module.clipboard_clear("token")
        failed = self.fail_each_call(lambda module: None, put)
        failed += self.fail_each_call(put, clear)
        self.assertEqual(set(failed), self.names())

    def test_failure_to_free_memory_after_another_failure(self):  # F-5
        for name in ("GlobalLock", "GlobalUnlock", "SetClipboardData"):
            with self.windows() as (system, module):
                system.broken = lambda called, index, name=name: called in (name, "GlobalFree")
                with self.assertRaises(OSError):
                    module.clipboard_put("marker", "token", False)
                self.assertEqual(system.calls[-2:], ["GlobalFree", "CloseClipboard"])
                self.assertEqual(system.content, {})

    def test_missing_sequence_number_is_not_a_number(self):
        with self.windows(self.COPY) as (system, module):
            system.number = 0
            with self.assertRaises(OSError) as raised:
                module.clipboard_read(0)
            self.assertNotEqual(common.from_error(raised.exception, "x")[0], DENIED)

    def test_failed_credential_removal_is_reported(self):
        with self.windows() as (system, module):
            module.credential_delete("x")
            system.broken = lambda name, index: name == "CredDeleteW"
            with self.assertRaises(OSError):
                module.credential_delete("x")


class StandCase(unittest.TestCase):
    def setUp(self):
        temporary = TemporaryDirectory(prefix="pv-")
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name).resolve() / "stand"
        self.signed = Path(temporary.name) / "signed"
        self.signed.mkdir()
        for name in stand_module.HELPERS:
            (self.signed / name).write_bytes(b"inert")

    def controller(self):
        return stand_module.Controller(self.root, False, self.signed)

    @contextlib.contextmanager
    def macos(self, **calls):
        """The macOS paths of the stand, with inert helpers and developer mode off."""
        native = SimpleNamespace(**{"developer_mode": lambda: False, **calls})
        with patch.object(stand_module, "SYSTEM", "macos"), \
                patch.object(stand_module, "native", native):
            yield

    def start_files(self, controller):
        """A real vault process and all files, without anything outside the directory."""
        nothing = {"unavailable": "not part of this test"}
        controller.optional = lambda fill: nothing
        controller.write_files()
        controller.start()

    def remaining(self):
        return {path.relative_to(self.root).as_posix() for path in self.root.rglob("*")}


class ForeignFileTests(StandCase):
    """RB-47: whatever the stand did not create outlives it."""

    def test_directory_that_appeared_before_the_copy(self):
        controller = self.controller()
        controller.write_files()
        (self.root / "tools").mkdir()
        (self.root / "tools" / "note.txt").write_bytes(FOREIGN)
        with self.macos():
            self.assertIn("unavailable", controller.optional(controller.start_target))
        self.assertEqual(controller.stop(), ([], []))
        self.assertEqual((self.root / "tools" / "note.txt").read_bytes(), FOREIGN)
        self.assertEqual(self.remaining(), {"tools", "tools/note.txt"})

    def test_files_that_appear_during_the_copy(self):
        for name in ("note.txt", "target-closed"):  # The second one is about to be copied.
            with self.subTest(name=name):
                controller = self.controller()
                controller.write_files()
                foreign, create = self.root / "tools" / name, controller.files.file

                def file(created, *arguments):
                    create(created, *arguments)
                    if created == "tools/target-open":
                        foreign.write_bytes(FOREIGN)
                with self.macos(), patch.object(controller.files, "file", file):
                    self.assertIn("unavailable", controller.optional(controller.start_target))
                self.assertEqual(controller.stop(), ([], ["tools"]))
                self.assertEqual(foreign.read_bytes(), FOREIGN)
                self.assertEqual(self.remaining(), {"tools", f"tools/{name}"})
                foreign.unlink()
                (self.root / "tools").rmdir()

    def test_files_that_appear_after_the_start(self):
        controller = self.controller()
        self.start_files(controller)
        places = ("note.txt", "vault/note.txt", "program/note.txt", "sync/deep/note.txt",
                  "outside/note.txt")
        for place in places:
            (self.root / place).parent.mkdir(exist_ok=True)
            (self.root / place).write_bytes(FOREIGN)
        failures, kept = controller.stop()
        self.assertEqual((failures, sorted(kept)), ([], ["outside", "program", "sync", "vault"]))
        self.assertEqual(self.remaining(), {*places, "sync/deep", *kept})
        for place in places:
            self.assertEqual((self.root / place).read_bytes(), FOREIGN)

    def test_replaced_and_edited_files(self):
        """Neither a name nor, on file systems that reuse it, an inode number is a proof."""
        def replace(path):
            path.unlink()
            path.write_bytes(FOREIGN)

        def edit(path):
            with path.open("ab") as output:
                output.write(FOREIGN)
        for change in (replace, edit):
            controller = self.controller()
            self.start_files(controller)
            names = [name for name in controller.files.entries if (self.root / name).is_file()]
            self.assertGreaterEqual(len(names), 9)
            for name in names:
                change(self.root / name)
            contents = {name: (self.root / name).read_bytes() for name in names}
            failures, _ = controller.stop()
            self.assertEqual({failure.split(":")[0] for failure in failures}, set(names))
            for name, content in contents.items():
                self.assertEqual((self.root / name).read_bytes(), content)
                (self.root / name).unlink()
            for name in ("vault", "program", "sync", "outside"):
                (self.root / name).rmdir()

    @unittest.skipIf(SYSTEM == "windows", "Symlinks need a privilege on Windows")
    def test_directory_replaced_by_a_link(self):
        controller = self.controller()
        controller.write_files()
        personal = self.root.parent / "personal"
        (self.root / "sync").rename(self.root.parent / "moved")
        personal.mkdir()
        (personal / "note.bin").write_bytes(FOREIGN)
        (self.root / "sync").symlink_to(personal)
        failures, _ = controller.stop()
        self.assertEqual(len(failures), 2)
        self.assertEqual((personal / "note.bin").read_bytes(), FOREIGN)
        self.assertEqual(self.remaining(), {"sync"})

    def test_failed_start(self):
        controller, create = self.controller(), owned.Owned.directory

        def directory(files, name, mode=None):
            if name == "sync":  # Between the check for an empty directory and this step.
                (self.root / name).mkdir()
                (self.root / name / "note.bin").write_bytes(FOREIGN)
            create(files, name, mode)
        with patch.object(owned.Owned, "directory", directory), \
                self.assertRaises(FileExistsError):
            controller.write_files()
        self.assertEqual(controller.stop(), ([], []))
        self.assertEqual(self.remaining(), {"sync", "sync/note.bin"})
        self.assertEqual((self.root / "sync" / "note.bin").read_bytes(), FOREIGN)

    def test_interrupted_write_is_removed(self):
        files = owned.Owned(self.root.parent)
        files.file("half", b"complete")
        (self.root.parent / "half").write_bytes(b"comp")
        files.remove("half")
        self.assertFalse((self.root.parent / "half").exists())

    def test_foreign_keychain(self):
        controller = self.controller()
        controller.write_files()
        (self.root / stand_module.KEYCHAIN).write_bytes(FOREIGN)
        with self.macos(security=self.fail):
            self.assertIn("unavailable", controller.optional(controller.fill_keystore))
            self.assertEqual(controller.stop(), ([], []))
        self.assertEqual(self.remaining(), {stand_module.KEYCHAIN})

    def keychain(self, broken=None):
        """A stand with a keychain that each change replaces, as macOS does."""
        controller, path = self.controller(), self.root / stand_module.KEYCHAIN
        controller.write_files()

        def security(command, *arguments):
            if command == broken:
                return SimpleNamespace(returncode=1, stdout=b"")
            if command == "delete-keychain":
                path.unlink()
            elif command != "find-generic-password":
                fresh = path.with_name("fresh")
                fresh.write_bytes(command.encode())
                fresh.replace(path)
            return SimpleNamespace(returncode=0,
                                   stdout=controller.markers["keystore"].encode())
        return controller, path, security

    def test_own_keychain(self):
        for broken in (None, "create-keychain", "unlock-keychain", "add-generic-password"):
            controller, _, security = self.keychain(broken)
            with self.subTest(broken=broken), self.macos(security=security):
                part = controller.optional(controller.fill_keystore)
                self.assertEqual("unavailable" in part, broken is not None)
                self.assertEqual(controller.stop(), ([], []))
                self.assertEqual(self.remaining(), set())

    def test_replaced_keychain(self):
        controller, path, security = self.keychain()
        with self.macos(security=security):
            controller.fill_keystore()
            path.with_name("other").write_bytes(FOREIGN)
            path.with_name("other").replace(path)
            self.assertTrue(controller.stop()[0])
        self.assertEqual(path.read_bytes(), FOREIGN)

    def test_failed_keychain_removal_is_reported(self):
        controller, _, security = self.keychain("delete-keychain")
        with self.macos(security=security):
            controller.fill_keystore()
            self.assertEqual(controller.stop()[0], ["the keychain: RuntimeError"])


class CleanupFailureTests(StandCase):
    """RB-45: a step that fails cancels no other step and shows in the exit code."""

    def test_any_object_that_cannot_be_removed(self):
        controller = self.controller()
        self.start_files(controller)
        names = list(controller.files.entries)
        self.assertEqual(controller.stop(), ([], []))
        self.assertLessEqual({common.LABEL_NAME, common.HEARTBEAT, common.STATUS, "stand.json",
                              *(stand_module.PATHS[name] for name in
                                ("file", "component", "sync_file", "foreign", "events"))},
                             set(names))
        real = {"unlink": os.unlink, "rmdir": os.rmdir}
        for stuck in names:
            with self.subTest(stuck=stuck):
                controller, done = self.controller(), []
                self.start_files(controller)
                controller.undo = [("outside", lambda: done.append("undone"))]

                def refuse(action):
                    def remove(path, *arguments, **options):
                        if Path(path) == self.root / stuck:
                            raise PermissionError(13, "synthetic")
                        return real[action](path, *arguments, **options)
                    return patch.object(os, action, remove)
                with refuse("unlink"), refuse("rmdir"):
                    failures, kept = controller.stop()
                self.assertEqual(failures, [f"{stuck}: PermissionError"])
                parent = {Path(stuck).parent.as_posix()} - {"."}
                self.assertEqual(set(kept), parent)
                self.assertEqual(self.remaining(), {stuck, *parent})
                self.assertEqual(done, ["undone"])
                self.assertIsNotNone(controller.children["vault"].process.returncode)
                for name in (stuck, *parent):
                    path = self.root / name
                    path.rmdir() if path.is_dir() else path.unlink()

    def test_exit_code(self):
        script = ("import os, sys\n"
                  "from access import stand\n"
                  "stuck, remove = sys.argv.pop(), os.unlink\n"
                  "def unlink(path, *arguments, **options):\n"
                  "    if str(path).endswith(stuck):\n"
                  "        raise PermissionError(13, 'synthetic')\n"
                  "    return remove(path, *arguments, **options)\n"
                  "os.unlink = unlink\n"
                  "stand.main()\n")
        with subprocess.Popen([sys.executable, "-B", "-c", script, str(self.root),
                               common.LABEL_NAME], cwd=STREAM, stdin=subprocess.PIPE,
                              stdout=subprocess.PIPE, stderr=subprocess.PIPE) as process:
            self.assertEqual(process.stdout.readline().strip(), b"READY")
            _, errors = process.communicate(timeout=120)
        self.assertEqual(process.returncode, 1)
        self.assertIn(f"{common.LABEL_NAME}: PermissionError".encode(), errors)
        self.assertEqual(self.remaining(), {common.LABEL_NAME})


class ReuseTests(StandCase):
    """RB-38: a stopped stand leaves an empty directory."""

    def run_stand(self, **files):
        """Start a stand, add files, stop it. Return the exit code and what it printed."""
        with subprocess.Popen(
                [sys.executable, "-B", "-m", "access.stand", str(self.root),
                 *(["--tools", TOOLS] if TOOLS else [])], cwd=STREAM, stdin=subprocess.PIPE,
                stdout=subprocess.PIPE, stderr=subprocess.PIPE) as process:
            first = process.stdout.readline().strip()
            if first == b"READY":
                for name, data in files.items():
                    (self.root / "sync" / name).write_bytes(data)
            _, errors = process.communicate(timeout=120)
        return first, process.returncode, errors

    def test_directory_can_be_used_again(self):
        for _ in range(2):
            self.assertEqual(self.run_stand(), (b"READY", 0, b""))
            self.assertEqual(self.remaining(), set())

    def test_foreign_file_survives_a_restart(self):
        first, code, errors = self.run_stand(note=FOREIGN)
        self.assertEqual((first, code), (b"READY", 0))
        self.assertIn(b"Left in place, not empty: sync", errors)
        self.assertIn(b"cannot be used again yet", errors)
        self.assertEqual(self.remaining(), {"sync", "sync/note"})
        self.assertEqual(self.run_stand()[0], b"")
        self.assertEqual(self.remaining(), {"sync", "sync/note"})
        self.assertEqual((self.root / "sync" / "note").read_bytes(), FOREIGN)


class ConfirmationTests(unittest.TestCase):
    """RB-43: without the owner's status only the results that need it are inconclusive."""

    def decide(self, *status):
        rounds = iter(status)

        def last_status(root):
            value = next(rounds, status[-1])
            if isinstance(value, Exception):
                raise value
            return value
        stand = probe.Stand.__new__(probe.Stand)
        stand.root = Path("nowhere")
        stand.manifest = {"owner": common.user_identity(), "runner": None,
                          "process": {"elevated": False, "reverse": {}}}
        clock = iter(range(1000))
        answers = [("open", (SYSTEM,), lambda stand: (GRANTED, "allowed")),
                   ("closed", (SYSTEM,), lambda stand: (DENIED, "refused"))]
        with patch.object(probe, "PROBES", answers), \
                patch.object(common, "elevated", return_value=False), \
                patch.object(common, "last_status", last_status), \
                patch.object(probe, "time", SimpleNamespace(
                    monotonic=lambda: next(clock), sleep=lambda seconds: None)):
            return [record["observed"] for record in probe.measure(stand, DENIED, DENIED)]

    def test_unreadable_status(self):
        for error in (PermissionError(13, ""), FileNotFoundError(2, ""), ValueError(), KeyError()):
            self.assertEqual(self.decide(error), [GRANTED, "inconclusive"])

    def test_status_that_becomes_readable(self):
        working = {"closed": True}
        self.assertEqual(self.decide(PermissionError(13, ""), (4, working), OSError(5, ""),
                                     (6, working)), [GRANTED, DENIED])


class InventoryTests(unittest.TestCase):
    """RB-37: a probe cannot disappear together with its registration."""

    def test_registrations(self):
        probes.require_registrations()
        for entry in probe.PROBES:
            others = [other for other in probe.PROBES if other is not entry]
            narrowed = [*others, (entry[0], entry[1][1:], entry[2])]
            for registered in (others, narrowed, [*probe.PROBES, entry]):
                with self.subTest(name=entry[0]), \
                        patch.object(probe, "PROBES", registered), \
                        self.assertRaises(SystemExit):
                    probes.require_registrations()

    def test_records(self):
        for scene, names in probes.REQUIRED.items():
            probes.require(names, scene)
            for index, name in enumerate(names):
                for changed in (names[:index] + names[index + 1:], [*names, name]):
                    with self.subTest(scene=scene, name=name), self.assertRaises(SystemExit):
                        probes.require(changed, scene)

    def test_target_comparison(self):
        records = [{"test": f"isolation/access-{name}", "decision": "PASS"}
                   for name in probes.REQUIRED["macos-targets"]]
        probes.check_targets(records)
        for index in range(len(records)):
            with self.assertRaises(SystemExit):
                probes.check_targets(records[:index] + records[index + 1:])


class UnansweredCallTests(unittest.TestCase):
    """The same mistake elsewhere: a failed call must not count as an answer."""

    def test_unknown_developer_mode(self):
        for output, expected in ((b"currently enabled.", True), (b"currently disabled.", False)):
            with patch.object(macos.subprocess, "run", return_value=SimpleNamespace(
                    stdout=output, stderr=b"")):
                self.assertEqual(macos.developer_mode(), expected)
        with patch.object(macos.subprocess, "run", return_value=SimpleNamespace(
                stdout=b"", stderr=b"error")), self.assertRaises(common.Unavailable):
            macos.developer_mode()

    @unittest.skipIf(SYSTEM == "windows", "Ancestors are read on POSIX only")
    def test_unknown_ancestors_do_not_rule_out_a_runner(self):
        for behaviour in ({"return_value": SimpleNamespace(stdout="")},
                          {"side_effect": FileNotFoundError(2, "")},
                          {"side_effect": subprocess.TimeoutExpired("ps", 20)}):
            with patch.dict(os.environ, clear=True), \
                    patch.object(common.subprocess, "run", **behaviour):
                self.assertEqual(common.runner(), "unknown")


if __name__ == "__main__":
    unittest.main()
