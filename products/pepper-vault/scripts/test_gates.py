import base64
import io
import json
import os
import runpy
import subprocess
import sys
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

from jsonschema import ValidationError

import ci
import evidence
import markers
import test_results


class Pipeline(unittest.TestCase):
    def test_events(self):
        storage = "products/pepper-vault/prototypes/storage/src/lib.rs"
        shared = "products/pepper-vault/scripts/check.sh"
        docs = "docs/pepper-vault/examples/test.json"
        for event, paths, expected in [
                ("draft", [storage], 1), ("ready", [storage, docs], 3),
                ("push", [shared], 3), ("ready", [shared], 9),
                ("ready", [docs], 0), ("draft", ["plugins/example/file"], 0)]:
            with self.subTest(event=event, paths=paths):
                jobs = ci.plan(paths, event == "ready")
                self.assertEqual(len(jobs), expected)
                if event != "ready":
                    self.assertTrue(all(j["platform"] == "linux" for j in jobs))
                if storage in paths:
                    self.assertTrue(all(j["stream"] == "storage" for j in jobs))

    def test_workflow_only(self):
        jobs = ci.plan([".github/workflows/pepper-vault.yml"], True)
        self.assertEqual({(j["stream"], j["platform"]) for j in jobs},
                         {(s, p) for s in ci.STREAMS for p in ci.RUNNERS})

    def test_push_plan(self):
        with TemporaryDirectory() as folder:
            event, output = Path(folder) / "event", Path(folder) / "output"
            event.write_text(json.dumps({"before": "a" * 40, "after": "b" * 40}))
            with patch.dict(os.environ, GITHUB_EVENT_PATH=str(event), GITHUB_OUTPUT=str(output)), \
                    patch.object(sys, "argv", ["ci.py", "plan"]), \
                    patch("subprocess.check_output", return_value=b"products/pepper-vault/scripts/ci.py\0"):
                runpy.run_path(ci.__file__, run_name="__main__")
            jobs = json.loads(output.read_text().removeprefix("jobs="))
            self.assertEqual([(j["stream"], j["platform"]) for j in jobs],
                             [(s, "linux") for s in sorted(ci.STREAMS)])

    def test_missing_script(self):
        with TemporaryDirectory() as folder:
            root = Path(folder)
            scripts = root / "storage/ci"
            scripts.mkdir(parents=True)
            (scripts / "platforms").write_text("linux windows")
            (scripts / "linux").write_text("exit 0")
            with self.assertRaisesRegex(ValueError, "windows"):
                ci.plan(["products/pepper-vault/prototypes/storage/a"], True, root)

    def test_missing_job(self):
        jobs = ci.plan(["products/pepper-vault/scripts/check.sh"], True)
        outputs = {f"{j['stream']}_{j['platform']}": "passed" for j in jobs}
        ci.verify(jobs, "success", outputs)
        ci.verify([], "skipped", {})
        with self.assertRaises(ValueError):
            ci.verify(jobs, "failure", outputs)
        del outputs["receiver_macos"]
        with self.assertRaisesRegex(ValueError, "receiver_macos"):
            ci.verify(jobs, "success", outputs)

    def test_no_tests(self):
        with self.assertRaisesRegex(ValueError, "No Rust tests"):
            test_results.check(["test result: ok. 0 passed; 0 failed; 1 ignored\n"])


class Evidence(unittest.TestCase):
    def setUp(self):
        self.record = dict(test="example", versions={"app": "test"}, platform="linux",
                           conditions="synthetic", expected="denied", observed="denied",
                           effects=0, expected_effects=0, sanitized_log="logs/demo.txt",
                           notes="", decision="PASS")

    def test_required(self):
        evidence.check([self.record])
        for field in self.record:
            with self.subTest(field=field), self.assertRaises(ValidationError):
                evidence.check([{k: v for k, v in self.record.items() if k != field}])

    def test_invalid_pass(self):
        for change in (dict(observed=" "), dict(effects=None), dict(effects=True),
                       dict(observed="allowed"), dict(effects=1)):
            with self.subTest(change=change), self.assertRaises((ValidationError, ValueError)):
                evidence.check([self.record | change])

    def test_unsuccessful(self):
        with TemporaryDirectory() as folder:
            path = Path(folder) / "record.json"
            for decision, status in (("PASS", 0), ("FAIL", 1), ("BLOCKED", 1),
                                     ("SKIPPED", 1), ("invalid", 2)):
                path.write_text(json.dumps(self.record | dict(decision=decision)))
                result = subprocess.run([sys.executable, evidence.__file__, path],
                                        capture_output=True, text=True)
                with self.subTest(decision=decision):
                    self.assertEqual(result.returncode, status, result.stderr)
                    if status != 2:
                        self.assertIn(decision, result.stdout)

    def test_latest_and_extra_records(self):
        rows = [self.record | dict(test=test, platform=platform)
                for test, platform in evidence.required()]
        for decision in ("FAIL", "BLOCKED", "SKIPPED"):
            extra = self.record | dict(platform="iphone", decision=decision)
            latest = rows[0] | dict(decision=decision)
            with self.subTest(decision=decision):
                with patch("sys.stdout", new_callable=io.StringIO) as output:
                    self.assertTrue(evidence.check(rows + [extra], complete=True))
                self.assertEqual(json.loads(output.getvalue()), {"PASS": len(rows), decision: 1})
                with self.assertRaisesRegex(ValueError, "Missing"):
                    evidence.check(rows + [latest], complete=True)
                evidence.check([latest] + rows, complete=True)

    def test_complete(self):
        rows = [self.record | dict(test=test, platform=platform)
                for test, platform in evidence.required()]
        self.assertTrue(evidence.check(rows, complete=True))
        for platform in ("macos-arm64", "windows11-x64"):
            for test in ("storage-device/S5", "isolation/launcher-codex",
                         "isolation/launcher-claude-code"):
                remaining = [r for r in rows if (r["test"], r["platform"]) != (test, platform)]
                with self.subTest(test=test, platform=platform), self.assertRaises(evidence.Incomplete):
                    evidence.check(remaining, complete=True)
        with self.assertRaisesRegex(ValueError, "Missing"):
            evidence.check(rows[1:] + rows[1:2], complete=True)


class Captures(unittest.TestCase):
    def test_controls(self):
        marker = "synthetic-Ж-42"
        raw = marker.encode()
        samples = {"utf8": raw, "utf16le": marker.encode("utf-16le"),
                   "utf16be": marker.encode("utf-16be"), "base64": base64.b64encode(raw),
                   "hex": raw.hex().encode(), "HEX": raw.hex().upper().encode()}
        with TemporaryDirectory() as folder:
            captures = {area: Path(folder) / area for area in markers.AREAS}
            for label, data in samples.items():
                for path in captures.values():
                    path.write_bytes(b"prefix" + data + b"suffix")
                for area, result in markers.scan(captures, marker).items():
                    with self.subTest(area=area, encoding=label):
                        self.assertEqual(result, {"checked": True, "hits": [label]})

    def test_unchecked(self):
        with TemporaryDirectory() as folder:
            path = Path(folder) / "clean"
            path.write_bytes(b"unrelated")
            result = markers.scan({"logs": folder, "temp": str(path) + ".missing"}, "demo")
            self.assertEqual(result["logs"], {"checked": True, "hits": []})
            self.assertFalse(result["temp"]["checked"])
            self.assertFalse(result["traffic"]["checked"])
