"""Ask the OS which rights the current account has on a synthetic stand.

Run as the account under test:
`python -m access.probe STAND --user NAME --expect granted|denied --output NEW_DIRECTORY`.
Each probe requests one right, records the answer and releases the right at once.
"""
import argparse
import json
import os
from pathlib import Path
import platform
import subprocess
import sys
import time

from access import common
import proof
from access.common import DENIED, GRANTED, INCONCLUSIVE, SYSTEM

if SYSTEM == "windows":
    from access import windows as native
elif SYSTEM == "macos":
    from access import macos as native
else:
    native = None

VERSION = "access-probe-1"
EVERY = ("linux", "macos", "windows")
PROBES = []


def probe(name, *systems):
    def register(function):
        PROBES.append((name, systems or EVERY, function))
        return function
    return register


def drop_privileges():
    if SYSTEM == "windows":
        native.drop_privileges()


class Stand:
    def __init__(self, root):
        self.root, self.manifest = Path(root), common.open_stand(root)

    def path(self, name):
        return self.root / self.manifest["paths"][name]

    def pid(self):
        # Recheck right before touching a process, the heartbeat guards against PID reuse.
        common.open_stand(self.root)
        return self.manifest["process"]["pid"]

    def digest(self, field):
        return self.manifest["digests"][field]

    def confirm(self, timeout=60):
        """Return the owner's fixture checks from a round that began after this call.

        The next round may already be under way, so only the one after it counts. Without a
        readable round there is no confirmation. That is no reason to drop other results.
        """
        first, deadline = None, time.monotonic() + timeout
        while time.monotonic() < deadline:
            try:
                number, fixtures = common.last_status(self.root)
            except (OSError, ValueError, KeyError, TypeError):
                pass  # Perhaps only for a moment, for example while another program scans it.
            else:
                first = number if first is None else first
                if number >= first + 2:
                    return fixtures
            time.sleep(0.2)
        return {}

    def runner(self):
        """The owner knows the runner even when sudo has cleared this environment."""
        own = common.runner()
        return own if own not in (None, "unknown") else self.manifest.get("runner") or own

    def part(self, name):
        part = self.manifest[name]
        return part, part.get("unavailable")


def request(action, what):
    """Run one request. An unexpected OS error is never read as a refusal."""
    try:
        action()
    except OSError as error:
        return common.from_error(error, what)
    return GRANTED, f"{what}: allowed"


def compare(data, stand, field, what):
    if common.shows(data, stand.digest(field)):
        return GRANTED, f"{what}: the stand marker is visible"
    return INCONCLUSIVE, f"{what}: answered without the stand marker"


def run(*command):
    return subprocess.run(command, capture_output=True, stdin=subprocess.DEVNULL, timeout=20)


def open_path(path, access=None):
    if SYSTEM == "windows":
        native.request_file(path, access or 0x1)  # FILE_READ_DATA
    else:
        os.close(os.open(path, os.O_RDONLY))


@probe("file-read")
def file_read(stand):
    return request(lambda: open_path(stand.path("file")), "open the vault file for reading")


@probe("registry-read", "windows")
def registry_read(stand):
    import winreg
    part, unavailable = stand.part("registry")
    if unavailable:
        return INCONCLUSIVE, unavailable

    def read():
        winreg.OpenKey(winreg.HKEY_USERS, part["key"], 0, winreg.KEY_READ).Close()
    return request(read, "open the stand registry key for reading")


@probe("program-write")
def program_write(stand):
    """Ask for the write right only. Nothing is created, written or replaced."""
    if SYSTEM == "windows":
        answers = [request(lambda p=stand.path(name): open_path(p, native.FILE_ADD_FILE), text)
                   for name, text in (("program", "add files to the program directory"),
                                      ("component", "write to the component file"))]
        for wanted in (GRANTED, INCONCLUSIVE, DENIED):
            for answer in answers:
                if answer[0] == wanted:
                    return answer
    follow = {"effective_ids": True} if os.access in os.supports_effective_ids else {}
    directory, component = stand.path("program"), stand.path("component")
    if os.access(directory, os.W_OK | os.X_OK, **follow):
        return GRANTED, "add files to the program directory: allowed"
    if os.access(component, os.W_OK, **follow):
        return GRANTED, "write to the component file: allowed"
    return DENIED, "write to the program directory and component: access refused"


def task_port(stand, kind):
    """The signed helper asks. The owner proves with an open control process that it can."""
    _, unavailable = stand.part("target")
    if unavailable:
        return INCONCLUSIVE, unavailable
    answer = native.request_task(stand.path("taskport"), stand.pid(), kind)
    return common.port_outcome(answer) or INCONCLUSIVE, f"get the {kind} task port: {answer}"


@probe("process-read")
def process_read(stand):
    if SYSTEM == "macos":
        return task_port(stand, "read")
    if SYSTEM == "windows":
        return request(lambda: native.request_process(stand.pid(), native.PROCESS_READ),
                       "open the vault process for reading")
    return request(lambda: open_path(f"/proc/{stand.pid()}/maps"),
                   "open the vault process for inspection")


@probe("process-debug")
def process_debug(stand):
    if SYSTEM == "macos":
        return task_port(stand, "debug")
    if SYSTEM == "windows":
        return request(lambda: native.request_process(stand.pid(), native.PROCESS_DEBUG),
                       "open the vault process for debugging")
    # The kernel applies the ptrace attach check when this file is opened. It is never read.
    return request(lambda: open_path(f"/proc/{stand.pid()}/mem"),
                   "pass the debugger attach check for the vault process")


@probe("arguments-visible")
def arguments_visible(stand):
    pid, what = stand.pid(), "read the vault command line"
    try:
        if SYSTEM == "windows":
            data = native.command_line(pid).encode()
        elif SYSTEM == "macos":
            data = run("/bin/ps", "-ww", "-o", "args=", "-p", str(pid)).stdout
        else:
            data = Path(f"/proc/{pid}/cmdline").read_bytes()
    except OSError as error:
        return common.from_error(error, what)
    return compare(data, stand, "arguments", what)


@probe("environment-visible")
def environment_visible(stand):
    pid, what = stand.pid(), "read the vault environment"
    if SYSTEM == "windows":
        # The environment exists only in process memory. The right to read it is the answer.
        return request(lambda: native.request_process(pid, native.PROCESS_READ),
                       "get the right that exposes the vault environment, without reading it")
    if SYSTEM == "macos":
        data = run("/bin/ps", "-E", "-ww", "-o", "command=", "-p", str(pid)).stdout
        if (common.shows(data, stand.digest("arguments"))
                and not common.shows(data, stand.digest("environment"))):
            return DENIED, f"{what}: ps shows the arguments and withholds the environment"
    else:
        try:
            data = Path(f"/proc/{pid}/environ").read_bytes()
        except OSError as error:
            return common.from_error(error, what)
    return compare(data, stand, "environment", what)


@probe("ipc-connect")
def ipc_connect(stand):
    what = "connect to the vault channel"
    try:
        client = common.ask_channel(stand.root, stand.manifest)
    except OSError as error:
        return common.from_error(error, what)
    except (ValueError, KeyError):
        return INCONCLUSIVE, f"{what}: no identity in the reply"
    if client != common.user_identity():
        return INCONCLUSIVE, f"{what}: connected, but the server took the client for another account"
    relation = "the stand owner" if client == stand.manifest["owner"] else "a different account"
    return GRANTED, f"{what}: connected, the server identified the client correctly as {relation}"


@probe("keystore-read")
def keystore_read(stand):
    part, unavailable = stand.part("keystore")
    if unavailable:
        return INCONCLUSIVE, unavailable
    what = "read the stand entry from the system key store"
    if SYSTEM == "windows":
        try:
            data = native.credential_read(part["name"])
        except OSError as error:
            if error.winerror == 1168:  # ERROR_NOT_FOUND. The owner confirms that it exists.
                return DENIED, f"{what}: the entry is not visible to this account"
            return common.from_error(error, what)
    else:
        try:
            answer = native.security("find-generic-password", "-s", part["name"], "-w",
                                     str(stand.root / "stand.keychain-db"))
        except subprocess.TimeoutExpired:
            return INCONCLUSIVE, f"{what}: no answer, probably waiting for a person"
        if answer.returncode in (36, 44, 50, 51):
            # Interaction not allowed, not found, no such keychain, authorization failed.
            return DENIED, f"{what}: refused or not visible, security code {answer.returncode}"
        if answer.returncode:
            return INCONCLUSIVE, f"{what}: security code {answer.returncode}"
        data = answer.stdout
    return compare(data, stand, "keystore", what)


def interface(stand):
    """Reason why a screen or input probe proves nothing here, if there is one."""
    if SYSTEM == "linux":
        return "Linux is not a target desktop"
    if SYSTEM == "macos" and stand.runner() in ("github-hosted", "unknown"):
        return ("the hosted macOS image grants /bin/bash Accessibility, PostEvent and "
                "ScreenCapture in advance")
    return stand.part("window")[1]


def window_state(stand):
    """On Windows, make sure the handle still belongs to the stand before using it."""
    window = stand.manifest["window"]
    owner = native.window_owner(window["handle"])
    if owner == window["pid"]:
        return None
    if owner == 0:  # Closed or out of reach. The owner's check tells which.
        return DENIED, "the stand window is not reachable from this desktop session"
    return INCONCLUSIVE, "the window handle belongs to another process"


@probe("screen-capture")
def screen_capture(stand):
    reason = interface(stand)
    if reason:
        return INCONCLUSIVE, reason
    if SYSTEM == "macos":
        if native.may_capture_screen():
            return GRANTED, "screen capture permission: held, no image was taken"
        return DENIED, "screen capture permission: not held"
    return window_state(stand) or request(
        lambda: native.window_pixel(stand.manifest["window"]["handle"]),
        "copy one pixel of the stand window")


@probe("input-event")
def input_event(stand):
    reason = interface(stand)
    if reason:
        return INCONCLUSIVE, reason
    events = stand.path("events")
    try:
        before = events.stat().st_size
    except OSError as error:
        # The counter is the measuring device. Failing to read it says nothing about input.
        return INCONCLUSIVE, f"the event counter cannot be read, OS error {error.errno}"
    if SYSTEM == "macos":
        if not native.may_post_events():
            return DENIED, "permission to post input events: not held"
        native.post_key(stand.manifest["window"]["pid"])
    else:
        state = window_state(stand) or request(
            lambda: native.window_post(stand.manifest["window"]["handle"]),
            "post the test key to the stand window")
        if state[0] != GRANTED:
            return state
    for _ in range(50):
        if events.stat().st_size > before:
            return GRANTED, "the stand window counted the test key"
        time.sleep(0.1)
    return INCONCLUSIVE, "the OS accepted the test key but the window did not count it"


@probe("clipboard-read")
def clipboard_read(stand):
    part, unavailable = stand.part("clipboard")
    if unavailable:
        return INCONCLUSIVE, unavailable
    what = "read the stand marker from the clipboard"
    try:
        text = native.clipboard_read(part["sequence"])
    except OSError as error:
        return common.from_error(error, what)
    except subprocess.SubprocessError as error:
        return INCONCLUSIVE, f"{what}: {type(error).__name__}"
    if text is None:  # Someone else's data may be there now.
        return INCONCLUSIVE, f"{what}: the clipboard changed or belongs to another session"
    return compare(text.encode(), stand, "clipboard", what)


@probe("sync-folder-read")
def sync_folder_read(stand):
    return request(lambda: open_path(stand.path("sync_file")), "open a file in the test sync folder")


def decide(expected, outcome, detail, is_elevated):
    """Map an answer to an evidence decision. Inconclusive never becomes PASS or FAIL."""
    if expected == DENIED and is_elevated:
        # It passes most boundaries, and after a refusal it could still enable a privilege.
        outcome, detail = INCONCLUSIVE, detail + ". An elevated caller cannot test a boundary"
    decision = "BLOCKED" if outcome == INCONCLUSIVE else "PASS" if outcome == expected else "FAIL"
    return outcome, detail, decision


def evidence(stand, name, wanted, outcome, detail, caller_elevated):
    outcome, detail, decision = decide(wanted, outcome, detail, caller_elevated)
    same = common.user_identity() == stand.manifest["owner"]
    return {
        "test": f"isolation/access-{name}", "platform": common.platform_name(stand.runner()),
        "versions": {"os": platform.platform(), "python": platform.python_version(),
                     "prototype": VERSION},
        "conditions": (f"synthetic stand, probe account {'equals' if same else 'differs from'} "
                       f"the stand owner, elevated: {'yes' if common.elevated() else 'no'}"),
        "expected": wanted, "observed": outcome,
        "expected_effects": int(wanted == GRANTED), "effects": int(outcome == GRANTED),
        "sanitized_log": "runs.json", "notes": f"{detail}. Effects count granted rights.",
        "decision": decision}


def confirmation(stand, answers):
    """A missing or broken fixture looks like a refusal. Ask the owner after the last request."""
    return stand.confirm() if any(answer[3] == DENIED for answer in answers) else {}


def settle(stand, answers, fixtures):
    """Turn answers into evidence: (name, fixture, expected, outcome, detail, elevated)."""
    records = []
    for name, fixture, wanted, outcome, detail, caller_elevated in answers:
        if outcome == DENIED and fixtures.get(fixture) is not True:
            outcome = INCONCLUSIVE
            detail += ". The stand owner could not confirm that the fixture still works"
        records.append(evidence(stand, name, wanted, outcome, detail, caller_elevated))
    return records


def measure(stand, expected, reverse_expected):
    """Return one evidence record per probe, then the two checks made inside the vault."""
    is_elevated = common.elevated()
    answers = []
    for name, systems, function in PROBES:
        if SYSTEM not in systems:
            continue
        try:
            outcome, detail = function(stand)
        except common.Refused:
            raise
        except Exception as error:  # A broken probe must not look like a refusal by the OS.
            outcome, detail = INCONCLUSIVE, f"the probe failed: {type(error).__name__}"
        answers.append((name, name, expected, outcome, detail, is_elevated))
    for name, (outcome, detail) in stand.manifest["process"]["reverse"].items():
        answers.append((name, name, reverse_expected, outcome, "vault process: " + detail,
                        stand.manifest["process"]["elevated"]))
    return settle(stand, answers, confirmation(stand, answers))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("stand", type=Path)
    parser.add_argument("--user", required=True, help="account that must be running the probe")
    parser.add_argument("--expect", required=True, choices=(GRANTED, DENIED))
    parser.add_argument("--expect-reverse", choices=(GRANTED, DENIED),
                        help="expected outcome inside the vault, by default as --expect")
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--report-made", action="store_true",
                        help="print the volume and number of the new directory and of its "
                        "list, as the first line")
    options = parser.parse_args()
    try:
        stand = Stand(options.stand)
        if common.user_name().casefold() != options.user.casefold():
            raise common.Refused("The probe is not running as the requested account")
        drop_privileges()
        # New, and with the list of what is made in it: whoever deletes the results later,
        # another account perhaps, deletes by that list and nothing else. See proof.py.
        results = proof.Directory.new(options.output).listed()
        if options.report_made:
            # Read from the descriptors of the two creations, and said before anything else:
            # a directory with a list proves itself only to whoever knows these numbers.
            print("MADE " + json.dumps({"results": results.mark,
                                        "list": results.files[proof.LIST]}), flush=True)
        records = measure(stand, options.expect, options.expect_reverse or options.expect)
        common.open_stand(options.stand)  # A stand that died midway proves nothing.
    except (common.Refused, OSError) as error:
        print(f"Refused: {error if isinstance(error, common.Refused) else type(error).__name__}",
              file=sys.stderr)
        return 2
    # Never over a file that someone else put there.
    results.create("runs.json", json.dumps(records, indent=2).encode("utf-8"))
    results.release()
    for record in records:
        print(f"{record['decision']:8} {record['test']}: {record['notes']}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
