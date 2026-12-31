"""Plan affected Vault jobs and reconcile individual success outputs."""
import json
import os
from pathlib import Path
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
PRODUCT = "products/pepper-vault/"
PROTOTYPES = ("storage", "isolation")
# These share one job of the workflow.
STREAMS = (*PROTOTYPES, "receiver")
WORKSPACES = ({name: f"{name}/" for name in ("core", "desktop", "launcher", "receiver")}
              | {name: f"prototypes/{name}/" for name in PROTOTYPES})
RUNNERS = {"linux": "ubuntu-latest", "macos": "macos-latest", "windows": "windows-latest"}


def plan(paths, ready, root=ROOT):
    affected = set()
    for path in paths:
        if path == ".github/workflows/pepper-vault.yml":
            affected.update(WORKSPACES)
        if not path.startswith(PRODUCT):
            continue
        path = path.removeprefix(PRODUCT)
        owners = [name for name, folder in WORKSPACES.items() if path.startswith(folder)]
        # Files next to the prototypes are shared by them, everything else by all.
        if "core" in owners or "launcher" in owners:
            owners.append("desktop")  # The window is built on both.
        affected.update(owners or (PROTOTYPES if path.startswith("prototypes/") else WORKSPACES))
    jobs = []
    for stream in sorted(affected):
        ci = root / WORKSPACES[stream] / "ci"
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


def split(jobs):
    """The prototypes with the receiver, the core, the window and the launcher are separate jobs."""
    return ([job for job in jobs if job["stream"] in STREAMS],
            [job for job in jobs if job["stream"] == "core"],
            [job for job in jobs if job["stream"] == "desktop"],
            [job for job in jobs if job["stream"] == "launcher"])


if __name__ == "__main__":
    event = json.loads(Path(os.environ["GITHUB_EVENT_PATH"]).read_text(encoding="utf-8"))
    prototypes, core, desktop, launcher = split(plan(
        changed_paths(event), event.get("pull_request", {}).get("draft") is False))
    if sys.argv[1] == "plan":
        with open(os.environ["GITHUB_OUTPUT"], "a") as output:
            print("jobs=" + json.dumps(prototypes), file=output)
            print("core=" + json.dumps(core), file=output)
            print("desktop=" + json.dumps(desktop), file=output)
            print("launcher=" + json.dumps(launcher), file=output)
    elif sys.argv[1] == "verify":
        verify(prototypes, os.environ["RESULT"], json.loads(os.environ["OUTPUTS"]))
        verify(core, os.environ["CORE_RESULT"], json.loads(os.environ["CORE_OUTPUTS"]))
        verify(desktop, os.environ["DESKTOP_RESULT"], json.loads(os.environ["DESKTOP_OUTPUTS"]))
        verify(launcher, os.environ["LAUNCHER_RESULT"], json.loads(os.environ["LAUNCHER_OUTPUTS"]))
    else:
        raise SystemExit("Expected plan or verify")
