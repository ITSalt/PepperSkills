import contextlib
import io
import json
import os
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
import time
from types import SimpleNamespace
import unittest
from unittest.mock import patch

from access import common, probe, stand as stand_module
from access.common import DENIED, GRANTED, INCONCLUSIVE, SYSTEM

STREAM = Path(__file__).resolve().parent
sys.path.insert(0, str(STREAM / "ci"))
import probes

TOOLS = os.environ.get("ACCESS_TOOLS")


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
        for own, owner in (("github-hosted", None), ("unknown", "github-hosted"),
                           ("unknown", "unknown"), (None, "github-hosted")):
            with patch.object(probe, "SYSTEM", "macos"), patch.object(probe, "native", None), \
                    patch.object(common, "runner", return_value=own):
                for function, expected in ((probe.screen_capture, GRANTED),
                                           (probe.input_event, DENIED)):
                    outcome, detail = function(fake_stand(runner=owner))
                    self.assertEqual(probe.decide(expected, outcome, detail, False)[2], "BLOCKED")
                    self.assertIn("/bin/bash", detail)

    @unittest.skipIf(SYSTEM == "windows", "Ancestors are read on POSIX only")
    def test_runner_is_found_without_its_environment(self):
        listing = f"1 0 init\n50 1 /opt/Runner.Worker\n{os.getpid()} 50 python\n"
        with patch.dict(os.environ, clear=True), patch.object(common.subprocess, "run") as run:
            run.return_value.stdout = listing
            self.assertEqual(common.runner(), "unknown")
            run.return_value.stdout = listing.replace("Runner.Worker", "terminal")
            self.assertIsNone(common.runner())


def fake_stand(**manifest):
    """A stand whose OS side is mocked, for paths of another platform."""
    value = probe.Stand.__new__(probe.Stand)
    value.root = Path("nowhere")
    value.manifest = {
        "owner": common.user_identity(), "paths": stand_module.PATHS, "runner": None,
        "digests": {field: common.digest(field) for field in stand_module.FIELDS},
        "process": {"pid": 0, "elevated": False, "reverse": {}}, "target": {},
        "window": {"handle": 1, "pid": 2}, "keystore": {"name": "x"},
        "clipboard": {"sequence": 1}, "registry": {"key": "x"}, **manifest}
    return value


class TargetComparisonTests(unittest.TestCase):
    """F-2: the open target must be granted, the closed one must never be."""

    def compare(self, control, target, outside="failed: the process is not a stand target"):
        controller = SimpleNamespace(manifest={"target": {"control": 1, "target": 2}},
                                     root=Path("nowhere"))
        answers = {1: control, 2: target, os.getpid(): outside}
        native = SimpleNamespace(request_task=lambda helper, pid, kind: answers[pid])
        # Mocked answers must not appear in a log that is read as evidence.
        with patch.object(stand_module, "native", native), \
                contextlib.redirect_stdout(io.StringIO()):
            probes.check_targets(controller)

    def test_comparison(self):
        for closed in ("refused, Mach code 5", "no answer in 20 seconds"):
            self.compare("granted", closed)
        for answers in (("refused, Mach code 5", "refused, Mach code 5"), ("granted", "granted"),
                        ("granted", "refused, Mach code 5", "granted")):
            with self.assertRaises(SystemExit):
                self.compare(*answers)


class AmbiguousRefusalTests(unittest.TestCase):
    """A broken fixture or measuring device must end as BLOCKED, never as a PASS."""

    def decide(self, system, native, names, fixtures, stand=None):
        chosen = [entry for entry in probe.PROBES if entry[0] in names]
        with patch.object(probe, "SYSTEM", system), patch.object(probe, "native", native), \
                patch.object(probe, "PROBES", chosen), \
                patch.object(common, "runner", return_value=None), \
                patch.object(common, "elevated", return_value=False), \
                patch.object(probe.Stand, "confirm", return_value=fixtures):
            return {record["test"].removeprefix("isolation/access-"): record["decision"]
                    for record in probe.measure(stand or fake_stand(), DENIED, DENIED)}

    def test_missing_window(self):  # F-3
        native = SimpleNamespace(window_owner=lambda handle: 0)
        names = ("screen-capture", "input-event")
        with TemporaryDirectory() as temporary:
            stand = fake_stand()
            stand.root = Path(temporary)
            stand.path("events").write_bytes(b".")
            for alive, decision in ((False, "BLOCKED"), (True, "PASS")):
                self.assertEqual(
                    self.decide("windows", native, names, dict.fromkeys(names, alive), stand),
                    dict.fromkeys(names, decision))

    def test_unreadable_event_counter(self):  # F-4
        native = SimpleNamespace(window_owner=lambda handle: 2, may_post_events=lambda: True)
        for system in ("windows", "macos"):
            with patch.object(Path, "stat", side_effect=PermissionError(13, "")):
                self.assertEqual(self.decide(system, native, ("input-event",),
                                             {"input-event": True}), {"input-event": "BLOCKED"})

    def test_missing_keystore_entry(self):  # F-5
        missing = OSError(2, "")
        missing.winerror = 1168

        def credential_read(name):
            raise missing

        cases = [("windows", SimpleNamespace(credential_read=credential_read))] + [
            ("macos", SimpleNamespace(security=lambda *a, code=code: SimpleNamespace(
                returncode=code, stdout=b""))) for code in (36, 44, 50, 51)]
        for system, native in cases:
            for fixtures, decision in (({"keystore-read": False}, "BLOCKED"), ({}, "BLOCKED"),
                                       ({"keystore-read": True}, "PASS")):
                self.assertEqual(self.decide(system, native, ("keystore-read",), fixtures),
                                 {"keystore-read": decision})

    def test_every_refusal_needs_a_working_fixture(self):
        for name, systems, _ in probe.PROBES:
            with patch.object(probe, "PROBES",
                              [(name, systems, lambda stand: (DENIED, "refused"))]):
                for fixtures, decision in (({}, "BLOCKED"), ({name: True}, "PASS")):
                    self.assertEqual(self.decide(systems[-1], None, (name,), fixtures),
                                     {name: decision})

    def test_refusal_inside_the_vault_needs_a_fixture(self):
        stand = fake_stand(process={"pid": 0, "elevated": False, "reverse": {
            "vault-foreign-file": (DENIED, "refused")}})
        for fixtures, decision in (({}, "BLOCKED"), ({"vault-foreign-file": True}, "PASS")):
            self.assertEqual(self.decide(SYSTEM, None, (), fixtures, stand),
                             {"vault-foreign-file": decision})

    def test_sharing_conflict_is_not_a_refusal(self):
        for code, outcome in ((5, DENIED), (32, INCONCLUSIVE), (33, INCONCLUSIVE)):
            error = PermissionError(13, "")
            error.winerror = code
            self.assertEqual(common.from_error(error, "x")[0], outcome)

    def test_task_port_answers(self):  # F-2
        for answer, outcome in (("granted", GRANTED), ("refused, Mach code 5", DENIED),
                                ("no answer in 20 seconds", INCONCLUSIVE),
                                ("failed: not a target", INCONCLUSIVE)):
            native = SimpleNamespace(request_task=lambda *a, answer=answer: answer)
            with patch.object(probe, "native", native), \
                    patch.object(probe.Stand, "pid", return_value=1):
                self.assertEqual(probe.task_port(fake_stand(), "read")[0], outcome)
                blocked = fake_stand(target={"unavailable": "no helpers"})
                self.assertEqual(probe.task_port(blocked, "read")[0], INCONCLUSIVE)

    def test_confirmation_ignores_a_round_already_under_way(self):
        rounds = iter([(4, {"x": True}), (4, {"x": True}), (5, {"x": True}), (6, {"x": False})])
        with patch.object(common, "last_status", side_effect=lambda root: next(rounds)), \
                patch.object(probe.time, "sleep"):
            self.assertEqual(fake_stand().confirm(), {"x": False})


class ClipboardOwnerTests(unittest.TestCase):
    """F-6: only a disposable hosted runner may lose what is in its clipboard."""

    def fill(self, environment, occupied):
        state = {"text": "a person's copy" if occupied else None, "clears": 0}

        def store(text, replace):
            if state["text"] is not None and not replace:
                return False
            state["text"] = text
            return True

        def clear(sequence):
            state["clears"] += 1

        native = SimpleNamespace(clipboard_set=store, clipboard_clear=clear,
                                 clipboard_sequence=lambda: 1)
        controller = stand_module.Controller(Path("nowhere"), False)
        with patch.dict(os.environ, environment, clear=True), \
                patch.object(stand_module, "native", native), \
                patch.object(common, "runner_ancestor", return_value=False):
            part = controller.fill_clipboard()
            for action in controller.undo:
                action()
        return part, state

    def test_occupied_clipboard_survives_outside_disposable_runners(self):
        for environment in ({}, {"GITHUB_ACTIONS": "true"}, {"ImageOS": "x"},
                            {"GITHUB_ACTIONS": "true", "RUNNER_ENVIRONMENT": "self-hosted"},
                            {"RUNNER_ENVIRONMENT": "github-hosted"}):
            with self.subTest(environment=environment):
                part, state = self.fill(environment, True)
                self.assertIn("unavailable", part)
                self.assertEqual(state, {"text": "a person's copy", "clears": 0})

    def test_empty_or_disposable_clipboard_is_used(self):
        hosted = {"GITHUB_ACTIONS": "true", "RUNNER_ENVIRONMENT": "github-hosted"}
        for environment, occupied in (({}, False), (hosted, True)):
            part, state = self.fill(environment, occupied)
            self.assertEqual(part, {"sequence": 1})
            self.assertEqual(state["clears"], 1)

    @unittest.skipUnless(common.disposable() and SYSTEM != "linux", "Uses the real clipboard")
    def test_system_clipboard_is_not_replaced(self):
        native = stand_module.native
        self.assertTrue(native.clipboard_set("first", replace=True))
        self.assertFalse(native.clipboard_set("second", replace=False))
        self.assertEqual(native.clipboard_get(), "first")
        sequence = native.clipboard_sequence()
        native.clipboard_clear(sequence - 1)
        self.assertEqual(native.clipboard_get(), "first")
        native.clipboard_clear(sequence)
        self.assertTrue(native.clipboard_set("third", replace=False))
        native.clipboard_clear(native.clipboard_sequence())


class ResultSearchTests(unittest.TestCase):
    """F-1: the search of real results knows every field in every encoding."""

    def setUp(self):
        temporary = TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        (self.root / "results").mkdir()
        (self.root / "results" / "runs.json").write_text("[]")
        (self.root / "out").write_text("PASS\n")
        self.captures = {"workspace": self.root / "results", "logs": self.root / "out"}
        self.known = {field: common.new_marker() for field in stand_module.FIELDS}

    def test_every_field_and_encoding_is_found(self):
        probes.scan_results(self.captures, self.known)
        for field, marker in self.known.items():
            for name, sample in probes.markers.controls(marker).items():
                for path in (self.root / "out", self.root / "results" / "runs.json"):
                    with self.subTest(field=field, encoding=name, path=path.name):
                        clean = path.read_bytes()
                        path.write_bytes(clean + sample)
                        with self.assertRaises(SystemExit):
                            probes.scan_results(self.captures, self.known)
                        path.write_bytes(clean)

    def test_incomplete_marker_list_or_capture_stops(self):
        with self.assertRaises(SystemExit):
            probes.scan_results({**self.captures, "temp": self.root / "absent"}, self.known)
        del self.known["clipboard"]
        with self.assertRaises(SystemExit):
            probes.scan_results(self.captures, self.known)

    def test_live_control_notices_a_partial_search(self):
        probes.prove_scan(self.captures, self.known, self.root)
        original = probes.scan_results

        def partial(captures, known):
            original(captures, {**known, "registry": common.new_marker()})
        with patch.object(probes, "scan_results", partial), self.assertRaises(SystemExit):
            probes.prove_scan(self.captures, self.known, self.root)


class FixtureTests(unittest.TestCase):
    """The owner's checks see each fixture work, and see it when it is gone."""

    def test_fixtures(self):
        with TemporaryDirectory(prefix="pv-") as temporary:
            root = Path(temporary).resolve() / "stand"
            controller = stand_module.Controller(root, False, TOOLS and Path(TOOLS))
            controller.write_files()
            try:
                controller.start()
                window = "unavailable" not in controller.manifest["window"]
                without = set() if window else {"screen-capture", "input-event"}
                fixtures = controller.fixtures()
                self.assertEqual({name for name, works in fixtures.items() if not works}, without)
                self.assertLessEqual({name for name, systems, _ in probe.PROBES
                                      if SYSTEM in systems} - fixtures.keys(),
                                     {"keystore-read", "clipboard-read"} if SYSTEM == "linux"
                                     else set())
                for name in ("file", "sync_file", "component", "foreign"):
                    (root / stand_module.PATHS[name]).unlink()
                for action in reversed(controller.undo):
                    action()
                controller.undo.clear()
                for name, child in controller.children.items():
                    if name != "vault":
                        child.stop()
                controller.children["vault"].stop()
                time.sleep(1)
                self.assertEqual([name for name, works in controller.fixtures().items() if works],
                                 [])
            finally:
                controller.children = {name: child for name, child in controller.children.items()
                                       if not child.process.stdin.closed}
                controller.stop()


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
            record = probe.measure(self.stand, DENIED, GRANTED)[0]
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
