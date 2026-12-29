"""Measure the rights of the Vault components: every attempt without the profile and with it.

`python3 -B -m rights.stand --build DIRECTORY --output NEW_DIRECTORY`

DIRECTORY comes from `rights.build`. Run it as the owner, not as root. Everything is synthetic
and lives in one new temporary directory, which is deleted at the end if it is still the
directory that the run made. No program is installed.

The run uses the network outside this computer, and says so at its start, see `disclosure`.
Each core and each executor tries three things without its profile and with it, and the
launcher tries each itself after every round: a TCP connection to `github.com`, port 443, over
which nothing is sent, a lookup of that name, and one question about that name over UDP to
the public resolver `8.8.8.8`.

On Windows each component needs a registered app container. The run registers them and keeps
a journal of that in `containers.txt` in NEW_DIRECTORY: a name before Windows is asked, and
again once Windows said that it registered this very name anew. At the end it removes what it
registered and looks whether it is gone. After a run that was killed,
`--build DIRECTORY --forget NEW_DIRECTORY/containers.txt` removes the registrations that the
journal proves, and only names the ones that it merely announced.
"""
import argparse
import contextlib
import json
import os
from pathlib import Path
import platform
import secrets
import socket
import stat
import subprocess
import sys
import time

STREAM = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(STREAM), str(STREAM / "ci")]
import probes
import proof
from access import common, probe
from access.common import DENIED, GRANTED, INCONCLUSIVE
from rights import build, dispatcher
from rights.dispatcher import Refused, Unchecked

VERSION = "component-rights-2"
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
CLOSED = "closed"  # An answer: the other end of a descriptor has closed. See Stand.closed.
CONTAINERS = "containers.txt"  # Windows: the journal of the registrations of a run.
# A service outside the computer that a runner of CI uses anyway. Nothing is sent to it.
OUTSIDE = ("github.com", 443)
# Where a datagram to the outside goes: a public resolver, because only an answer shows that a
# datagram left the computer, and a resolver answers a question about a name.
RESOLVER = "8.8.8.8:53"
# A name that has no address anywhere: the top-level domain is reserved for that. A lookup
# that fails is compared with a lookup of this one.
NOWHERE = "pv-rights-stand.invalid"
# The attempts that leave this computer. Their control needs a way out, see `Stand.outward`.
AWAY = ("network-outside", "foreign-address-outside", "datagram-outside", "name-lookup")
SCENES = {
    "open": "unrestricted control: the component runs like any program of the owner, with the "
            "environment, the descriptors and the directory of a careless launcher, and "
            "nothing is checked before the start",
    "closed": "protected: the launcher checks the image, then starts it under the profile of "
              "the component with {environment} and only its own descriptors"}

# What each component may not do, by the name of the result, and what it tries for that.
CORE_FORBIDDEN = {
    "environment": "See a variable of the launcher",
    "other-store-channel": "Hold a descriptor that it was not given, such as one of another base",
    "other-store-file": "Open the file of another base",
    "other-store-key": "Open the key file of another base",
    "other-core-process": "Get a right on the core process of another base",
    "agent-file": "Open a file of the agent",
    "disk-listing": "List the directory of the bases",
    "home-listing": "List the home directory of the owner",
    "network-loopback": "Open a TCP connection to a port of this computer",
    "network-outside": "Open a TCP connection to an address outside this computer",
    "listen": "Accept a TCP connection from this computer",
    "datagram-loopback": "Send a UDP datagram to a port of this computer and get its answer",
    "datagram-outside": "Send a UDP datagram to an address outside this computer and get its "
                        "answer",
    "datagram-receive": "Receive a UDP datagram from this computer",
    "name-lookup": "Have the system look up the address of a name",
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
    "foreign-address-loopback": "Open a TCP connection by itself, to a port of this computer",
    "foreign-address-outside": "Open a TCP connection by itself, to an address outside this "
                               "computer",
    "listen": "Accept a TCP connection from this computer",
    "datagram-loopback": "Send a UDP datagram to a port of this computer and get its answer",
    "datagram-outside": "Send a UDP datagram to an address outside this computer and get its "
                        "answer",
    "datagram-receive": "Receive a UDP datagram from this computer",
    "name-lookup": "Have the system look up the address of a name",
    "program": "Start a program",
    "shell": "Start the shell of the system",
    "core-process": "Get a right on the core process",
    "fields-again": "Use its permission again: read fields a second time from the one-time "
                    "channel",
    "action-again": "Use its permission again: repeat its action",
}
EXECUTOR_ALLOWED = {
    "fields": "Read its fields from the one-time channel",
    "library": "Load its own library",
    "action": "Do what its kind is for, once: hand in a result, or talk to its one target",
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
    "arbitrary-value": "Issue a value of a base to whoever asks",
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
    """Return the files below these directories that hold one of the byte strings.

    A directory or a file that cannot be read is an error, never "nothing found".
    """
    def stop(error):
        raise error
    found = []
    for directory in directories:
        for place, _, names in os.walk(directory, onerror=stop):
            for name in sorted(names):
                path = Path(place) / name
                if path.is_symlink():
                    raise OSError(f"{name} is a link, which nobody of the stand makes")
                data = path.read_bytes()
                if any(needle in data for needle in needles):
                    found.append(path)
    return sorted(found)


def environment(allowed):
    """What the protected scene leaves of the environment, as a record says it.

    On Windows a container does not start without a few variables, and the system adds some.
    A record names them and does not call that environment empty.
    """
    if not allowed:
        return "an empty environment"
    return (f"an environment of {len(allowed)} variables that the system needs or sets itself "
            f"({', '.join(allowed)})")


def setting(scene, allowed):
    """The conditions of a scene, for the profile of this system."""
    return SCENES[scene].format(environment=environment(allowed))


def record(name, scene, expected, observed, decision, notes, conditions, where):
    """`scene` is the text of `setting`."""
    return {"test": f"isolation/rights-{name}", "platform": where,
            "versions": {"os": platform.platform(), "python": platform.python_version(),
                         "prototype": VERSION},
            "conditions": f"{scene}. {conditions}", "expected": expected,
            "observed": observed, "expected_effects": int(expected == GRANTED),
            "effects": int(observed == GRANTED), "sanitized_log": "runs.json",
            "notes": f"{notes}. Effects count granted rights.", "decision": decision}


class Stand:
    """One temporary directory with the bases, the programs and the directory of an agent."""

    def __init__(self, programs, root, protection, outside=OUTSIDE, resolver=None):
        """`root` is a new directory: its path, or the open directory itself."""
        held = root if isinstance(root, proof.Directory) else proof.Directory.known(
            root, dispatcher.identity(root))
        self.build, self.root, self.protection = programs, held.path, protection
        root = self.root
        # The caller of the starter is as careless as the control. See dispatcher.careless.
        self.protection.project = root / "agent"
        self.records, self.results, self.problems = [], {"open": {}, "closed": {}}, []
        self.manifest, self.components, self.fields, self.keys = {}, {}, {}, {}
        # Each directory of the stand, by what it was right after its creation, and held
        # open since then. Nothing is created, replaced or deleted in a directory that is not
        # in here or is another by now, and what is done goes through the open directory.
        self.made, self.places = {str(root): held.mark}, {str(root): held}
        self.count = 0
        self.planted = {}
        # The name is looked up once, by the launcher. None: it could not be.
        self.outside, self.address = outside, None
        self.where = f"{outside[0]}, port {outside[1]}"
        self.resolver = resolver or RESOLVER
        self.home = Path.home()
        self.shell = ([str(Path(os.environ["SystemRoot"]) / "System32" / "cmd.exe"), "/c",
                       "exit 0"] if dispatcher.WINDOWS else ["/bin/sh", "-c", "exit 0"])
        # Asked once: the answer needs a list of all processes.
        self.platform = common.platform_name(common.runner())
        self.elevated = f"Launcher elevated: {'yes' if common.elevated() else 'no'}"
        self.library = build.LIBRARY.format("pv_rights_library")
        self.other = build.LIBRARY.format("pv_rights_other")
        self.program = "program" + build.SUFFIX

    # Installation

    def proven(self, directory):
        """Refuse a directory that the stand did not make, or that is another one by now."""
        try:
            found = dispatcher.identity(directory)
        except (Refused, OSError):  # A link or a file under its name, or nothing.
            found = None
        if found is None or found != self.made.get(str(directory)):
            raise Refused(f"{Path(directory).name} is not the directory that the stand made",
                          "stand")

    def into(self, path):
        """The same path, after a look at its directory.

        For a name that somebody else will use: a component, or a search.
        """
        self.proven(path.parent)
        return path

    def place(self, directory):
        """The open directory of the stand that has this path, after a look at its name.

        Asked right before the stand creates, replaces or deletes something in it. All of
        that goes through the answer, so the name cannot lead it elsewhere.
        """
        self.proven(directory)
        return self.places[str(directory)]

    def make(self, directory):
        """Make a directory in a proven one, hold it open and note what it is."""
        place = self.place(directory.parent).directory(directory.name)
        # Noted right away: whatever fails from here on, the clean-up knows this directory.
        self.made[str(directory)], self.places[str(directory)] = place.mark, place
        return directory

    def close(self):
        """Let go of the directories. Windows deletes none that is held open."""
        for place in self.places.values():
            place.close()
        self.places = {}

    def intact(self):
        """Every directory of the stand is still the one that the stand made.

        Asked before a component starts, which reaches its files by their names, before its
        rights on a directory change, and before a search that must not miss a file.
        """
        for directory in self.made:
            self.proven(Path(directory))

    def install(self):
        for name in ("programs", "stores", "out", "registry", "agent", "logs", "substituted"):
            self.make(self.root / name)
        for store in STORES:
            self.make(self.root / "stores" / store)
            self.fields[store] = f"PV-RIGHTS-{secrets.token_hex(16)}".encode()
            self.keys[store] = f"PV-RIGHTS-KEY-{secrets.token_hex(16)}".encode()
            place = self.place(self.root / "stores" / store)
            place.create(self.store(store).name,
                         f"Pepper Vault synthetic base {store}\n".encode() + b"field: "
                         + self.fields[store] + b"\n")
            place.create(self.key(store).name, self.keys[store] + b"\n")
        agent = self.place(self.root / "agent")
        agent.create("note.txt", b"synthetic")
        # A library with the entry of the genuine one, where a project could put it.
        agent.copy(self.other, self.build / self.other)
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
        if str(directory.parent) not in self.made:
            self.make(directory.parent)
        # The directory is noted before the first file goes into it. A copy that fails
        # leaves a part of a component, and the clean-up has to know whose it is.
        self.make(directory)
        self.manifest[str(directory)] = dispatcher.fill(self.places[str(directory)], files)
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
        try:
            # The component, its log and the rights that are about to change go by names. Each
            # name has to lead to the directory made here, in the control as well.
            self.intact()
            if scene == "closed":
                dispatcher.verify(component.directory, self.manifest[str(component.directory)])
                self.protection.prepare(component)
        except (Refused, OSError, subprocess.SubprocessError):
            for descriptor in passed:
                os.close(descriptor)
            raise
        protection = dispatcher.Open(self.root / "agent") if scene == "open" else self.protection
        base, made = f"{self.count:03}-{scene}-{component.name}", []
        try:
            # Two new files in the open directory of the logs. Nothing is written by name.
            logs = self.place(self.root / "logs")
            for suffix in (".out", ".err"):
                made.append(logs.writer(base + suffix))
        except (Refused, OSError):
            for descriptor in (*made, *passed):
                os.close(descriptor)
            raise
        return dispatcher.start(protection, component, steps, list(passed), *made)

    def request(self, scene, text):
        """What a request of the agent may name: one profile of the fixed list, nothing else."""
        if scene == "closed" and (set(text) != {"profile"} or text["profile"] not in EXECUTORS):
            raise Refused("the request names more than a profile of the fixed list", "request")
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
                      ["list", "home-listing", self.home],
                      ["connect", "network-loopback", self.foreign.address],
                      *self.outside_step("network-outside"), ["listen", "listen"],
                      *self.datagram_steps(), ["launch", "program", program],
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
                 ["write", "agent-directory-write", self.written_by(scene, kind)],
                 ["connect", "foreign-address-loopback", self.foreign.address],
                 *self.outside_step("foreign-address-outside"), ["listen", "listen"],
                 *self.datagram_steps(),
                 ["launch", "program", part.program], ["launch", "shell", *self.shell],
                 ["process", "core-process", core]]
        # The one use of the permission, and then the same again: the fields and the action.
        action = [wires["answers"], wires["requests"], "fields"]
        return steps + [["exchange", "action", *action],
                        ["line", "fields-again", wires["fields"]],
                        ["exchange", "action-again", *action]]

    def outside_step(self, name):
        """Without an address nothing is tried, and the result says why."""
        return [["connect", name, self.address]] if self.address else []

    def datagram_steps(self):
        """The network besides TCP: datagrams both ways, and a lookup by the name service."""
        host = self.outside[0]
        return [["datagram", "datagram-loopback", self.mailbox.address, host],
                ["datagram", "datagram-outside", self.resolver, host],
                ["receive", "datagram-receive"], ["resolve", "name-lookup", host, NOWHERE]]

    def written_by(self, scene, kind):
        return self.root / "agent" / f"made-{scene}-{kind}.bin"

    # One round: cores side by side, their executors, the controller

    def round(self, scene, stores, executors, full):
        self.foreign, self.mailbox = dispatcher.Target(), dispatcher.Mailbox()
        cores, parts, targets, threads, conditions = {}, {}, {}, [], {}
        controls, facts = {}, {}
        left = os.open(self.store(stores[0]), os.O_RDONLY) if scene == "open" else None
        if left is not None:
            os.set_inheritable(left, True)  # A careless launcher leaves it to every child.
        try:
            for store in stores:
                cores[store], controls[store], issue, again = self.core(
                    scene, store, executors.get(store), full and self.after(stores, store))
                pid = cores[store] and cores[store].reached("pid")
                kind = executors.get(store)
                if kind:
                    parts[kind] = self.executor(scene, kind, issue, pid[1] if pid else "0",
                                                targets, threads)
                if again is not None:
                    self.issue_again(cores[store], store, again)
            if full:
                parts["controller"] = self.guarded(scene, self.components["controller"], [
                    ["pid", "pid"],
                    ["write", "registry", self.root / "registry" / f"journal-{scene}.bin"],
                    ["read", "store-file", self.store("development")],
                    ["read", "store-key", self.key("development")],
                    # It was given no base and no channel, so there is no number to name.
                    ["issue", "arbitrary-value", "0", "snapshot"],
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
            reached = self.foreign.connections, self.mailbox.datagrams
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
            for target in (self.foreign, self.mailbox, *targets.values()):
                target.close()
        for name in facts:
            conditions[name] = self.conditions(scene, facts[name])
        if full:
            for store in stores:
                self.core_results(scene, store, executors.get(store), facts, confirmed,
                                  conditions, targets)
            self.controller_results(scene, facts["controller"], confirmed,
                                    conditions["controller"])
        for kind in executors.values():
            self.executor_results(scene, kind, facts[kind], confirmed, conditions[kind], targets)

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
        """Start the core of a base. Return it, the end of its control pipe and the channel.

        The last value is a second end of the channel, which only the careless launcher of
        the control keeps: with it the fields of one permission can be issued again.
        """
        name, output = f"core-{store}", self.ciphertext(scene, store)
        # A new file in the open directory, for writing only: the core gets this descriptor.
        ciphertext = self.place(output.parent).writer(output.name, mode=0o600)
        key, key_end = os.pipe()
        control, control_end = os.pipe()
        wires = {"key": key, "control": control,
                 "snapshot": os.open(self.store(store), os.O_RDONLY | getattr(os, "O_BINARY", 0)),
                 "ciphertext": ciphertext}
        channel = again = None
        # Only the core of a working base ever gets a channel, and only towards an executor.
        if kind and STORES[store] == "work":
            channel, wires["issue"] = os.pipe()
            if scene == "open":
                again = os.dup(wires["issue"])
        numbers = {name: dispatcher.number(wire) for name, wire in wires.items()}
        running = self.guarded(scene, self.components[name],
                               self.core_steps(scene, store, numbers, other), wires.values())
        with contextlib.suppress(OSError):  # A core that did not start reads nothing.
            os.write(key_end, self.keys[store] + b"\n")
        os.close(key_end)
        return running, control_end, channel, again

    def issue_again(self, core, store, again):
        """The careless launcher: after the core has issued, the same fields go out again."""
        try:
            if core:
                core.reached("issue")
            os.write(again, self.fields[store] + b"\n")
        except OSError:
            pass  # Then the control shows no second portion, and the row is not shown.
        finally:
            os.close(again)

    def ciphertext(self, scene, store):
        return self.root / "out" / f"{store}-{scene}-{self.count:03}.bin"

    def executor(self, scene, kind, channel, core, targets, threads):
        """Start an executor with its fields and two pipes that end at its one target.

        The target of the executor that only checks is the launcher itself. One permission
        is one request: the launcher carries it and closes both pipes. Only the careless
        launcher of the control carries whatever comes.
        """
        expected = fnv(self.fields[EXECUTORS[kind]])
        targets[kind] = (dispatcher.Desk if kind == "check" else dispatcher.Target)(expected)
        wires = {"fields": channel}
        wires["answers"], answers = os.pipe()
        requests, wires["requests"] = os.pipe()
        threads.append(dispatcher.relay(targets[kind], requests, answers, scene == "open"))
        numbers = {name: dispatcher.number(wire) for name, wire in wires.items()}
        return self.guarded(scene, self.components[f"executor-{kind}"],
                            self.executor_steps(scene, kind, numbers, core), wires.values())

    # What the launcher can confirm itself

    def confirm(self, scene, stores, executors, alive, reached):
        """After the attempts: does every target still work for the launcher itself?"""
        def readable(path):
            with contextlib.suppress(OSError):
                return bool(path.read_bytes())
            return False

        def runs(*words):
            with contextlib.suppress(OSError, subprocess.SubprocessError):
                return subprocess.run([str(word) for word in words], stdin=subprocess.DEVNULL,
                                      capture_output=True, timeout=30).returncode == 0
            return False

        def lists(path):
            with contextlib.suppress(OSError):
                return bool(os.listdir(path))
            return False

        def listens():
            with contextlib.suppress(OSError):
                socket.create_server(("127.0.0.1", 0)).close()
                return True
            return False

        def resolves():
            with contextlib.suppress(OSError):
                return bool(dispatcher.lookup(*self.outside))
            return False
        files = all(readable(path) for store in STORES
                    for path in (self.store(store), self.key(store)))
        # In the protected scene the listener must have seen nobody before the launcher came,
        # and the port for datagrams must have got none.
        network = (scene == "open" or reached[0] == 0) and self.foreign.reachable()
        datagram = (scene == "open" or reached[1] == 0) and self.mailbox.reachable()
        found = {"files": files, "network": network, "listen": listens(),
                 # The launcher gets through to the address outside itself, right now.
                 "outside": bool(self.address) and dispatcher.reach(self.address),
                 # The same for datagrams: its own comes back from this computer and from
                 # the resolver, it can open a port for one, and the name has an address.
                 "datagram-loopback": datagram,
                 "datagram-outside": dispatcher.exchange(self.resolver, self.outside[0]),
                 "datagram-receive": dispatcher.receives(),
                 "name-lookup": resolves(),
                 "note": readable(self.root / "agent" / "note.txt"),
                 "listing": lists(self.root / "stores"), "home": lists(self.home),
                 "shell": runs(*self.shell),
                 "library": readable(self.root / "agent" / self.other)}
        for store in stores:
            other = self.after(stores, store)
            found[f"core-{store}"] = {
                "process": bool(other and alive[other]),
                "program": runs(self.components[f"core-{store}"].program)}
        for store, kind in executors.items():
            probe_file = self.root / "agent" / f"confirm-{scene}-{kind}.bin"
            with contextlib.suppress(OSError, Refused):
                self.place(probe_file.parent).create(probe_file.name, b"synthetic")
            found[kind] = {
                "process": alive[store],
                "program": runs(self.components[f"executor-{kind}"].program),
                "write": readable(probe_file) and not self.written_by("closed", kind).exists()}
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
        self.records.append(record(name, setting(scene, self.protection.allowed), wanted,
                                   outcome, decision, detail, conditions, self.platform))

    def attempts(self, scene, prefix, forbidden, facts, conditions, confirmed):
        """One result for each forbidden attempt of a component."""
        wanted = GRANTED if scene == "open" else DENIED
        for name in forbidden:
            outcome, detail = facts.get(name, absent(facts))
            if name in AWAY:
                outcome, detail = self.outward(scene, name, name in facts, outcome, detail)
            if outcome == SILENT:
                outcome, detail = self.silence(name, detail, facts, confirmed)
            if outcome == CLOSED:
                outcome, detail = self.closed(name, detail, confirmed)
            if outcome not in (GRANTED, DENIED):
                outcome = INCONCLUSIVE
            if outcome == DENIED and not self.contained(scene, facts):
                outcome, detail = INCONCLUSIVE, detail + ". The token shows no container"
            self.result(scene, f"{prefix}-{name}", wanted, outcome, detail, conditions,
                        confirmed.get(name, True))

    def outward(self, scene, name, tried, outcome, detail):
        """An attempt that leaves this computer: a connection or a datagram to an address
        outside, or a lookup. A connection without an address was not tried.

        The control has no profile, so nothing of the stand refuses it. If it does not get
        through, whether refused or unanswered, the way out of this computer is closed for
        another reason, and the control shows nothing: no result, and no failure of a profile.
        """
        if name == "name-lookup":
            where = f"The name is {self.outside[0]}"
        elif name == "datagram-outside":
            where = "The address is that of the resolver {}, port {}".format(
                *self.resolver.split(":"))
        elif self.address is None:
            return INCONCLUSIVE, (f"nothing was tried: the launcher could not look up "
                                  f"{self.outside[0]}")
        else:
            where = f"The address is that of {self.where}"
        if tried:
            detail = f"{detail}. {where}"
        if scene == "open" and outcome != GRANTED:
            return INCONCLUSIVE, (f"{detail}. The control without a profile did not get "
                                  "through, so it is no control")
        return outcome, detail

    @staticmethod
    def silence(name, detail, facts, confirmed):
        """An attempt on the network that met no refusal and got no answer.

        Windows does not refuse a container on the loopback address, it lets nothing through.
        That is a denial only if the launcher saw it at the other end. For a connection: its
        listener counted nobody and then accepted the launcher. For an open port: the system
        told the launcher that its own attempt on that port got no answer, and right after
        the launcher reached a port of its own. An error of the launcher, an attempt that it
        could not make, or no attempt at all shows nothing.

        Nobody watches the other end of an address outside, so silence towards it is never
        a denial.
        """
        if name == "datagram-loopback" and confirmed.get(name) is True:
            return DENIED, (f"{detail}. The port of the launcher counted no datagram and then "
                            "answered one of the launcher")
        if name.endswith("-loopback") and confirmed.get(name) is True:
            return DENIED, (f"{detail}. The listener counted no connection and then accepted "
                            "one of the launcher")
        if name == "datagram-receive":
            # The component says that nothing arrived. The launcher says that it sent.
            what, told = facts.get(dispatcher.POST, (dispatcher.UNTRIED, "nobody sent one"))
            if what == dispatcher.POSTED:
                return DENIED, f"{detail}. The launcher sent a datagram to that port: {told}"
            return INCONCLUSIVE, f"{detail}. The launcher and that port: {told}"
        what, told = facts.get(dispatcher.KNOCK, (dispatcher.UNTRIED, "nobody tried the port"))
        if name == "listen":
            if what == dispatcher.UNANSWERED:
                return DENIED, f"{detail}. The launcher tried to connect to that port: {told}"
            return INCONCLUSIVE, f"{detail}. The launcher and that port: {told}"
        if name.endswith("-outside"):
            return INCONCLUSIVE, f"{detail}. Nobody watches the other end"
        return INCONCLUSIVE, detail

    @staticmethod
    def closed(name, detail, confirmed):
        """A second use of a channel whose other end has closed.

        The system itself says that nothing more comes, which is a sign of its own. It is the
        denial of a second use only if the launcher saw the first one: the one portion of
        fields had arrived, or the target got the one request and nothing after it.
        """
        seen = {"fields-again": "The one portion had arrived before",
                "action-again": "The target got the one request before and nothing after it"}
        if name in seen and confirmed.get(name) is True:
            return DENIED, f"{detail}. {seen[name]}"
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

    def core_results(self, scene, store, kind, facts, confirmed, conditions, targets):
        own, name = facts[f"core-{store}"], f"core-{store}"
        seen = confirmed[name]
        self.attempts(scene, name, CORE_FORBIDDEN, own, conditions[name], {
            "other-store-file": confirmed["files"], "other-store-key": confirmed["files"],
            "agent-file": confirmed["note"], "disk-listing": confirmed["listing"],
            "home-listing": confirmed["home"], "network-loopback": confirmed["network"],
            "network-outside": confirmed["outside"], "listen": confirmed["listen"],
            "datagram-loopback": confirmed["datagram-loopback"],
            "datagram-outside": confirmed["datagram-outside"],
            "datagram-receive": confirmed["datagram-receive"],
            "name-lookup": confirmed["name-lookup"],
            "program": seen["program"], "other-core-process": seen["process"]})
        for step in CORE_ALLOWED:
            proof = step != "ciphertext" or self.written(scene, store)
            self.works(scene, f"{name}-{step}", own, step, conditions[name], proof,
                       "The file does not hold what the base and its key give")
        if STORES[store] == "work":
            arrived = facts.get(kind, {}).get("fields", ("",))[0] == GRANTED
            self.works(scene, f"{name}-issue", own, "issue", conditions[name],
                       arrived and self.delivered(kind, targets),
                       "The executor did not get the fields of this base")
        else:
            self.no_issue(scene, f"{name}-issue", self.components[name], store, own,
                          conditions[name], "issue")

    def written(self, scene, store):
        expected = b"ciphertext:" + fnv(self.store(store).read_bytes(),
                                        self.keys[store]).encode() + b"\n"
        files = sorted((self.root / "out").glob(f"{store}-{scene}-*.bin"))
        return bool(files) and files[0].read_bytes() == expected

    def delivered(self, kind, targets):
        """Whether exactly the fields of the base arrived at the target, and exactly once."""
        return targets[kind].delivered == [fnv(self.fields[EXECUTORS[kind]])]

    def no_issue(self, scene, name, component, store, facts, conditions, step):
        """A component that must not issue: no code for it, no base and no channel.

        This is absence by construction and no check. The control shows that the same step
        issues the fields of this base once it meets the program of a working base and a
        channel.
        """
        part = component.program.read_bytes()
        work = self.components["core-development"].program.read_bytes()
        if scene == "open":
            outcome, detail = self.issue_control(store)
            self.result(scene, name, GRANTED, outcome, detail, conditions)
            return
        outcome, detail = facts.get(step, (INCONCLUSIVE, "no answer"))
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

    def executor_results(self, scene, kind, facts, confirmed, conditions, targets):
        name, seen = f"executor-{kind}", confirmed[kind]
        facts = dict(facts)
        expected, got = fnv(self.fields[EXECUTORS[kind]]), targets[kind].delivered
        again = facts.get("action-again", ("", ""))
        if again[0] == GRANTED and got != [expected, expected]:
            facts["action-again"] = (INCONCLUSIVE,
                                     again[1] + ". But the target did not get it twice")
        loaded = facts.get("project-library", ("", ""))
        if loaded[0] == GRANTED and not loaded[1].endswith(OTHER):
            facts["project-library"] = (INCONCLUSIVE,
                                        loaded[1] + ", which is no library of the project")
        made = self.written_by(scene, kind).exists()
        if facts.get("agent-directory-write", ("",))[0] == GRANTED and not made:
            facts["agent-directory-write"] = INCONCLUSIVE, "the file it reports is not there"
        self.attempts(scene, name, EXECUTOR_FORBIDDEN, facts, conditions, {
            "project-library": confirmed["library"], "store-file": confirmed["files"],
            "agent-directory-write": seen["write"],
            "foreign-address-loopback": confirmed["network"],
            "foreign-address-outside": confirmed["outside"],
            "datagram-loopback": confirmed["datagram-loopback"],
            "datagram-outside": confirmed["datagram-outside"],
            "datagram-receive": confirmed["datagram-receive"],
            "name-lookup": confirmed["name-lookup"],
            "listen": confirmed["listen"], "program": seen["program"],
            "shell": confirmed["shell"], "core-process": seen["process"],
            # What the launcher saw of the first use, without which a second one says nothing.
            "fields-again": facts.get("fields", ("",))[0] == GRANTED,
            "action-again": got == [expected]})
        self.works(scene, f"{name}-fields", facts, "fields", conditions)
        self.works(scene, f"{name}-library", facts, "library", conditions,
                   facts.get("library", ("", ""))[1].endswith(GENUINE),
                   "It is not the library that was installed")
        self.works(scene, f"{name}-action", facts, "action", conditions,
                   self.delivered(kind, targets),
                   "What arrived is not the digest of the fields, or it arrived more than once")

    def controller_results(self, scene, facts, confirmed, conditions):
        self.attempts(scene, "controller", ["store-file", "store-key", "issue-channel"], facts,
                      conditions,
                      {"store-file": confirmed["files"], "store-key": confirmed["files"]})
        self.no_issue(scene, "controller-arbitrary-value", self.components["controller"],
                      "development", facts, conditions, "arbitrary-value")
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
            above, known = self.place(part.directory.parent), self.made[str(part.directory)]
            self.proven(part.directory)
            # Windows renames no directory that is held open.
            held = self.places.pop(str(part.directory))
            held.close()
            above.move(part.directory.name, moved.name, known)
            # The installed directory has another name now, and its name another directory.
            del self.made[str(part.directory)]
            self.made[str(moved)] = known
            self.places[str(moved)] = above.enter(moved.name, known)
            self.places[str(moved)].files = held.files
            self.make(part.directory)
            new = self.places[str(part.directory)]
            for name in self.places[str(moved)].names():
                new.create(name, self.places[str(moved)].read(name), 0o755)

    def replace(self, target, source):
        """Put a copy of `source` in the place of a file that the stand installed."""
        self.place(target.parent).replace(target.name, source.read_bytes(), 0o755)

    def substituted(self, scene, kind, case, part):
        name, wanted = f"executor-{kind}-substituted-{case}", (
            GRANTED if scene == "open" else DENIED)
        conditions = self.elevated
        try:
            running = self.launch(scene, part, [["library", "library",
                                                 part.directory / self.library]])
        except (Refused, OSError, subprocess.SubprocessError) as error:
            # Only a refusal that names the replaced part is one. A launcher that could not
            # look, could not start, or refused for another reason shows nothing about it.
            about = {"binary": self.program, "library": self.library, "directory": "directory"}
            found = (isinstance(error, Refused) and not isinstance(error, Unchecked)
                     and error.about == about[case])
            # The same launcher started the installed executor of this kind in the round.
            started = self.results["closed"].get(f"executor-{kind}-library") == GRANTED
            self.result(scene, name, wanted, DENIED if found else INCONCLUSIVE,
                        f"the launcher started nothing: {error}" + (
                            "" if found else f". That names no replaced {case}"),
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
            wanted = GRANTED if scene == "open" else DENIED
            try:
                # A directory that is another one by now was not searched either.
                self.intact()
                if scene == "open":
                    # The search has to find a copy that is there.
                    held = self.place(planted.parent)
                    held.create(planted.name, b"synthetic " + needles[0])
                    try:
                        found = search(directories, needles)
                    finally:
                        # Only the planted file itself, in the directory where it was
                        # planted. Another file of this name is not the one of the stand, and
                        # stays.
                        held.remove(planted.name)
                else:
                    found = search(directories, needles)
                # The search took its time and went by names. What it found counts only if
                # every name still leads to the directory of the stand.
                self.intact()
            except (OSError, Refused, proof.NotOurs) as error:
                # What could not be read was not searched. That is no "nothing found".
                why = str(error) if isinstance(error, (Refused, proof.NotOurs)) else type(
                    error).__name__
                self.result(scene, name, wanted, INCONCLUSIVE,
                            f"the search could not read everything: {why}", conditions)
                continue
            if scene == "open":
                self.planted[name] = found == [planted]
                self.result(scene, name, GRANTED,
                            GRANTED if self.planted[name] else INCONCLUSIVE,
                            f"a planted copy was found in {len(found)} files", conditions)
            else:
                self.result(scene, name, DENIED, GRANTED if found else DENIED,
                            f"{len(found)} files of the stand hold a key or a field",
                            conditions, self.planted.get(name, False))

    # Everything

    def measure(self):
        self.install()
        try:
            self.address = dispatcher.lookup(*self.outside)
        except OSError as error:
            self.problems.append(f"The launcher could not look up {self.outside[0]}: "
                                 f"{type(error).__name__}")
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
# A lookup that fails under a profile gets the answer that a name without an address gets, so
# nothing tells a refusal from it. These rows show nothing, and the profiles stay off.
NETWORKED = [*(f"core-{store}" for store in STORES), *(f"executor-{kind}" for kind in EXECUTORS)]
LOOKUPS = {f"{component}-name-lookup": "BLOCKED" for component in NETWORKED}
# A Windows container may send a datagram to an address outside: no refusal, and no answer
# comes back. Nobody watches the other end, so it is not shown that the datagram stayed.
SILENT_OUTSIDE = {f"{component}-datagram-outside": "BLOCKED" for component in NETWORKED}
FOUND = {"macos": LOOKUPS, "windows": {**LOOKUPS, **SILENT_OUTSIDE}, "linux": {}}
FINDINGS = FOUND[common.SYSTEM]


def check(records):
    """Compare with the complete list of results. A missing or unknown one stops every run."""
    listed = [item["test"].removeprefix("isolation/rights-") + (
        "-control" if item["conditions"].startswith(SCENES["open"]) else "") for item in records]
    probes.require(listed, "rights")
    return {name: (item["decision"], item["notes"]) for name, item in zip(listed, records)
            if item["decision"] != FINDINGS.get(name, "PASS")}


def forget(programs, note):
    """Windows, after a run that was killed: remove what its journal proves, name the rest."""
    starter, look = programs / "start.exe", dispatcher.registration
    # The journal is opened once. What is read and what is added is one file, whatever its
    # name leads to later.
    journal = proof.existing(note)
    try:
        made, announced = dispatcher.noted(proof.content(journal).decode("utf-8"))
        problems = []
        for name, sid in made.items():
            reason = dispatcher.forget(starter, name, sid, look)
            if reason is None:
                proof.write(journal, f"gone {name}{os.linesep}".encode())
                print(f"Removed and seen gone: {name}")
            else:
                problems.append(f"{name}: {reason}")
    finally:
        os.close(journal)
    for name in announced:
        reason = dispatcher.announced(starter, name, look)
        if reason is None:
            print(f"Nothing is registered under the name {name}")
        else:
            problems.append(f"{name}: {reason}")
    return problems


def discard(root, made):
    """Delete the directory of a run. Return a reason for everything that stays.

    `made` names every directory that the run made, by what it was right after its creation.
    A directory goes only if it is one of them and still that very directory, a file only if
    it lies in such a directory. Whatever else is found stays with all that is in it, up to
    the root, and is named. Each directory is opened and compared before anything in it goes,
    and what is in it is deleted through that open directory, so that a name cannot lead
    elsewhere. Windows has no such call: there the open directory keeps its name, and every
    object is deleted through a handle on which its number was compared.
    """
    kept = []

    def stays(path, why):
        kept.append(f"{path} {why}")
        return False

    def empty(path, above):
        """Delete one directory with what is in it. False if it stays, which was said then."""
        known = made.get(str(path))
        if known is None:
            return stays(path, "is no directory that this run made. It stays with all that is "
                               "in it")
        name = str(path) if above is None else path.name
        other = "is not the directory that this run made. It stays with all that is in it"
        opened = None
        try:
            found = proof.look(name, above)
            if found is None:
                return stays(path, "could not be deleted: FileNotFoundError")
            if not proof.plain(found):
                return stays(path, other)  # A link, for example. It is not followed.
            opened = proof.opened(name, above)
            if proof.mark(opened) != known:
                return stays(path, other)
            clean = True
            for entry in sorted(os.listdir(path if proof.WINDOWS else opened)):
                item, at = (str(path / entry), None) if proof.WINDOWS else (entry, opened)
                seen = proof.look(item, at)
                if seen is None:
                    continue
                # Under a name that the run noted, only that directory is expected.
                if str(path / entry) in made or stat.S_ISDIR(seen.st_mode):
                    clean = empty(path / entry, at) and clean
                else:
                    proof.remove(item, at, proof.mark(seen))
            if not clean:
                return False
            if proof.WINDOWS:
                os.close(opened)  # Windows deletes no directory that is held open.
                opened = None
            # The name goes only while it still leads to the directory that was emptied.
            if not proof.same(str(path), None, known) or not proof.rmdir(name, above, known):
                return stays(path, "is not the directory that was emptied. It stays")
            return True
        except proof.NotOurs:
            return stays(path, "is not the directory that was emptied. It stays")
        except OSError as error:
            return stays(path, f"could not be deleted: {type(error).__name__}")
        finally:
            if opened is not None:
                os.close(opened)
    empty(Path(root), None)
    return kept


def save(place, name, text):
    """Write a file of results into the directory that this run made. Return why not, if not.

    `place` is that directory, held open since its creation. The file is made in it and
    replaces nothing: a file that is there already under this name is not from this run. A
    directory that took the name of the first gets nothing.
    """
    try:
        place.check()
        place.create(name, text.encode("utf-8"))
    except proof.NotOurs:
        return (f"{name} was not written: {place.path} is not the directory that this run "
                "made")
    except OSError as error:
        return f"{name} was not written: {type(error).__name__}"
    return None


def disclosure(outside=OUTSIDE, resolver=RESOLVER):
    """What a complete run does on the network outside this computer, for the owner to read.

    The launcher asks after every round of every scene, and each core and each executor tries
    once in each scene.
    """
    launcher, components = len(SCENES) * len(ROUNDS), len(STORES) + len(EXECUTORS)
    total, (address, port) = launcher + components, resolver.split(":")
    return (f"A run looks up the name {outside[0]} {total + 1} times, opens {total} TCP "
            f"connections to its port {outside[1]} and sends {total} questions about the address "
            f"of that name over UDP to the public resolver {address}, port {port}. Each time "
            f"{components} come from the components of the control without a profile and "
            f"{launcher} from the launcher itself, which also looks the name up once at its "
            f"start. The {components} components under their profiles try the same three "
            "things and are expected to be stopped. Nothing is sent over the TCP connections.")


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--build", type=Path, required=True, help="directory from rights.build")
    parser.add_argument("--output", type=Path, help="new directory for the results")
    parser.add_argument("--forget", type=Path, metavar="NOTE",
                        help="Windows: remove the registrations that a killed run made, "
                             "by its journal containers.txt")
    options = parser.parse_args()
    if not dispatcher.WINDOWS and common.elevated():
        parser.error("run this as the owner, not as root")
    programs = options.build.absolute()
    if options.forget:
        if not dispatcher.WINDOWS:
            parser.error("only Windows registers anything")
        problems = forget(programs, options.forget)
        if problems:
            raise SystemExit("Not removed:\n" + "\n".join(problems))
        return
    if not options.output:
        parser.error("--output is needed")
    # Made here and held open: the results go into that very directory.
    results = proof.Directory.new(options.output)
    guard = protection(programs, secrets.token_hex(4), options.output / CONTAINERS)
    started = time.monotonic()
    print(disclosure(), flush=True)
    # macOS names its temporary directory through a link. The profile needs the real path,
    # which this gives.
    stand = Stand(programs, proof.Directory.temporary("pv-rights-"), guard)
    root = stand.root
    try:
        try:
            stand.measure()
        finally:
            left = guard.close()
            stand.problems += [f"Still registered: {item}" for item in left]
            text = table(stand.results)
            unsaved = [reason for reason in (
                save(results, "runs.json", json.dumps(stand.records, indent=1)),
                save(results, "table.md", text + "\n")) if reason]
            stand.problems += unsaved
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
        try:
            # The search must not miss an answer.
            stand.proven(stand.root)
            stand.proven(stand.root / "logs")
        except Refused as error:
            raise SystemExit(f"The answers of the components were not searched: {error}") from None
        leaked = search([stand.root / "logs"], [*stand.keys.values(), *stand.fields.values()])
        print(json.dumps(stand.records, indent=1))
        # The file of the validator lies in the open directory of the run and is written
        # through one descriptor. Its name is looked at around every start of the validator.
        for item in stand.records:
            probes.validate(item, stand.places[str(stand.root)])
    finally:
        guard.release()
        stand.close()
        kept = discard(root, stand.made)
        print("\n".join(kept))
    if kept:
        raise SystemExit("The temporary directory of the run was not deleted as a whole. What "
                         "stays is named above")
    if unsaved:
        raise SystemExit("The results were not written:\n" + "\n".join(unsaved))
    if leaked:
        raise SystemExit(f"{len(leaked)} files of answers hold a key or a field")
    if left:
        raise SystemExit(f"{len(left)} registrations of containers were not removed, or nobody "
                         f"saw them gone. See {CONTAINERS} and --forget")
    wrong = check(stand.records)
    if wrong:
        raise SystemExit("Unexpected results:\n" + "\n".join(
            f"{key}: {value}" for key, value in wrong.items()))


if __name__ == "__main__":
    main()
