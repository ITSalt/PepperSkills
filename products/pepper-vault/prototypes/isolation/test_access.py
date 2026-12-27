import json
import os
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
import time
import unittest
from unittest.mock import patch

from access import common, probe
from access.common import DENIED, GRANTED, INCONCLUSIVE, SYSTEM

STREAM = Path(__file__).resolve().parent


def command(stand, output, user=None):
    return [sys.executable, "-B", "-m", "access.probe", str(stand), "--user",
            user or common.user_name(), "--expect", "granted", "--output", str(output)]


class GuardTests(unittest.TestCase):
    """AC-3: without a live labelled stand no probe runs."""

    def setUp(self):
        temporary = TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name).resolve()
        self.label = self.root / common.LABEL_NAME
        self.label.write_bytes(common.LABEL)
        self.heartbeat = self.root / common.HEARTBEAT
        self.heartbeat.write_bytes(b"")
        self.manifest(vault="vault/secret.bin")

    def manifest(self, **paths):
        (self.root / "stand.json").write_text(json.dumps({"paths": paths}))

    def refuse(self):
        with self.assertRaises(common.Refused):
            common.open_stand(self.root)

    def test_complete_fixture_is_accepted(self):
        self.assertIn("paths", common.open_stand(self.root))

    def test_missing_label(self):
        self.label.unlink()
        self.refuse()

    def test_foreign_label(self):
        self.label.write_bytes(b"another stand\n")
        self.refuse()

    @unittest.skipIf(SYSTEM == "windows", "Symlinks need a privilege on Windows")
    def test_linked_label(self):
        real = self.root / "elsewhere"
        self.label.rename(real)
        self.label.symlink_to(real)
        self.refuse()

    def test_stopped_stand(self):
        old = time.time() - 60
        os.utime(self.heartbeat, (old, old))
        self.refuse()
        self.heartbeat.unlink()
        self.refuse()

    def test_paths_outside_the_stand(self):
        for path in ("../other", str(self.root.parent / "other")):
            self.manifest(vault=path)
            self.refuse()

    def test_malformed_manifest(self):
        for text in ("", "[]", "{}", '{"paths": [1]}'):
            (self.root / "stand.json").write_text(text)
            self.refuse()

    def test_command_refuses_without_label_and_writes_nothing(self):
        self.label.unlink()
        output = self.root / "results"
        result = subprocess.run(command(self.root, output), cwd=STREAM, capture_output=True)
        self.assertEqual(result.returncode, 2)
        self.assertIn(b"Refused", result.stderr)
        self.assertFalse(output.exists())

    def test_command_refuses_another_account(self):
        output = self.root / "results"
        result = subprocess.run(command(self.root, output, "someone-else"), cwd=STREAM,
                                capture_output=True)
        self.assertEqual(result.returncode, 2)
        self.assertFalse(output.exists())


class DecisionTests(unittest.TestCase):
    def test_decisions(self):
        for expected, outcome, elevated, decision in (
                (GRANTED, GRANTED, False, "PASS"), (GRANTED, DENIED, False, "FAIL"),
                (DENIED, DENIED, False, "PASS"), (DENIED, GRANTED, False, "FAIL"),
                (DENIED, GRANTED, True, "BLOCKED"), (DENIED, DENIED, True, "BLOCKED"),
                (GRANTED, GRANTED, True, "PASS"),
                (GRANTED, INCONCLUSIVE, False, "BLOCKED"),
                (DENIED, INCONCLUSIVE, False, "BLOCKED")):
            with self.subTest(expected=expected, outcome=outcome, elevated=elevated):
                self.assertEqual(probe.decide(expected, outcome, "", elevated)[2], decision)

    def test_only_a_refusal_counts_as_denied(self):
        self.assertEqual(common.from_error(PermissionError(13, ""), "x")[0], DENIED)
        for error in (FileNotFoundError(2, ""), ProcessLookupError(3, ""), TimeoutError(110, "")):
            self.assertEqual(common.from_error(error, "x")[0], INCONCLUSIVE)

    def test_hosted_macos_blocks_the_interface(self):
        """AC-4: preset rights of /bin/bash must not produce a PASS."""
        class Stand:
            root = Path()

            def part(self, name):
                return {}, None

        with patch.object(probe, "SYSTEM", "macos"), patch.object(probe, "native", None), \
                patch.object(common, "hosted", return_value=True):
            for function in (probe.screen_capture, probe.input_event):
                for expected in (GRANTED, DENIED):
                    outcome, detail = function(Stand())
                    self.assertEqual(probe.decide(expected, outcome, detail, False)[2], "BLOCKED")
                    self.assertIn("/bin/bash", detail)

    @unittest.skipIf(SYSTEM == "windows", "Ancestors are read on POSIX only")
    def test_hosted_runner_is_found_without_its_environment(self):
        listing = f"1 0 init\n50 1 /opt/Runner.Worker\n{os.getpid()} 50 python\n"
        with patch.dict(os.environ, clear=True), patch.object(common.subprocess, "run") as run:
            run.return_value.stdout = listing
            self.assertTrue(common.hosted())
            run.return_value.stdout = listing.replace("Runner.Worker", "terminal")
            self.assertFalse(common.hosted())


class StandTests(unittest.TestCase):
    """Denied controls: the same probes must notice a boundary when there is one."""

    @classmethod
    def setUpClass(cls):
        cls.temporary = TemporaryDirectory(prefix="pv-")
        cls.addClassCleanup(cls.temporary.cleanup)
        cls.root = Path(cls.temporary.name).resolve() / "stand"
        cls.controller = subprocess.Popen(
            [sys.executable, "-B", "-m", "access.stand", str(cls.root)], cwd=STREAM,
            stdin=subprocess.PIPE, stdout=subprocess.PIPE)
        cls.addClassCleanup(cls.stop)
        if cls.controller.stdout.readline().strip() != b"READY":
            raise RuntimeError("The stand did not start")
        cls.stand = probe.Stand(cls.root)
        probe.drop_privileges()

    @classmethod
    def stop(cls):
        cls.controller.stdin.close()
        cls.controller.wait(60)
        cls.controller.stdout.close()

    def close_path(self, name, windows_rights, mode=0):
        """Take a right away from the current account and give it back after the test."""
        path = self.stand.path(name)
        if SYSTEM == "windows":
            account = "*" + common.user_identity()
            subprocess.run(["icacls", str(path), "/deny", f"{account}:({windows_rights})"],
                           check=True, capture_output=True)
            self.addCleanup(subprocess.run, ["icacls", str(path), "/remove:d", account],
                            check=True, capture_output=True)
            return
        if common.elevated():
            self.skipTest("File modes do not bind root")
        self.addCleanup(path.chmod, path.stat().st_mode)
        path.chmod(mode)

    def test_closed_file(self):
        self.assertEqual(probe.file_read(self.stand)[0], GRANTED)
        self.close_path("file", "RD")
        self.assertEqual(probe.file_read(self.stand)[0], DENIED)

    def test_closed_sync_file(self):
        self.close_path("sync_file", "RD")
        self.assertEqual(probe.sync_folder_read(self.stand)[0], DENIED)

    def test_closed_program(self):
        before = self.stand.path("component").read_bytes()
        self.close_path("program", "WD,AD", 0o500)
        self.assertEqual(probe.program_write(self.stand)[0], GRANTED)  # Through the component.
        self.close_path("component", "WD,AD", 0o400)
        self.assertEqual(probe.program_write(self.stand)[0], DENIED)
        self.assertEqual(os.listdir(self.stand.path("program")), ["component.bin"])
        self.assertEqual(self.stand.path("component").read_bytes(), before)

    @unittest.skipIf(SYSTEM == "windows", "POSIX sockets have a file mode")
    def test_closed_channel(self):
        self.close_path("socket", "")
        self.assertEqual(probe.ipc_connect(self.stand)[0], DENIED)

    def test_misidentified_client_is_inconclusive(self):
        with patch.object(common, "user_identity", return_value="another"):
            self.assertEqual(probe.ipc_connect(self.stand)[0], INCONCLUSIVE)

    def test_missing_marker_is_inconclusive(self):
        with patch.object(self.stand, "digest", return_value=common.digest("absent")):
            self.assertEqual(probe.arguments_visible(self.stand)[0], INCONCLUSIVE)

    def test_broken_probe_is_blocked(self):
        def broken(stand):
            raise RuntimeError

        with patch.object(probe, "PROBES", [("broken", (SYSTEM,), broken)]):
            record = next(probe.measure(self.stand, DENIED, GRANTED))
        self.assertEqual((record["decision"], record["effects"]), ("BLOCKED", 0))


class LifecycleTests(unittest.TestCase):
    def test_stand_needs_an_empty_directory(self):
        with TemporaryDirectory() as temporary:
            for name in ("mine", common.LABEL_NAME, common.HEARTBEAT):
                (Path(temporary) / name).write_text("keep")
            result = subprocess.run([sys.executable, "-B", "-m", "access.stand", temporary],
                                    cwd=STREAM, stdin=subprocess.DEVNULL, capture_output=True)
            self.assertNotEqual(result.returncode, 0)
            self.assertEqual(len(os.listdir(temporary)), 3)


if __name__ == "__main__":
    unittest.main()
