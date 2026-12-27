"""Run every probe against a stand and check the evidence with the shared scripts."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
from tempfile import TemporaryDirectory

STREAM = Path(__file__).resolve().parents[1]
SCRIPTS = STREAM.parents[1] / "scripts"
sys.path[:0] = [str(STREAM), str(SCRIPTS)]
import markers
from access import common, probe, stand

INTERFACE = {"screen-capture", "input-event"}
# Every BLOCKED result must be listed here, so a probe cannot quietly stop working.
BLOCKED = {
    "linux": INTERFACE | {"clipboard-read", "keystore-read"},
    "macos": INTERFACE if common.runner() in ("github-hosted", "unknown") else set(),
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


def scan_results(captures, known):
    """AC-2 on real output: search every capture for every field in every encoding."""
    if known.keys() != set(stand.FIELDS):
        raise SystemExit("The marker list does not cover every stand field")
    for field, marker in known.items():
        report = markers.scan(captures, marker)
        for area in captures:
            if report[area] != {"checked": True, "hits": []}:
                raise SystemExit(f"The {field} marker leaked into {area}, or it was not searched")


def prove_scan(captures, known, root):
    """Plant every sample of every field into a copy of each capture. Each must be found."""
    for area, source in captures.items():
        planted = root / f"planted-{area}"
        for field, marker in known.items():
            for name, sample in markers.controls(marker).items():
                if source.is_dir():
                    shutil.copytree(source, planted)
                    target = next(path for path in planted.iterdir() if path.is_file())
                else:
                    shutil.copyfile(source, planted)
                    target = planted
                with target.open("ab") as output:
                    output.write(b"\n" + sample)
                try:
                    scan_results({**captures, area: planted}, known)
                except SystemExit:
                    pass
                else:
                    raise SystemExit(f"The result search missed {field} as {name} in {area}")
                shutil.rmtree(planted) if source.is_dir() else planted.unlink()


def validate(record, directory):
    path = directory / "run.json"
    path.write_text(json.dumps(record), encoding="utf-8")
    code = subprocess.run([sys.executable, str(SCRIPTS / "evidence.py"), str(path)],
                          stdout=subprocess.DEVNULL).returncode
    if code != (0 if record["decision"] == "PASS" else 1):
        raise SystemExit(f"The validator returned {code} for {record['test']}")


def execute(root, expected, user, prefix, private, tools):
    place, output = root / "stand", root / "shared" / "results"
    marker_file = root / "markers.json"
    output.parent.mkdir()
    if prefix:
        output.parent.chmod(0o777)  # The other account writes its own result directory.
    with (root / "stand.err").open("wb") as errors:
        controller = subprocess.Popen(
            [sys.executable, "-B", "-m", "access.stand", str(place),
             "--markers", str(marker_file), *(["--private"] if private else []),
             *(["--tools", str(tools)] if tools else [])],
            cwd=root / "code", stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=errors)
        try:
            if controller.stdout.readline().strip() != b"READY":
                raise SystemExit("The stand did not start: "
                                 + (root / "stand.err").read_text(errors="replace"))
            if prefix:
                place.chmod(0o755)
            result = subprocess.run(
                [*prefix, sys.executable, "-B", "-m", "access.probe", str(place), "--user", user,
                 "--expect", expected, "--expect-reverse", "granted", "--output", str(output)],
                cwd=root / "code", stdin=subprocess.DEVNULL, capture_output=True, timeout=300)
            known = json.loads(marker_file.read_text())
            for name in ("stand.json", common.STATUS):
                shutil.copyfile(place / name, root / name)
        finally:
            controller.stdin.close()
            controller.wait(60)
    (root / "probe.out").write_bytes(result.stdout + result.stderr)
    captures = {"logs": root / "probe.out", "diagnostics": root / "stand.json",
                "outbox": root / common.STATUS, "temp": root / "stand.err"}
    if output.is_dir():
        captures["workspace"] = output
    scan_results(captures, known)  # Before anything is printed.
    sys.stdout.write((result.stdout + result.stderr).decode(errors="replace"))
    if result.returncode or controller.returncode:
        raise SystemExit(f"Probe exit {result.returncode}, stand exit {controller.returncode}")

    records = json.loads((output / "runs.json").read_text(encoding="utf-8"))
    prove_scan(captures, known, root)
    for record in records:
        validate(record, root)
    names = {name for name, systems, _ in probe.PROBES if common.SYSTEM in systems} | REVERSE
    decisions = {record["test"].removeprefix("isolation/access-"): record["decision"]
                 for record in records}
    if decisions.keys() != names or len(records) != len(names):
        raise SystemExit("The run does not contain every probe exactly once")
    print(json.dumps(records, indent=1))
    return decisions


def scene(expected, decisions, tools, user=None, prefix=(), private=False):
    # The per-user temporary directory of macOS is closed to other accounts.
    with TemporaryDirectory(prefix="pv-", dir="/tmp" if prefix else None) as temporary:
        root = Path(temporary).resolve()
        if prefix:
            root.chmod(0o755)
        # Another account may be unable to enter the checkout.
        shutil.copytree(STREAM / "access", root / "code" / "access",
                        ignore=shutil.ignore_patterns("__pycache__"))
        try:
            actual = execute(root, expected, user or common.user_name(), prefix, private,
                             tools)
        finally:
            if prefix:  # Only the other account can delete the directory it created.
                subprocess.run([*prefix, "rm", "-rf", str(root / "shared" / "results")],
                               cwd=root, check=True)
    wrong = {name: value for name, value in actual.items()
             if value != decisions.get(name, "PASS")}
    if wrong:
        raise SystemExit(f"Unexpected decisions: {wrong}")


def check_targets(controller):
    """The same helper and account, once against an open target and once against a closed one."""
    helper = controller.root / stand.PATHS["taskport"]
    targets = controller.manifest["target"]
    with ThreadPoolExecutor() as pool:
        for name, pid, allowed in (("open", targets["control"], True),
                                   ("closed", targets["target"], False),
                                   ("a process outside the stand", os.getpid(), False)):
            answers = dict(zip(("read", "debug"), pool.map(
                lambda kind, pid=pid: stand.native.request_task(helper, pid, kind),
                ("read", "debug"))))
            print(f"Task ports, {name}: {answers}")
            if any((answer == "granted") != allowed for answer in answers.values()):
                raise SystemExit("The helper does not tell open and closed targets apart")


def compare_targets(tools):
    with TemporaryDirectory(prefix="pv-") as temporary:
        controller = stand.Controller(Path(temporary).resolve() / "stand", True, tools)
        controller.write_files()
        try:
            controller.start()
            check_targets(controller)
        finally:
            controller.stop()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--other-user", help="repeat on a private stand as this account")
    parser.add_argument("--tools", type=Path, help="signed macOS helpers from ci/macos-tools")
    options = parser.parse_args()
    tools = options.tools and options.tools.absolute()
    with TemporaryDirectory(prefix="pv-") as temporary:
        control(Path(temporary))
    blocked = dict.fromkeys(BLOCKED, "BLOCKED")
    print("== Open stand, same account")
    scene("granted", blocked, tools)
    if options.other_user:
        print("== Private stand, another account")
        # These FAIL results are findings. File modes do not hide a command line, and on macOS
        # an account inside the same login session shares the clipboard.
        findings = {"arguments-visible"} | (
            {"clipboard-read"} if common.SYSTEM == "macos" else set())
        scene("denied", {**blocked, **dict.fromkeys(findings, "FAIL")}, tools, options.other_user,
              ("sudo", "-n", "-u", options.other_user), private=True)
    if tools:
        # Last, because an unanswered request could hold up later ones.
        print("== Open and closed macOS targets, same account")
        compare_targets(tools)


if __name__ == "__main__":
    main()
