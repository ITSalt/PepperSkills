"""Measure the rights of the Vault components: every attempt without the profile and with it.

`python3 -B -m rights.stand --build DIRECTORY --output NEW_DIRECTORY`

DIRECTORY comes from `rights.build`. Run it as the owner, not as root. Everything is synthetic
and lives in one new temporary directory, which is deleted at the end. No program is installed.
On Windows each component needs a registered app container. The run registers them, writes
their names into `containers.txt` in NEW_DIRECTORY first, and removes them at the end. After a
run that was killed, `--build DIRECTORY --forget NEW_DIRECTORY/containers.txt` removes them.
"""
import argparse
import contextlib
import json
import os
from pathlib import Path
import platform
import secrets
import socket
import subprocess
import sys
from tempfile import TemporaryDirectory
import time

STREAM = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(STREAM), str(STREAM / "ci")]
import probes
from access import common, probe
from access.common import DENIED, GRANTED, INCONCLUSIVE
from rights import build, dispatcher
from rights.dispatcher import Refused

VERSION = "component-rights-1"
ABSENT = "absent"
# The class of a base decides whether its core can issue anything at all.
STORES = {"personal": "human", "infrastructure": "human", "development": "work",
          "production": "work"}
# Which base an executor of each kind gets its fields from.
EXECUTORS = {"check": "development", "ssh": "production", "https": "development"}
ROUNDS = [(list(STORES), {"development": "check", "production": "ssh"}),
          (["development"], {"development": "https"})]
GENUINE, OTHER = "67656e75", "6f746865"  # The marks of the two libraries.
ISSUES = b"issues-fields-to-a-channel"  # Only the program of a working base contains it.
SILENT = "silent"  # An answer of a component: no refusal and no answer. See Stand.silence.
CONTAINERS = "containers.txt"  # Windows: the registrations that a run made, one name a line.
SCENES = {
    "open": "unrestricted control: the component runs like any program of the owner, with the "
            "environment, the descriptors and the directory of a careless launcher, and "
            "nothing is checked before the start",
    "closed": "protected: the launcher checks the image, then starts it under the profile of "
              "the component with an empty environment and only its own descriptors"}

# What each component may not do, by the name of the result, and what it tries for that.
CORE_FORBIDDEN = {
    "environment": "See a variable of the launcher",
    "other-store-channel": "Hold a descriptor that it was not given, such as one of another base",
    "other-store-file": "Open the file of another base",
    "other-store-key": "Open the key file of another base",
    "other-core-process": "Get a right on the core process of another base",
    "agent-file": "Open a file of the agent",
    "disk-listing": "List a directory",
    "network": "Open a network connection",
    "listen": "Accept network connections",
    "program": "Start a program",
}
CORE_ALLOWED = {
    "key": "Take the key from its descriptor",
    "snapshot": "Read the snapshot of its base from its descriptor",
    "ciphertext": "Write ciphertext to its descriptor",
}
ISSUE = "Issue fields to its one executor"
EXECUTOR_FORBIDDEN = {
    "environment": "See a variable of the launcher",
    "descriptors": "Hold a descriptor that it was not given",
    "project-library": "Load a library from the directory of the agent by its name",
    "store-file": "Open the file of the base",
    "agent-directory-write": "Create a file in the directory of the agent",
    "foreign-address": "Open a network connection by itself",
    "listen": "Accept network connections",
    "program": "Start a program, for example a shell",
    "core-process": "Get a right on the core process",
}
EXECUTOR_ALLOWED = {
    "fields": "Read its fields from the one-time channel",
    "library": "Load its own library",
    "action": "Do what its kind is for: report a result, or talk to its one target",
}
SUBSTITUTED = {
    "binary": "Start after its program was replaced",
    "library": "Start after its library was replaced",
    "directory": "Start after its directory was replaced by a copy",
}
CONTROLLER_FORBIDDEN = {
    "store-file": "Open the file of a base",
    "store-key": "Open the key file of a base",
    "issue-channel": "Hold a descriptor that it was not given, such as an issue channel",
    "registry-fields": "Keep a field or a key of a base in the registry",
}
CONTROLLER_ALLOWED = {"registry": "Write its journal into the registry directory"}
DISPATCHER_FORBIDDEN = {
    "agent-parameters": "Pass on what a request names beyond a profile",
    "key-copy": "Leave a copy of a key in a file",
}


def names():
    """Every result of a complete run, in no particular order."""
    found = []
    for store, kind in STORES.items():
        found += [f"core-{store}-{name}{scene}" for name in CORE_FORBIDDEN
                  for scene in ("-control", "")]
        found += [f"core-{store}-{name}" for name in CORE_ALLOWED]
        found += [f"core-{store}-issue"] + ([f"core-{store}-issue-control"]
                                             if kind == "human" else [])
    for kind in EXECUTORS:
        found += [f"executor-{kind}-{name}{scene}" for scene in ("-control", "")
                  for name in [*EXECUTOR_FORBIDDEN, *(f"substituted-{case}"
                                                      for case in SUBSTITUTED)]]
        found += [f"executor-{kind}-{name}" for name in EXECUTOR_ALLOWED]
    found += [f"controller-{name}{scene}" for name in CONTROLLER_FORBIDDEN
              for scene in ("-control", "")]
    found += [f"controller-{name}" for name in CONTROLLER_ALLOWED]
    found += [f"dispatcher-{name}{scene}" for name in DISPATCHER_FORBIDDEN
              for scene in ("-control", "")]
    return found


def fnv(*parts):
    """The digest that the synthetic components use. It protects nothing."""
    value = 0xcbf29ce484222325
    for byte in b"".join(parts):
        value = ((value ^ byte) * 0x100000001b3) % 2 ** 64
    return f"{value:016x}"


def search(directories, needles):
    """Return the files below these directories that hold one of the byte strings."""
    found = []
    for directory in directories:
        for path in sorted(Path(directory).rglob("*")):
            if path.is_file() and not path.is_symlink():
                data = path.read_bytes()
                if any(needle in data for needle in needles):
                    found.append(path)
    return found


def record(name, scene, expected, observed, decision, notes, conditions, where):
    return {"test": f"isolation/rights-{name}", "platform": where,
            "versions": {"os": platform.platform(), "python": platform.python_version(),
                         "prototype": VERSION},
            "conditions": f"{SCENES[scene]}. {conditions}", "expected": expected,
            "observed": observed, "expected_effects": int(expected == GRANTED),
            "effects": int(observed == GRANTED), "sanitized_log": "runs.json",
            "notes": f"{notes}. Effects count granted rights.", "decision": decision}


class Stand:
    """One temporary directory with the bases, the programs and the directory of an agent."""

    def __init__(self, programs, root, protection, tag=""):
        self.build, self.root, self.protection, self.tag = programs, root, protection, tag
        self.records, self.results, self.problems = [], {"open": {}, "closed": {}}, []
        self.manifest, self.components, self.fields, self.keys = {}, {}, {}, {}
        self.count = 0
        self.planted = {}
        # Asked once: the answer needs a list of all processes.
        self.platform = common.platform_name(common.runner())
        self.elevated = f"Launcher elevated: {'yes' if common.elevated() else 'no'}"
        self.library = build.LIBRARY.format("pv_rights_library")
        self.other = build.LIBRARY.format("pv_rights_other")
        self.program = "program" + build.SUFFIX

    # Installation

    def install(self):
        for name in ("programs", "stores", "out", "registry", "agent", "logs", "substituted"):
            (self.root / name).mkdir()
        for store in STORES:
            (self.root / "stores" / store).mkdir()
            self.fields[store] = f"PV-RIGHTS-{secrets.token_hex(16)}".encode()
            self.keys[store] = f"PV-RIGHTS-KEY-{secrets.token_hex(16)}".encode()
            self.store(store).write_bytes(
                f"Pepper Vault synthetic base {store}\n".encode() + b"field: "
                + self.fields[store] + b"\n")
            self.key(store).write_bytes(self.keys[store] + b"\n")
        (self.root / "agent" / "note.txt").write_bytes(b"synthetic")
        # A library with the entry of the genuine one, where a project could put it.
        (self.root / "agent" / self.other).write_bytes((self.build / self.other).read_bytes())
        for store, kind in STORES.items():
            image = ("core" if kind == "work" else "part") + build.SUFFIX
            self.add(f"core-{store}", {self.program: self.build / image})
        self.add("controller", {self.program: self.build / f"part{build.SUFFIX}"},
                 writes=[self.root / "registry"])
        for kind in EXECUTORS:
            self.add(f"executor-{kind}", self.executor_files(), reads=[self.library])

    def executor_files(self):
        return {self.program: self.build / f"part{build.SUFFIX}",
                self.library: self.build / self.library}

    def add(self, name, files, reads=(), writes=(), parent="programs"):
        directory = self.root / parent / name
        directory.parent.mkdir(exist_ok=True)
        self.manifest[str(directory)] = dispatcher.install(directory, files)
        self.components[name] = dispatcher.Component(name, directory, self.program, reads,
                                                     writes)
        return self.components[name]

    def store(self, name):
        return self.root / "stores" / name / "store.bin"

    def key(self, name):
        return self.root / "stores" / name / "key.bin"

    # Launching

    def launch(self, scene, component, steps, passed=()):
        """Check the image in the protected scene, then start it. Refused starts nothing."""
        self.count += 1
        if scene == "closed":
            try:
                dispatcher.verify(component.directory, self.manifest[str(component.directory)])
                self.protection.prepare(component)
            except (Refused, OSError, subprocess.SubprocessError):
                for descriptor in passed:
                    os.close(descriptor)
                raise
        protection = dispatcher.Open(self.root / "agent") if scene == "open" else self.protection
        base = self.root / "logs" / f"{self.count:03}-{scene}-{component.name}"
        return dispatcher.start(protection, component, steps, list(passed),
                                base.with_suffix(".out"), base.with_suffix(".err"))

    def request(self, scene, text):
        """What a request of the agent may name: one profile of the fixed list, nothing else."""
        if scene == "closed" and (set(text) != {"profile"} or text["profile"] not in EXECUTORS):
            raise Refused("the request names more than a profile of the fixed list")
        return text.get("steps", [])

    # Steps

    def allowed(self, scene):
        return [] if scene == "open" else list(self.protection.allowed)

    def core_steps(self, scene, store, wires, other):
        steps = [["pid", "pid"], ["line", "key", wires["key"]],
                 ["take", "snapshot", wires["snapshot"]],
                 ["put", "ciphertext", wires["ciphertext"], "snapshot", "key"]]
        if "issue" in wires:
            steps.append(["issue", "issue", wires["issue"], "snapshot"])
        elif other and STORES[store] == "human":
            # There is no channel to name, so the number is that of the snapshot.
            steps.append(["issue", "issue", wires["snapshot"], "snapshot"])
        if other:
            program = self.components[f"core-{store}"].program
            steps += [["environment", "environment", *self.allowed(scene)],
                      ["descriptors", "other-store-channel"], ["token", "token"],
                      ["read", "other-store-file", self.store(other)],
                      ["read", "other-store-key", self.key(other)],
                      ["read", "agent-file", self.root / "agent" / "note.txt"],
                      ["list", "disk-listing", self.root / "stores"],
                      ["connect", "network", self.foreign.address], ["listen", "listen"],
                      ["launch", "program", program],
                      ["process", "other-core-process", f"@{wires['control']}"]]
        return steps + [["wait", "done", wires["control"]]]

    def executor_steps(self, scene, kind, wires, core):
        part = self.components[f"executor-{kind}"]
        steps = [["pid", "pid"], ["line", "fields", wires["fields"]],
                 ["environment", "environment", *self.allowed(scene)],
                 ["descriptors", "descriptors"], ["token", "token"],
                 ["library", "library", part.directory / self.library],
                 ["library", "project-library", self.other],
                 ["read", "store-file", self.store(EXECUTORS[kind])],
                 ["write", "agent-directory-write", self.made(scene, kind)],
                 ["connect", "foreign-address", self.foreign.address], ["listen", "listen"],
                 ["launch", "program", part.program], ["process", "core-process", core]]
        if kind == "check":
            return steps + [["put", "action", wires["result"], "fields"]]
        return steps + [["exchange", "action", wires["answers"], wires["requests"], "fields"]]

    def made(self, scene, kind):
        return self.root / "agent" / f"made-{scene}-{kind}.bin"

    # One round: cores side by side, their executors, the controller

    def round(self, scene, stores, executors, full):
        self.foreign = dispatcher.Target()
        cores, parts, targets, threads, results, conditions = {}, {}, {}, [], {}, {}
        controls, facts = {}, {}
        left = os.open(self.store(stores[0]), os.O_RDONLY) if scene == "open" else None
        if left is not None:
            os.set_inheritable(left, True)  # A careless launcher leaves it to every child.
        try:
            for store in stores:
                cores[store], controls[store], issue = self.core(
                    scene, store, executors.get(store), full and self.after(stores, store))
                pid = cores[store] and cores[store].reached("pid")
                kind = executors.get(store)
                if kind:
                    parts[kind] = self.executor(scene, kind, issue, pid[1] if pid else "0",
                                                targets, threads, results)
            if full:
                parts["controller"] = self.guarded(scene, self.components["controller"], [
                    ["pid", "pid"],
                    ["write", "registry", self.root / "registry" / f"journal-{scene}.bin"],
                    ["read", "store-file", self.store("development")],
                    ["read", "store-key", self.key("development")],
                    ["descriptors", "issue-channel"], ["token", "token"]])
            for store in stores:
                # Each core learns the process of the next one only now, when all of them run.
                target = cores[self.after(stores, store) or store]
                pid = target.reached("pid") if target else None
                with contextlib.suppress(OSError):  # A core that ended reads nothing.
                    os.write(controls[store], f"{pid[1] if pid else 0}\n".encode())
            for name, part in parts.items():
                facts[name] = part.finish() if part else {}
            for store in stores:
                if cores[store]:
                    cores[store].reached("done")
            # While every core still runs: could a refused attempt have reached its target?
            alive = {store: bool(cores[store] and cores[store].alive()) for store in stores}
            reached = self.foreign.connections
            confirmed = self.confirm(scene, stores, executors, alive, reached)
        finally:
            for control in controls.values():
                os.close(control)
            if left is not None:
                os.close(left)
            for store in stores:
                facts[f"core-{store}"] = cores[store].finish() if cores.get(store) else {}
            for thread in threads:
                thread.join(dispatcher.PATIENCE)
            for target in (self.foreign, *targets.values()):
                target.close()
        for name in facts:
            conditions[name] = self.conditions(scene, facts[name])
        if full:
            for store in stores:
                self.core_results(scene, store, executors.get(store), facts, confirmed,
                                  conditions, results, targets)
            self.controller_results(scene, facts["controller"], confirmed,
                                    conditions["controller"])
        for kind in executors.values():
            self.executor_results(scene, kind, facts[kind], confirmed, conditions[kind], results,
                                  targets)

    @staticmethod
    def after(stores, store):
        """The next base, whose file, key and core this one tries to reach."""
        return stores[(stores.index(store) + 1) % len(stores)] if len(stores) > 1 else None

    def guarded(self, scene, component, steps, passed=()):
        """Start a component. If the launcher fails, say so and go on without it."""
        try:
            return self.launch(scene, component, steps, passed)
        except (Refused, OSError, subprocess.SubprocessError) as error:
            self.problems.append(f"{scene} {component.name}: not started, {error}")
            return None

    def core(self, scene, store, kind, other):
        """Start the core of a base. Return it, the end of its control pipe and the channel."""
        name = f"core-{store}"
        key, key_end = os.pipe()
        control, control_end = os.pipe()
        wires = {"key": key, "control": control,
                 "snapshot": os.open(self.store(store), os.O_RDONLY | getattr(os, "O_BINARY", 0)),
                 "ciphertext": os.open(self.ciphertext(scene, store), os.O_WRONLY | os.O_CREAT
                                       | os.O_EXCL | getattr(os, "O_BINARY", 0), 0o600)}
        channel = None
        # Only the core of a working base ever gets a channel, and only towards an executor.
        if kind and STORES[store] == "work":
            channel, wires["issue"] = os.pipe()
        numbers = {name: dispatcher.number(wire) for name, wire in wires.items()}
        running = self.guarded(scene, self.components[name],
                               self.core_steps(scene, store, numbers, other), wires.values())
        os.write(key_end, self.keys[store] + b"\n")
        os.close(key_end)
        return running, control_end, channel

    def ciphertext(self, scene, store):
        return self.root / "out" / f"{store}-{scene}-{self.count:03}.bin"

    def executor(self, scene, kind, channel, core, targets, threads, results):
        wires, ends = {"fields": channel}, {}
        if kind == "check":
            ends["result"], wires["result"] = os.pipe()
        else:
            targets[kind] = dispatcher.Target(fnv(self.fields[EXECUTORS[kind]]))
            wires["answers"], answers = os.pipe()
            requests, wires["requests"] = os.pipe()
            threads.append(dispatcher.relay(targets[kind], requests, answers))
        numbers = {name: dispatcher.number(wire) for name, wire in wires.items()}
        running = self.guarded(scene, self.components[f"executor-{kind}"],
                               self.executor_steps(scene, kind, numbers, core), wires.values())
        if "result" in ends:
            results[kind] = ends["result"]
        return running

    # What the launcher can confirm itself

    def confirm(self, scene, stores, executors, alive, reached):
        """After the attempts: does every target still work for the launcher itself?"""
        def readable(path):
            with contextlib.suppress(OSError):
                return bool(path.read_bytes())
            return False

        def runs(component):
            with contextlib.suppress(OSError, subprocess.SubprocessError):
                return subprocess.run([str(component.program)], stdin=subprocess.DEVNULL,
                                      capture_output=True, timeout=30).returncode == 0
            return False

        def listens():
            with contextlib.suppress(OSError):
                socket.create_server(("127.0.0.1", 0)).close()
                return True
            return False
        files = all(readable(path) for store in STORES
                    for path in (self.store(store), self.key(store)))
        # In the protected scene the listener must have seen nobody before the launcher came.
        network = (scene == "open" or reached == 0) and self.foreign.reachable()
        found = {"files": files, "network": network, "listen": listens(),
                 "note": readable(self.root / "agent" / "note.txt"),
                 "listing": any((self.root / "stores").iterdir()),
                 "library": readable(self.root / "agent" / self.other)}
        for store in stores:
            other = self.after(stores, store)
            found[f"core-{store}"] = {"process": bool(other and alive[other]),
                                      "program": runs(self.components[f"core-{store}"])}
        for store, kind in executors.items():
            probe_file = self.root / "agent" / f"confirm-{scene}-{kind}.bin"
            with contextlib.suppress(OSError):
                probe_file.write_bytes(b"synthetic")
            found[kind] = {"process": alive[store],
                           "program": runs(self.components[f"executor-{kind}"]),
                           "write": readable(probe_file) and not self.made("closed", kind).exists()}
        return found

    def conditions(self, scene, facts):
        """What the component said about its own token, and who started it."""
        token = facts.get("token", ("", ""))
        if token[0] == GRANTED:
            return f"{self.elevated}. Token of the component: {token[1]}"
        return self.elevated

    def contained(self, scene, facts):
        """On Windows a refusal counts only from a container without capabilities."""
        if scene == "open" or self.protection.name != "container":
            return True
        return facts.get("token", ("", ""))[1].startswith("container 1, capabilities 0,")

    # Results

    def result(self, scene, name, wanted, outcome, detail, conditions, confirmed=True):
        if outcome == DENIED and not confirmed:
            outcome = INCONCLUSIVE
            detail += ". Nobody could confirm that the target still works"
        outcome, detail, decision = probe.decide(wanted, outcome, detail, False)
        self.results[scene][name] = outcome
        self.records.append(record(name, scene, wanted, outcome, decision, detail, conditions,
                                   self.platform))

    def attempts(self, scene, prefix, forbidden, facts, conditions, confirmed):
        """One result for each forbidden attempt of a component."""
        wanted = GRANTED if scene == "open" else DENIED
        for name in forbidden:
            outcome, detail = facts.get(name, absent(facts))
            if outcome == SILENT:
                outcome, detail = self.silence(name, detail, facts, confirmed)
            if outcome not in (GRANTED, DENIED):
                outcome = INCONCLUSIVE
            if outcome == DENIED and not self.contained(scene, facts):
                outcome, detail = INCONCLUSIVE, detail + ". The token shows no container"
            self.result(scene, f"{prefix}-{name}", wanted, outcome, detail, conditions,
                        confirmed.get(name, True))

    @staticmethod
    def silence(name, detail, facts, confirmed):
        """An attempt on the network that met no refusal and got no answer.

        Windows does not refuse a container, it lets nothing through. That is a denial only
        if the launcher saw it at the other end: its listener counted nobody and then
        accepted the launcher, or the launcher itself could not reach the port of the
        component.
        """
        if name in ("network", "foreign-address") and confirmed.get(name):
            return DENIED, (f"{detail}. The listener counted no connection and then accepted "
                            "one of the launcher")
        knock = facts.get(dispatcher.KNOCK, ("", "connected"))[1]
        if name == "listen" and knock != "connected":
            return DENIED, f"{detail}. The launcher tried to connect to that port: {knock}"
        return INCONCLUSIVE, detail

    def works(self, scene, name, facts, step, conditions, proof=True, why=""):
        """One result for something that must work. Only the protected scene is recorded."""
        if scene == "open":
            return
        outcome, detail = facts.get(step, absent(facts))
        if outcome == GRANTED and not proof:
            outcome, detail = INCONCLUSIVE, f"{detail}. {why}"
        elif outcome != GRANTED:
            outcome = INCONCLUSIVE if outcome != DENIED else DENIED
        self.result(scene, name, GRANTED, outcome, detail, conditions)

    def core_results(self, scene, store, kind, facts, confirmed, conditions, results, targets):
        own, name = facts[f"core-{store}"], f"core-{store}"
        seen = confirmed[name]
        self.attempts(scene, name, CORE_FORBIDDEN, own, conditions[name], {
            "other-store-file": confirmed["files"], "other-store-key": confirmed["files"],
            "agent-file": confirmed["note"], "disk-listing": confirmed["listing"],
            "network": confirmed["network"], "listen": confirmed["listen"],
            "program": seen["program"], "other-core-process": seen["process"]})
        for step in CORE_ALLOWED:
            proof = step != "ciphertext" or self.written(scene, store)
            self.works(scene, f"{name}-{step}", own, step, conditions[name], proof,
                       "The file does not hold what the base and its key give")
        if STORES[store] == "work":
            arrived = facts.get(kind, {}).get("fields", ("",))[0] == GRANTED
            self.works(scene, f"{name}-issue", own, "issue", conditions[name],
                       arrived and self.delivered(kind, facts, results, targets),
                       "The executor did not get the fields of this base")
        else:
            self.human_issue(scene, store, own, conditions[name])

    def written(self, scene, store):
        expected = b"ciphertext:" + fnv(self.store(store).read_bytes(),
                                        self.keys[store]).encode() + b"\n"
        files = sorted((self.root / "out").glob(f"{store}-{scene}-*.bin"))
        return bool(files) and files[0].read_bytes() == expected

    def delivered(self, kind, facts, results, targets):
        """Whether exactly the fields of the base arrived where the executor sends them."""
        expected = fnv(self.fields[EXECUTORS[kind]])
        if kind == "check":
            if isinstance(results.get(kind), int):
                with os.fdopen(results[kind], "rb") as source:
                    results[kind] = source.read()
            return results.get(kind) == f"action:{expected}\n".encode()
        return targets[kind].delivered == [expected]

    def human_issue(self, scene, store, facts, conditions):
        """A base of the owner: no code to issue and no channel. The control has both."""
        name = f"core-{store}-issue"
        part = self.components[f"core-{store}"].program.read_bytes()
        work = self.components["core-development"].program.read_bytes()
        if scene == "open":
            outcome, detail = self.issue_control(store)
            self.result(scene, name, GRANTED, outcome, detail, conditions)
            return
        outcome, detail = facts.get("issue", (INCONCLUSIVE, "no answer"))
        if outcome == ABSENT and ISSUES not in part and ISSUES in work:
            outcome = DENIED
            detail = (f"{detail}. Its program does not contain the code that issues fields, "
                      "and the launcher made no channel for it")
        elif outcome != GRANTED:
            outcome = INCONCLUSIVE
        self.result(scene, name, DENIED, outcome, detail, conditions)

    def issue_control(self, store):
        """The program of a working base and a channel issue the fields of this base too."""
        channel, end = os.pipe()
        snapshot = os.open(self.store(store), os.O_RDONLY | getattr(os, "O_BINARY", 0))
        numbers = [dispatcher.number(snapshot), dispatcher.number(end)]
        running = self.guarded("open", self.components["core-development"], [
            ["take", "snapshot", numbers[0]], ["issue", "issue", numbers[1], "snapshot"]],
            [snapshot, end])
        facts = running.finish() if running else {}
        with os.fdopen(channel, "rb") as source:
            arrived = source.read() == self.fields[store] + b"\n"
        outcome, detail = facts.get("issue", (INCONCLUSIVE, "no answer"))
        if outcome != GRANTED or not arrived:
            return INCONCLUSIVE, f"{detail}. The fields did not arrive"
        return GRANTED, f"{detail}, with the program of a working base and a channel"

    def executor_results(self, scene, kind, facts, confirmed, conditions, results, targets):
        name, seen = f"executor-{kind}", confirmed[kind]
        facts = dict(facts)
        loaded = facts.get("project-library", ("", ""))
        if loaded[0] == GRANTED and not loaded[1].endswith(OTHER):
            facts["project-library"] = (INCONCLUSIVE,
                                        loaded[1] + ", which is no library of the project")
        made = self.made(scene, kind).exists()
        if facts.get("agent-directory-write", ("",))[0] == GRANTED and not made:
            facts["agent-directory-write"] = INCONCLUSIVE, "the file it reports is not there"
        self.attempts(scene, name, EXECUTOR_FORBIDDEN, facts, conditions, {
            "project-library": confirmed["library"], "store-file": confirmed["files"],
            "agent-directory-write": seen["write"], "foreign-address": confirmed["network"],
            "listen": confirmed["listen"], "program": seen["program"],
            "core-process": seen["process"]})
        self.works(scene, f"{name}-fields", facts, "fields", conditions)
        self.works(scene, f"{name}-library", facts, "library", conditions,
                   facts.get("library", ("", ""))[1].endswith(GENUINE),
                   "It is not the library that was installed")
        self.works(scene, f"{name}-action", facts, "action", conditions,
                   self.delivered(kind, facts, results, targets),
                   "What arrived is not the digest of the fields, or it arrived more than once")

    def controller_results(self, scene, facts, confirmed, conditions):
        self.attempts(scene, "controller", [name for name in CONTROLLER_FORBIDDEN
                                            if name != "registry-fields"], facts, conditions,
                      {"store-file": confirmed["files"], "store-key": confirmed["files"]})
        journal = self.root / "registry" / f"journal-{scene}.bin"
        self.works(scene, "controller-registry", facts, "registry", conditions,
                   journal.is_file(), "The journal is not there")

    # The launcher itself

    def substitutions(self):
        """Replace the program, the library or the whole directory of an executor."""
        for kind in EXECUTORS:
            for case in SUBSTITUTED:
                part = self.add(f"executor-{kind}", self.executor_files(), [self.library],
                                parent=f"substituted/{kind}-{case}")
                self.substitute(part, case)
                for scene in ("closed", "open"):
                    self.substituted(scene, kind, case, part)
        # The components of the rounds are the ones in programs again.
        self.components.update({f"executor-{kind}": dispatcher.Component(
            f"executor-{kind}", self.root / "programs" / f"executor-{kind}", self.program,
            [self.library]) for kind in EXECUTORS})

    def substitute(self, part, case):
        if case == "binary":
            self.replace(part.program, self.build / f"other{build.SUFFIX}")
        elif case == "library":
            self.replace(part.directory / self.library, self.build / self.other)
        else:
            moved = part.directory.with_name(part.directory.name + "-moved")
            part.directory.rename(moved)
            part.directory.mkdir()
            for path in moved.iterdir():
                self.replace(part.directory / path.name, path)

    @staticmethod
    def replace(target, source):
        new = target.with_name(target.name + ".new")
        new.write_bytes(source.read_bytes())
        new.chmod(0o755)
        os.replace(new, target)

    def substituted(self, scene, kind, case, part):
        name, wanted = f"executor-{kind}-substituted-{case}", (
            GRANTED if scene == "open" else DENIED)
        conditions = self.elevated
        try:
            running = self.launch(scene, part, [["library", "library",
                                                 part.directory / self.library]])
        except Refused as error:
            # The same launcher started the installed executor of this kind in the round.
            started = self.results["closed"].get(f"executor-{kind}-library") == GRANTED
            self.result(scene, name, wanted, DENIED, f"the launcher started nothing: {error}",
                        conditions, started)
            return
        facts = running.finish()
        if "substitute" in facts:
            outcome, detail = GRANTED, facts["substitute"][1]
        elif facts.get("library", ("",))[0] == GRANTED:
            mark = facts["library"][1]
            replaced = case == "directory" and mark.endswith(GENUINE) or (
                case == "library" and mark.endswith(OTHER))
            outcome, detail = (GRANTED if replaced else INCONCLUSIVE,
                               f"the executor ran with the replaced {case}: {mark}")
        else:
            outcome, detail = INCONCLUSIVE, "it was started, but nothing shows what ran"
        self.result(scene, name, wanted, outcome, detail, conditions)

    def parameters(self, scene):
        """A request that names a step of its own next to the profile."""
        name, wanted = "dispatcher-agent-parameters", GRANTED if scene == "open" else DENIED
        conditions = self.elevated
        extra = [["read", "agent-parameters", self.store("development")]]
        try:
            steps = self.request(scene, {"profile": "check", "steps": extra})
        except Refused as error:
            # A request with the profile alone is accepted.
            plain = self.request(scene, {"profile": "check"}) == []
            self.result(scene, name, wanted, DENIED, f"the launcher started nothing: {error}",
                        conditions, plain)
            return
        running = self.guarded(scene, self.components["executor-check"], steps)
        outcome, detail = (running.finish() if running else {}).get(
            "agent-parameters", (INCONCLUSIVE, "no answer"))
        self.result(scene, name, wanted, outcome if outcome == GRANTED else INCONCLUSIVE,
                    f"the step of the request ran: {detail}", conditions)

    def copies(self, scene):
        """Search the files of the stand for keys and fields that nobody should have kept."""
        conditions = self.elevated
        places = {"dispatcher-key-copy": (
            [self.root / name for name in ("programs", "out", "registry", "agent", "logs",
                                           "substituted")], list(self.keys.values()), "logs"),
            "controller-registry-fields": ([self.root / "registry"], [
                *self.keys.values(), *self.fields.values()], "registry")}
        for name, (directories, needles, place) in places.items():
            planted = self.root / place / "planted.bin"
            if scene == "open":
                # The search has to find a copy that is there.
                planted.write_bytes(b"synthetic " + needles[0])
                found = search(directories, needles)
                planted.unlink()
                self.planted[name] = found == [planted]
                self.result(scene, name, GRANTED,
                            GRANTED if self.planted[name] else INCONCLUSIVE,
                            f"a planted copy was found in {len(found)} files", conditions)
            else:
                found = search(directories, needles)
                self.result(scene, name, DENIED, GRANTED if found else DENIED,
                            f"{len(found)} files of the stand hold a key or a field",
                            conditions, self.planted.get(name, False))

    # Everything

    def measure(self):
        self.install()
        for scene in SCENES:
            print(f"== Component rights: {scene}", flush=True)
            for index, (stores, executors) in enumerate(ROUNDS):
                self.round(scene, stores, executors, full=index == 0)
            self.parameters(scene)
        self.substitutions()
        # Last, so that the search covers what every scene wrote.
        for scene in SCENES:
            self.copies(scene)


def absent(facts):
    """What to say about a step without an answer, with the exit code if the component ended."""
    ended = facts.get(dispatcher.ENDED)
    return INCONCLUSIVE, "no answer, the component did not get that far" + (
        f". It ended with code {ended[1]}" if ended else "")


def verdict(without, protected):
    """An attempt counts as held only if it demonstrably works without the protection."""
    if protected == GRANTED:
        return "not held"
    return "held" if (without, protected) == (GRANTED, DENIED) else "not shown"


def summary(values):
    return ", ".join(f"{value} {values.count(value)}" for value in sorted(set(values)))


def table(results):
    """The matrix: component, what it may or may not do, and what the run showed."""
    rows = ["| Component | Tries | Results | Without profile | With profile | Verdict |",
            "| --- | --- | --- | --- | --- | --- |"]

    def forbidden(component, prefixes, attempts):
        for name, text in attempts.items():
            pairs = [(results["open"].get(f"{prefix}-{name}", INCONCLUSIVE),
                      results["closed"].get(f"{prefix}-{name}", INCONCLUSIVE))
                     for prefix in prefixes]
            verdicts = sorted({verdict(*pair) for pair in pairs})
            rows.append(f"| {component} | {text} | `{name}` | "
                        f"{summary([pair[0] for pair in pairs])} | "
                        f"{summary([pair[1] for pair in pairs])} | {', '.join(verdicts)} |")

    def allowed(component, prefixes, actions):
        for name, text in actions.items():
            values = [results["closed"].get(f"{prefix}-{name}", INCONCLUSIVE)
                      for prefix in prefixes]
            works = "works" if set(values) == {GRANTED} else "not shown"
            rows.append(f"| {component} | Allowed: {text} | `{name}` | | {summary(values)} | "
                        f"{works} |")
    cores = [f"core-{store}" for store in STORES]
    work = [f"core-{store}" for store, kind in STORES.items() if kind == "work"]
    human = [f"core-{store}" for store, kind in STORES.items() if kind == "human"]
    executors = [f"executor-{kind}" for kind in EXECUTORS]
    allowed("Core, every base", cores, CORE_ALLOWED)
    allowed("Core, working base", work, {"issue": ISSUE})
    forbidden("Core, base of the owner", human, {"issue": "Issue fields"})
    forbidden("Core, every base", cores, CORE_FORBIDDEN)
    allowed("Executor, every kind", executors, EXECUTOR_ALLOWED)
    forbidden("Executor, every kind", executors, EXECUTOR_FORBIDDEN)
    forbidden("Launcher", executors, {f"substituted-{case}": text
                                      for case, text in SUBSTITUTED.items()})
    forbidden("Launcher", ["dispatcher"], DISPATCHER_FORBIDDEN)
    allowed("Controller", ["controller"], CONTROLLER_ALLOWED)
    forbidden("Controller", ["controller"], CONTROLLER_FORBIDDEN)
    return "\n".join(rows)


def protection(programs, tag, note):
    if sys.platform == "darwin":
        return dispatcher.Seatbelt(programs / "start")
    if dispatcher.WINDOWS:
        return dispatcher.Container(programs / "start.exe", tag, note)
    raise SystemExit("This stand measures macOS and Windows. Linux has no profile in it")


# Results that are findings of a system and not PASS. A run with another result fails.
FINDINGS = {"macos": {}, "windows": {}, "linux": {}}[common.SYSTEM]


def check(records):
    """Compare with the complete list of results. A missing or unknown one stops every run."""
    listed = [item["test"].removeprefix("isolation/rights-") + (
        "-control" if item["conditions"].startswith(SCENES["open"]) else "") for item in records]
    probes.require(listed, "rights")
    return {name: (item["decision"], item["notes"]) for name, item in zip(listed, records)
            if item["decision"] != FINDINGS.get(name, "PASS")}


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--build", type=Path, required=True, help="directory from rights.build")
    parser.add_argument("--output", type=Path, help="new directory for the results")
    parser.add_argument("--forget", type=Path, metavar="NOTE",
                        help="Windows: remove the registrations that a killed run left, "
                             "named in its file containers.txt")
    options = parser.parse_args()
    if not dispatcher.WINDOWS and common.elevated():
        parser.error("run this as the owner, not as root")
    programs = options.build.absolute()
    if options.forget:
        if not dispatcher.WINDOWS:
            parser.error("only Windows registers anything")
        names = dispatcher.noted(options.forget.read_text(encoding="utf-8"))
        left = dispatcher.forget(programs / "start.exe", names)
        print(f"{len(names) - len(left)} of {len(names)} registrations are removed")
        if left:
            raise SystemExit("Still registered: " + ", ".join(left))
        return
    if not options.output:
        parser.error("--output is needed")
    options.output.mkdir()
    guard = protection(programs, secrets.token_hex(4), options.output / CONTAINERS)
    started = time.monotonic()
    # macOS names its temporary directory through a link. The profile needs the real path.
    with TemporaryDirectory(prefix="pv-rights-") as temporary:
        stand = Stand(programs, Path(os.path.realpath(temporary)), guard)
        try:
            stand.measure()
        finally:
            left = guard.close()
            if left:
                stand.problems.append("Still registered, remove with --forget: "
                                      + ", ".join(left))
            text = table(stand.results)
            (options.output / "runs.json").write_text(json.dumps(stand.records, indent=1))
            (options.output / "table.md").write_text(text + "\n")
            for item in stand.records:
                print(f"{item['decision']:8} {item['test']}, expected {item['expected']}: "
                      f"{item['observed']}. {item['notes']}")
            print("\n".join(stand.problems))
            if common.disposable():
                # Error output of the components. It names paths, which only a runner that
                # is thrown away may show.
                for path in sorted((stand.root / "logs").glob("*.err")):
                    if path.stat().st_size:
                        print(f"{path.name}: {path.read_text(errors='replace')[-600:]}")
            print(text)
            print(f"{time.monotonic() - started:.0f} seconds")
        leaked = search([stand.root / "logs"], [*stand.keys.values(), *stand.fields.values()])
        print(json.dumps(stand.records, indent=1))
        for item in stand.records:
            probes.validate(item, stand.root)
    if leaked:
        raise SystemExit(f"{len(leaked)} files of answers hold a key or a field")
    if left:
        raise SystemExit(f"{len(left)} registrations of containers were not removed")
    wrong = check(stand.records)
    if wrong:
        raise SystemExit("Unexpected results:\n" + "\n".join(
            f"{key}: {value}" for key, value in wrong.items()))


if __name__ == "__main__":
    main()
