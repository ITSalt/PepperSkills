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
        product = "products/pepper-vault/"
        storage = product + "prototypes/storage/src/lib.rs"
        core = product + "core/store/src/lib.rs"
        docs = "docs/pepper-vault/examples/test.json"
        prototypes = set(ci.PROTOTYPES)
        everything = prototypes | {"core", "desktop", "launcher", "receiver"}
        window = product + "desktop/page/app.js"
        for paths, expected in [
                ([storage], {"storage"}), ([storage, docs], {"storage"}),
                ([window], {"desktop"}),
                ([product + "receiver/src/sender.rs"], {"receiver"}),
                ([product + "launcher/src/peer.rs"], {"desktop", "launcher"}),
                ([core], {"core", "desktop"}), ([core, docs], {"core", "desktop"}),
                ([core, storage], {"core", "desktop", "storage"}),
                ([product + "prototypes/.gitignore"], prototypes),
                ([product + "scripts/check.sh"], everything),
                ([product + "scripts/ci.py", core], everything),
                ([".github/workflows/pepper-vault.yml"], everything),
                ([product + "README.md"], everything),
                ([product + "docs/evidence-format.md"], everything),
                ([docs], set()), ([".github/workflows/check.yml"], set()),
                (["plugins/example/core/file"], set()), ([""], set())]:
            for ready in (False, True):
                with self.subTest(paths=paths, ready=ready):
                    jobs = ci.plan(paths, ready)
                    found = [(j["stream"], j["platform"], j["runner"]) for j in jobs]
                    platforms = ci.RUNNERS if ready else ["linux"]
                    self.assertEqual(sorted(found), sorted(
                        (s, p, ci.RUNNERS[p]) for s in expected for p in platforms
                        if (s, p) != ("launcher", "windows")))  # Not for Windows yet.

    def run_script(self, command, paths, draft=None, **environment):
        """Run ci.py as the workflow does and return its outputs."""
        event = {"before": "a" * 40, "after": "b" * 40}
        if draft is not None:
            event = {"pull_request": {"draft": draft, "base": {"sha": "a"}, "head": {"sha": "b"}}}
        with TemporaryDirectory() as folder:
            source, output = Path(folder) / "event", Path(folder) / "output"
            source.write_text(json.dumps(event))
            output.touch()
            environment |= dict(GITHUB_EVENT_PATH=str(source), GITHUB_OUTPUT=str(output))
            with patch.dict(os.environ, environment), patch.object(sys, "argv", ["ci.py", command]), \
                    patch("subprocess.check_output", return_value="\0".join(paths + [""]).encode()):
                runpy.run_path(ci.__file__, run_name="__main__")
            return {name: json.loads(value) for name, value in
                    (line.split("=", 1) for line in output.read_text().splitlines())}

    def test_plan_outputs(self):
        linux = dict(platform="linux", runner="ubuntu-latest")
        prototypes = [dict(stream=s, **linux) for s in sorted(ci.PROTOTYPES)]
        receiver = [dict(stream="receiver", **linux)]
        together = sorted(prototypes + receiver, key=lambda job: job["stream"])
        core = [dict(stream="core", **linux)]
        desktop = [dict(stream="desktop", **linux)]
        launcher = [dict(stream="launcher", **linux)]
        for path, expected in [
                ("scripts/ci.py", dict(jobs=together, core=core, desktop=desktop, launcher=launcher)),
                ("core/Cargo.toml", dict(jobs=[], core=core, desktop=desktop, launcher=[])),
                ("desktop/Cargo.toml", dict(jobs=[], core=[], desktop=desktop, launcher=[])),
                ("launcher/Cargo.toml", dict(jobs=[], core=[], desktop=desktop, launcher=launcher)),
                ("receiver/Cargo.toml", dict(jobs=receiver, core=[], desktop=[], launcher=[])),
                ("prototypes/.gitignore", dict(jobs=prototypes, core=[], desktop=[], launcher=[]))]:
            with self.subTest(path=path):
                self.assertEqual(self.run_script("plan", ["products/pepper-vault/" + path]), expected)

    def test_core_result(self):
        def check(paths, core, outputs, prototypes="skipped", others=(), desktop=None,
                  launcher="skipped", launched=()):
            # The window is planned with every change of the core and of the launcher.
            planned = any(p.startswith(("core/", "launcher/")) for p in paths)
            window = desktop if desktop is not None else window_passed if planned else {}
            self.run_script("verify", ["products/pepper-vault/" + p for p in paths], draft=False,
                            RESULT=prototypes, OUTPUTS=json.dumps(dict.fromkeys(others, "passed")),
                            CORE_RESULT=core, CORE_OUTPUTS=json.dumps(outputs),
                            DESKTOP_RESULT="success" if planned else "skipped",
                            DESKTOP_OUTPUTS=json.dumps(window), LAUNCHER_RESULT=launcher,
                            LAUNCHER_OUTPUTS=json.dumps(dict.fromkeys(launched, "passed")))

        passed = {f"core_{platform}": "passed" for platform in ci.RUNNERS}
        window_passed = {f"desktop_{platform}": "passed" for platform in ci.RUNNERS}
        storage = [f"storage_{platform}" for platform in ci.RUNNERS]
        change = ["core/Cargo.toml"]
        check(change, "success", passed)
        check(["prototypes/storage/a"], "skipped", {}, "success", storage)
        check(change + ["prototypes/storage/a"], "success", passed, "success", storage)
        for result in ("failure", "cancelled", "skipped", ""):
            with self.subTest(result=result), self.assertRaisesRegex(ValueError, "Matrix"):
                check(change, result, passed)
        for platform in ci.RUNNERS:
            for value in (None, ""):
                with self.subTest(platform=platform, value=value), \
                        self.assertRaisesRegex(ValueError, f"core_{platform}"):
                    check(change, "success", passed | {f"core_{platform}": value})
        with self.assertRaisesRegex(ValueError, "desktop_windows"):
            check(change, "success", passed, desktop=window_passed | {"desktop_windows": ""})
        own = ["launcher/Cargo.toml"]
        check(own, "skipped", {}, launcher="success", launched=["launcher_linux", "launcher_macos"])
        with self.assertRaisesRegex(ValueError, "launcher_macos"):
            check(own, "skipped", {}, launcher="success", launched=["launcher_linux"])
        # A green core does not hide the prototypes, nor they a missing core.
        with self.assertRaisesRegex(ValueError, "storage_linux"):
            check(change + ["prototypes/storage/a"], "success", passed, "success", storage[1:])
        with self.assertRaisesRegex(ValueError, "core_linux"):
            check(change + ["prototypes/storage/a"], "success", {}, "success", storage)
        with self.assertRaisesRegex(ValueError, "extra"):
            check(["prototypes/storage/a"], "skipped", passed, "success", storage)

    def test_missing_script(self):
        with TemporaryDirectory() as folder:
            root = Path(folder)
            scripts = root / "prototypes/storage/ci"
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

    def test_embedded(self):
        with TemporaryDirectory() as folder:
            path = Path(folder) / "capture"

            def hits(data):
                path.write_bytes(data)
                return markers.scan({"logs": path}, marker)["logs"]["hits"]

            for extra in range(3):
                marker = "synthetic-Я-42???>>>" + "x" * extra
                raw = marker.encode()
                self.assertEqual(hits(json.dumps({"value": marker}).encode()), ["json"])
                for offset in range(3):
                    for encode in (base64.b64encode, base64.urlsafe_b64encode):
                        with self.subTest(length=len(raw), offset=offset, encoder=encode.__name__):
                            block = b"\xff" * offset + raw + b"\xfb\xff"
                            data = encode(block)
                            self.assertEqual(hits(data), ["base64"])
                            wrapped = b"\r\n".join(data[i:i+5] for i in range(0, len(data), 5))
                            self.assertEqual(hits(wrapped), ["base64"])
                            for pos in (offset, offset + len(raw) - 1):
                                changed = bytearray(block)
                                changed[pos] ^= 1
                                self.assertEqual(hits(encode(changed)), [])

    def test_marker_cli(self):
        marker = "synthetic-Я-42x"
        with TemporaryDirectory() as folder:
            path, manifest = Path(folder) / "log", Path(folder) / "manifest"
            manifest.write_text(json.dumps({"logs": str(path)}))

            def check(data, status, *options):
                path.write_bytes(data)
                result = subprocess.run([sys.executable, markers.__file__, manifest, *options],
                                        env=dict(os.environ, VAULT_TEST_MARKER=marker),
                                        capture_output=True)
                self.assertEqual(result.returncode, status, result.stderr)
                self.assertNotIn(marker.encode(), result.stdout)

            check(b"clean", 0)
            check(marker.encode(), 1)
            samples = markers.controls(marker)
            check(b"\0".join(samples.values()), 0, "--control")
            for missing in samples:
                with self.subTest(missing=missing):
                    check(b"\0".join(v for k, v in samples.items() if k != missing), 1, "--control")

    def test_unchecked(self):
        with TemporaryDirectory() as folder:
            path = Path(folder) / "clean"
            path.write_bytes(b"unrelated")
            result = markers.scan({"logs": folder, "temp": str(path) + ".missing"}, "demo")
            self.assertEqual(result["logs"], {"checked": True, "hits": []})
            self.assertFalse(result["temp"]["checked"])
            self.assertFalse(result["traffic"]["checked"])
