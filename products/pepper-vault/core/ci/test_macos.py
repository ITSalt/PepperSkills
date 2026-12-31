"""Run the steps of the macOS jobs of the core with a Rust and a Python that only record."""
import os
from pathlib import Path
import re
import subprocess
import tempfile
import unittest

import yaml

CORE = Path(__file__).resolve().parents[1]
WORKFLOW = CORE.parents[2] / ".github/workflows/pepper-vault.yml"
JOB = yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))["jobs"]["core-macos"]
PARTS = [entry["part"] for entry in JOB["strategy"]["matrix"]["include"]]
PINNED = re.search(r'^channel = "(.*)"$', (CORE / "rust-toolchain.toml").read_text(), re.M)[1]
TOOLS = {
    # `stable` and the toolchain in use can be different versions, as with rustup.
    "rustc": 'v=$USED; [[ ${1:-} != +stable && ${RUSTUP_TOOLCHAIN:-} != stable ]] || v=$STABLE\n'
             'echo "rustc $v (synthetic)"',
    "cargo": 'echo "cargo $1 toolchain=${RUSTUP_TOOLCHAIN:-}" >> "$RECORD"',
    "python": '[[ $1 != *dependencies.py ]] || { echo audit >> "$RECORD"; exit "$AUDIT"; }\ncat > /dev/null',
}


def commands(part):
    """The stages that the job of this part runs, in order."""
    found = []
    for step in JOB["steps"]:
        if "ci/macos" not in step.get("run", ""):
            continue
        # Anything else, such as continue-on-error, would change what a failure does.
        if step.keys() - {"if", "run"}:
            raise ValueError(f"Unexpected step {step}")
        condition = re.fullmatch(r"matrix\.part (==|!=) '(\w+)'", step.get("if", "matrix.part != 'none'"))
        if (part == condition[2]) == (condition[1] == "=="):
            found.append(step["run"].replace("${{ matrix.part }}", part))
    return found


class Stages(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.folder = Path(temporary.name)
        for name, body in TOOLS.items():
            tool = self.folder / name
            tool.write_text(f"#!/usr/bin/env bash\n{body}\n")
            tool.chmod(0o755)
        self.record = self.folder / "record"

    def run_steps(self, steps, used=PINNED, stable="0.0.1", audit=0):
        """Run steps until one fails, like GitHub. Return the last exit code and what was started."""
        self.record.write_text("")
        environment = {key: value for key, value in os.environ.items() if key != "RUSTUP_TOOLCHAIN"}
        environment.update(PATH=f"{self.folder}{os.pathsep}{os.environ['PATH']}", PYTHON="python",
                           RECORD=str(self.record), USED=used, STABLE=stable, AUDIT=str(audit))
        for step in steps:
            code = subprocess.run(["bash", "-e", "-c", step], cwd=CORE, env=environment,
                                  capture_output=True).returncode
            if code:
                break
        return code, self.record.read_text().splitlines()

    def test_every_stage_refuses_another_rust(self):
        for part in PARTS:
            for command in commands(part):
                with self.subTest(part=part, command=command):
                    self.assertEqual(self.run_steps([command], used="0.0.2"), (1, []))

    def test_an_identical_stable_rust_is_used(self):
        for part in PARTS:
            code, started = self.run_steps(commands(part), used="0.0.2", stable=PINNED)
            self.assertEqual(code, 0)
            self.assertEqual({line.split()[-1] for line in started}, {"audit", "toolchain=stable"})

    def test_nothing_is_compiled_before_the_audit_has_passed(self):
        for part in PARTS:
            with self.subTest(part=part):
                self.assertEqual(self.run_steps(commands(part), audit=1), (1, ["audit"]))
                code, started = self.run_steps(commands(part))
                self.assertEqual((code, started[0]), (0, "audit"))
                self.assertIn("cargo test toolchain=", started[1:])


if __name__ == "__main__":
    unittest.main()
