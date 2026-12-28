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


if __name__ == "__main__":
    unittest.main()
