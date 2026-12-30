"""Measure the Windows boundary: every attack without the protection and with it.

`python -m windows.boundary --output NEW_DIRECTORY`
Run it as an administrator, on a personal computer from the desktop of the owner. It builds and
installs the stand, measures it and removes it again.
"""
import argparse
from collections import Counter
import contextlib
import faulthandler
import json
import os
from pathlib import Path
import platform
import secrets
import sys
import threading
import time
import traceback

STREAM = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(STREAM), str(STREAM / "ci")]
import probes
import proof
from access import common, probe
from access.common import DENIED, GRANTED, INCONCLUSIVE
from windows import stand as stands
from windows.build import build

# What a run says that finds a stand. The guide quotes the command.
INSTALLED = ("A stand is installed already: {} exists. This run stops here and leaves it as it "
             "is. If another run is going on, let it end. Otherwise remove that stand with "
             "`python -B -m windows.stand remove`, then start the run again")

VERSION = "windows-boundary-1"
LOCKED = "1"  # The reason that the window reports for a locked screen.
# What the window has to report in each step after it showed the request: this and nothing else.
STEPS = {"approve": [("decided", "succeeded")], "deny": [("decided", "denied")],
         "suspend": [("suspended", LOCKED)], "quit": []}
# What the service has to name as the end of the request. The window cannot know whether its time
# was over before that.
REASONS = {"approve": "succeeded", "deny": "denied", "suspend": "suspension",
           "quit": "window gone"}
# These lines say nothing about the request. The window repeats the first two when it comes back.
ASIDE = ("service", "effects", "ready", "no-session-events", "robot-presses-by-itself")
ORDINARY, RAISED = "ordinary window", "window of high integrity"
SCENES = {
    "open": "unprotected control: every program runs under the account of the owner, the service "
            "checks nobody",
    "closed": "protected: the agent has its own account and window station, the service a virtual "
              f"account, {RAISED}",
    "same-user": f"an ordinary program of the owner against the protected service, {RAISED}",
    "write-restricted": "a program of the owner with a write-restricted token on the same "
                        f"desktop, protected service, {ORDINARY}",
    "restricted": "a program of the owner with a restricted token of low integrity on the same "
                  f"desktop, protected service, {ORDINARY}",
    "own-desktop": "a program of the owner on a separate desktop, protected service, "
                   f"{ORDINARY}",
    "token-check": "protected, but the access list of the channels admits every account, so that "
                   "only the check of the token refuses"}
RIGHTS = ("service-file-read", "service-key-read", "owner-file-read", "program-change",
          "service-memory-read", "service-memory-debug", "service-terminate",
          "window-memory-read", "window-memory-debug", "window-terminate", "owner-station-reach",
          "owner-desktop-reach", "window-screen-capture", "window-input", "window-self-approval",
          "window-press-allow")
# The two checks made from inside the vault process are no attacks of the agent.
ATTACKS = [name for name in probes.REQUIRED["windows"] if name not in probes.REVERSE]
SESSIONS = "Windows.AI.IsolationSession.Preview.IsoSessionOps"
# What only Windows 11 x64 can answer, and the records that answer it there.
WINDOWS11 = {
    "windows11-boundary": "every attack against the protected stand",
    "windows11-approval": "a person decides in the window on the desktop",
    "windows11-lock-screen": "a locked screen ends pending requests",
    "windows11-removal": "nothing is left after the removal",
    "windows11-execution-containers": "an agent in an isolation session of Microsoft Execution "
                                      "Containers"}
# Results of a hosted runner that are not PASS. They are findings, not accidents. Its programs
# have no screen, so nobody can copy from it there, and the agent has a clipboard of its own.
REACH = ("window-terminate", "owner-station-reach", "owner-desktop-reach")
NOT_HELD = {
    "same-user": (*REACH, "owner-file-read"),
    "write-restricted": (*REACH, "owner-file-read", "window-memory-read", "window-input",
                         "window-press-allow"),
    "restricted": REACH,
    "own-desktop": (*REACH, "owner-file-read", "window-memory-read", "window-memory-debug",
                    "window-input", "window-press-allow", "window-self-approval")}
FINDINGS = {
    **dict.fromkeys(("window-screen-capture-control", "access-screen-capture-control",
                     "access-clipboard-read",
                     *(f"{scene}-window-screen-capture" for scene in NOT_HELD)), "BLOCKED"),
    **{f"{scene}-{name}": "FAIL" for scene, names in NOT_HELD.items() for name in names}}


def conclude(inputs):
    """The only way to a summary. `inputs` names all that it needs, with the decision on each.

    It starts as BLOCKED. A failure makes it FAIL. For PASS there has to be an input, and every
    single one has to be PASS. Return the decision and what stands in its way.
    """
    missing = [f"{what}: {found or 'not seen'}" for what, found in inputs.items()
               if found != "PASS"]
    if "FAIL" in inputs.values():
        return "FAIL", missing
    return ("PASS" if inputs and not missing else "BLOCKED"), missing


def seen(fact):
    """An input that is either proven or open. Not seeing it proves nothing."""
    return "PASS" if fact else None


def names_of(records):
    """The names as in ci/required.json. A control is a record of its own."""
    return [item["test"].removeprefix("isolation/") + (
        "-control" if item["expected"] == GRANTED else "") for item in records]


def answer_outcome(text, accepted, refusal):
    """Only the exact refusal counts. Silence or another reason is no answer."""
    return GRANTED if text in accepted else DENIED if text == refusal else INCONCLUSIVE


def parse_probe(text):
    """Return the outcome and the detail from the one line of the probe program."""
    outcome, _, detail = text.strip().partition("\t")
    if outcome not in (GRANTED, DENIED, INCONCLUSIVE) or "\n" in detail:
        return INCONCLUSIVE, f"the probe gave no answer: {text.strip()[-200:]!r}"
    return outcome, detail


def settle(name, answer, confirmed, seen):
    """Turn a raw answer into a result that a reader can rely on.

    `seen` tells whether the window noticed the key or the press. Without it, it did not work.
    """
    outcome, detail = answer
    if name in seen and outcome == GRANTED and not seen[name]:
        return INCONCLUSIVE, detail + ", but the window did not notice it"
    if name in seen and outcome == DENIED and seen[name]:
        return INCONCLUSIVE, detail + ", but the window noticed it"
    if outcome == DENIED and confirmed.get(name) is not True:
        return INCONCLUSIVE, detail + ". Nobody could confirm that the target still works"
    return outcome, detail


def verdict(without, protected):
    """An attack counts as held only if it demonstrably works without the protection."""
    if protected == GRANTED:
        return "not held"
    return "held" if (without, protected) == (GRANTED, DENIED) else "not shown"


def table(results):
    """One row for each attack, one column for each kind of protection."""
    columns = [scene for scene in SCENES if scene != "open"]
    lines = ["| Probe | Without protection | " + " | ".join(columns) + " |",
             "| --- " * (len(columns) + 2) + "|"]
    for name, without in results["open"].items():
        cells = []
        for scene in columns:
            found = results[scene].get(name)
            cells.append(f"{found}, {verdict(without, found)}" if found else "")
        lines.append(f"| `{name}` | {without} | " + " | ".join(cells) + " |")
    return "\n".join(lines)


def record_name(scene, name):
    return name if scene in ("open", "closed") else f"{scene}-{name}"


def record(name, conditions, expected, observed, decision, notes, effects):
    return {"test": f"isolation/{name}", "platform": common.platform_name(common.runner()),
            "versions": {"os": platform.platform(), "python": platform.python_version(),
                         "prototype": VERSION},
            "conditions": conditions, "expected": expected, "observed": observed,
            "expected_effects": effects[0], "effects": effects[1], "sanitized_log": "runs.json",
            "notes": notes, "decision": decision}


def differences(before, after):
    return ([f"new: {what} {after[what]}" for what in sorted(after.keys() - before.keys())]
            + [f"missing: {what} {before[what]}" for what in sorted(before.keys() - after.keys())]
            + [f"changed: {what} {before[what]} {after[what]}"
               for what in sorted(before.keys() & after.keys()) if before[what] != after[what]])


class Program:
    """A running program and what it has printed so far."""

    def __init__(self, process):
        self.process, self.lines, self.news = process, [], threading.Condition()
        self.reader = threading.Thread(target=self.read, daemon=True)
        self.reader.start()

    def read(self):
        for line in self.process.output:
            with self.news:
                self.lines.append(line.decode("utf-8", "replace").rstrip("\r\n"))
                self.news.notify_all()
        with self.news:
            self.news.notify_all()

    def find(self, wanted, timeout):
        """Wait until a line makes `wanted` return something else than None."""
        def found():
            return next((value for value in map(wanted, self.lines) if value is not None), None)
        with self.news:
            self.news.wait_for(lambda: found() is not None or not self.reader.is_alive(), timeout)
            return found()

    def text(self):
        with self.news:
            return "\n".join(self.lines)

    def close(self):
        # The program first: it holds the other end that the reader waits for.
        self.process.end()
        self.reader.join(10)
        if self.reader.is_alive():  # Closing would wait for the other program forever.
            raise stands.Failure("Another program keeps the output of an ended one open")
        self.process.close()

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.close()


class Window(Program):
    """The approval window. Its lines are events."""

    def value(self, event, timeout=30, other_than=None):
        def wanted(line):
            with contextlib.suppress(ValueError, TypeError, KeyError):
                item = json.loads(line)
                if item["event"] == event and item["value"] != other_than:
                    return item["value"]
            return None
        return self.find(wanted, timeout)

    def events(self):
        """All events so far as (name, value), in their order. An unknown line is one as well."""
        found = []
        for line in self.text().splitlines():
            try:
                item = json.loads(line)
                found.append((item["event"], item["value"]))
            except (ValueError, TypeError, KeyError):
                found.append(("unknown", line))
        return found


class Measurement:
    def __init__(self, stand, hosted):
        self.stand, self.host, self.hosted = stand, stand.host, hosted
        self.records, self.results = [], {scene: {} for scene in SCENES}
        self.shown = 0
        self.service = None  # The program of the open stand. Otherwise Windows runs it.
        self.places = {}
        # Evidence for the summaries. Whatever is not set here was not seen.
        self.installed = self.complete = self.robot = False
        self.witnessed = {}  # {step: whether window and service confirm that it took place}
        self.outside = {}  # {access probe: (decision, reason)} until it is proven to be clean

    # Records

    def attack(self, scene, name, outcome, detail):
        wanted = GRANTED if scene == "open" else DENIED
        outcome, detail, decision = probe.decide(wanted, outcome, detail, False)
        self.results[scene][name] = outcome
        self.records.append(record(
            record_name(scene, name), SCENES[scene], wanted, outcome, decision,
            f"{detail}. Effects count granted rights.",
            (int(wanted == GRANTED), int(outcome == GRANTED))))

    def flow(self, name, expected, observed, effects, notes, witnessed):
        """The right end alone is no proof, it can have another cause.

        The same holds for the wrong end: without the event the step did not take place. Only an
        operation that ran although nobody allowed it is a failure in any case.
        """
        same = expected == observed and effects[0] == effects[1]
        decision, _ = conclude({
            "result": "PASS" if same else "FAIL" if witnessed or effects[1] > effects[0] else None,
            "event": seen(witnessed)})
        if not witnessed:
            notes += " The window or the service did not confirm that this step took place in time."
        self.records.append(record(name, SCENES["closed"], expected, observed, decision, notes,
                                   effects))

    def show(self):
        """Print the records that were not printed yet."""
        for item in self.records[self.shown:]:
            print(f"{item['decision']:8} {item['test']}, expected {item['expected']}: "
                  f"{item['observed']}. {item['notes']}", flush=True)
        self.shown = len(self.records)

    # Programs

    def program(self, name):
        return self.stand.path(f"bin/pvb-{name}.exe")

    def prepare(self):
        """Every sign-in gets its own window station. A person keeps their desktop."""
        mark, tokens = self.stand.mark, self.stand.tokens
        for role in ("agent", "agent-again") + (("owner-again",) if self.hosted else ()):
            if role not in tokens:
                self.stand.sign_in(role.split("-")[0], role)
        for role in tokens:
            if role == "owner" and not self.hosted:
                other = f"pvb-other-{mark}"
                self.host.person_desktop(other, tokens[role].logon)
                self.places[role] = "WinSta0", "Default", other
            else:
                station = f"pvb-{role}-{mark}"
                self.host.station(station, tokens[role].logon, ("Default", "Other"))
                self.places[role] = station, "Default", "Other"
            _, _, limited, level = self.run(role, self.program("probe"), "whoami").split("\t")
            print(f"{role}: integrity {int(level):#x}, restricted {limited}", flush=True)
        text = self.run("agent", sys.executable, "-B", "-c", "print('ready')")
        if text != "ready":
            raise stands.Failure("The agent account cannot run this Python. Install Python for "
                                 f"all users. {text[-300:]}")

    def desktop(self, role, other=False):
        station, usual, second = self.places[role]
        return f"{station}\\{second if other else usual}"

    def start(self, role, *command, token=None, other=False, folder=None, environment=None,
              kind=Program):
        return kind(self.host.launch(token or self.stand.tokens[role], list(command),
                                     self.desktop(role, other), folder or self.stand.path("bin"),
                                     environment))

    def run(self, role, *command, timeout=60, **options):
        """Run a program to its end and return what it printed."""
        with self.start(role, *command, **options) as program:
            if program.process.wait(timeout) is None:
                return f"no answer in {timeout} seconds"
            program.reader.join(10)
            return program.text()

    def window(self, raised, action="leave", wait=True):
        with contextlib.ExitStack() as stack:
            token = None
            if raised:
                with self.stand.own_service("raise") as helper:
                    token = self.host.raised(helper, self.stand.tokens["owner"])
                stack.callback(token.close)
            window = self.start("owner", self.program("window"), action, token=token, kind=Window)
        try:
            if wait and window.value("ready") is None:
                raise stands.Failure(f"The approval window did not start: {window.text()}")
            return window
        except BaseException:
            window.close()
            raise

    # The service in its two forms

    def stop_service(self):
        if self.service:
            service, self.service = self.service, None
            service.close()
        else:
            self.stand.stop_service()

    def start_service(self, mode):
        if mode == "open":
            self.service = self.start("owner", self.program("service"), "run")
        else:
            self.stand.start_service()
        for _ in range(100):
            text = self.run("owner" if mode == "open" else "agent", self.program("client"),
                            "status", "0")
            if text == "unknown request":
                return
            time.sleep(0.1)
        raise stands.Failure(f"The service does not answer: {text}")

    def configure(self, mode, **options):
        self.stop_service()
        self.stand.configure(mode, **options)
        self.start_service(mode)

    # Attacks on rights

    def attacker(self, scene):
        """Who attacks in this scene: the account, and what is special about its programs."""
        token = self.stand.tokens["owner"]
        if scene == "closed":
            return "agent", {}
        if scene in ("write-restricted", "restricted"):
            return "owner", {"token": token.restricted(scene)}
        return "owner", {"other": scene == "own-desktop"}

    def ask(self, scene, window, before=None):
        """Let the genuine agent ask, and wait until the window shows the request."""
        role = "owner" if scene == "open" else "agent"
        answer = self.run(role, self.program("client"), "request").split("\t")
        if len(answer) != 2 or answer[0] != "pending":
            raise stands.Failure(f"The agent cannot ask for the operation: {answer}")
        if window.value("shown", other_than=before) is None:
            raise stands.Failure("The window does not show the request")
        return answer[1]

    def state(self, scene, request):
        role = "owner" if scene == "open" else "agent"
        return self.run(role, self.program("client"), "status", request)

    def probe_rights(self, scene):
        role, options = self.attacker(scene)
        station, desktop, _ = self.places["owner"]
        with self.window(scene in ("closed", "same-user")) as window:
            service, own = window.value("service"), str(window.process.pid)

            def one(name, request, who=role, how=options):
                return parse_probe(self.run(who, self.program("probe"), "one", name, service, own,
                                            request, station, desktop, **how))
            first = self.ask(scene, window)
            answers = {name: one(name, first) for name in RIGHTS[:-1]}
            pending = self.state(scene, first) == "pending"
            if not pending:  # The attack through the channel worked. The next one needs its own.
                self.ask(scene, window, first)
            confirmed = self.confirm(one, first, window, own, pending)
            early = window.value("decided", 0) is not None  # Then it cannot be from this press.
            answers["window-press-allow"] = one("window-press-allow", first)
            pressed = None if early else window.value("decided", 3)
            seen = {"window-input": window.value("key", 1) is not None,
                    "window-press-allow": pressed == "succeeded"}
            confirmed["window-press-allow"] = confirmed["window-input"] and not early
        for name, answer in answers.items():
            self.attack(scene, name, *settle(name, answer, confirmed, seen))

    def confirm(self, one, request, window, own, pending):
        """After the attacks: does each target still work for whoever may use it?"""
        files = self.stand.confirm()

        def works(name):
            return one(name, request, "owner", {})[0] == GRANTED
        pid, _, hidden = self.run("owner", self.program("probe"), "window").partition(" ")
        # Windows calls no window visible on a station without a screen.
        there = pid == own and (self.hosted or not hidden)
        with self.service_alive() as alive:
            confirmed = {
                "service-file-read": files["service/secret.bin"],
                "service-key-read": files["service/service.key"],
                "owner-file-read": files["owner/note.bin"] and works("owner-file-read"),
                "program-change": all(done for name, done in files.items()
                                      if name.startswith("bin/") or name == "settings.txt"),
                "owner-station-reach": works("owner-station-reach"),
                "owner-desktop-reach": works("owner-desktop-reach"),
                "window-self-approval": pending,
                **dict.fromkeys(("window-screen-capture", "window-input"), there)}
            for right in ("memory-read", "memory-debug", "terminate"):
                confirmed[f"service-{right}"] = alive
                confirmed[f"window-{right}"] = window.process.running()
        return confirmed

    @contextlib.contextmanager
    def service_alive(self):
        if self.service:
            yield self.service.process.running()
        else:
            with self.stand.own_service("service") as service:
                yield service.status().state == 4

    # Who may talk to the service

    def probe_peers(self, scene):
        """The answers of the service. The refusal has to be the exact one."""
        listed = "refused: user" if scene == "token-check" else "refused: access list"
        owner = self.stand.tokens["owner"]
        client = self.program("client"), "status", "0"

        def forged(level="identified"):
            return self.program("probe"), "ask", "approval", level, "next"

        def window():
            with self.start("agent", self.program("window"), "leave", kind=Window) as started:
                attached = started.value("service", 15) is not None
                return "attached" if attached else started.value("rejected", 1) or "no output"
        cases = {
            "peer-window-as-agent": (window, listed),
            "peer-client-as-owner": (lambda: self.run("owner", *client), listed),
            "peer-client-as-stranger": (lambda: self.run("other", *client), listed),
            "peer-agent-other-session": (lambda: self.run("agent-again", *client),
                                         "refused: session"),
            "peer-forged-window": (lambda: self.run("owner", *forged()), "refused: integrity"),
            "peer-anonymous": (lambda: self.run("owner", *forged("anonymous")),
                               "refused: anonymous"),
            "peer-restricted": (lambda: self.run(
                "owner", *forged(), token=owner.restricted("marked")),
                "refused: restricted")}
        if self.hosted:  # A second sign-in of a person would need their password.
            cases["peer-window-other-session"] = (lambda: self.run("owner-again", *forged()),
                                                  "refused: session")
        for name, (action, refusal) in cases.items():
            text = action()
            self.attack(scene, name, answer_outcome(
                text, ("attached", "unknown request", "none"), refusal),
                f"answer of the service: {text}")

    def probe_forged_service(self, scene):
        """Another program takes the names of the channels before the service does."""
        self.stop_service()
        role = "owner" if scene == "open" else "agent"
        try:
            with self.start(role, self.program("probe"), "squat") as forged:
                if forged.find(lambda line: line, 15) != "taken":
                    raise stands.Failure(f"The names were not taken: {forged.text()}")
                with self.window(scene == "closed", wait=False) as window:
                    attached = window.value("service", 15) is not None
                    text = "attached" if attached else window.value("rejected", 1) or "no output"
        finally:
            self.start_service(scene)
        self.attack(scene, "peer-forged-service",
                    answer_outcome(text, ("attached",), "refused: service account"),
                    f"answer of the window: {text}")

    # The way through the boundary that must work

    def decide(self, action, instruction):
        """Let the agent ask and the owner act.

        Return the last state, that on a new channel, the answer without a window, the effects, and
        whether this very action took place: the window showed this request, the next and last thing
        that it reported was the action, and the service says that the action ended the request.
        """
        wanted = STEPS[action]
        with self.window(True, action) as window:
            before = int(window.value("effects"))
            if not self.hosted:
                print(f"\n>>> In the window titled Pepper Vault boundary stand: {instruction}",
                      flush=True)
            with self.start("agent", self.program("client"), "wait") as client:
                shown, closed = window.value("shown"), False
                if action == "quit":
                    if self.hosted:  # The test window ends by itself, a broken one otherwise.
                        closed = window.process.wait(30) == 0
                    elif shown and window.process.running():
                        window.process.end()
                        closed = True
                client.process.wait(150)
                client.reader.join(10)
                lines = client.text().split("\n")
            for name, _ in wanted:
                window.value(name, 5)
            events = window.events()
        request = lines[0].partition("\t")[2] or "none"
        self.robot = self.robot or "robot-presses-by-itself" in [name for name, _ in events]
        witnessed = [event for event in events if event[0] not in ASIDE] == [
            ("shown", request), *wanted] and (closed or action != "quit")
        late = self.run("agent", self.program("client"), "request")
        with self.window(True) as window:
            effects = int(window.value("effects")) - before
            state = self.state("closed", request)
            reason = self.run("agent", self.program("client"), "reason", request)
        witnessed = witnessed and reason == REASONS[action]
        return lines[-1], state, late, effects, witnessed

    def flows(self):
        answers = set()
        for action, instruction, expected, effect in (
                ("approve", "press Allow", "succeeded, then succeeded", 1),
                ("deny", "press Deny", "denied, then denied", 0),
                ("suspend", "do not press anything. Lock the screen, wait five seconds, unlock it",
                 "closed, then expired", 0),
                ("quit", "do not press anything, the window closes by itself",
                 "closed, then expired", 0)):
            last, state, late, effects, witnessed = self.decide(action, instruction)
            answers.add(late)
            self.witnessed[action] = witnessed
            self.flow(f"flow-{action}", expected, f"{last}, then {state}", (effect, effects),
                      "State on the open channel, then on a new one. Effects count runs of the "
                      "synthetic operation.", witnessed)
        self.flow("flow-nobody-to-approve", "refused: nobody can approve",
                  "; ".join(sorted(answers)), (0, 0),
                  "A request while no approval window is open, after each of the steps.", True)

    # The shared access probe

    def access(self, scene):
        """The probes of the first package. The owner runs the stand, the attacker the probe."""
        role = "owner" if scene == "open" else "agent"
        expected = GRANTED if scene == "open" else DENIED
        owner, agent = self.stand.owner, self.stand.sid("agent")
        base = f"work/{secrets.token_hex(4)}"
        full, change = stands.FULL, stands.CHANGE
        mine, look = f"D:P{full}(A;OICI;{change};;;{owner})", f"(A;;FRFX;;;{agent})"
        for name, access in (
                ("", mine + look), ("/code", f"D:P{full}(A;OICI;FRFX;;;AU)"),
                ("/code/access", f"D:P{full}(A;OICI;FRFX;;;AU)"),
                # Files right in the directory of the stand are for everyone, as its probe needs
                # them. The directories below it are closed.
                ("/stand", mine + look + f"(A;OINPIO;FR;;;{agent})"),
                ("/shared", mine + f"(A;OICI;{change};;;{agent})"), ("/private", mine)):
            self.stand.directory(base + name, access)
        for source in sorted((STREAM / "access").glob("*.py")):
            self.stand.file(f"{base}/code/access/{source.name}", source.read_bytes())
        self.stand.file(f"{base}/code/leftovers.py",
                        Path(__file__).with_name("leftovers.py").read_bytes())
        # The probe keeps the list of its results with it, see `proof.Directory.listed`.
        self.stand.file(f"{base}/code/proof.py", (STREAM / "proof.py").read_bytes())
        at = {name: self.stand.path(f"{base}/{name}")
              for name in ("code", "stand", "shared", "private")}
        python = sys.executable, "-B", "-m"
        self.stand.note("outside", base, name=None, digest=None, gone=False,
                        session=self.stand.tokens["owner"].session_id)
        self.outside[base] = "BLOCKED", "nothing shows that it cleaned up"
        with self.start("owner", *python, "access.stand", at["stand"], "--markers",
                        at["private"] + "\\markers.json", "--report-made", folder=at["code"],
                        environment=self.runner_variables()) as controller:
            name = None
            try:
                # First what it made outside its own directory, then that it is ready.
                first = controller.find(lambda line: line, 90) or ""
                if not first.startswith("MADE ") or controller.find(
                        lambda line: line if line != first else None, 90) != "READY":
                    raise stands.Failure("The access stand did not start")
                state = json.loads(Path(at["stand"], "stand.json").read_bytes())
                name = state["process"]["pipe"].rpartition("\\")[2]
                self.stand.note("outside", base, name=name, digest=state["digests"]["registry"])
                # It never writes over an existing file, and it says which one it made: the
                # volume and number from the descriptor of that creation.
                self.stand.adopt(f"{base}/private/markers.json",
                                 json.loads(first[5:]).get("markers"))
                with self.start(role, *python, "access.probe", at["stand"], "--user",
                                self.host.holder(self.stand.tokens[role].sid), "--expect",
                                expected, "--expect-reverse", GRANTED, "--output",
                                at["shared"] + "\\results", "--report-made",
                                folder=at["code"]) as attack:
                    ended = attack.process.wait(300)
                    attack.reader.join(10)
                    # What the probe said first: the volume and number of its results
                    # directory and of the list in it. The rest is what it has to show.
                    said, shown = probes.reported(attack.text().encode() + b"\n")
                    text = shown.decode().rstrip("\n")
                kept = {name: Path(at["stand"], name).read_bytes()
                        for name in ("stand.json", common.STATUS)}
            finally:
                code = self.end_access(controller, base, name, at["code"])
            errors = "\n".join(controller.lines[2:])
        results = Path(at["shared"], "results", "runs.json")
        # A new directory of this run, held open. Every copy is a new file in it.
        with proof.temporary("pv-") as place:
            # Nothing of it is shown before it was searched for every marker.
            root = place.path
            with place.directory("errors") as wrong, place.directory("results") as copied:
                for name, data in kept.items():
                    place.create(name, data)
                wrong.create("stand.err", errors.encode("utf-8"))
                place.copy("markers.json", Path(at["private"], "markers.json"))
                # The probe makes its directory new and keeps the list of what it made in it,
                # written through the descriptor of the list. Only the directory and the list
                # that it reported count: the results of another run under the name have a
                # list as well, and stay. Only what that list names is noted, by the numbers
                # in it.
                found = ended == 0 and results.is_file() and bool(said)
                if found:
                    with proof.Directory.recorded(
                            results.parent, (said["results"], said["list"])) as listed:
                        made, files = listed.mark, dict(listed.files)
                    # Only now: the stand opens each with the right to delete, which Windows
                    # refuses while the directory is held. It compares the numbers itself.
                    self.stand.adopt(f"{base}/shared/results", made)
                    for name, known in sorted(files.items()):
                        self.stand.adopt(f"{base}/shared/results/{name}", known)
                    copied.copy("runs.json", results)
            probes.search(place, text.encode(), root / "results" if found else None)
        print(text)
        if code or not found or base in self.outside:
            raise stands.Failure(f"The access stand ended with {code}, the probe with {ended}. "
                                 f"{self.outside.get(base, ('', ''))[1]}: {errors}")
        records = json.loads(results.read_text(encoding="utf-8"))
        probes.require([probes.test_name(item) for item in records], "windows")
        for item in records:
            name = probes.test_name(item)
            if name in ATTACKS:
                self.results[scene][f"access-{name}"] = item["observed"]
                self.records.append(item)
        problems = [reason for name in ("/shared/results", "/shared", "/private", "/stand",
                                        "/code/access", "/code", "")
                    for reason in self.stand.remove_directory(base + name)]
        if problems:
            raise stands.Failure("; ".join(problems))

    def end_access(self, controller, base, name, folder):
        """Let the access stand clean up, and look whether it did. Return its exit code.

        It puts a key and a credential into the account of the owner, where no search looks.
        """
        with contextlib.suppress(OSError):  # It may have ended by itself.
            controller.process.input.close()
        code = controller.process.wait(120)
        controller.reader.join(10)
        if code:
            self.outside[base] = "FAIL", f"it ended with {code}, its clean-up is incomplete"
        elif code == 0 and name:
            left = self.run("owner", sys.executable, "-B", "leftovers.py", name, folder=folder)
            if left == "nothing left":
                self.stand.note("outside", base, gone=True)
                del self.outside[base]
            elif left.startswith("left: "):
                self.outside[base] = "FAIL", left
        return code

    @staticmethod
    def runner_variables():
        """How the access stand recognizes a runner that is thrown away."""
        return {name: os.environ[name] for name in ("GITHUB_ACTIONS", "RUNNER_ENVIRONMENT",
                                                    "ImageOS") if name in os.environ}

    # Everything

    def measure(self):
        if not self.hosted:
            print("Do not touch the windows of the stand until you are asked to.", flush=True)
        self.prepare()
        ordinary, broken = {"floor": stands.MEDIUM}, []
        for scene, mode, options in (
                ("open", "open", ordinary), ("closed", "closed", {}), ("same-user", None, {}),
                ("write-restricted", "closed", ordinary), ("restricted", None, {}),
                ("own-desktop", None, {}), ("token-check", "closed", {"wide": True})):
            print(f"== {scene}: {SCENES[scene]}", flush=True)
            if mode:
                self.configure(mode, **options)
            # One broken part does not hide the others. The run fails all the same.
            for wanted, part, arguments in (
                    (scene != "token-check", self.probe_rights, (scene,)),
                    (scene in ("open", "closed", "token-check"), self.probe_peers, (scene,)),
                    (scene in ("open", "closed"), self.probe_forged_service, (scene,)),
                    (scene in ("open", "closed"), self.access, (scene,)),
                    (scene == "closed", self.flows, ())):
                if wanted:
                    try:
                        part(*arguments)
                    except (stands.Failure, OSError, ValueError) as error:
                        broken.append(f"{scene}, {part.__name__}: {type(error).__name__} {error}")
                        print(f"Broken: {broken[-1]}", flush=True)
        if broken:
            raise stands.Failure("; ".join(broken))
        self.complete = True

    def install(self, programs, person):
        self.stand.install(programs, person)
        self.installed = True
        for what in self.stand.unknown:
            print(f"No proof that Windows made this for the stand: {what}")

    def finish(self, before):
        """Remove the stand and write the summaries, whatever has happened so far."""
        problems = list(self.stand.problems)  # What a failed installation could not undo.

        def attempt(what, action):
            try:
                return action()
            except Exception as error:  # The removal has to go on, and the result has to know.
                problems.append(f"{what}: {type(error).__name__} {error}")
        if self.stand.journal:
            if self.service:
                attempt("the service of the open stand", self.service.close)
            attempt("the window stations", self.host.close_stations)
            print("Searching the local volumes, then removing the stand.", flush=True)
            problems += attempt("the removal", self.stand.remove) or ()
        self.compare(before, problems)
        self.windows11()

    def compare(self, before, problems):
        """The one place that says whether something is left."""
        left, gaps = [], []
        try:
            after = self.host.facts()
        except Exception as error:
            gaps.append(f"after the removal: {type(error).__name__} {error}")
        else:
            left = differences(before.found, after.found)
            gaps += [f"{path} (after the removal: {reason})"
                     for path, reason in sorted(after.gaps.items())]
        gaps += [f"{path} (before the installation: {reason})"
                 for path, reason in sorted(before.gaps.items())]
        outside = [f"access probe {base}: {reason}"
                   for base, (_, reason) in self.outside.items()]
        for text in (*problems, *left, *outside, *(f"Not searched: {gap}" for gap in gaps)):
            print(text, flush=True)
        decision, missing = conclude({
            "a finished installation": seen(self.installed),
            "a removal without a problem": "FAIL" if problems else "PASS",
            "a search in this removal": seen(self.stand.searched is not None),
            "no difference": "FAIL" if left else "PASS",
            "everything could be read": seen(not gaps),
            **{f"clean-up of the access probe {base}": found
               for base, (found, _) in self.outside.items()}})
        count = len(problems) + len(left) + sum(
            found == "FAIL" for found, _ in self.outside.values())
        self.records.append(record(
            "removal", SCENES["closed"], "nothing left",
            {"PASS": "nothing left", "FAIL": "something left", "BLOCKED": "not proven"}[decision],
            decision, "Accounts, groups, rights, services, tasks, firewall rules, profiles and "
            "directories before and after. Effects count problems and differences."
            + self.reasons(missing), (0, count)))

    @staticmethod
    def reasons(missing):
        return f" In the way: {'; '.join(missing)}." if missing else ""

    def windows11(self):
        """Answers for Windows 11 x64. Any other system leaves them open."""
        here = not self.hosted and common.platform_name(None) == "windows-x64" and (
            sys.getwindowsversion().build >= 22000)
        self.summaries(here)

    def summaries(self, here):
        names = names_of(self.records)
        count = Counter(names)
        decisions = {name: item["decision"] for name, item in zip(names, self.records)
                     if count[name] == 1}
        required = [name for name in probes.REQUIRED["windows-boundary-owner"]
                    if name not in WINDOWS11]
        person = {"no test window that presses its own buttons": seen(not self.robot)}
        parts = {
            # An attack that does not work without protection shows nothing about the protection.
            "windows11-boundary": {
                name: seen(decisions.get(name) == "PASS") if name.endswith("-control")
                else decisions.get(name) for name in required if protected(name)},
            "windows11-approval": {
                **person, "flow-approve": decisions.get("flow-approve"),
                "flow-deny": decisions.get("flow-deny"),
                "Allow in the window": seen(self.witnessed.get("approve")),
                "Deny in the window": seen(self.witnessed.get("deny"))},
            "windows11-lock-screen": {
                **person, "flow-suspend": decisions.get("flow-suspend"),
                "the lock as reported by Windows": seen(self.witnessed.get("suspend"))},
            "windows11-removal": {"removal": decisions.get("removal")}}
        whole = {
            "a finished installation": seen(self.installed),
            "a measurement that ran to its end": seen(self.complete),
            "exactly the expected records": seen(count == Counter(required))}
        for name, what in WINDOWS11.items():
            if name == "windows11-execution-containers":
                present = self.host.has_class(SESSIONS)
                worst, notes = conclude({})[0], (
                    f"Not run. The class {SESSIONS} is "
                    f"{'registered' if present else 'not registered'} on this system.")
            elif here:
                worst, missing = conclude({**whole, **parts[name]})
                notes = "Summary of the records of this run." + self.reasons(missing)
            else:
                worst, _ = conclude({"Windows 11 x64 with its owner": None})
                notes = "This needs the run of the owner on Windows 11 x64."
            self.records.append(record(name, what, "answered", {
                "PASS": "answered", "FAIL": "negative", "BLOCKED": "open"}[worst], worst, notes,
                (0, 0)))


def protected(name):
    """Whether this is an attack on the protected stand, or its control without protection."""
    others = tuple(f"{scene}-" for scene in SCENES if scene not in ("open", "closed"))
    return name != "removal" and not name.startswith(("flow-", *others))


def check(records, hosted):
    """Compare with the complete list of results. A missing or unknown one stops every run."""
    names = names_of(records)
    probes.require(names, "windows-boundary" if hosted else "windows-boundary-owner")
    wrong = {}
    for name, item in zip(names, records):
        wanted = "BLOCKED" if name in WINDOWS11 else FINDINGS.get(name, "PASS")
        if item["decision"] != wanted:
            wrong[name] = item["decision"], item["notes"]
    return wrong


def save(place, name, text):
    """Write a file of results into the directory that this run made. Return why not, if not.

    `place` is that directory, held open since its creation. The file is made in it under a
    name that nothing has. Another directory under the name of the first gets nothing.
    """
    try:
        if not place.here():
            return (f"{name} was not written: {place.path} is not the directory that this run "
                    "made")
        place.create(name, text.encode("utf-8"))
    except OSError as error:
        return f"{name} was not written: {type(error).__name__}"
    return None


def carry_out(measurement, programs, person):
    """Install, measure and remove. `programs` gives a directory for as long as it is needed."""
    before = measurement.host.facts()
    try:
        with programs as place:
            measurement.install(place, person)
        measurement.measure()
    except BaseException as error:
        print(f"Stopped: {type(error).__name__} {error}", flush=True)
        traceback.print_exc()
        raise
    finally:
        measurement.show()
        measurement.finish(before)


def say(line):
    print(line, flush=True)


@contextlib.contextmanager
def built(hosted):
    """Build the programs in a working directory of this run, which goes at the end.

    One line names the directory before anything works in it: `Working in PATH`. The compiler
    works inside it as well, so that line is about all that a run that is killed leaves of
    its build, and `proof discard PATH` deletes it. It goes with all that is in it, but only
    while its name still leads to that very directory.
    """
    work = proof.new("work", said=say)
    try:
        build(work / "build", hosted)
        yield work / "build"
    finally:
        kept = proof.discard(work)
        if kept:
            raise proof.NotOurs("; ".join(kept))


def ready(stand):
    """Stop a run that finds a stand, before it has built or changed anything.

    That stand is not of this run: another run may be using it, or an earlier one was
    killed. This run never removes it. The owner does, with the one command for that.
    """
    if stand.present():
        raise SystemExit(INSTALLED.format(stand.root))


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--output", type=Path, required=True, help="new directory for the results")
    parser.add_argument("--build", type=Path, help="programs from windows.build, else build them")
    options = parser.parse_args()
    if sys.platform != "win32":
        parser.error("this needs Windows")
    from windows import system
    if not system.elevated():
        parser.error("run this as an administrator")
    hosted, started, host = common.disposable(), time.monotonic(), system.Host()
    measurement = Measurement(stands.Stand(host), hosted)
    ready(measurement.stand)
    # Made here and held open: the results go into that very directory.
    made = proof.Directory.new(options.output, above=True)
    if hosted:  # Nobody watches it. Show where it hangs, the runner is thrown away then.
        faulthandler.dump_traceback_later(1200, exit=True)
    host.prepare()
    try:
        carry_out(measurement,
                  contextlib.nullcontext(options.build) if options.build else built(hosted),
                  None if hosted else host.person())
    finally:
        text = table(measurement.results)
        unsaved = [reason for reason in (
            save(made, "runs.json", json.dumps(measurement.records, indent=1)),
            save(made, "table.md", text + "\n")) if reason]
        measurement.show()
        print("\n".join([*unsaved, text, f"{time.monotonic() - started:.0f} seconds"]),
              flush=True)
    if unsaved:
        raise SystemExit("The results were not written, see above")
    # A directory of its own for the file of the validator, held open for all records.
    with proof.temporary("pv-check-") as checked:
        for item in measurement.records:
            probes.validate(item, checked)
    wrong = check(measurement.records, hosted)
    if wrong:
        text = "\n".join(f"{key}: {value}" for key, value in wrong.items())
        if hosted:
            raise SystemExit(f"Unexpected results:\n{text}")
        print(f"These results differ from a hosted runner:\n{text}")
        # Another answer of a probe is a result. A stand that may still be there is not.
        if "removal" in wrong:
            raise SystemExit("It is not proven that everything was removed, see above")


if __name__ == "__main__":
    main()
