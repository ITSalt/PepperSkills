"""Hosted Linux only. Compare synthetic receiver output with three real loaders."""
import json
import os
from pathlib import Path
import stat
import subprocess
import sys


def output(*command):
    return subprocess.check_output(command, timeout=90)


def verify_access(path):
    info = path.stat()
    assert info.st_uid == os.geteuid() and stat.S_IMODE(info.st_mode) == 0o600
    # Control for directory traversal so failure really tests the file mode.
    agent = ["sudo", "-n", "-u", "nobody", "/usr/bin/test"]
    output(*agent, "-x", path.parent)
    output(*agent, "-f", path)
    output(*agent, "!", "-r", path)
    probe = subprocess.run(["sudo", "-n", "-u", "nobody", "/usr/bin/cat", path],
                           capture_output=True, timeout=10)
    if probe.returncode != 1 or probe.stdout:
        raise ValueError("unexpected agent read result")
    path.read_bytes()


def environment(*command):
    return dict(line.decode().split("=", 1) for line in output(*command).split(b"\0")
                if line.startswith(b"PV_"))


def compare(live, previous):
    verify_access(live)
    verify_access(previous)
    expected = dict(line.split("=", 1) for line in live.read_text().splitlines())
    dotenv = json.loads(output("node", "-e", """
        const {parseEnv} = require('node:util');
        const file = require('node:fs').readFileSync(process.argv[1], 'utf8');
        process.stdout.write(JSON.stringify(parseEnv(file)));
    """, live))
    systemd = environment("sudo", "-n", "systemd-run", "--quiet", "--wait", "--pipe",
                          "--collect", "--property", f"EnvironmentFile={live}",
                          "/usr/bin/env", "-0")
    docker = environment("docker", "run", "--rm", "--network=none", "--env-file", live,
                         "ubuntu:24.04", "/usr/bin/env", "-0")
    if not expected == dotenv == systemd == docker:
        raise ValueError("loader mismatch")
    with Path(os.environ["RECEIVER_LOADER_REPORT"]).open("a") as report:
        report.write(f"systemd, Docker, Node dotenv and access checks passed for {len(expected)} names\n")


if __name__ == "__main__":
    if os.environ.get("GITHUB_ACTIONS") != "true":
        raise SystemExit("Requires a hosted Linux runner")
    compare(Path(sys.argv[1]), Path(sys.argv[2]))
