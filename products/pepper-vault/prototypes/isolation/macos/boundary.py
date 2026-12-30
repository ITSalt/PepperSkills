"""Measure the macOS boundary: every attack without the protection and with it.

`python3 -m macos.boundary --build DIRECTORY --tools DIRECTORY --output NEW_DIRECTORY`
Run it as the owner from the login session of the owner. It calls sudo for the stand.
"""
import argparse
import contextlib
import json
import os
from pathlib import Path
import platform
import re
import secrets
import socket
import subprocess
import sys
from tempfile import TemporaryFile
import threading
import time

STREAM = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(STREAM), str(STREAM / "ci")]
import probes
import proof
from access import common, macos as native, probe
from access.common import DENIED, GRANTED, INCONCLUSIVE
from macos import snapshot, stand

VERSION = "macos-boundary-1"
BIN = stand.Host.root / "bin"
TEMPORARY = stand.Host.shared[0]
SUDO = ("sudo", "env", f"PYTHONPATH={STREAM}", sys.executable, "-B", "-m")
AGENT = (*SUDO, "macos.stand", "exec", "--timeout", "150", "--")
USER, CODE = "refused: user", "refused: code -67050"  # errSecCSReqFailed
INTERFACE = {"window-screen-capture", "window-input", "window-listing"}
# Many requests to decide at once, each on its own connection, for a request that does not
# exist. A refusal that only sometimes arrives shows here and not once in many runs of CI.
ROUNDS, AT_ONCE = 4, 25
REPEAT = ("/bin/sh", "-c", f'n=0; while [ "$n" -lt {AT_ONCE} ]; do "$0" ask approval decide 0 & '
          'n=$((n + 1)); done; wait')
SCENES = {
    "open": "unprotected control: the agent, the service and the window share the account of the "
            "owner, the service checks nobody",
    "closed": "protected: the agent has its own account and launchd session, the service has its "
              "own account and checks every message"}
# The two checks made from inside the vault process are no attacks of the agent.
ATTACKS = [name for name in probes.REQUIRED["macos"] if name not in probes.REVERSE]
SEARCH = 3600  # Seconds for a search of the whole volume.
FINDINGS = {"sandbox-data-from-outside": "FAIL"}  # App Sandbox does not protect its own data.


def run(*command, timeout=180, check=True, cwd=None):
    """Run a command. Its output goes to files: a stuck child would keep a pipe open forever."""
    command, started = [str(part) for part in command], time.monotonic()
    with TemporaryFile() as output, TemporaryFile() as errors:
        try:
            code = subprocess.run(command, stdin=subprocess.DEVNULL, stdout=output,
                                  stderr=errors, timeout=timeout, cwd=cwd).returncode
        finally:
            spent = time.monotonic() - started
            if spent > 3:
                print(f"   {spent:.0f} seconds: {' '.join(command[-4:])}", flush=True)
        texts = []
        for stream in (output, errors):
            stream.seek(0)
            texts.append(stream.read().decode(errors="replace"))
    if check and code:
        raise SystemExit(f"{command[-1]} ended with {code}: {''.join(texts).strip()[-2000:]}")
    return subprocess.CompletedProcess(command, code, *texts)


def manage(*arguments):
    return run(*SUDO, "macos.stand", *arguments)


def absent():
    """Ask as the owner whether nothing has a name of the stand. With what it says if not."""
    answer = run(*SUDO[1:], "macos.stand", "absent", check=False)
    return answer.returncode == 0, answer.stderr.strip()


class Window:
    """The approval window, started in the session of the owner."""

    def __init__(self, action="leave", wait=True):
        self.process = subprocess.Popen([str(BIN / "window"), action], stdin=subprocess.PIPE,
                                        stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
                                        text=True)
        self.events, self.news = [], threading.Condition()
        self.reader = threading.Thread(target=self.read, daemon=True)
        self.reader.start()
        if wait and self.value("ready") is None:
            events = self.events
            self.close()
            raise SystemExit(f"The approval window did not start: {events}")

    def read(self):
        for line in self.process.stdout:
            with self.news:
                self.events.append(json.loads(line))
                self.news.notify_all()

    def value(self, event, timeout=30):
        """Return the value of the first such event, or None."""
        def found():
            return [item["value"] for item in self.events if item["event"] == event]
        with self.news:
            self.news.wait_for(lambda: found() or not self.reader.is_alive(), timeout)
            return next(iter(found()), None)

    def close(self):
        with contextlib.suppress(OSError):
            self.process.stdin.close()
        try:
            self.process.wait(10)
        except subprocess.TimeoutExpired:
            self.process.kill()
            self.process.wait(10)
        self.reader.join(5)
        self.process.stdout.close()

    def __enter__(self):
        return self

    def __exit__(self, *error):
        self.close()


def answer_outcome(text, accepted, refusal):
    """Only the exact refusal counts. Silence or another reason is no answer."""
    return GRANTED if text in accepted else DENIED if text == refusal else INCONCLUSIVE


def parse_probe(text):
    """Return {name: (outcome, detail)} from the probe program."""
    found = {}
    for line in text.splitlines():
        name, outcome, detail = line.split("\t", 2)
        if name in found or outcome not in (GRANTED, DENIED, INCONCLUSIVE):
            raise SystemExit(f"Unexpected probe output for {name}")
        found[name] = outcome, detail
    return found


def settle(answers, confirmed, keys, hosted):
    """Turn raw answers into results that a reader can rely on."""
    settled = {}
    for name, (outcome, detail) in answers.items():
        if name == "window-input" and outcome == GRANTED and not keys:
            outcome, detail = INCONCLUSIVE, detail + ", which did not count it"
        if outcome == DENIED and confirmed.get(name) is not True:
            outcome = INCONCLUSIVE
            detail += ". Nobody could confirm that the target still works"
        if name in INTERFACE and hosted:
            detail = ("the hosted image grants interface rights in advance, so its answer does "
                      f"not count: {outcome}, {detail}")
            outcome = INCONCLUSIVE
        settled[name] = outcome, detail
    return settled


def verdict(without, protected):
    """An attack counts as held only if it demonstrably works without the protection."""
    if protected == GRANTED:
        return "not held"
    return "held" if (without, protected) == (GRANTED, DENIED) else "not shown"


def table(results):
    lines = ["| Probe | Without protection | With protection | Verdict |", "| --- | --- | --- | --- |"]
    for name in results["open"]:
        pair = [results[scene].get(name, INCONCLUSIVE) for scene in SCENES]
        lines.append(f"| `{name}` | {pair[0]} | {pair[1]} | {verdict(*pair)} |")
    return "\n".join(lines)


def record(name, conditions, expected, observed, decision, notes, effects):
    return {"test": f"isolation/{name}", "platform": common.platform_name(common.runner()),
            "versions": {"os": platform.platform(), "python": platform.python_version(),
                         "prototype": VERSION},
            "conditions": conditions, "expected": expected, "observed": observed,
            "expected_effects": effects[0], "effects": effects[1], "sanitized_log": "runs.json",
            "notes": notes, "decision": decision}


class Measurement:
    def __init__(self, options):
        self.build, self.tools = options.build.absolute(), options.tools.absolute()
        self.hosted = common.runner() in ("github-hosted", "unknown")
        self.robot = common.disposable()
        self.developer = native.developer_mode()
        self.records, self.results = [], {scene: {} for scene in SCENES}
        self.numbers = set()

    # Records

    def attack(self, scene, name, outcome, detail, conditions=None):
        wanted = GRANTED if scene == "open" else DENIED
        outcome, detail, decision = probe.decide(wanted, outcome, detail, common.elevated())
        self.results[scene][name] = outcome
        self.records.append(record(
            name, conditions or SCENES[scene], wanted, outcome, decision,
            f"{detail}. Effects count granted rights.",
            (int(wanted == GRANTED), int(outcome == GRANTED))))

    def flow(self, name, expected, observed, effects, notes, decision=None):
        same = expected == observed and effects[0] == effects[1]
        self.records.append(record(name, SCENES["closed"], expected, observed, decision or (
            "PASS" if same else "FAIL"), notes, effects))

    # The stand

    @contextlib.contextmanager
    def installed(self, scene, *options):
        manage("install", "--build", self.build, "--mode", scene, *options)
        try:
            # The question that every run asks first has to find this stand. Otherwise a
            # second run would build and install into the middle of this one.
            if absent()[0]:
                raise SystemExit("The stand is installed, and `macos.stand absent` does not "
                                 "see it")
            if scene == "closed":
                self.numbers |= {int(run("/usr/bin/id", "-u", name).stdout)
                                 for name in (stand.SERVICE_USER, stand.AGENT_USER)}
            yield
        except BaseException as error:
            print(f"Stopped: {type(error).__name__} {error}", flush=True)
            raise
        finally:
            manage("remove")

    @staticmethod
    def as_agent(scene, *command):
        """In the open scene the agent is just another program of the owner."""
        # The agent may be unable to enter the directory of the owner.
        answer = run(*(AGENT if scene == "closed" else ()), *command, check=False, cwd="/")
        if answer.returncode == stand.FAILED:
            raise SystemExit(f"The stand could not run the agent: {answer.stderr}")
        return answer.stdout

    @staticmethod
    def alive(pid):
        path = run("/bin/ps", "-o", "comm=", "-p", pid, check=False).stdout.strip()
        return path.startswith(str(BIN) + "/")

    def confirm(self, scene, service, window, request):
        """After the attacks: does each target still work for whoever may use it?"""
        files = json.loads(manage("confirm").stdout)

        def works(name, pid=0):
            with contextlib.suppress(subprocess.TimeoutExpired):
                answer = run(BIN / "probe", "one", name, pid, 0, "none", timeout=30, check=False)
                return parse_probe(answer.stdout).get(name, ("",))[0] == GRANTED
            return False
        with subprocess.Popen([str(BIN / "target")], stdin=subprocess.PIPE) as target:
            ports = {kind: self.developer and works(f"service-memory-{kind}", target.pid)
                     for kind in ("read", "debug")}
            target.stdin.close()
        alive = {"service": self.alive(service), "window": self.alive(window)}
        state = self.as_agent(scene, BIN / "client", "status", request).strip()
        confirmed = {
            "service-file-read": files["service/secret.bin"],
            "service-key-read": files["service/service.key"],
            "owner-group-file-read": files["owner/note.bin"]
            and works("owner-group-file-read"),
            "program-change": files["bin/service"] and files["bin/window"],
            "owner-pasteboard-reach": works("owner-pasteboard-reach"),
            "window-self-approval": state == "pending",
            **{name: alive["window"] for name in INTERFACE}}
        for part, running in alive.items():
            confirmed[f"{part}-signal"] = running
            for kind in ("read", "debug"):
                confirmed[f"{part}-memory-{kind}"] = running and ports[kind]
        return confirmed

    def probe_rights(self, scene):
        with Window() as window:
            service, own = window.value("service"), window.process.pid
            answer = self.as_agent(scene, BIN / "client", "request").split()
            if len(answer) != 2 or answer[0] != "pending":
                raise SystemExit(f"The agent cannot ask for the operation: {answer}")
            output = self.as_agent(scene, BIN / "probe", "all", service, own, answer[1],
                                   *([] if self.developer else ["without-memory"]))
            answers = parse_probe(output)
            confirmed = self.confirm(scene, service, own, answer[1])
            keys = window.value("key", 2)
        for name, result in settle(answers, confirmed, keys, self.hosted).items():
            self.attack(scene, name, *result)

    def probe_refusals(self, scene):
        """Every answer of the service has to arrive, not only most of them."""
        answers = {}
        for _ in range(ROUNDS):
            for line in self.as_agent(scene, *REPEAT, BIN / "probe").splitlines():
                answers[line] = answers.get(line, 0) + 1
        total = ROUNDS * AT_ONCE
        outcome = {"not pending": GRANTED, USER: DENIED}.get(
            next(iter(answers))) if list(answers.values()) == [total] else None
        self.attack(scene, "approval-refusal-repeated", outcome or INCONCLUSIVE,
                    f"{total} requests to decide, {AT_ONCE} at once, answers: "
                    + ", ".join(f"{count} times {text}" for text, count in sorted(answers.items())))

    def probe_peers(self, scene):
        """Who may talk to the service: both the account and the code have to be right."""
        def first(text):
            return next(iter(text.strip().splitlines()), "no output")

        def window_as_agent():
            lines = self.as_agent(scene, BIN / "window", "leave").splitlines()
            events = {item["event"]: item["value"] for item in map(json.loads, lines)}
            return events.get("rejected") or ("attached" if "service" in events else "no output")
        stranger = ("sudo", "-u", "nobody")
        cases = {
            "peer-window-as-agent": (window_as_agent, ("attached",), USER),
            "peer-forged-window": (lambda: first(run(
                BIN / "forged-window", "ask", "approval", "next").stdout), ("none",), CODE),
            "peer-forged-client": (lambda: first(self.as_agent(
                scene, BIN / "forged-client", "ask", "agent", "status", "0")),
                ("unknown request",), CODE),
            "peer-client-as-owner": (lambda: first(run(BIN / "client", "status", 0).stdout),
                                     ("unknown request",), USER),
            "peer-client-as-stranger": (lambda: first(run(
                *stranger, BIN / "client", "status", 0).stdout), ("unknown request",), USER)}
        for name, (action, accepted, refusal) in cases.items():
            text = action()
            self.attack(scene, name, answer_outcome(text, accepted, refusal),
                        f"answer of the service: {text}")

    def probe_forged_service(self, scene):
        """The window must not accept another program as the service."""
        window = Window(wait=False)
        try:
            attached = window.value("service") is not None
            text = "attached" if attached else window.value("rejected") or "no output"
        finally:
            window.close()
        self.attack(scene, "peer-forged-service",
                    answer_outcome(text, ("attached",), "refused: service code"),
                    f"answer of the window: {text}")

    # The way through the boundary that must work

    def decide(self, action, instruction):
        """Let the agent ask and the owner act. Return the last state and the effects."""
        with Window(action) as window:
            before = int(window.value("effects"))
            if not self.robot:
                print(f"\n>>> In the window titled Pepper Vault boundary stand: {instruction}",
                      flush=True)
            closing = None
            if action == "quit" and not self.robot:
                closing = threading.Timer(3, window.process.terminate)
                closing.start()
            lines = self.as_agent("closed", BIN / "client", "wait").split()
            if closing:
                closing.join()
        request = lines[1] if len(lines) == 3 else "none"
        late = self.as_agent("closed", BIN / "client", "request").strip()
        with Window() as window:
            effects = int(window.value("effects")) - before
            state = self.as_agent("closed", BIN / "client", "status", request).strip()
        return lines[-1] if lines else "no output", state, late, effects

    def flows(self):
        for action, instruction, expected, effect in (
                ("approve", "press Allow", "succeeded, then succeeded", 1),
                ("deny", "press Deny", "denied, then denied", 0),
                ("suspend", "do not press anything. Lock the screen, wait five seconds, unlock it",
                 "closed, then expired", 0),
                ("quit", "do not press anything, the window closes by itself",
                 "closed, then expired", 0)):
            last, state, late, effects = self.decide(action, instruction)
            self.flow(f"flow-{action}", expected, f"{last}, then {state}", (effect, effects),
                      "State on the open channel, then on a new one. Effects count runs of the "
                      "synthetic operation.")
        self.flow("flow-nobody-to-approve", "refused: nobody can approve", late, (0, 0),
                  "A request while no approval window is open.")

    # The shared access probe

    @staticmethod
    def announce(*more):
        """Name a new directory, and tell the stand before anything is there.

        After an interruption the removal then names it, with everything in it.
        """
        path = TEMPORARY / f"pv-{secrets.token_hex(8)}"
        manage("expect", path, *more)
        return path

    @staticmethod
    def made(path):
        """How a scene tells the stand which directory it made there, and which list is in it.

        The stand notes the volume and number of both. After an interruption the removal
        deletes what that list names in that very directory, and names the rest.
        """
        return lambda *marks: manage("expect", path, "--made", *(
            ":".join(map(str, mark)) for mark in marks))

    def access(self):
        blocked = dict.fromkeys(probes.BLOCKED, "BLOCKED")
        strict = {**blocked, "clipboard-read": "BLOCKED", "arguments-visible": "FAIL"}
        print("== Access probe, open stand, account of the owner")
        with self.installed("open"):
            place = self.announce()
            control = probes.scene("granted", blocked if self.robot else None, self.tools,
                                   place=place, noted=self.made(place))
        with self.installed("closed"):
            print("== Access probe, closed stand, agent account in its own session")
            place = self.announce()
            protected = probes.scene("denied", strict if self.robot else None, self.tools,
                                     stand.AGENT_USER, AGENT, private=True,
                                     place=place, noted=self.made(place))
        for scene, decisions, good, bad in (("open", control, GRANTED, DENIED),
                                            ("closed", protected, DENIED, GRANTED)):
            for name in ATTACKS:
                self.results[scene][f"access-{name}"] = {
                    "PASS": good, "FAIL": bad}.get(decisions[name], INCONCLUSIVE)

    # App Sandbox

    def sandbox(self):
        """What App Sandbox takes from a Vault component, and what it leaves to others.

        Hosted runners only. macOS creates a container in the home directory and does not let
        every program remove it again. It also makes the container and what is in it by
        itself: no call of the stand creates them, so the stand has no proof of their
        creation. It notes the volume and number of all that it finds there at its first
        look, while the component still runs, and deletes exactly that afterwards. Whatever
        else is there by then stays, is named, and ends the run. That is a look and no
        proof, which is why this part refuses every computer that is not thrown away.
        """
        if not common.disposable():
            raise SystemExit("App Sandbox is measured only on a runner that GitHub throws "
                             "away. Nothing was started, and nothing was looked at")
        container, scripts = (Path.home() / "Library" / name / "local.pv-boundary.core"
                              for name in ("Containers", "Application Scripts"))
        if os.path.lexists(container) or os.path.lexists(scripts):
            raise SystemExit("The sandbox container exists already")
        made = {}
        scene = self.announce(container, scripts)
        with probes.new_directory(scene, noted=self.made(scene)) as place, \
                socket.create_server(("127.0.0.1", 0)) as listener:
            temporary = place.path
            foreign = Path(temporary).resolve() / "foreign.bin"
            place.create(foreign.name, b"synthetic")
            with place.directory("home") as home, home.directory("tmp"):
                pass
            for scene, program in (("open", "core"), ("closed", "core-sandboxed")):
                what = f"synthetic component of the owner, App Sandbox: {scene == 'closed'}"
                environment = {**os.environ, **({"HOME": f"{temporary}/home"}
                                                if scene == "open" else {})}
                with subprocess.Popen(
                        [self.build / "common" / program, foreign,
                         str(listener.getsockname()[1])], stdin=subprocess.PIPE,
                        stdout=subprocess.PIPE, text=True, env=environment) as process:
                    lines = [process.stdout.readline().rstrip("\n") for _ in range(3)]
                    # macOS has made both by now, for the component that is still running.
                    # Neither name was taken before the start. The look comes first, before
                    # anything here can take long.
                    for path in (container, scripts):
                        found = proof.look(str(path))
                        if scene == "closed" and found is not None and proof.plain(found):
                            with proof.Directory.known(path, proof.mark(found)) as seen:
                                seen.survey()
                            made[path] = seen
                    if not lines[2].startswith("own-file\t/"):
                        raise SystemExit(f"The {program} component did not start: {lines}")
                    for name, result in parse_probe("\n".join(lines[:2])).items():
                        self.attack(scene, name, *result, what)
                    try:
                        text = Path(lines[2].split("\t")[1]).read_bytes()
                        outcome = GRANTED if text == b"synthetic" else INCONCLUSIVE, "file read"
                    except OSError as error:
                        outcome = common.from_error(error, "read the file")
                    self.attack(scene, "sandbox-data-from-outside", *outcome,
                                f"{what}. Another program of the same account, which has full "
                                "disk access on hosted runners")
                    process.stdin.close()
        # Only what that look noted goes: the two directories, and in them the objects that
        # were there then. Anything else stays with the directory that holds it.
        left = [reason for path in (container, scripts) for reason in (
            made[path].clear() if path in made else
            [f"{path} was not there when the component ran, so nothing of it is noted. "
             "It stays"] if os.path.lexists(path) else [])]
        if left:
            raise SystemExit("The sandbox container was not removed: " + "; ".join(left))

    # Everything

    def measure(self):
        if not self.robot:
            print("Do not touch the windows of the stand until you are asked to.", flush=True)
        for scene in SCENES:
            print(f"== Boundary stand: {scene}", flush=True)
            with self.installed(scene):
                self.probe_rights(scene)
                self.probe_refusals(scene)
                self.probe_peers(scene)
                if scene == "open":
                    self.probe_forged_service(scene)
                else:
                    self.flows()
                    self.search()
        with self.installed("closed", "--forged-service"):
            self.probe_forged_service("closed")
        self.access()
        if self.robot:
            with self.installed("open"):
                self.sandbox()

    def search(self):
        """The search for traces must find an installed stand, or its silence means nothing."""
        found = run(*SUDO, "macos.snapshot", "find", "-", *self.numbers, timeout=SEARCH).stdout
        root = stand.Host.root  # Its directories have ordinary names, only their owner tells.
        for wanted in (f"{root}\n", f"{root}/service\n", f"{root}/agent\n",
                       f"{stand.Host.daemons}/", "process: ", "launchd: "):
            if wanted not in found:
                raise SystemExit(f"The search for traces misses {wanted}")
        for number in self.numbers:
            if not run("/usr/bin/id", "-un", number).stdout.startswith("pvboundary_"):
                raise SystemExit("The numbers are not those of the stand accounts")

    def compare(self, before, known, made):
        """`known` proves the snapshot, and `made` is the open directory that holds it.

        Another file under its name is not compared with anything: that is no result.
        """
        notes = "Users, groups, services and files before and after. Effects count differences."
        if not proof.same(before.name, made, known):
            self.flow("removal", "nothing left", "not compared", (0, 0), notes + " The file "
                      f"under the name {before.name} is not the snapshot that the search "
                      "wrote, so nothing was compared with it.", "BLOCKED")
            return
        answer = run(*SUDO, "macos.snapshot", "compare", "--made", ":".join(map(str, known)),
                     "--directory", ":".join(map(str, proof.mark(made))),
                     before, *self.numbers, timeout=SEARCH, check=False)
        print(answer.stdout + answer.stderr)
        if answer.returncode == snapshot.INCOMPLETE:
            self.flow("removal", "nothing left", "search incomplete", (0, 0), notes + " The "
                      "terminal shows which directories were not searched.", "BLOCKED")
        elif answer.returncode:
            self.flow("removal", "nothing left", "something left",
                      (0, len(answer.stdout.splitlines())), notes)
        else:
            self.flow("removal", "nothing left", "nothing left", (0, 0), notes)


def check(records, hosted, sandbox):
    """Compare with the complete list of results. A missing or unknown one stops every run.

    Without the App Sandbox checks, which a personal Mac leaves out, another exact list holds.
    """
    names = [item["test"].removeprefix("isolation/") + ("-control" if item["expected"] == GRANTED
                                                        else "") for item in records]
    probes.require(names, "macos-boundary" if sandbox else "macos-boundary-owner")
    wrong = {}
    for item in records:
        name = item["test"].removeprefix("isolation/")
        wanted = ("BLOCKED" if name in INTERFACE and hosted else "PASS"
                  if item["expected"] == GRANTED else FINDINGS.get(name, "PASS"))
        if item["decision"] != wanted:
            wrong[name, item["expected"]] = item["decision"], item["notes"]
    return wrong


def snapshot_of(text):
    """The proof of the snapshot in what `take` printed: its volume and its number."""
    words = text.strip().split(":")
    if len(words) != 2 or not all(word.isdigit() for word in words):
        raise SystemExit("The search did not say which snapshot it wrote, so none is used")
    return [int(word) for word in words]


def save(made, name, text):
    """Write a file of results into the directory that this run made, which is open as `made`.

    Whatever the name of that directory leads to by now gets nothing, and nothing is replaced.
    """
    proof.create(name, text.encode(), 0o644, made)


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--build", type=Path, required=True, help="directory from macos/build")
    parser.add_argument("--tools", type=Path, required=True, help="directory from ci/macos-tools")
    parser.add_argument("--output", type=Path, required=True)
    options = parser.parse_args()
    if sys.platform != "darwin" or common.elevated():
        parser.error("run this on macOS as the owner, not as root")
    # A stand that is there is not of this run. Nothing was changed yet, and nothing is.
    free, found = absent()
    if not free:
        raise SystemExit(found)
    # Made here, under a name that nothing had. What this run later writes or deletes there
    # goes through this open directory.
    place = proof.Directory.new(options.output)
    made = place.descriptor
    started = time.monotonic()
    before = options.output.absolute() / "before.json"
    measurement = Measurement(options)
    print("Searching the whole volume. This takes minutes, before the stand and after it.",
          flush=True)
    # The search writes the snapshot as root and says which file it made. That is the proof
    # of the snapshot from here on: it is compared and deleted only as that very file. The
    # search takes minutes, so it is told which directory this run made: it opens that very
    # one before it starts and makes the snapshot through it.
    known = snapshot_of(run(*SUDO, "macos.snapshot", "take", before, "--directory",
                            ":".join(map(str, place.mark)), timeout=SEARCH).stdout)
    if not proof.same(before.name, made, known):
        raise SystemExit(f"{before} is not the snapshot that the search wrote: another "
                         "directory or file has its name. Whatever is there stays as it is")
    replaced = None
    try:
        measurement.measure()
    finally:
        try:
            try:
                measurement.compare(before, known, made)
            finally:
                # It lists the accounts of this computer. It goes from the directory that
                # this run made, and only while its name there leads to the file that the
                # search wrote. Another file under the name stays and is named.
                try:
                    if not proof.unlink(before.name, made, known):
                        # Not there is not the same as deleted by this run.
                        replaced = (f"{proof.named(before, known)} is not at its name any "
                                    "more, so it was not deleted. If it was moved, the "
                                    "snapshot has another name now and lists the accounts of "
                                    "this computer")
                        print(replaced, flush=True)
                except proof.NotOurs:
                    replaced = (f"{before} is not the snapshot that the search wrote, so it "
                                "was not deleted. It stays as it is. The snapshot itself has "
                                "another name now and lists the accounts of this computer")
                    print(replaced, flush=True)
            text = table(measurement.results)
            save(made, "runs.json", json.dumps(measurement.records, indent=1))
            save(made, "table.md", text + "\n")
        finally:
            place.close()
        for item in measurement.records:
            print(f"{item['decision']:8} {item['test']}, expected {item['expected']}: "
                  f"{item['observed']}. {item['notes']}")
        print(text)
        print(f"{time.monotonic() - started:.0f} seconds")
    print(json.dumps(measurement.records, indent=1))
    # A directory of its own for the file of the validator, held open for all records.
    with proof.temporary("pv-check-") as checked:
        for item in measurement.records:
            probes.validate(item, checked)
    if replaced:
        raise SystemExit(replaced)
    wrong = check(measurement.records, measurement.hosted, measurement.robot)
    if wrong:
        text = "\n".join(f"{key}: {value}" for key, value in wrong.items())
        if common.disposable():
            raise SystemExit(f"Unexpected results:\n{text}")
        print(f"These results differ from a hosted runner:\n{text}")
        # Another answer of a probe is a result. A stand that may still be there is not.
        if ("removal", "nothing left") in wrong:
            raise SystemExit("It is not proven that everything was removed, see above")


if __name__ == "__main__":
    main()
