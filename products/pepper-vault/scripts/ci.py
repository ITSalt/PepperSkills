"""Plan affected Vault jobs and reconcile individual success outputs."""
import json
import os
from pathlib import Path
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1] / "prototypes"
STREAMS = ("storage", "isolation", "receiver")
RUNNERS = {"linux": "ubuntu-latest", "macos": "macos-latest", "windows": "windows-latest"}


def plan(paths, ready, root=ROOT):
    affected = set()
    for path in paths:
        if path.startswith("products/pepper-vault/prototypes/") and path.split("/")[3] in STREAMS:
            affected.add(path.split("/")[3])
        elif path.startswith("products/pepper-vault/") or path == ".github/workflows/pepper-vault.yml":
            affected.update(STREAMS)
    jobs = []
    for stream in sorted(affected):
        ci = root / stream / "ci"
        platforms = (ci / "platforms").read_text().split()
        if ("linux" not in platforms or set(platforms) - RUNNERS.keys()
                or len(platforms) != len(set(platforms))):
            raise ValueError(f"Invalid platforms for {stream}")
        for platform in platforms:
            if not (ci / platform).is_file() or not (ci / platform).read_text().strip():
                raise ValueError(f"Missing {stream}/ci/{platform}")
            if ready or platform == "linux":
                jobs.append(dict(stream=stream, platform=platform, runner=RUNNERS[platform]))
    return jobs


def verify(jobs, result, outputs):
    expected = {f"{job['stream']}_{job['platform']}" for job in jobs}
    actual = {key for key, value in outputs.items() if value == "passed"}
    if actual != expected or result != ("success" if jobs else "skipped"):
        raise ValueError(f"Matrix {result}, missing {expected - actual}, extra {actual - expected}")


def changed_paths(event):
    pr = event.get("pull_request")
    if pr:
        revision = pr["base"]["sha"] + "..." + pr["head"]["sha"]
    elif event["before"] == "0" * 40:
        return subprocess.check_output(["git", "ls-files", "-z"]).decode().split("\0")
    else:
        revision = event["before"] + ".." + event["after"]
    return subprocess.check_output(
        ["git", "diff", "--no-renames", "--name-only", "-z", revision]).decode().split("\0")


if __name__ == "__main__":
    event = json.loads(Path(os.environ["GITHUB_EVENT_PATH"]).read_text(encoding="utf-8"))
    jobs = plan(changed_paths(event), event.get("pull_request", {}).get("draft") is False)
    if sys.argv[1] == "plan":
        with open(os.environ["GITHUB_OUTPUT"], "a") as output:
            print("jobs=" + json.dumps(jobs), file=output)
    elif sys.argv[1] == "verify":
        verify(jobs, os.environ["RESULT"], json.loads(os.environ["OUTPUTS"]))
    else:
        raise SystemExit("Expected plan or verify")
