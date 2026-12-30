"""The stand keeps what belongs to a person, cleans up all of its own and loses no result."""
import contextlib
import ctypes
import importlib.util
import os
from pathlib import Path
import shutil
import socket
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

    def stopped(self, controller):
        """Stop and return the failures by name inside the stand, and the directories kept."""
        failures, kept = controller.stop()
        prefix = str(self.root) + os.sep

        def short(text):
            return text.removeprefix(prefix).replace(os.sep, "/")
        return ({short(text.split(": ")[0]): text.split(": ", 1)[1] for text in failures},
                {short(text) for text in kept})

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
        self.assertEqual(self.stopped(controller), ({}, set()))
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
                self.assertEqual(self.stopped(controller), ({}, {"tools"}))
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
        failures, kept = self.stopped(controller)
        self.assertEqual((failures, kept), ({}, {"outside", "program", "sync", "vault"}))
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

        def truncate(path):  # F-3: what is left is a part of what the stand wrote.
            os.truncate(path, path.stat().st_size // 2)
        for change in (replace, edit, truncate):
            controller = self.controller()
            self.start_files(controller)
            controller.publish(1)
            controller.count_event()
            names = {name for name in controller.files.entries if (self.root / name).is_file()}
            self.assertGreaterEqual(len(names), 9)
            for name in sorted(names):
                size = (self.root / name).stat().st_size
                try:
                    change(self.root / name)
                except PermissionError:  # Windows protects the files that the stand has open.
                    self.assertEqual((SYSTEM, change), ("windows", replace))
                    names.remove(name)
                if change is truncate and not size:
                    names.remove(name)
            contents = {name: (self.root / name).read_bytes() for name in names}
            failures, _ = self.stopped(controller)
            self.assertEqual(failures.keys(), names)
            for name, content in contents.items():
                self.assertEqual((self.root / name).read_bytes(), content)
                (self.root / name).unlink()
            for name in ("vault", "program", "sync", "outside"):
                with contextlib.suppress(FileNotFoundError):
                    (self.root / name).rmdir()
            self.assertEqual(self.remaining(), set())

    @unittest.skipIf(SYSTEM == "windows", "Symlinks need a privilege on Windows")
    def test_directory_replaced_by_a_link(self):
        controller = self.controller()
        controller.write_files()
        personal = self.root.parent / "personal"
        (self.root / "sync").rename(self.root.parent / "moved")
        personal.mkdir()
        (personal / "note.bin").write_bytes(FOREIGN)
        (self.root / "sync").symlink_to(personal)
        failures, _ = self.stopped(controller)
        self.assertEqual(failures.keys(), {"sync"})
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
        self.assertEqual(self.stopped(controller), ({}, set()))
        self.assertEqual(self.remaining(), {"sync", "sync/note.bin"})
        self.assertEqual((self.root / "sync" / "note.bin").read_bytes(), FOREIGN)

    def test_interrupted_write(self):  # F-3
        """Only the bytes that are known to have arrived count as the stand's."""
        def full(descriptor, data):
            if len(data) < 8:
                raise OSError(28, "synthetic")
            return os.write(descriptor, data[:4])

        def uncounted(descriptor, data):
            os.write(descriptor, data[:4])
            raise KeyboardInterrupt
        for write, error, left in ((full, OSError, set()),
                                   (uncounted, KeyboardInterrupt, {"half"})):
            self.root.mkdir(exist_ok=True)
            files = owned.Owned(self.root)
            with patch.object(owned, "os", Interference(write=write)), self.assertRaises(error):
                files.file("half", b"complete")
            with contextlib.suppress(owned.NotOurs):
                files.remove("half")
            files.finish()
            self.assertEqual(self.remaining(), left)

    def test_a_number_that_the_system_does_not_tell_at_once(self):
        """A new object is recorded although the first reading of its number failed.

        Without the number the object was not recorded, and what is not recorded stays
        without a word.
        """
        def once(real):
            failed = []

            def fstat(descriptor):
                if not failed:
                    failed.append(descriptor)
                    raise OSError(5, "synthetic error of the system")
                return real(descriptor)
            return fstat
        for make in (lambda files: files.directory("made"),
                     lambda files: files.file("made", b"complete")):
            self.root.mkdir(exist_ok=True)
            files = owned.Owned(self.root)
            with patch.object(owned, "os", Interference(fstat=once(os.fstat))):
                make(files)
            self.assertEqual(self.remaining(), {"made"})
            files.remove("made")
            files.finish()
            self.assertEqual(self.remaining(), set())

    def test_event_never_reaches_a_foreign_file(self):  # F-6
        controller = self.controller()
        controller.write_files()
        path = self.root / stand_module.PATHS["events"]
        controller.count_event()
        self.assertEqual(path.read_bytes(), b".")
        try:
            path.unlink()
        except PermissionError:
            self.assertEqual(SYSTEM, "windows")  # It cannot be replaced there at all.
        else:
            path.write_bytes(FOREIGN)
            controller.count_event()
            self.assertEqual(path.read_bytes(), FOREIGN)
        controller.stop()

    def test_window_reports_events_to_the_controller(self):  # F-6
        script = ("import sys\n"
                  "for line in ('event', '{\"pid\": 1}', 'event', 'event'):\n"
                  "    sys.stdout.buffer.write(line.encode() + b'\\n')\n"
                  "    sys.stdout.buffer.flush()\n"
                  "sys.stdin.read()\n")
        events = []
        child = stand_module.Child([sys.executable, "-c", script], subprocess.DEVNULL,
                                   on_event=lambda: events.append(1))
        self.assertEqual(child.report(), {"pid": 1})
        child.stop()
        self.assertEqual(len(events), 3)

    @unittest.skipIf(SYSTEM == "windows", "The signed helpers exist only on macOS")
    def test_moved_helper_is_named(self):
        controller = self.controller()
        controller.write_files()
        with self.macos():
            controller.optional(controller.start_target)
        (self.root / "tools" / "taskport").rename(self.root / "sync" / "renamed")
        failures, kept = self.stopped(controller)
        self.assertEqual((failures.keys(), kept), ({"tools/taskport"}, {"sync"}))
        self.assertIn(str(self.root / "sync" / "renamed"), failures["tools/taskport"])

    @contextlib.contextmanager
    def keychain(self, broken=None):
        """The keychain of a stand, with a system tool that replaces the file on each change."""
        controller, seen = self.controller(), []
        controller.write_files()

        def security(command, *arguments):
            path = Path(arguments[-1])
            seen.append((command, path))
            if command == broken:
                return SimpleNamespace(returncode=1, stdout=b"")
            if command == "delete-keychain":
                path.unlink()
            elif command not in ("find-generic-password", "unlock-keychain"):
                fresh = path.with_name("fresh")
                fresh.write_bytes(command.encode())
                fresh.replace(path)
            return SimpleNamespace(returncode=0,
                                   stdout=controller.markers["keystore"].encode())
        with TemporaryDirectory(prefix="pv-") as place, \
                patch.object(stand_module.tempfile, "tempdir", place), \
                self.macos(security=security):
            yield controller, self.root / stand_module.KEYCHAIN, Path(place), seen

    def test_foreign_keychain(self):
        with self.keychain() as (controller, path, place, seen):
            path.write_bytes(FOREIGN)
            self.assertIn("unavailable", controller.optional(controller.fill_keystore))
            self.assertEqual(self.stopped(controller), ({}, set()))
            self.assertEqual(self.remaining(), {stand_module.KEYCHAIN})
            self.assertEqual(path.read_bytes(), FOREIGN)
            self.assertEqual(os.listdir(place), [])

    def test_own_keychain(self):
        for broken in (None, "create-keychain", "unlock-keychain", "add-generic-password"):
            with self.subTest(broken=broken), \
                    self.keychain(broken) as (controller, path, place, seen):
                part = controller.optional(controller.fill_keystore)
                self.assertEqual("unavailable" in part, broken is not None)
                self.assertEqual(self.stopped(controller), ({}, set()))
                self.assertEqual((self.remaining(), os.listdir(place)), (set(), []))
                # In the stand directory the system tool only ever reads.
                self.assertLessEqual({command for command, used in seen if used == path},
                                     {"unlock-keychain", "find-generic-password"})

    def test_changed_keychain_stays_whatever_the_system_tool_does(self):  # F-4
        def replace(path):
            path.unlink()
            path.write_bytes(FOREIGN)
        for broken in (None, "delete-keychain"):
            for change in (replace, lambda path: path.write_bytes(FOREIGN)):
                with self.keychain(broken) as (controller, path, place, seen):
                    self.assertNotIn("unavailable", controller.fill_keystore())
                    change(path)
                    failures, _ = self.stopped(controller)
                    self.assertIn(stand_module.KEYCHAIN, failures)
                    self.assertEqual(path.read_bytes(), FOREIGN)
                    self.assertEqual(len(failures), 2 if broken else 1)
                    self.assertEqual(len(os.listdir(place)), 1 if broken else 0)
                    path.unlink()

    def test_failed_keychain_removal_is_reported(self):  # F-4
        with self.keychain("delete-keychain") as (controller, path, place, seen):
            controller.fill_keystore()
            (failure,), kept = controller.stop()
            source, = place.rglob(stand_module.KEYCHAIN)  # Nothing else removes it instead.
            self.assertIn(str(source), failure)
            self.assertEqual((kept, self.remaining()), ([], set()))


class Interference:
    """The os module as access.owned sees it, with an action right before the n-th call."""

    CALLS = ("open", "mkdir", "rename", "unlink", "rmdir", "stat", "lstat", "write", "read",
             "listdir", "fchmod")

    def __init__(self, turn=-1, action=None, each=lambda: None, **replaced):
        self.turn, self.action, self.each, self.replaced = turn, action, each, replaced
        self.count = 0

    def step(self, call):
        def stepped(*arguments, **options):
            self.each()
            if self.count == self.turn:
                self.action()
            self.count += 1
            return call(*arguments, **options)
        return stepped

    def __getattr__(self, name):
        call = self.replaced.get(name) or getattr(os, name)
        return self.step(call) if name in self.CALLS else call


class InterleavingTests(StandCase):
    """F-1, F-2, F-3: whatever happens between any two system calls, no foreign byte is lost."""

    def setUp(self):
        super().setUp()
        self.outside = self.root.parent / "outside"
        self.outside.mkdir()

    def names(self, files):
        """Everything in the stand directory, except the private directory for removals."""
        return [path for path in sorted(self.root.rglob("*"))
                if files.room_name is None or files.room_name not in path.parts]

    def run_once(self, turn, act, each=lambda files: None):
        """Create and remove files of each kind. Return whether `act` ran, and the problems."""
        with contextlib.suppress(FileNotFoundError):
            shutil.rmtree(self.root)
        self.root.mkdir()
        files, problems, done = owned.Owned(self.root), [], []
        proxy = Interference(turn, lambda: done.append(act(files)), lambda: each(files))

        def attempt(action, *arguments, **options):
            try:
                return action(*arguments, **options)
            except (OSError, RuntimeError) as error:
                problems.append(error)
        with contextlib.ExitStack() as stack:
            stack.enter_context(patch.object(owned, "move", proxy.step(owned.move)))
            if SYSTEM == "windows":
                native = SimpleNamespace(
                    open_object=proxy.step(owned.native.open_object),
                    remove_object=proxy.step(owned.native.remove_object))
                stack.enter_context(patch.object(
                    sys.modules["access.windows"], "time", SimpleNamespace(sleep=lambda s: None)))
                stack.enter_context(patch.object(owned, "native", native))
            stack.enter_context(patch.object(owned, "os", proxy))
            stack.enter_context(patch.object(stand_module, "os", proxy))
            attempt(files.directory, "tools", 0o755)
            if "tools" in files.entries:
                attempt(files.file, "tools/taskport", b"inert", 0o755)
                if SYSTEM != "windows":
                    with socket.socket(socket.AF_UNIX) as server:
                        found = attempt(stand_module.bind, server, self.root / "tools" / "s")
                    if found:
                        attempt(files.adopt_socket, "tools/s", found)
            attempt(files.file, "events", b"", grows=True)
            attempt(files.append, "events", b".")
            for name in list(reversed(files.entries)):
                attempt(files.remove, name)
            attempt(files.finish)
        return done, problems, proxy.count

    def contents(self):
        return [path.read_bytes() for place in (self.root, self.outside)
                for path in place.rglob("*") if path.is_file()]

    def test_undisturbed(self):
        _, problems, count = self.run_once(-1, None)
        self.assertEqual((problems, self.remaining()), ([], set()))
        self.assertGreater(count, 15)

    def each_turn(self, act, check, each=lambda files: None):
        happened, turn = 0, 0
        while True:
            done, problems, count = self.run_once(turn, act, each)
            if turn >= count and not done:
                break
            if done and done[0] is not None:
                happened += 1
                with self.subTest(turn=turn, changed=str(done[0])):
                    check(done[0], problems)
            turn += 1
        return happened

    def test_replaced_by_a_file_or_a_directory(self):  # F-1, F-2
        for position in range(4):
            for kind in ("file", "directory"):
                def replace(files):
                    names = self.names(files)
                    if position >= len(names):
                        return None
                    path = names[position]
                    with TemporaryDirectory(dir=self.outside,
                                            ignore_cleanup_errors=True) as place:
                        fresh = Path(place) / "fresh"
                        if kind == "directory":
                            fresh.mkdir()
                        (fresh / "note" if kind == "directory" else fresh).write_bytes(FOREIGN)
                        try:
                            if kind == "file" and not path.is_dir():
                                os.replace(fresh, path)
                            else:
                                path.rename(Path(place) / "moved")
                                fresh.rename(path)
                        except OSError:  # Windows protects what the stand has open.
                            self.assertEqual(SYSTEM, "windows")
                            return None
                    return path
                happened = self.each_turn(replace, lambda path, problems: self.assertIn(
                    FOREIGN, self.contents()))
                if position < 2:
                    self.assertGreater(happened, 2)

    def test_move_never_replaces(self):
        source = self.outside / "source"
        source.write_bytes(b"inert")
        for kind in ("file", "directory"):
            target = self.outside / kind
            target.write_bytes(FOREIGN) if kind == "file" else target.mkdir()
            for moved in (source, self.signed):
                before = target.stat().st_ino
                with self.assertRaises(FileExistsError):
                    owned.move(moved, target)
                self.assertEqual(target.stat().st_ino, before)
                self.assertTrue(moved.exists())

    @unittest.skipIf(SYSTEM == "windows", "Nothing is moved there")
    def test_name_taken_again_while_a_foreign_file_is_moved_back(self):  # F-2
        self.root.mkdir()
        files, path = owned.Owned(self.root), self.root / "taskport"
        files.file("taskport", b"inert")

        def rename(*arguments, **options):
            path.unlink()
            path.write_bytes(FOREIGN)
            os.rename(*arguments, **options)
            path.write_bytes(b"a newer file")
        with patch.object(owned, "os", Interference(rename=rename)), \
                self.assertRaises(owned.NotOurs) as raised:
            files.remove("taskport")
        with self.assertRaises(owned.Occupied):
            files.finish()
        self.assertEqual(path.read_bytes(), b"a newer file")
        kept, = (other for other in self.root.rglob("*") if other.is_file() and other != path)
        self.assertEqual(kept.read_bytes(), FOREIGN)
        self.assertIn(str(kept), str(raised.exception))

    def test_edited_in_place(self):  # F-2, F-3
        def edit(files):
            path = self.root / "tools" / "taskport"
            if not path.is_file() or path.stat().st_size < 5:
                return None
            try:
                os.truncate(path, 2)
            except OSError:
                self.assertEqual(SYSTEM, "windows")  # The stand has it open alone.
                return None
            return path

        def check(path, problems):
            self.assertIn(b"in", self.contents())
            self.assertTrue(problems)
        self.assertGreater(self.each_turn(edit, check), 5)

    def test_edited_through_a_descriptor_opened_earlier(self):  # F-2
        opened = []

        def each(files):
            with contextlib.suppress(OSError):
                if not opened or opened[-1][0] is not files:
                    path = self.root / "tools" / "taskport"
                    opened.append((files, os.open(path, os.O_WRONLY | os.O_APPEND)))

        def edit(files):
            # Once the file is gone for good, as after any deletion, nobody can save the bytes.
            if not opened or opened[-1][0] is not files or "tools/taskport" not in files.entries:
                return None
            os.write(opened[-1][1], FOREIGN)
            return "tools/taskport"

        def check(name, problems):
            self.assertTrue(any(FOREIGN in content for content in self.contents()))
            self.assertTrue(problems)
        run_once = self.run_once

        def closing(*arguments):
            try:
                return run_once(*arguments)
            finally:
                while opened:
                    os.close(opened.pop()[1])
        with patch.object(self, "run_once", closing):
            self.assertGreater(self.each_turn(edit, check, each), 5)


@contextlib.contextmanager
def refuse_removal(stuck):
    """Let the system refuse to delete one object, under whatever name."""
    def refuse(module, name, find):
        real = getattr(module, name)

        def remove(target, **options):
            if owned.identity(find(target, **options)) == stuck:
                raise PermissionError(13, "synthetic")
            return real(target, **options)
        return patch.object(module, name, remove)
    if SYSTEM == "windows":
        with refuse(owned.native, "remove_object", os.fstat):
            yield
        return

    def find(name, dir_fd=None):
        return os.stat(name, dir_fd=dir_fd, follow_symlinks=False)
    with refuse(os, "unlink", find), refuse(os, "rmdir", find):
        yield


@unittest.skipIf(SYSTEM == "windows", "The signed helpers exist only on macOS")
class ToolBuildTests(unittest.TestCase):
    def test_a_name_that_is_taken_during_the_build_gets_nothing(self):
        """`ci/macos-tools` makes its directory after the build and the signing. F-5.

        `signed` appears while Cargo or codesign works: empty, or with a file under the name
        of a helper. Whatever is there stays as it is, and the build ends with an error.
        """
        taken = {None: None, "an empty directory during Cargo": ("cargo", "mkdir '{}'\n"),
                 "a file during the signing": (
                     "codesign", "mkdir -p '{0}' && printf work > '{0}/taskport'\n")}
        for case, during in taken.items():
            with self.subTest(case=case), TemporaryDirectory(prefix="pv-") as temporary:
                place = Path(os.path.realpath(temporary))
                for name in ("bin", "tmp"):
                    (place / name).mkdir()
                (place / "target" / "debug").mkdir(parents=True)
                for name in ("access-target", "access-taskport"):
                    (place / "target" / "debug" / name).write_bytes(b"inert")
                    (place / "target" / "debug" / name).chmod(0o755)
                scripts = dict.fromkeys(("cargo", "codesign"), "")
                if during:
                    scripts[during[0]] = during[1].format(place / "signed")
                for name, text in scripts.items():
                    (place / "bin" / name).write_text("#!/bin/sh\n" + text)
                    (place / "bin" / name).chmod(0o755)
                answer = subprocess.run(
                    ["bash", str(STREAM / "ci" / "macos-tools"), "signed"], cwd=place,
                    env={**os.environ, "PYTHON": sys.executable, "TMPDIR": str(place / "tmp"),
                         "PATH": f"{place / 'bin'}{os.pathsep}{os.environ['PATH']}"},
                    capture_output=True, text=True)
                found = {path.name: path.read_bytes() for path in (place / "signed").iterdir()}
                if case is None:
                    self.assertEqual(answer.returncode, 0, answer.stderr)
                    self.assertEqual(found, dict.fromkeys(
                        ("target-open", "target-closed", "taskport"), b"inert"))
                    self.assertTrue(os.access(place / "signed" / "taskport", os.X_OK))
                else:
                    self.assertEqual(answer.returncode, 1, answer.stderr)
                    self.assertIn("exists already", answer.stderr)
                    self.assertEqual(found, {"taskport": b"work"} if "file" in case else {})
                # The working directory of the build is gone in every case.
                self.assertEqual(os.listdir(place / "tmp"), [])


class CleanupFailureTests(StandCase):
    """RB-45: a step that fails cancels no other step and shows in the exit code."""

    def test_any_object_that_cannot_be_removed(self):
        controller = self.controller()
        self.start_files(controller)
        names = list(controller.files.entries)
        self.assertEqual(self.stopped(controller), ({}, set()))
        self.assertLessEqual({common.LABEL_NAME, common.HEARTBEAT, common.STATUS, "stand.json",
                              *(stand_module.PATHS[name] for name in
                                ("file", "component", "sync_file", "foreign", "events"))},
                             set(names))
        for stuck in names:
            with self.subTest(stuck=stuck):
                controller, done = self.controller(), []
                self.start_files(controller)
                controller.undo = [("outside", lambda: done.append("undone"))]
                with refuse_removal(controller.files.entries[stuck].identity):
                    failures, kept = self.stopped(controller)
                self.assertEqual(failures, {stuck: "PermissionError"})
                parent = {Path(stuck).parent.as_posix()} - {"."}
                self.assertEqual(kept, parent)
                self.assertEqual(self.remaining(), {stuck, *parent})
                self.assertEqual(done, ["undone"])
                self.assertIsNotNone(controller.children["vault"].process.returncode)
                for name in (stuck, *parent):
                    path = self.root / name
                    path.rmdir() if path.is_dir() else path.unlink()

    def test_exit_code(self):
        script = ("import os, tempfile\n"
                  "from access import owned, stand\n"
                  "module, name = (owned.native, 'remove_object') if owned.native else "
                  "(os, 'unlink')\n"
                  "real, calls = getattr(module, name), []\n"
                  "def remove(*arguments, **options):\n"
                  "    if options or owned.native:\n"  # Not a call of the tempfile module.
                  "        calls.append(1)\n"
                  "    if len(calls) == 1:\n"  # The label goes first.
                  "        raise PermissionError(13, 'synthetic')\n"
                  "    return real(*arguments, **options)\n"
                  "setattr(module, name, remove)\n"
                  "tempfile.gettempdir()\n"  # Creates and deletes a file of its own.
                  "stand.main()\n")
        with subprocess.Popen([sys.executable, "-B", "-c", script, str(self.root)], cwd=STREAM,
                              stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                              stderr=subprocess.PIPE) as process:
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
        self.assertIn(f"Left in place, not empty: {self.root / 'sync'}".encode(), errors)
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
