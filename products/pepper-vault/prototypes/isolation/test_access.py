import contextlib
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
from tempfile import TemporaryDirectory
import time
from types import SimpleNamespace
import unittest
from unittest.mock import patch

from access import clipboard, common, macos, probe, stand as stand_module
from access.common import DENIED, GRANTED, INCONCLUSIVE, SYSTEM

STREAM = Path(__file__).resolve().parent
sys.path.insert(0, str(STREAM / "ci"))
import probes
import proof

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
    """F-2, F-10: granted, refused, unanswered and failed requests stay apart."""

    REFUSED, SILENT = "refused, Mach code 5", "no answer in 20 seconds"
    GUARD = "failed: the process is not a stand target"

    def compare(self, control, closed, outside=GUARD, fixtures=True):
        target = fake_stand(target={"control": 1, "target": 2})
        target.confirm = lambda: {} if fixtures is None else {
            "process-read": fixtures, "process-debug": fixtures}
        answers = {1: control, 2: closed, os.getpid(): outside}
        native = SimpleNamespace(request_task=lambda helper, pid, kind: answers[pid])
        with patch.object(probe, "Stand", return_value=target), \
                patch.object(probe, "native", native), \
                patch.object(common, "elevated", return_value=False):
            records = probes.ask_targets(Path("nowhere"))
        decisions = {record["test"].removeprefix("isolation/access-"): record["decision"]
                     for record in records}
        for name in ("open", "closed"):
            self.assertEqual(decisions[f"{name}-target-read"], decisions[f"{name}-target-debug"])
        self.assertEqual(len(records), 4)
        return records, (decisions["open-target-read"], decisions["closed-target-read"])

    def test_outcomes(self):
        for control, closed, fixtures, expected, accepted in (
                ("granted", self.REFUSED, True, ("PASS", "PASS"), True),
                ("granted", self.REFUSED, False, ("PASS", "BLOCKED"), True),
                ("granted", self.SILENT, True, ("PASS", "BLOCKED"), True),
                ("granted", "granted", True, ("PASS", "FAIL"), False),
                (self.REFUSED, self.REFUSED, True, ("FAIL", "PASS"), False),
                (self.SILENT, self.SILENT, True, ("BLOCKED", "BLOCKED"), False)):
            with self.subTest(control=control, closed=closed, fixtures=fixtures):
                records, decisions = self.compare(control, closed, fixtures=fixtures)
                self.assertEqual(decisions, expected)
                if accepted:
                    probes.check_targets(records)
                else:
                    with self.assertRaises(SystemExit):
                        probes.check_targets(records)

    def test_helper_failure_stops_the_run(self):
        crash = "failed: the helper did not start, OS error 13"
        for answers in ((crash, self.REFUSED), ("granted", crash), ("granted", self.GUARD),
                        ("granted", ""), ("granted", self.SILENT, crash),
                        ("granted", self.SILENT, self.SILENT),
                        ("granted", self.REFUSED, "granted")):
            with self.subTest(answers=answers), self.assertRaises(SystemExit):
                self.compare(*answers)


    def test_failure_during_the_confirmation_stops_the_run(self):  # RB-44
        for fixtures in ("the helper failed: failed: crash", None):
            with self.subTest(fixtures=fixtures), self.assertRaises(SystemExit):
                self.compare("granted", self.REFUSED, fixtures=fixtures)

    def test_owner_reports_a_failed_helper(self):  # RB-44
        controller = stand_module.Controller(Path("nowhere"), False)
        controller.children = dict.fromkeys(("vault", "target", "control"),
                                            SimpleNamespace(ended=False))
        controller.manifest = fake_stand(target={"control": 1, "target": 2}).manifest
        for answer, expected in (("granted", True), (self.REFUSED, False), (self.SILENT, False),
                                 ("failed: crash", "the helper failed: failed: crash"),
                                 ("", "the helper failed: ")):
            native = SimpleNamespace(request_task=lambda *a, answer=answer: answer)
            with patch.object(stand_module, "SYSTEM", "macos"), \
                    patch.object(stand_module, "native", native):
                check = controller.works(lambda: controller.process_works("read"))
            self.assertEqual(check, expected)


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


class FakeClipboard:
    """Windows semantics: a number that grows with each change and a hold that excludes others."""

    def __init__(self, content=None, on_release=()):
        self.content, self.number, self.holding = dict(content or {}), 1, False
        self.on_release, self.foreign_reads = list(on_release), 0

    @contextlib.contextmanager
    def held(self):
        self.holding = True
        try:
            yield
        finally:
            self.holding = False
            if self.on_release:
                self.on_release.pop(0)(self)

    def person_copies(self, text=b"a person's copy"):
        assert not self.holding
        self.content, self.number = {"text": text}, self.number + 1

    def formats(self):
        return len(self.content)

    def sequence(self):
        return self.number

    def empty(self):
        assert self.holding
        self.content, self.number = {}, self.number + 1

    def store(self, kind, data):
        assert self.holding
        self.content[kind], self.number = data, self.number + 1

    def load(self, kind):
        assert self.holding
        if kind == "text" and "token" not in self.content:
            self.foreign_reads += 1
        return self.content.get(kind)


class ClipboardTests(unittest.TestCase):
    """F-6, F-9: outside a disposable runner no copy made by a person is ever lost or read."""

    COPY = {"text": b"a person's copy"}

    def test_copy_right_after_the_write_survives(self):  # F-9
        api = FakeClipboard(on_release=[FakeClipboard.person_copies])
        with self.assertRaises(common.Unavailable):
            clipboard.put(api, "marker", "token", replace=False)
        clipboard.clear(api, "token")
        self.assertEqual(api.content, self.COPY)
        self.assertEqual(api.foreign_reads, 0)

    def test_later_copy_survives_and_stays_unread(self):
        api = FakeClipboard()
        sequence = clipboard.put(api, "marker", "token", replace=False)
        self.assertEqual(clipboard.read(api, sequence), "marker\0")
        api.person_copies()
        self.assertIsNone(clipboard.read(api, sequence))
        clipboard.clear(api, "token")
        self.assertEqual(api.content, self.COPY)
        self.assertEqual(api.foreign_reads, 0)

    def test_own_content_is_cleared(self):
        api = FakeClipboard()
        clipboard.put(api, "marker", "token", replace=False)
        clipboard.clear(api, "another stand")
        self.assertTrue(api.content)
        clipboard.clear(api, "token")
        self.assertEqual(api.content, {})

    def test_occupied_clipboard_is_left_alone(self):
        api = FakeClipboard(self.COPY)
        with self.assertRaises(common.Unavailable):
            clipboard.put(api, "marker", "token", replace=False)
        clipboard.clear(api, "token")
        self.assertEqual((api.content, api.number), (self.COPY, 1))

    def test_partial_write_is_undone(self):
        api = FakeClipboard()
        store = api.store

        def fail_on_text(kind, data):
            if kind == "text":
                raise OSError(5, "")
            store(kind, data)
        with patch.object(api, "store", fail_on_text), self.assertRaises(OSError):
            clipboard.put(api, "marker", "token", replace=False)
        clipboard.clear(api, "token")
        self.assertEqual(api.content, {})

    def test_personal_mac_is_never_touched(self):  # F-9
        with patch.object(macos, "Pasteboard", side_effect=AssertionError("touched")), \
                patch.object(macos.subprocess, "run", side_effect=AssertionError("touched")):
            with self.assertRaises(common.Unavailable):
                macos.clipboard_put("marker", "token", replace=False)
            macos.clipboard_clear("token")

    def test_mac_write_taken_over_is_reported(self):
        for stored, sequence in ((False, 7), (True, 8)):
            board = SimpleNamespace(take=lambda: 7, store=lambda text, stored=stored: stored,
                                    sequence=lambda sequence=sequence: sequence)
            with patch.object(macos, "Pasteboard", return_value=board), \
                    self.assertRaises(common.Unavailable):
                macos.clipboard_put("marker", "token", replace=True)

    def fill(self, environment, **behaviour):
        calls = []

        def put(text, token, replace):
            calls.append(("put", replace))
            if "error" in behaviour:
                raise behaviour["error"]
            return 5
        native = SimpleNamespace(clipboard_put=put,
                                 clipboard_clear=lambda token: calls.append(("clear", token)))
        controller = stand_module.Controller(Path("nowhere"), False)
        with patch.dict(os.environ, environment, clear=True), \
                patch.object(stand_module, "native", native), \
                patch.object(common, "runner_ancestor", return_value=False):
            part = controller.optional(controller.fill_clipboard)
            for _, action in controller.undo:
                action()
        return part, calls, controller.name

    def test_only_disposable_runners_allow_replacement(self):  # F-6
        for environment, replace in (
                ({}, False), ({"GITHUB_ACTIONS": "true"}, False), ({"ImageOS": "x"}, False),
                ({"GITHUB_ACTIONS": "true", "RUNNER_ENVIRONMENT": "self-hosted"}, False),
                ({"RUNNER_ENVIRONMENT": "github-hosted"}, False),
                ({"GITHUB_ACTIONS": "true", "RUNNER_ENVIRONMENT": "github-hosted"}, True)):
            with self.subTest(environment=environment):
                part, calls, name = self.fill(environment)
                self.assertEqual(part, {"sequence": 5})
                # The clean-up names the stand's own write, not a sequence observed later.
                self.assertEqual(calls, [("put", replace), ("clear", name)])

    def test_reason_reaches_the_manifest(self):
        part, calls, name = self.fill({}, error=common.Unavailable("the reason"))
        self.assertEqual(part, {"unavailable": "the reason"})
        self.assertEqual(calls[-1], ("clear", name))

    @unittest.skipUnless(common.disposable() and SYSTEM != "linux", "Uses the real clipboard")
    def test_system_clipboard(self):
        native = stand_module.native
        sequence = native.clipboard_put("stand", "token", replace=True)
        self.assertEqual(native.clipboard_sequence(), sequence)
        self.assertEqual(native.clipboard_read(sequence), "stand")
        if SYSTEM == "macos":
            native.Pasteboard().take()
            self.assertIsNone(native.clipboard_read(sequence))
            return
        with self.assertRaises(common.Unavailable):
            native.clipboard_put("second", "token", replace=False)
        api = native.Clipboard()
        with api.held():  # What another program does when a person copies.
            api.empty()
            api.store("text", "a copy".encode("utf-16-le") + b"\0\0")
        self.assertIsNone(native.clipboard_read(sequence))
        native.clipboard_clear("token")
        self.assertEqual(native.clipboard_read(native.clipboard_sequence()), "a copy")
        native.clipboard_put("stand", "token", replace=True)
        native.clipboard_clear("token")
        with api.held():
            self.assertEqual(api.formats(), [])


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
        # The driver holds the directory of a scene open, and so does the test.
        self.held = proof.Directory.known(self.root, proof.mark(proof.look(str(self.root))))
        self.addCleanup(self.held.close)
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
        probes.prove_scan(self.captures, self.known, self.held)
        original = probes.scan_results

        def partial(captures, known):
            original(captures, {**known, "registry": common.new_marker()})
        with patch.object(probes, "scan_results", partial), self.assertRaises(SystemExit):
            probes.prove_scan(self.captures, self.known, self.held)
        # The copy with the sample that was missed is gone as well, and nothing holds it open.
        self.assertEqual(sorted(path.name for path in self.root.iterdir()), ["out", "results"])


class PublicationTests(unittest.TestCase):
    """F-12: error output of a stand is searched before it is shown, or withheld."""

    def start(self, script):
        """Run the driver against a stand that fails before it is ready."""
        with TemporaryDirectory(prefix="pv-") as temporary:
            root = Path(temporary).resolve()
            package = root / "code" / "access"
            package.mkdir(parents=True)
            (package / "__init__.py").write_bytes(b"")
            (package / "stand.py").write_text(
                "import json, pathlib, sys\n"
                "root = pathlib.Path(sys.argv[1])\n"
                "markers = pathlib.Path(sys.argv[sys.argv.index('--markers') + 1])\n"
                "errors = pathlib.Path(sys.argv[sys.argv.index('--errors') + 1])\n"
                f"known = {self.known!r}\n" + script)
            with proof.Directory.known(root, proof.mark(proof.look(str(root)))) as held, \
                    self.assertRaises(SystemExit) as raised, \
                    probes.running(held, False, None):
                self.fail("The stand must not count as ready")
        return str(raised.exception)

    def setUp(self):
        self.known = {field: common.new_marker() for field in stand_module.FIELDS}

    def test_clean_diagnostics_are_shown(self):
        message = self.start("markers.write_text(json.dumps(known))\nsys.exit('the cause')\n")
        self.assertIn("the cause", message)

    def test_encoded_marker_is_withheld(self):
        for field in ("registry", "keystore"):
            leak = self.known[field].encode().hex()
            for place in ("sys.exit(leak)", "errors.write_text(leak); sys.exit(1)"):
                message = self.start("markers.write_text(json.dumps(known))\n"
                                     f"leak = {leak!r}\n{place}\n")
                self.assertNotIn(leak, message)
                self.assertIn("withheld", message)

    def test_diagnostics_without_a_marker_list_are_withheld(self):
        for script in ("", "markers.write_text('{')\n", "markers.write_text('[]')\n",
                       "markers.write_text(json.dumps({'file': known['file']}))\n"):
            message = self.start(script + "sys.exit('raw text')\n")
            self.assertNotIn("raw text", message)
            self.assertIn("withheld", message)


@unittest.skipIf(sys.platform == "win32", "The scenes with another account run on macOS and Linux")
class SceneTests(unittest.TestCase):
    """What a scene does with the directory of its stand and with the results of its probe."""

    def setUp(self):
        temporary = TemporaryDirectory(prefix="pv-")
        self.addCleanup(temporary.cleanup)
        self.base = Path(os.path.realpath(temporary.name))

    def scene(self, name):
        """The directory of a scene with what `probes.scene` makes in it, both held open."""
        root = proof.Directory.new(self.base / name)
        self.addCleanup(root.release)
        with root.directory("code") as copies:
            copies.copy("proof.py", Path(proof.__file__))
        return root, root.directory("shared")

    def probed(self, shared, data):
        """What a probe leaves and says: its results with their list, and its first line."""
        with proof.Directory.new(shared.path / "results") as results:
            results.listed().create("runs.json", data)
            line = "MADE " + json.dumps({"results": results.mark,
                                         "list": results.files[proof.LIST]})
        made, shown = probes.reported(line.encode() + b"\nPASS  a record\n")
        self.assertEqual(shown, b"PASS  a record\n")
        return made

    def test_a_directory_that_took_the_name_of_the_stand_keeps_its_rights(self):
        """F-12. The stand takes its time to start. Then the name may lead elsewhere."""
        for replaced in (True, False):
            with self.subTest(replaced=replaced):
                root, shared = self.scene(f"scene-{replaced}")

                @contextlib.contextmanager
                def running(root, private, tools, replaced=replaced):
                    root.directory("stand", 0o700).close()
                    if replaced:  # While the stand starts.
                        os.rename(root.path / "stand", root.path / "aside")
                        os.mkdir(root.path / "stand", 0o700)
                    yield root.path / "stand"
                answer = SimpleNamespace(stdout=b"", stderr=b"", returncode=1)
                with patch.object(probes, "running", running), \
                        patch.object(probes, "search"), \
                        patch.object(probes.subprocess, "run", return_value=answer) as started, \
                        self.assertRaises(SystemExit) as stopped:
                    probes.execute(root, shared, DENIED, "nobody", ("sudo", "-u", "nobody"),
                                   False, None, {})
                modes = {name: os.lstat(root.path / name).st_mode & 0o777
                         for name in ("stand", "aside") if (root.path / name).exists()}
                if replaced:
                    self.assertIn(f"{root.path / 'stand'} is not the directory that the stand "
                                  "made", str(stopped.exception))
                    started.assert_not_called()
                    # Neither got other rights: the one that took the name is not the stand's.
                    self.assertEqual(modes, {"stand": 0o700, "aside": 0o700})
                else:
                    self.assertEqual(str(stopped.exception), "Probe exit 1")
                    started.assert_called_once()
                    self.assertEqual(modes, {"stand": 0o755})

    def test_the_report_of_a_probe_is_its_first_line_and_whole(self):
        for output in (b"", b"PASS  a record\n", b"MADE {}\n", b'MADE {"results": [1, 2]}\n',
                       b'MADE {"results": [1, 2], "list": [1, 3]}',  # Cut off: no line end.
                       b'MADE {"results": [1, 2], "list": [1, "x"]}\n',
                       b'PASS\nMADE {"results": [1, 2], "list": [1, 3]}\n'):
            with self.subTest(output=output):
                self.assertEqual(probes.reported(output), ({}, output))
        self.assertEqual(probes.reported(b'MADE {"results": [1, 2], "list": [1, 3]}\nrest'),
                         ({"results": [1, 2], "list": [1, 3]}, b"rest"))

    def test_two_runs_at_the_same_time_never_touch_the_results_of_each_other(self):
        """F-4. Each run deletes the results that its own probe reported, and no others.

        The results of both have a list that is whole. Each run finds those of the other one
        under its name, once as the account of the run and once as the other account, whose
        command is the one that the driver starts.
        """
        for prefix in ((), ("env",)):
            with self.subTest(prefix=prefix):
                runs = {}
                for name in ("first", "second"):
                    root, shared = self.scene(f"{name}-{len(prefix)}")
                    runs[name] = root, shared, self.probed(shared, name.encode())
                first, second = (runs[name][1].path / "results" for name in runs)

                def swap():
                    os.rename(first, first.with_name("aside"))
                    os.rename(second, first)
                    os.rename(first.with_name("aside"), second)
                swap()
                for name, other in (("first", "second"), ("second", "first")):
                    root, shared, made = runs[name]
                    kept = probes.forget(root, shared, prefix, made)
                    self.assertEqual(len(kept), 1)
                    # The other account names it in the directory where its command starts.
                    self.assertIn("results is not the directory that was reported", kept[0])
                    self.assertEqual((shared.path / "results" / "runs.json").read_bytes(),
                                     other.encode())
                swap()
                for name in runs:
                    root, shared, made = runs[name]
                    # Without a report, whatever has the name stays.
                    self.assertEqual(probes.forget(root, shared, prefix, {}), [
                        f"{shared.path / 'results'} was not reported by the probe of this run. "
                        "It stays with all that is in it"])
                    self.assertEqual(probes.forget(root, shared, prefix, made), [])
                    self.assertEqual(os.listdir(shared.path), [])
                    # F-13. A probe that made nothing left nothing. But what it reported and
                    # is not there was not deleted here.
                    self.assertEqual(probes.forget(root, shared, prefix, {}), [])
                    (kept,) = probes.forget(root, shared, prefix, made)
                    self.assertIn("is not at its name. Nothing was deleted", kept)


class CleanupTests(unittest.TestCase):
    """F-11: nothing the stand copied or registered outlives it."""

    def test_signed_tools_are_removed(self):
        for enabled in (False, None):
            with TemporaryDirectory(prefix="pv-") as temporary:
                tools, root = Path(temporary) / "signed", Path(temporary) / "stand"
                tools.mkdir()
                for name in stand_module.HELPERS:
                    (tools / name).write_bytes(b"inert")
                controller = stand_module.Controller(root, False, tools)
                controller.write_files()
                # None stands for a helper process that cannot be started.
                native = SimpleNamespace(developer_mode=lambda: enabled is None)
                with patch.object(stand_module, "SYSTEM", "macos"), \
                        patch.object(stand_module, "native", native):
                    self.assertIn("unavailable", controller.optional(controller.start_target))
                    self.assertTrue((root / "tools" / "taskport").exists())
                    self.assertEqual(controller.stop(), ([], []))
                self.assertEqual(os.listdir(root), [])
                self.assertTrue((tools / "taskport").exists())  # The original is the owner's.

    def test_one_failure_does_not_stop_the_cleanup(self):
        with TemporaryDirectory() as temporary:
            controller, done = stand_module.Controller(Path(temporary), False), []

            def broken():
                raise RuntimeError
            controller.children = {"x": SimpleNamespace(stop=broken)}
            controller.undo = [("a", lambda: done.append(1)), ("b", broken),
                               ("c", lambda: done.append(2))]
            self.assertEqual(controller.stop(),
                             (["the x process: RuntimeError", "b: RuntimeError"], []))
            self.assertEqual(done, [2, 1])

    @unittest.skipIf(SYSTEM == "windows", "Windows ends a process without a signal")
    def test_termination_cleans_up(self):
        for number in (signal.SIGTERM, signal.SIGHUP):
            with TemporaryDirectory(prefix="pv-") as temporary:
                root = Path(temporary).resolve() / "stand"
                with subprocess.Popen(
                        [sys.executable, "-B", "-m", "access.stand", str(root)], cwd=STREAM,
                        stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                        stderr=subprocess.DEVNULL) as controller:
                    self.assertEqual(controller.stdout.readline().strip(), b"READY")
                    controller.send_signal(number)
                    self.assertEqual(controller.wait(60), 0)
                self.assertEqual(os.listdir(root), [])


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
                                     {"linux": {"keystore-read", "clipboard-read"},
                                      "macos": set() if common.disposable()
                                      else {"clipboard-read"}}.get(SYSTEM, set()))
                for name in ("file", "sync_file", "component", "foreign"):
                    (root / stand_module.PATHS[name]).unlink()
                (root / stand_module.KEYCHAIN).unlink(missing_ok=True)
                for _, action in reversed(controller.undo):
                    action()
                controller.undo.clear()
                for name, child in controller.children.items():
                    if name != "vault":
                        child.stop()
                controller.children["vault"].stop()
                time.sleep(1)
                # macOS cannot clear a clipboard safely, so the stand leaves its marker there.
                self.assertEqual({name for name, works in controller.fixtures().items() if works},
                                 {"clipboard-read"} if SYSTEM == "macos" and common.disposable()
                                 else set())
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
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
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
