"""The intake on whole, incomplete and damaged sets of returned files.

The packages are made here, with the guard standing for the programs on the
devices. It needs a release build (or KDBX_PROBE) and jsonschema.
"""
from base64 import b64decode
from hashlib import sha256
import json
from pathlib import Path
import shutil
import tempfile
import time
import unittest
import zipfile

import intake
from adapter import Adapter
import corpus
import generate

COMMIT = "0" * 40
UUID = b64decode(intake.ENTRY)
ROWS = "v41          writable                   writable              none\n"


def edited(data, field, value, password=intake.PASSWORD):
    guard = Adapter("openvireo")
    try:
        revision = guard.open(data, password)
        return guard.edit(revision, [("set-field", UUID, field, value, False)], int(time.time()))
    finally:
        guard.close()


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

    def run_of(self, platform, phone):
        steps = {"env": {"status": "done", "os": "test-os", "python": "3.12", "drive": "1.0"}}
        files, done = {}, {"status": "done"}
        for name in intake.AUTOMATIC:
            steps[f"auto:{name}"] = done | {"parts": {name: 0}, "not_run": [], "quick": False}
            files[f"logs/auto-{name}.txt"] = (ROWS if name == "keepassxc-roundtrip" else "ok\n").encode()
        steps["drive:replace"] = done | {"trial_exit": 0, "passed": True, "extra": [], "web": "one"}
        steps["drive:edit"] = done | {"before": "edit-before.kdbx", "after": "edit-after.kdbx", "ready": True,
                                      "value": "computer-edit", "keepassxc_reads": True}
        steps["drive:old-copy"] = done | {"status_exit": 1, "blocked": True, "write_refused": True, "untouched": True}
        steps["drive:evicted"] = done | {"can_evict": True, "offline": {"evicted": "true"},
                                         "after_command": {"evicted": "true"}, "command_exit": 1, "command": "x"}
        files |= {"files/edit-before.kdbx": self.original, "files/edit-after.kdbx": self.computer}
        if phone:
            steps["phone:versions"] = done | {"model": "test", "android": "15", "keepassdx": "4", "drive": "2"}
            steps["phone:edit"] = done | {"before": "phone-before.kdbx", "after": "phone-after.kdbx",
                                          "reread": "new", "computer_blocked": True, "phone_sees_computer": "new"}
            steps["phone:offline"] = done | {
                "phone_saved": True, "computer": "offline-computer.kdbx", "changed": True,
                "found": ["offline-found-0.kdbx", "offline-found-1.kdbx"], "found_names": ["a", "a (1)"],
                "chain_status": ["blocked external-change"]}
            steps["phone:old-copy"] = done | {"phone": "old-silent", "computer_blocked": True}
            steps["phone:evicted"] = done | {"phone": "error"}
            steps["phone:open-time"] = done | {"seconds": [1.0, 1.1, 0.9], "profile": "Argon2id"}
            files |= {"files/phone-before.kdbx": self.original, "files/phone-after.kdbx": self.phone,
                      "files/offline-computer.kdbx": self.computer_url,
                      "files/offline-found-0.kdbx": self.computer_url,
                      "files/offline-found-1.kdbx": self.phone_notes}
        return {"format": 1, "platform": platform, "dry_run": False, "commit": COMMIT, "steps": steps}, files

    def package(self, run, files, name=None, listed=None):
        run = run | {"files": listed or {n: sha256(d).hexdigest() for n, d in files.items()}}
        path = self.root / (name or f"{run['platform']}.zip")
        with zipfile.ZipFile(path, "w") as packed:
            packed.writestr("run.json", json.dumps(run))
            for file, data in files.items():
                packed.writestr(file, data)
        return path

    def both(self):
        return [self.package(*self.run_of("macos-arm64", True)), self.package(*self.run_of("windows11-x64", False))]

    def judged(self, packages, **options):
        records = intake.intake(packages, COMMIT, self.root / "out", **options)
        return {(r["test"], r["platform"]): r for r in records}

    def refused(self, packages, message):
        with self.assertRaisesRegex(intake.Refused, message):
            intake.intake(packages, COMMIT, self.root / "out")
        self.assertFalse((self.root / "out").exists())
        self.assertEqual([p for p in self.root.iterdir() if p.is_dir()], [])

    def test_whole_set(self):
        records = self.judged(self.both())
        for platform in intake.COMPUTERS:
            for name in intake.AUTOMATIC:
                self.assertEqual(records[f"storage/{name}", platform]["decision"], "PASS")
            self.assertEqual(records["storage-device/S5", platform]["decision"], "PASS")
        for part in ("edit", "offline", "old-copy", "evicted", "open-time"):
            record = records[f"storage-device/S5-{part}", "android-google-drive"]
            self.assertEqual(record["decision"], "PASS", record)
        self.assertEqual(records["storage-device/S5", "android-google-drive"]["decision"], "PASS")
        self.assertEqual(records["storage-device/S5", "iphone"]["decision"], "BLOCKED")
        for record in records.values():
            self.assertTrue((self.root / "out" / record["sanitized_log"]).is_file())
        written = json.loads((self.root / "out/runs.json").read_text(encoding="utf-8"))
        self.assertEqual(len(written), len(records))

    def test_incomplete_set(self):
        run, files = self.run_of("macos-arm64", True)
        del run["steps"]["auto:kdbx"]
        run["steps"]["phone:offline"] = {"status": "skipped", "reason": "no airplane mode"}
        records = self.judged([self.package(run, files)])
        self.assertEqual(records["storage/kdbx", "macos-arm64"]["decision"], "BLOCKED")
        self.assertEqual(records["storage-device/S5-offline", "android-google-drive"]["notes"],
                         "skipped: no airplane mode")
        self.assertEqual(records["storage-device/S5", "android-google-drive"]["decision"], "BLOCKED")
        for name in intake.AUTOMATIC:
            self.assertEqual(records[f"storage/{name}", "windows11-x64"]["decision"], "BLOCKED")

    def test_no_package_at_all(self):
        records = self.judged([])
        self.assertEqual({r["decision"] for r in records.values()}, {"BLOCKED"})

    def test_bad_outcomes_are_failures(self):
        run, files = self.run_of("macos-arm64", True)
        files["files/phone-after.kdbx"] = self.original
        files["files/offline-found-1.kdbx"] = self.computer_url
        files["files/edit-after.kdbx"] = edited(self.computer, "Title", "marker-other")
        run["steps"]["auto:kdbx"]["parts"] = {"test_edit": 1}
        files["logs/auto-keepassxc-roundtrip.txt"] = ROWS.replace("none", "carriage-return").encode()
        records = self.judged([self.package(run, files)])
        mac, android = "macos-arm64", "android-google-drive"
        self.assertEqual(records["storage-device/S5-edit", android]["observed"], "edit-not-found")
        self.assertEqual(records["storage-device/S5-offline", android]["observed"], "phone-edit-lost")
        self.assertEqual(records["storage-device/S5-edit", mac]["decision"], "FAIL")
        self.assertIn("String[Title]", records["storage-device/S5-edit", mac]["notes"])
        self.assertEqual(records["storage/kdbx", mac]["observed"], "failed:test_edit")
        self.assertEqual(records["storage/keepassxc-roundtrip", mac]["observed"], "required-data-lost")
        self.assertEqual(records["storage-device/S5", android]["decision"], "FAIL")

    def test_a_refusal_is_a_failure_not_a_gap(self):
        run, files = self.run_of("macos-arm64", True)
        run["steps"]["drive:edit"] = {"status": "refused", "reason": "Refusal: set: failed"}
        run["steps"]["phone:edit"] |= {"computer_refused": "compare: refused"}
        records = self.judged([self.package(run, files)])
        for platform in ("macos-arm64", "android-google-drive"):
            self.assertEqual(records["storage-device/S5-edit", platform]["decision"], "FAIL")

    def test_damaged_sets(self):
        whole = self.package(*self.run_of("macos-arm64", True))
        cut = self.root / "cut.zip"
        cut.write_bytes(whole.read_bytes()[:-200])
        self.refused([cut], "unreadable")
        run, files = self.run_of("macos-arm64", True)
        totals = {n: sha256(d).hexdigest() for n, d in files.items()}
        changed = files | {"files/phone-after.kdbx": self.phone[:-1] + bytes([self.phone[-1] ^ 1])}
        self.refused([self.package(run, changed, "changed.zip", totals)], "changed or damaged")
        less = {n: d for n, d in files.items() if n != "files/phone-after.kdbx"}
        self.refused([self.package(run, less, "less.zip", totals)], "not those")
        self.refused([self.package(run, less, "unlisted.zip")], "is missing")
        self.refused([self.package(run | {"commit": "1" * 40}, files, "commit.zip")], "made by commit")
        self.refused([self.package(run | {"dry_run": True}, files, "dry.zip")], "dry run")
        self.refused([self.package(run, files | {"files/../x": b""}, "path.zip")], "unexpected name")
        for index, private in enumerate(("someone@example.com", "/" + "Users/someone/x", "C:\\" + "Users\\someone")):
            leak = files | {"logs/auto-kdbx.txt": private.encode()}
            self.refused([self.package(run, leak, f"leak{index}.zip")], "personal path")
        self.refused([whole, self.package(run, files, "again.zip")], "two packages")

    def iphone(self, reread):
        folder = self.root / "iphone"
        folder.mkdir()
        data, password, _ = corpus.fixture("v41")
        data = (intake.STORAGE / "compat/references/v41.kdbx").read_bytes()
        (folder / "after.kdbx").write_bytes(edited(data, "UserName", "phone-edit", password))
        (folder / "answers.json").write_text(json.dumps(
            {"by_another_person": True, "ios": "19", "model": "test", "keepassium": "2", "drive": "4",
             "reread": reread}), encoding="utf-8")
        return folder

    def test_iphone_of_another_person(self):
        records = self.judged([], iphone_folder=self.iphone("new"))
        self.assertEqual(records["storage-device/S5", "iphone"]["decision"], "PASS",
                         records["storage-device/S5", "iphone"])

    def test_iphone_lost_edit(self):
        records = self.judged([], iphone_folder=self.iphone("old"))
        self.assertEqual(records["storage-device/S5", "iphone"]["decision"], "FAIL")


if __name__ == "__main__":
    unittest.main()
