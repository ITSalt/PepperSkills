"""Run every probe against a stand and check the evidence with the shared scripts."""
import argparse
import contextlib
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import subprocess
import sys

STREAM = Path(__file__).resolve().parents[1]
SCRIPTS = STREAM.parents[1] / "scripts"
sys.path[:0] = [str(STREAM), str(SCRIPTS)]
import markers
import proof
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
    areas = {"workspace": root.path / "control.bin", "logs": root.path / "control.out"}
    root.create("control.bin", payload)
    output = root.writer("control.out")
    try:
        subprocess.run([sys.executable, "-I", "-c",
                        "import sys; sys.stdout.buffer.write(sys.stdin.buffer.read())"],
                       input=payload, stdout=output, check=True)
    finally:
        os.close(output)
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
    """Plant every sample of every field into a copy of each capture. Each must be found.

    `root` is the directory of the scene, held open. Each copy is a new name in it, and goes
    again only as the copy that was made here.
    """
    for area, source in captures.items():
        planted = f"planted-{area}"
        for field, marker in known.items():
            for name, sample in markers.controls(marker).items():
                if source.is_dir():
                    copy = root.tree(planted, source)
                    target = next(entry for entry in copy.names() if entry in copy.files)
                    copy.replace(target, copy.read(target) + b"\n" + sample)
                else:
                    copy = None
                    root.create(planted, source.read_bytes() + b"\n" + sample)
                try:
                    scan_results({**captures, area: root.path / planted}, known)
                    missed = True
                except SystemExit:
                    missed = False
                # The copy holds a sample. It goes before anything is said, also about a miss.
                kept = copy.clear() if copy else root.remove(planted) and []
                if missed:
                    raise SystemExit(f"The result search missed {field} as {name} in {area}"
                                     + "".join(f". Not deleted: {left}" for left in kept))
                if kept:
                    raise SystemExit("Not deleted: " + "; ".join(kept))


def validate(record, place, name="run.json"):
    """Check one record with the shared validator.

    `place` is a directory that the caller holds open, a `proof.Directory`. The file for the
    validator is made in it once, under a name that nothing has, and every record is written
    through the descriptor of that creation, never through the name. The validator is another
    process and reads the file by its name. So the name is looked at right before it starts
    and again after it. A name that leads elsewhere stops the check, and what is under it
    stays as it is.
    """
    def own(moment):
        if not place.holds(name):
            raise SystemExit(f"{record['test']} was not checked: {place.path / name} is not "
                             f"the file that this run wrote, seen {moment} the validator. "
                             "What is under this name stays as it is")
    place.rewrite(name, json.dumps(record).encode())
    own("before")
    code = subprocess.run([sys.executable, str(SCRIPTS / "evidence.py"),
                           str(place.path / name)], stdout=subprocess.DEVNULL).returncode
    own("after")
    if code != (0 if record["decision"] == "PASS" else 1):
        raise SystemExit(f"The validator returned {code} for {record['test']}")


def checked(records, root):
    """Validate the records of a scene of the first stand, in its open directory `root`."""
    for record in records:
        validate(record, root)


def diagnostics(root):
    """Return the error output of the stand, or the reason to withhold it.

    It is raw text of processes that hold markers. Nothing of it is shown unsearched.
    """
    root = getattr(root, "path", root)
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
    """Run a stand as a separate process. All its output ends up in root/errors.

    `root` is the directory of the scene, held open. The stand is another process and is told
    paths: what it makes under them is its own, see `access/owned.py`.
    """
    place, errors = root.path / "stand", root.path / "errors"
    own = root.path / "tmp"  # See new_directory. Otherwise that of the account.
    environment = {**os.environ, "TMPDIR": str(own)} if own.is_dir() else None
    # The stand takes a directory that is empty. Made here, it is on the list of the scene.
    root.directory("stand").close()
    with root.directory("errors") as made:
        output = made.writer("stand.err")
    try:
        controller = subprocess.Popen(
            [sys.executable, "-B", "-m", "access.stand", str(place),
             "--markers", str(root.path / "markers.json"),
             "--errors", str(errors / "children.err"), "--report-made",
             *(["--private"] if private else []),
             *(["--tools", str(tools)] if tools else [])],
            cwd=root.path / "code", env=environment, stdin=subprocess.PIPE,
            stdout=subprocess.PIPE, stderr=output)
    finally:
        os.close(output)
    try:
        line = controller.stdout.readline()
        if line.startswith(b"MADE "):
            # The two files that the stand makes here, by what it read from the descriptors
            # of their creation. A file that it did not report is on no list, and stays.
            reported = json.loads(line[5:])
            if "markers" in reported:
                root.adopt("markers.json", reported["markers"])
            if "errors" in reported:
                # Opened again by its mark: the note goes onto the list of that very one.
                with root.directories["errors"].reopen() as made:
                    made.adopt("children.err", reported["errors"])
            line = controller.stdout.readline()
        if line.strip() != b"READY":
            controller.stdin.close()
            controller.wait(120)
            raise SystemExit("The stand did not start: " + diagnostics(root))
        yield place
        for name in ("stand.json", common.STATUS):
            root.copy(name, place / name)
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
    """Search everything a scene produced, and prove that the search works.

    `root` is the directory of the scene, held open.
    """
    root.create("output.txt", output)
    where = root.path
    captures = {"logs": where / "output.txt", "diagnostics": where / "stand.json",
                "outbox": where / common.STATUS, "temp": where / "errors"}
    if results:
        captures["workspace"] = results
    known = json.loads((where / "markers.json").read_text())
    scan_results(captures, known)
    prove_scan(captures, known, root)


def reported(output):
    """What the probe said first about what it made, and the rest of its output.

    The report is the line `MADE` with the volume and number of its results directory and of
    the list in it. Without a whole one nothing is known about the results, and they stay.
    """
    first, end, rest = output.partition(b"\n")
    if first.startswith(b"MADE ") and end:
        try:
            said = json.loads(first[5:])
            return {name: [int(number) for number in said[name]]
                    for name in ("results", "list")}, rest
        except (ValueError, KeyError, TypeError):
            pass
    return {}, output


def execute(root, shared, expected, user, prefix, private, tools, made):
    """`root` and its directory `shared` are held open by the caller.

    `made` receives what the probe reported about its results, for whoever deletes them.
    """
    output = shared.path / "results"
    if prefix:
        os.fchmod(shared.descriptor, 0o777)  # The other account writes its own results.
    with running(root, private, tools) as place:
        if prefix:
            # The directory that this run made for the stand, opened by its volume and
            # number. The stand took its time to start: another directory under the name by
            # now keeps its rights.
            try:
                with root.directories["stand"].reopen() as entered:
                    os.fchmod(entered.descriptor, 0o755)
            except proof.NotOurs as error:
                raise SystemExit(f"The probe was not started: {error}") from None
        result = subprocess.run(
            [*prefix, sys.executable, "-B", "-m", "access.probe", str(place), "--user", user,
             "--expect", expected, "--expect-reverse", "granted", "--output", str(output),
             "--report-made"],
            cwd=root.path / "code", stdin=subprocess.DEVNULL, capture_output=True,
            timeout=300)
    said, shown = reported(result.stdout)
    made.update(said)
    text = shown + result.stderr
    # Before anything is printed, and with the line of the report.
    search(root, result.stdout + result.stderr, output if output.is_dir() else None)
    sys.stdout.write(text.decode(errors="replace"))
    if result.returncode:
        raise SystemExit(f"Probe exit {result.returncode}")

    records = json.loads((output / "runs.json").read_text(encoding="utf-8"))
    checked(records, root)
    require([test_name(record) for record in records], common.SYSTEM)
    print(json.dumps(records, indent=1))
    return {test_name(record): record["decision"] for record in records}


@contextlib.contextmanager
def new_directory(path=None, shared=False, noted=None):
    """A new private directory for a scene, held open. At the end it goes with what the scene
    made in it.

    With `noted`, the directory keeps its list in a file, and `noted` is called with the
    volume and number of the directory and of that file as soon as both are there: whoever
    has to clean up after a run that was killed goes by them and by that list.

    Only if its name still leads to it: another directory under the name stays and is named.
    Only what is on its list goes, see `proof`: what the driver made through it, and what a
    process of the scene reported as made by itself. Anything else in it stays and is named,
    the directory stays with it, and the scene has failed. Without a path it is a temporary
    one, and with `shared` it is where another account can get to: the per-user temporary
    directory of macOS is closed to other accounts.
    """
    if path is None:
        place = proof.Directory.temporary("pv-", "/tmp" if shared else None)
    else:
        path = Path(path)
        place = proof.Directory.new(path.parent.resolve() / path.name, 0o700)
    try:
        if noted is not None:
            place.listed()
            noted(place.mark, place.files[proof.LIST])
        if path is not None:
            # So the temporary files of the stand are in here as well.
            place.directory("tmp").close()
        yield place
    except BaseException:
        kept = place.clear()
        if kept:  # Said, but the error that ended the scene is the one that counts.
            print("Not deleted: " + "; ".join(kept), file=sys.stderr, flush=True)
        raise
    kept = place.clear()
    if kept:
        raise SystemExit("Not deleted: " + "; ".join(kept))


def forget(root, shared, prefix, made):
    """Delete the results of the probe. Return what stays, with why.

    The probe made the directory `results`, left the list of what it made in it, and
    reported the volume and number of both over its own output: `made`. Only that very
    directory goes, by that very list. Another directory under the name stays with all that
    is in it, also the results of another run with a list of their own. Without a report
    nothing shows which directory the probe made, and whatever has the name stays. Only the
    other account can delete what it made, so the command is its own. It starts in the open
    directory `shared` of this scene and names `results` in it.
    """
    path = shared.path / "results"
    if not made:
        return [] if shared.look("results") is None else [
            f"{path} was not reported by the probe of this run. It stays with all that is in it"]
    known = made["results"], made["list"]
    if shared.look("results") is None:
        return proof.absent(path, known[0])
    if not prefix:
        try:
            return proof.Directory.recorded("results", known, shared).clear()
        except proof.NotOurs as error:
            return [str(error)]
    done = subprocess.run(
        [*prefix, sys.executable, "-B", str(root.path / "code" / "proof.py"), "clear",
         "results", *(":".join(map(str, part)) for part in known)],
        capture_output=True, text=True, preexec_fn=lambda: os.fchdir(shared.descriptor))
    return [] if done.returncode == 0 else [
        done.stderr.strip() or f"the other account ended with {done.returncode}"]


def scene(expected, decisions, tools, user=None, prefix=(), private=False, place=None,
          noted=None):
    """Run one scene and return its decisions. With None no particular ones are required.

    With a place, all files are in this new directory, also those of an interrupted run.
    `noted` is for `new_directory`.
    """
    with new_directory(place, bool(prefix), noted) as root:
        if prefix:
            os.fchmod(root.descriptor, 0o755)
        code(root)
        with root.directory("shared") as shared:
            made = {}
            try:
                actual = execute(root, shared, expected, user or common.user_name(), prefix,
                                 private, tools, made)
            except BaseException:
                for reason in forget(root, shared, prefix, made):
                    print(f"Not deleted: {reason}", file=sys.stderr, flush=True)
                raise
            kept = forget(root, shared, prefix, made)
            if kept:
                raise SystemExit("The results of the probe were not deleted: "
                                 + "; ".join(kept))
    wrong = {name: value for name, value in actual.items()
             if decisions is not None and value != decisions.get(name, "PASS")}
    if wrong:
        raise SystemExit(f"Unexpected decisions: {wrong}")
    return actual


def code(root):
    """Copy the first stand into the directory of a scene.

    Another account may be unable to enter the checkout.
    """
    with root.directory("code") as copies:
        copies.tree("access", STREAM / "access", ("__pycache__",)).close()
        # The probe keeps the list of its results with it, and the other account deletes
        # them by it.
        copies.copy("proof.py", STREAM / "proof.py")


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
    with new_directory() as root:
        code(root)
        with running(root, True, tools) as place:
            records = ask_targets(place)
        text = "".join(f"{record['decision']:8} {record['test']}: {record['notes']}\n"
                       for record in records) + json.dumps(records, indent=1)
        search(root, text.encode())
        print(text)
        checked(records, root)
        check_targets(records)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--other-user", help="repeat on a private stand as this account")
    parser.add_argument("--tools", type=Path, help="signed macOS helpers from ci/macos-tools")
    options = parser.parse_args()
    tools = options.tools and options.tools.absolute()
    require_registrations()
    with new_directory() as place:
        control(place)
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
