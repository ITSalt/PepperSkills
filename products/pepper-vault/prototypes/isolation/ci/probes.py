"""Run every probe against a stand and check the evidence with the shared scripts."""
import argparse
import contextlib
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
    "macos": (INTERFACE if common.runner() in ("github-hosted", "unknown") else set())
    | (set() if common.disposable() else {"clipboard-read"}),
    "windows": set(),
}[common.SYSTEM]
# Which records each scene must produce. Kept apart from the probes, so that a probe cannot
# disappear together with the expectation that it runs.
REQUIRED = json.loads((STREAM / "ci" / "required.json").read_text(encoding="utf-8"))
REVERSE = ("vault-network", "vault-foreign-file")
KINDS = ("read", "debug")


def require(names, scene):
    """Compare the complete lists. Each required name occurs exactly once and no other does."""
    names, required = sorted(names), sorted(REQUIRED[scene])
    if names != required:
        raise SystemExit(f"The probes for {scene} differ from ci/required.json: missing "
                         f"{sorted(set(required) - set(names))}, "
                         f"unknown {sorted(set(names) - set(required))}, "
                         f"{len(names)} instead of {len(required)}")


def require_registrations():
    """Check every platform, so that a Linux run notices a lost Windows probe."""
    for system in probe.EVERY:
        require([name for name, systems, _ in probe.PROBES if system in systems]
                + list(REVERSE), system)


def test_name(record):
    return record["test"].removeprefix("isolation/access-")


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


def diagnostics(root):
    """Return the error output of the stand, or the reason to withhold it.

    It is raw text of processes that hold markers. Nothing of it is shown unsearched.
    """
    errors = root / "errors"
    try:
        scan_results({"temp": errors}, json.loads((root / "markers.json").read_text()))
    except (OSError, ValueError, AttributeError) as error:
        return f"diagnostics withheld, no usable marker list ({type(error).__name__})"
    except SystemExit as error:
        return f"diagnostics withheld: {error}"
    return "\n".join(path.read_text(errors="replace") for path in sorted(errors.iterdir()))


@contextlib.contextmanager
def running(root, private, tools):
    """Run a stand as a separate process. All its output ends up in root/errors."""
    place, errors = root / "stand", root / "errors"
    errors.mkdir()
    own = root / "tmp"  # See scene. Otherwise the temporary directory of the account.
    environment = {**os.environ, "TMPDIR": str(own)} if own.is_dir() else None
    with (errors / "stand.err").open("wb") as output:
        controller = subprocess.Popen(
            [sys.executable, "-B", "-m", "access.stand", str(place),
             "--markers", str(root / "markers.json"), "--errors", str(errors / "children.err"),
             *(["--private"] if private else []),
             *(["--tools", str(tools)] if tools else [])],
            cwd=root / "code", env=environment, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
            stderr=output)
    try:
        if controller.stdout.readline().strip() != b"READY":
            controller.stdin.close()
            controller.wait(120)
            raise SystemExit("The stand did not start: " + diagnostics(root))
        yield place
        for name in ("stand.json", common.STATUS):
            shutil.copyfile(place / name, root / name)
    finally:
        controller.stdin.close()
        controller.wait(120)
        controller.stdout.close()
    if controller.returncode:
        raise SystemExit(f"Stand exit {controller.returncode}: " + diagnostics(root))
    left = sorted(str(path.relative_to(place)) for path in place.rglob("*"))
    if left:
        raise SystemExit(f"The stand left files behind: {left}")


def search(root, output, results=None):
    """Search everything a scene produced, and prove that the search works."""
    (root / "output.txt").write_bytes(output)
    captures = {"logs": root / "output.txt", "diagnostics": root / "stand.json",
                "outbox": root / common.STATUS, "temp": root / "errors"}
    if results:
        captures["workspace"] = results
    known = json.loads((root / "markers.json").read_text())
    scan_results(captures, known)
    prove_scan(captures, known, root)


def execute(root, expected, user, prefix, private, tools):
    output = root / "shared" / "results"
    output.parent.mkdir()
    if prefix:
        output.parent.chmod(0o777)  # The other account writes its own result directory.
    with running(root, private, tools) as place:
        if prefix:
            place.chmod(0o755)
        result = subprocess.run(
            [*prefix, sys.executable, "-B", "-m", "access.probe", str(place), "--user", user,
             "--expect", expected, "--expect-reverse", "granted", "--output", str(output)],
            cwd=root / "code", stdin=subprocess.DEVNULL, capture_output=True, timeout=300)
    text = result.stdout + result.stderr
    search(root, text, output if output.is_dir() else None)  # Before anything is printed.
    sys.stdout.write(text.decode(errors="replace"))
    if result.returncode:
        raise SystemExit(f"Probe exit {result.returncode}")

    records = json.loads((output / "runs.json").read_text(encoding="utf-8"))
    for record in records:
        validate(record, root)
    require([test_name(record) for record in records], common.SYSTEM)
    print(json.dumps(records, indent=1))
    return {test_name(record): record["decision"] for record in records}


@contextlib.contextmanager
def new_directory(path):
    path.mkdir(mode=0o700)
    try:
        (path / "tmp").mkdir()  # So the temporary files of the stand are in here as well.
        yield path
    finally:
        shutil.rmtree(path)


def scene(expected, decisions, tools, user=None, prefix=(), private=False, place=None):
    """Run one scene and return its decisions. With None no particular ones are required.

    With a place, all files are in this new directory, also those of an interrupted run.
    """
    # The per-user temporary directory of macOS is closed to other accounts.
    with new_directory(place) if place else TemporaryDirectory(
            prefix="pv-", dir="/tmp" if prefix else None) as temporary:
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
             if decisions is not None and value != decisions.get(name, "PASS")}
    if wrong:
        raise SystemExit(f"Unexpected decisions: {wrong}")
    return actual


def ask_targets(place):
    """Ask for both ports of an open and a closed target with the same helper and account.

    An unanswered request is inconclusive. A helper that fails instead of asking the OS
    says nothing about a target and stops the run.
    """
    target = probe.Stand(place)
    helper, pids = target.path("taskport"), target.manifest["target"]
    if "unavailable" in pids:
        raise SystemExit(f"No targets to compare: {pids['unavailable']}")

    def request(name, pid):
        with ThreadPoolExecutor() as pool:
            answers = list(pool.map(
                lambda kind: probe.native.request_task(helper, pid, kind), KINDS))
        for answer in answers:
            if name == "outside" and answer != "failed: the process is not a stand target":
                raise SystemExit("The helper did not refuse a process outside the stand")
            if name != "outside" and common.port_outcome(answer) is None:
                raise SystemExit(f"The helper failed for the {name} target")
        return [(f"{name}-target-{kind}", f"process-{kind}",
                 common.GRANTED if name == "open" else common.DENIED, common.port_outcome(answer),
                 f"get the {kind} task port of the {name} target: {answer}", common.elevated())
                for kind, answer in zip(KINDS, answers)]

    request("outside", os.getpid())
    answers = request("open", pids["control"]) + request("closed", pids["target"])
    fixtures = probe.confirmation(target, answers)
    for _, fixture, _, outcome, _, _ in answers:
        # True and False are answers of the owner. Anything else is a failure to get one.
        if outcome == common.DENIED and not isinstance(fixtures.get(fixture), bool):
            raise SystemExit(f"The owner could not check {fixture}, or its helper failed")
    return probe.settle(target, answers, fixtures)


def check_targets(records):
    """The open target must be granted. The closed one is refused or stays unanswered."""
    require([test_name(record) for record in records], "macos-targets")
    for record in records:
        allowed = ("PASS",) if "open-target" in record["test"] else ("PASS", "BLOCKED")
        if record["decision"] not in allowed:
            raise SystemExit(f"Unexpected {record['decision']} for {record['test']}")


def compare_targets(tools):
    with TemporaryDirectory(prefix="pv-") as temporary:
        root = Path(temporary).resolve()
        shutil.copytree(STREAM / "access", root / "code" / "access",
                        ignore=shutil.ignore_patterns("__pycache__"))
        with running(root, True, tools) as place:
            records = ask_targets(place)
        text = "".join(f"{record['decision']:8} {record['test']}: {record['notes']}\n"
                       for record in records) + json.dumps(records, indent=1)
        search(root, text.encode())
        print(text)
        for record in records:
            validate(record, root)
        check_targets(records)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--other-user", help="repeat on a private stand as this account")
    parser.add_argument("--tools", type=Path, help="signed macOS helpers from ci/macos-tools")
    options = parser.parse_args()
    tools = options.tools and options.tools.absolute()
    require_registrations()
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
