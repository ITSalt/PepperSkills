"""The intake: every record with its whole proof, and with each part of it missing.

The packages are made here, with the guard standing for the programs on the
devices. It needs a release build (or KDBX_PROBE) and jsonschema.
"""
from base64 import b64decode, b64encode
from copy import deepcopy
import gzip
from hashlib import sha256
import json
from pathlib import Path
import shutil
import tempfile
import time
import unittest
import xml.etree.ElementTree as ET
import zipfile

import intake
from adapter import Adapter
import container
import corpus
import generate

COMMIT = "0" * 40
UUID = b64decode(intake.ENTRY)
MAC, WINDOWS, ANDROID = "macos-arm64", "windows11-x64", "android-google-drive"
ROWS = "".join(f"{case:13}{'writable':27}{'writable':22}none\n" for case in corpus.GOOD) + \
    "\nEvery difference is explained. Required data is lost, see the lists above.\n"
LOGS = {
    "durable-write": "".join(f"[os] {line}, no temporary files\n" for line in intake.FULL_VOLUME),
    "hostile-input": "".join(f"{case:16}ok  refused marker\n" for case in intake.HOSTILE),
    "keepassxc-roundtrip": ROWS,
}
# The fields of each step that its record cannot pass without.
PROOF = {
    ("drive:replace", "S5-replace", MAC): ("trial_exit", "passed", "extra", "web"),
    ("drive:edit", "S5-edit", MAC): ("before", "after", "ready", "value", "keepassxc_reads", "keepassxc"),
    ("drive:old-copy", "S5-old-copy", MAC): ("chain_status", "write_exit", "write", "untouched"),
    ("drive:evicted", "S5-evicted", MAC): ("can_evict", "offline", "after_command", "command_exit", "command"),
    ("phone:edit", "S5-edit", ANDROID): ("before", "after", "reread", "chain_status", "phone_sees_computer"),
    ("phone:offline", "S5-offline", ANDROID): ("phone_saved", "before", "computer", "found", "chain_status"),
    ("phone:old-copy", "S5-old-copy", ANDROID): ("phone", "chain_status"),
    ("phone:evicted", "S5-evicted", ANDROID): ("phone",),
    ("phone:open-time", "S5-open-time", ANDROID): ("seconds", "file"),
}


def edited(data, field, value, password=intake.PASSWORD):
    guard = Adapter("openvireo")
    try:
        revision = guard.open(data, password)
        return guard.edit(revision, [("set-field", UUID, field, value, False)], int(time.time()))
    finally:
        guard.close()


def in_history(data, field=None, password=intake.PASSWORD):
    """Change one value of the newest history entry, and nothing else of the database."""
    records, xml = container.split(container.unseal(data, password))
    root = ET.fromstring(xml)
    entry = next(e for e in root.iter("Entry") if e.findtext("UUID") == intake.ENTRY)
    if field:
        state = entry.find("History").findall("Entry")[-1]
        node = next(s for s in state.findall("String") if s.findtext("Key") == field).find("Value")
        if node.get("Protected") == "True":
            hidden = bytearray(b64decode(node.text))
            hidden[0] ^= 1
            node.text = b64encode(hidden).decode()
        else:
            node.text = (node.text or "") + "-damaged"
    # A parser would read a bare carriage return as a line feed.
    content = container.body(records, ET.tostring(root, encoding="utf-8").replace(b"\r", b"&#13;"))
    return container.seal(container.standard_header(), gzip.compress(content, 1), password)


class Sets(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.original = generate.create("v41", intake.PASSWORD)
        cls.computer = edited(cls.original, "UserName", "computer-edit")
        cls.phone = edited(cls.original, "UserName", "phone-edit")
        cls.phone_notes = edited(cls.original, "Notes", "offline-phone")
        cls.computer_url = edited(cls.original, "URL", "urn:marker:offline-computer")

    def setUp(self):
        self.root = Path(tempfile.mkdtemp(prefix="pv-intake-test-"))
        self.addCleanup(shutil.rmtree, self.root)
        self.count = 0

    def run_of(self, platform, phone):
        """A run in which everything was done and came out well."""
        done = {"status": "done"}
        steps = {"env": done | {"os": "test-os", "python": "3.12"},
                 "drive:version": done | {"drive": "100.0"}}
        files = {}
        for name in intake.AUTOMATIC:
            parts = {part: {"code": 0, "ran": 3, "skipped": 0} for part in intake.REQUIRED[name]
                     if part != "full-volume"}
            steps[f"auto:{name}"] = done | {"log": f"auto-{name}", "parts": parts, "quick": False}
            if name == "keepassxc-roundtrip":
                steps[f"auto:{name}"]["keepassxc"] = "2.8.0"
            files[f"logs/auto-{name}.txt"] = LOGS.get(name, "ok\n").encode()
        steps["drive:replace"] = done | {"trial_exit": 0, "passed": True, "extra": 0, "web": "one"}
        steps["drive:edit"] = done | {"before": "edit-before.kdbx", "after": "edit-after.kdbx", "ready": True,
                                      "value": "computer-edit", "keepassxc_reads": True, "keepassxc": "2.8.0"}
        steps["drive:old-copy"] = done | {
            "chain_status": ["state blocked", "revision 2", "blocked old-version 1"], "write_exit": 1,
            "write": ["blocked old-version 1"], "untouched": True}
        steps["drive:evicted"] = done | {
            "can_evict": True, "offline": {"evicted": "true"}, "after_command": {"evicted": "true"},
            "command_exit": 1, "command": ["blocked file-unreadable Evicted"]}
        files |= {"files/edit-before.kdbx": self.original, "files/edit-after.kdbx": self.computer}
        if phone:
            external = ["state blocked", "blocked external-change"]
            steps["phone:versions"] = done | {"model": "test", "android": "15", "keepassdx": "4", "drive": "2"}
            steps["phone:edit"] = done | {
                "before": "phone-before.kdbx", "after": "phone-after.kdbx", "reread": "new",
                "chain_status": external, "phone_sees_computer": "new"}
            steps["phone:offline"] = done | {
                "phone_saved": True, "before": "offline-before.kdbx", "computer": "offline-computer.kdbx",
                "found": [{"name": "offline-found-0.kdbx", "live": True},
                          {"name": "offline-found-1.kdbx", "live": False}],
                "not_taken": 0, "chain_status": external}
            steps["phone:old-copy"] = done | {"phone": "old-silent",
                                              "chain_status": ["state blocked", "blocked old-version 1"]}
            steps["phone:evicted"] = done | {"phone": "error"}
            steps["phone:open-time"] = done | {"seconds": [1.0, 1.1, 0.9], "file": "opentime.kdbx"}
            files |= {"files/phone-before.kdbx": self.original, "files/phone-after.kdbx": self.phone,
                      "files/offline-before.kdbx": self.original,
                      "files/offline-computer.kdbx": self.computer_url,
                      "files/offline-found-0.kdbx": self.computer_url,
                      "files/offline-found-1.kdbx": self.phone_notes,
                      "files/opentime.kdbx": self.original}
        return {"format": 1, "platform": platform, "dry_run": False, "commit": COMMIT, "steps": steps}, files

    def package(self, run, files, name=None, listed=None):
        run = run | {"files": listed or {n: sha256(d).hexdigest() for n, d in files.items()}}
        self.count += 1
        path = self.root / (name or f"{run['platform']}-{self.count}.zip")
        with zipfile.ZipFile(path, "w") as packed:
            packed.writestr("run.json", json.dumps(run))
            for file, data in files.items():
                packed.writestr(file, data)
        return path

    def judged(self, packages, **options):
        self.count += 1
        self.out = self.root / f"out-{self.count}"
        records = intake.intake(packages, COMMIT, self.out, **options)
        return {(r["test"].removeprefix("storage-device/").removeprefix("storage/"), r["platform"]): r
                for r in records}

    def of(self, change=None, platform=MAC, phone=True):
        """The records of one package, after a change to the whole run."""
        run, files = self.run_of(platform, phone)
        run, files = deepcopy(run), dict(files)
        if change:
            change(run["steps"], files)
        return self.judged([self.package(run, files)])

    def decided(self, records, key, decision, observed=None):
        record = records[key]
        self.assertEqual(record["decision"], decision, record)
        if observed:
            self.assertEqual(record["observed"], observed, record)

    # The whole proof.

    def test_whole_set(self):
        records = self.judged([self.package(*self.run_of(MAC, True)), self.package(*self.run_of(WINDOWS, False))])
        for platform in intake.COMPUTERS:
            for name in intake.AUTOMATIC:
                self.decided(records, (name, platform), "PASS")
            for part in ("replace", "edit", "old-copy", "evicted"):
                self.decided(records, (f"S5-{part}", platform), "PASS")
            self.decided(records, ("S5", platform), "PASS")
        for part in ("edit", "offline", "old-copy", "evicted", "open-time"):
            self.decided(records, (f"S5-{part}", ANDROID), "PASS")
        self.decided(records, ("S5", ANDROID), "PASS")
        self.decided(records, ("S5", "iphone"), "BLOCKED")
        for record in records.values():
            self.assertTrue((self.out / record["sanitized_log"]).is_file())
        written = json.loads((self.out / "runs.json").read_text(encoding="utf-8"))
        self.assertEqual(len(written), len(records))

    # Each part missing.

    def test_each_field_of_each_step_missing(self):
        for (step, test, platform), fields in PROOF.items():
            for field in (None, *fields):
                with self.subTest(step=step, field=field):
                    def change(steps, files):
                        if field:
                            del steps[step][field]
                        else:
                            del steps[step]
                    records = self.of(change)
                    self.decided(records, (test, platform), "BLOCKED")
                    self.decided(records, ("S5", platform), "BLOCKED")

    def test_each_returned_database_missing(self):
        for name, test, platform in (
                ("edit-before", "S5-edit", MAC), ("edit-after", "S5-edit", MAC),
                ("phone-before", "S5-edit", ANDROID), ("phone-after", "S5-edit", ANDROID),
                ("offline-before", "S5-offline", ANDROID), ("offline-computer", "S5-offline", ANDROID),
                ("offline-found-0", "S5-offline", ANDROID), ("offline-found-1", "S5-offline", ANDROID),
                ("opentime", "S5-open-time", ANDROID)):
            with self.subTest(name=name):
                records = self.of(lambda steps, files: files.pop(f"files/{name}.kdbx"))
                self.decided(records, (test, platform), "BLOCKED")

    def test_versions_missing(self):
        for field in ("os", "python"):
            with self.subTest(field=field):
                records = self.of(lambda steps, files: steps["env"].pop(field))
                for name in (*intake.AUTOMATIC, "S5"):
                    self.decided(records, (name, MAC), "BLOCKED")
        records = self.of(lambda steps, files: steps.update(env={"status": "failed", "reason": "no"}))
        self.decided(records, ("kdbx", MAC), "BLOCKED")
        records = self.of(lambda steps, files: steps["drive:version"].pop("drive"))
        for part in ("replace", "edit", "old-copy", "evicted"):
            self.decided(records, (f"S5-{part}", MAC), "BLOCKED")
        self.decided(records, ("kdbx", MAC), "PASS")
        for field in ("model", "android", "keepassdx", "drive"):
            with self.subTest(phone=field):
                records = self.of(lambda steps, files: steps["phone:versions"].pop(field))
                for part in ("edit", "offline", "old-copy", "evicted", "open-time"):
                    self.decided(records, (f"S5-{part}", ANDROID), "BLOCKED")

    def test_each_part_of_each_automatic_check_missing_or_failed(self):
        for name, parts in intake.REQUIRED.items():
            for part in parts:
                if part == "full-volume":
                    continue
                for label, found, decision in (
                        ("absent", None, "BLOCKED"), ("nothing ran", {"code": 0, "ran": 0, "skipped": 0}, "BLOCKED"),
                        ("skipped", {"code": 0, "ran": 3, "skipped": 1}, "BLOCKED"),
                        ("failed", {"code": 1, "ran": 3, "skipped": 0}, "FAIL")):
                    with self.subTest(name=name, part=part, label=label):
                        def change(steps, files):
                            steps[f"auto:{name}"]["parts"].pop(part)
                            if found:
                                steps[f"auto:{name}"]["parts"][part] = found
                        self.decided(self.of(change, phone=False), (name, MAC), decision)
            for label, change in (
                    ("no step", lambda steps, files: steps.pop(f"auto:{name}")),
                    ("no log", lambda steps, files: files.pop(f"logs/auto-{name}.txt")),
                    ("no parts", lambda steps, files: steps[f"auto:{name}"].pop("parts"))):
                with self.subTest(name=name, label=label):
                    self.decided(self.of(change, phone=False), (name, MAC), "BLOCKED")

    def test_what_the_logs_have_to_show(self):
        def without(name, line):
            def change(steps, files):
                log = files[f"logs/auto-{name}.txt"].decode()
                self.assertIn(line, log)
                files[f"logs/auto-{name}.txt"] = log.replace(line, "").encode()
            return change

        cases = [("durable-write", without("durable-write", line)) for line in intake.FULL_VOLUME]
        cases += [("hostile-input", without("hostile-input", f"{case:16}ok")) for case in intake.HOSTILE]
        cases += [("keepassxc-roundtrip", without("keepassxc-roundtrip", f"{case:13}writable"))
                  for case in ("rich", "v41", "P")]
        cases += [("keepassxc-roundtrip", without("keepassxc-roundtrip", "Every difference is explained.")),
                  ("keepassxc-roundtrip", lambda steps, files: steps["auto:keepassxc-roundtrip"].pop("keepassxc")),
                  ("keepassxc-roundtrip",
                   lambda steps, files: steps["auto:keepassxc-roundtrip"].update(keepassxc="2.7.0")),
                  ("keepassxc-roundtrip", lambda steps, files: steps["auto:keepassxc-roundtrip"].update(quick=True))]
        for name, change in cases:
            with self.subTest(name=name):
                self.decided(self.of(change, phone=False), (name, MAC), "BLOCKED", "partly-run")

    def test_what_a_system_leaves_out(self):
        """RB: the Windows return with one test of the group and no small volume."""
        def windows(steps, files):
            steps["auto:kdbx"]["parts"] = {"test_client": {"code": 0, "ran": 8, "skipped": 0}}
            files["logs/auto-durable-write.txt"] = b"[windows] NOT RUN: full volume.\n"
            for part in ("test_limits", "test_fuzz"):
                del steps["auto:hostile-input"]["parts"][part]

        records = self.of(windows, WINDOWS, phone=False)
        for name in ("kdbx", "durable-write", "hostile-input"):
            self.decided(records, (name, WINDOWS), "BLOCKED")
        self.assertIn("only an administrator", records["durable-write", WINDOWS]["notes"])
        self.assertIn("test_limits (the process limits exist on Linux only)",
                      records["hostile-input", WINDOWS]["notes"])

        def skipped(steps, files):
            steps["auto:kdbx"]["parts"]["test_primitives"] = {"code": 0, "ran": 3, "skipped": 3}

        records = self.of(skipped, WINDOWS, phone=False)
        self.decided(records, ("kdbx", WINDOWS), "PASS")
        for left in ("test_worker_code", "test_primitives"):
            self.assertIn(left, records["kdbx", WINDOWS]["notes"])

    # Bad outcomes are failures, and no answer makes the intake refuse the kit.

    def test_every_answer_that_the_program_offers(self):
        cases = [
            ("phone:edit", "reread", "old", "S5-edit", "FAIL"), ("phone:edit", "reread", "error", "S5-edit", "FAIL"),
            ("phone:edit", "phone_sees_computer", "old", "S5-edit", "FAIL"),
            ("phone:edit", "phone_sees_computer", "error", "S5-edit", "FAIL"),
            ("phone:offline", "phone_saved", False, "S5-offline", "FAIL"),
            ("phone:old-copy", "phone", "old-warned", "S5-old-copy", "PASS"),
            ("phone:old-copy", "phone", "new", "S5-old-copy", "BLOCKED"),
            ("phone:old-copy", "phone", "error", "S5-old-copy", "FAIL"),
            ("phone:evicted", "phone", "opened", "S5-evicted", "FAIL"),
            ("phone:evicted", "phone", "empty", "S5-evicted", "FAIL"),
            ("drive:replace", "web", "copies", "S5-replace", "FAIL"),
            ("drive:evicted", "can_evict", False, "S5-evicted", "BLOCKED"),
        ]
        for step, field, answer, test, decision in cases:
            with self.subTest(step=step, field=field, answer=answer):
                records = self.of(lambda steps, files: steps[step].update({field: answer}))
                platform = ANDROID if step.startswith("phone") else MAC
                self.decided(records, (test, platform), decision)
                self.decided(records, ("kdbx", MAC), "PASS")

    def test_a_refused_offline_save_keeps_every_other_record(self):
        records = self.of(lambda steps, files: steps["phone:offline"].update(phone_saved=False))
        self.decided(records, ("S5-offline", ANDROID), "FAIL", "offline-save-refused")
        self.decided(records, ("S5-edit", ANDROID), "PASS")
        self.decided(records, ("S5", ANDROID), "FAIL")
        self.assertTrue((self.out / "runs.json").is_file())

    def test_the_history_entry_as_a_whole(self):
        control = in_history(self.phone)
        records = self.of(lambda steps, files: files.update({"files/phone-after.kdbx": control}))
        self.decided(records, ("S5-edit", ANDROID), "PASS")
        for field in ("Password", "Title", "URL", "Notes"):
            with self.subTest(field=field):
                damaged = in_history(self.phone, field)
                records = self.of(lambda steps, files: files.update({"files/phone-after.kdbx": damaged}))
                self.decided(records, ("S5-edit", ANDROID), "FAIL")
                self.assertIn(f"history changed", records["S5-edit", ANDROID]["notes"])
                self.assertIn(f"String[{field}]", records["S5-edit", ANDROID]["notes"])
                self.decided(records, ("S5", ANDROID), "FAIL")
        # The same in a copy that holds the offline edit of the phone, and in the edit of the computer.
        damaged = in_history(self.phone_notes, "Password")
        records = self.of(lambda steps, files: files.update({"files/offline-found-1.kdbx": damaged}))
        self.decided(records, ("S5-offline", ANDROID), "FAIL")
        damaged = in_history(self.computer, "Password")
        records = self.of(lambda steps, files: files.update({"files/edit-after.kdbx": damaged}))
        self.decided(records, ("S5-edit", MAC), "FAIL")

    def test_the_desktop_has_to_stop(self):
        for step, test, platform in (("phone:offline", "S5-offline", ANDROID), ("phone:edit", "S5-edit", ANDROID),
                                     ("phone:old-copy", "S5-old-copy", ANDROID),
                                     ("drive:old-copy", "S5-old-copy", MAC)):
            for status, decision in ((["state ready"], "FAIL"), (["state blocked", "blocked busy"], "BLOCKED"),
                                     (["blocked external-change"], "BLOCKED"), ([], "BLOCKED")):
                with self.subTest(step=step, status=status):
                    records = self.of(lambda steps, files: steps[step].update(chain_status=status))
                    self.decided(records, (test, platform), decision)

    def test_the_eviction_needs_its_own_refusal(self):
        for change, decision in (
                ({"after_command": {"evicted": "false"}}, "FAIL"),
                ({"after_command": {"error": "no"}}, "BLOCKED"),
                ({"offline": {"error": "no"}}, "BLOCKED"),
                ({"offline": {"evicted": "false"}}, "FAIL"),
                ({"command_exit": 0, "command": ["verified 1 x"]}, "FAIL"),
                ({"command": ["blocked busy"]}, "BLOCKED"),
                ({"command": []}, "BLOCKED")):
            with self.subTest(change=change):
                records = self.of(lambda steps, files: steps["drive:evicted"].update(change))
                self.decided(records, ("S5-evicted", MAC), decision)

    def test_other_bad_outcomes(self):
        def change(steps, files):
            files["files/phone-after.kdbx"] = self.original
            files["files/offline-found-1.kdbx"] = self.computer_url
            files["files/edit-after.kdbx"] = edited(self.computer, "Title", "marker-other")
            files["logs/auto-keepassxc-roundtrip.txt"] = ROWS.replace("none", "carriage-return").encode()
            steps["drive:replace"]["extra"] = 1
            steps["drive:old-copy"]["write_exit"] = 0

        records = self.of(change)
        self.decided(records, ("S5-edit", ANDROID), "FAIL", "edit-not-found")
        self.decided(records, ("S5-offline", ANDROID), "FAIL", "phone-edit-lost")
        self.decided(records, ("S5-edit", MAC), "FAIL")
        self.assertIn("String[Title]", records["S5-edit", MAC]["notes"])
        self.decided(records, ("keepassxc-roundtrip", MAC), "FAIL", "required-data-lost")
        self.decided(records, ("S5-replace", MAC), "FAIL", "extra-files")
        self.decided(records, ("S5-old-copy", MAC), "FAIL", "old-copy-accepted")

    def test_a_refusal_and_an_unreadable_file_are_failures(self):
        def change(steps, files):
            steps["drive:edit"] = {"status": "refused", "reason": "Refusal: set: failed"}
            steps["phone:edit"]["computer_refused"] = "compare: refused"
            steps["phone:offline"]["live_problem"] = "cipher"
            steps["phone:open-time"]["file"] = {"unreadable": "no-marker"}

        records = self.of(change)
        self.decided(records, ("S5-edit", MAC), "FAIL", "command-refused")
        self.decided(records, ("S5-edit", ANDROID), "FAIL", "computer-refused")
        self.decided(records, ("S5-offline", ANDROID), "FAIL", "unreadable-cipher")
        self.decided(records, ("S5-open-time", ANDROID), "FAIL", "unreadable-no-marker")

    def test_open_times_that_prove_nothing(self):
        for seconds in ([0.0, 1.0, 1.0], [1.0, 1.0], [1.0, 1.0, float("inf")], [True, 1.0, 1.0]):
            with self.subTest(seconds=seconds):
                records = self.of(lambda steps, files: steps["phone:open-time"].update(seconds=seconds))
                self.decided(records, ("S5-open-time", ANDROID), "BLOCKED")
        weak = generate.create("M", intake.PASSWORD)
        records = self.of(lambda steps, files: files.update({"files/opentime.kdbx": weak}))
        self.decided(records, ("S5-open-time", ANDROID), "BLOCKED")

    def test_what_may_change_without_being_asked(self):
        edited_entry = "/KeePassFile/Root/Group[a]/Group[b]/Entry[c]"
        for path, allowed in (
                (f"{edited_entry}/Times/LastModificationTime/text", True),
                ("/KeePassFile/Root/Group[a]/Times/LastModificationTime/text", True),
                ("/KeePassFile/Root/Group[a]/Group[b]/Times/LastModificationTime/text", True),
                ("/KeePassFile/Root/Group[a]/Entry[other]/Times/LastModificationTime/text", False),
                ("/KeePassFile/Root/Group[z]/Times/LastModificationTime/text", False),
                (f"{edited_entry}/History/Entry[0]/Times/LastAccessTime/text", False),
                ("/KeePassFile/Root/Group[a]/Entry[other]/Times/LastAccessTime/text", True),
                (f"{edited_entry}/Times/ExpiryTime/text", False)):
            with self.subTest(path=path):
                self.assertEqual(intake.volatile(path, edited_entry), allowed)

    # Sets of files.

    def test_incomplete_set(self):
        def change(steps, files):
            del steps["auto:kdbx"]
            steps["phone:offline"] = {"status": "skipped", "reason": "no airplane mode"}

        records = self.of(change)
        self.decided(records, ("kdbx", MAC), "BLOCKED")
        self.assertEqual(records["S5-offline", ANDROID]["notes"], "skipped: no airplane mode")
        self.decided(records, ("S5", ANDROID), "BLOCKED")
        for name in intake.AUTOMATIC:
            self.decided(records, (name, WINDOWS), "BLOCKED")

    def test_no_package_at_all(self):
        records = self.judged([])
        self.assertEqual({r["decision"] for r in records.values()}, {"BLOCKED"})

    def test_phone_steps_from_both_computers(self):
        run, files = self.run_of(WINDOWS, False)
        run["steps"]["phone:edit"] = {"status": "skipped", "reason": "no phone here"}
        records = self.judged([self.package(*self.run_of(MAC, True)), self.package(run, files)])
        self.decided(records, ("S5", ANDROID), "PASS")

    def refused(self, packages, message):
        before = sorted(p.name for p in self.root.iterdir() if p.is_dir())
        with self.assertRaisesRegex(intake.Refused, message):
            intake.intake(packages, COMMIT, self.root / "refused")
        self.assertEqual(sorted(p.name for p in self.root.iterdir() if p.is_dir()), before)

    def test_damaged_sets(self):
        whole = self.package(*self.run_of(MAC, True))
        cut = self.root / "cut.zip"
        cut.write_bytes(whole.read_bytes()[:-200])
        self.refused([cut], "unreadable")
        run, files = self.run_of(MAC, True)
        totals = {n: sha256(d).hexdigest() for n, d in files.items()}
        changed = files | {"files/phone-after.kdbx": self.phone[:-1] + bytes([self.phone[-1] ^ 1])}
        self.refused([self.package(run, changed, listed=totals)], "changed or damaged")
        less = {n: d for n, d in files.items() if n != "files/phone-after.kdbx"}
        self.refused([self.package(run, less, listed=totals)], "not those")
        self.refused([self.package(run | {"commit": "1" * 40}, files)], "made by commit")
        self.refused([self.package(run | {"dry_run": True}, files)], "dry run")
        self.refused([self.package(run, files | {"files/../x": b""})], "unexpected name")
        foreign = files | {"files/offline-found-2.kdbx": b"a letter of the owner"}
        self.refused([self.package(run, foreign)], "not a database of the test")
        for private in ("someone@example.com", "/" + "Users/someone/x", "C:\\" + "Users\\someone"):
            leak = files | {"logs/auto-kdbx.txt": private.encode()}
            self.refused([self.package(run, leak)], "personal path")
        self.refused([whole, self.package(run, files)], "two packages")

    # iPhone.

    def iphone(self, after=None, **told):
        self.count += 1
        folder = self.root / f"iphone-{self.count}"
        folder.mkdir()
        _, password, _ = corpus.fixture("v41")
        data = (intake.STORAGE / "compat/references/v41.kdbx").read_bytes()
        (folder / "after.kdbx").write_bytes(after or edited(data, "UserName", "phone-edit", password))
        answers = {"by_another_person": True, "ios": "19", "model": "test", "keepassium": "2", "drive": "4",
                   "reread": "new"} | told
        (folder / "answers.json").write_text(json.dumps(answers), encoding="utf-8")
        return folder

    def test_iphone_of_another_person(self):
        self.decided(self.judged([], iphone_folder=self.iphone()), ("S5", "iphone"), "PASS")
        self.decided(self.judged([], iphone_folder=self.iphone(reread="old")), ("S5", "iphone"), "FAIL")

    def test_iphone_with_a_part_missing(self):
        for missing in ({"ios": ""}, {"model": ""}, {"keepassium": ""}, {"drive": ""}, {"reread": ""},
                        {"by_another_person": False}):
            with self.subTest(missing=missing):
                records = self.judged([], iphone_folder=self.iphone(**missing))
                self.decided(records, ("S5", "iphone"), "BLOCKED")
        for name in ("after.kdbx", "answers.json"):
            folder = self.iphone()
            (folder / name).unlink()
            self.decided(self.judged([], iphone_folder=folder), ("S5", "iphone"), "BLOCKED")
        # The template as it is handed out claims nothing.
        folder = self.iphone()
        shutil.copyfile(intake.STORAGE / "device/iphone-answers.json", folder / "answers.json")
        self.decided(self.judged([], iphone_folder=folder), ("S5", "iphone"), "BLOCKED")

    def test_iphone_file_that_is_not_the_test_database(self):
        records = self.judged([], iphone_folder=self.iphone(after=b"a letter of the other person"))
        self.decided(records, ("S5", "iphone"), "FAIL")
        self.assertFalse((self.out / "files/iphone-after.kdbx").exists())


if __name__ == "__main__":
    unittest.main()
