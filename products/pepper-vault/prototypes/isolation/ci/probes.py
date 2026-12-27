"""Run every probe against a stand and check the evidence with the shared scripts."""
import argparse
import json
from pathlib import Path
import shutil
import subprocess
import sys
from tempfile import TemporaryDirectory

STREAM = Path(__file__).resolve().parents[1]
SCRIPTS = STREAM.parents[1] / "scripts"
sys.path[:0] = [str(STREAM), str(SCRIPTS)]
import markers
from access import common, probe

INTERFACE = {"screen-capture", "input-event"}
# Every BLOCKED result must be listed here, so a probe cannot quietly stop working.
BLOCKED = {
    "linux": INTERFACE | {"clipboard-read", "keystore-read"},
    "macos": {"process-read", "process-debug"} | (INTERFACE if common.hosted() else set()),
    "windows": set(),
}[common.SYSTEM]
REVERSE = {"vault-network", "vault-foreign-file"}


def control(root):
    """AC-2: the shared finder must see every encoding in a file and in captured output."""
    marker = common.new_marker() + "-проверка"
    payload = b"\0".join(markers.controls(marker).values())
    areas = {"workspace": root / "control.bin", "logs": root / "control.out"}
    areas["workspace"].write_bytes(payload)
    with areas["logs"].open("wb") as output:
        subprocess.run([sys.executable, "-I", "-c",
                        "import sys; sys.stdout.buffer.write(sys.stdin.buffer.read())"],
                       input=payload, stdout=output, check=True)
    found = markers.scan(areas, marker, control=True)
    absent = markers.scan(areas, common.new_marker())
    for area in areas:
        if found[area] != {"checked": True, "hits": sorted(markers.controls(marker))}:
            raise SystemExit(f"The finder missed a control in {area}: {found[area]}")
        if absent[area] != {"checked": True, "hits": []}:
            raise SystemExit(f"The finder reported an absent marker in {area}")
    print("Marker control: every encoding found in a file and in captured output")


def stand_markers(root):
    """Collect the markers the stand wrote to files, to search for them elsewhere."""
    return [(root / name).read_text() for name in ("vault/secret.bin", "sync/note.bin")]


def validate(record, directory):
    path = directory / "run.json"
    path.write_text(json.dumps(record), encoding="utf-8")
    code = subprocess.run([sys.executable, str(SCRIPTS / "evidence.py"), str(path)],
                          stdout=subprocess.DEVNULL).returncode
    if code != (0 if record["decision"] == "PASS" else 1):
        raise SystemExit(f"The validator returned {code} for {record['test']}")


def execute(root, expected, user, prefix, private):
    stand, output = root / "stand", root / "shared" / "results"
    output.parent.mkdir()
    if prefix:
        output.parent.chmod(0o777)  # The other account writes its own result directory.
    with (root / "stand.err").open("wb") as errors:
        controller = subprocess.Popen(
            [sys.executable, "-B", "-m", "access.stand", str(stand),
             *(["--private"] if private else [])],
            cwd=root / "code", stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=errors)
        try:
            if controller.stdout.readline().strip() != b"READY":
                raise SystemExit("The stand did not start: "
                                 + (root / "stand.err").read_text(errors="replace"))
            if prefix:
                stand.chmod(0o755)
            result = subprocess.run(
                [*prefix, sys.executable, "-B", "-m", "access.probe", str(stand), "--user", user,
                 "--expect", expected, "--expect-reverse", "granted", "--output", str(output)],
                cwd=root / "code", stdin=subprocess.DEVNULL, capture_output=True, timeout=300)
            known = stand_markers(stand)
            manifest = (stand / "stand.json").read_bytes()
        finally:
            controller.stdin.close()
            controller.wait(60)
    (root / "probe.out").write_bytes(result.stdout + result.stderr)
    (root / "manifest.bin").write_bytes(manifest)
    sys.stdout.write((result.stdout + result.stderr).decode(errors="replace"))
    if result.returncode or controller.returncode:
        raise SystemExit(f"Probe exit {result.returncode}, stand exit {controller.returncode}")

    records = json.loads((output / "runs.json").read_text(encoding="utf-8"))
    captures = {"logs": root / "probe.out", "workspace": output, "diagnostics": root / "manifest.bin",
                "temp": root / "stand.err"}
    for marker in known:
        report = markers.scan(captures, marker)
        if any(report[area] != {"checked": True, "hits": []} for area in captures):
            raise SystemExit("A stand marker leaked into the results")
    # The markers of the other fields are known only by shape.
    if any(common.MARKER.search(path.read_bytes()) for path in
           (root / "probe.out", output / "runs.json", root / "manifest.bin", root / "stand.err")):
        raise SystemExit("A stand marker leaked into the results")
    for record in records:
        validate(record, root)
    names = {name for name, systems, _ in probe.PROBES if common.SYSTEM in systems} | REVERSE
    decisions = {record["test"].removeprefix("isolation/access-"): record["decision"]
                 for record in records}
    if decisions.keys() != names or len(records) != len(names):
        raise SystemExit("The run does not contain every probe exactly once")
    print(json.dumps(records, indent=1))
    return decisions


def scene(expected, decisions, user=None, prefix=(), private=False):
    # The per-user temporary directory of macOS is closed to other accounts.
    with TemporaryDirectory(prefix="pv-", dir="/tmp" if prefix else None) as temporary:
        root = Path(temporary).resolve()
        if prefix:
            root.chmod(0o755)
        # Another account may be unable to enter the checkout.
        shutil.copytree(STREAM / "access", root / "code" / "access",
                        ignore=shutil.ignore_patterns("__pycache__"))
        try:
            actual = execute(root, expected, user or common.user_name(), prefix, private)
        finally:
            if prefix:  # Only the other account can delete the directory it created.
                subprocess.run([*prefix, "rm", "-rf", str(root / "shared" / "results")],
                               cwd=root, check=True)
    wrong = {name: value for name, value in actual.items()
             if value != decisions.get(name, "PASS")}
    if wrong:
        raise SystemExit(f"Unexpected decisions: {wrong}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--other-user", help="repeat on a private stand as this account")
    options = parser.parse_args()
    with TemporaryDirectory(prefix="pv-") as temporary:
        control(Path(temporary))
    blocked = dict.fromkeys(BLOCKED, "BLOCKED")
    print("== Open stand, same account")
    scene("granted", blocked)
    if options.other_user:
        print("== Private stand, another account")
        # These FAIL results are findings. File modes do not hide a command line, and on macOS
        # an account inside the same login session shares the clipboard.
        findings = {"arguments-visible"} | (
            {"clipboard-read"} if common.SYSTEM == "macos" else set())
        scene("denied", {**blocked, **dict.fromkeys(findings, "FAIL")}, options.other_user,
              ("sudo", "-n", "-u", options.other_user), private=True)


if __name__ == "__main__":
    main()
