"""Install and remove the Windows boundary stand. Every command needs an administrator.

`python -m windows.stand install --build DIRECTORY`
`python -m windows.stand remove`

The stand has a service under a virtual account, a privileged helper that starts the approval
window, an account for the agent and one for a stranger. A hosted runner also gets an account
that plays the owner.

The journal has a version and names every object before it is created. It only ever grows, and
each line seals the ones before it. Removal deletes an object only with proof, which it checks on
the open object itself:

- a file or directory of the stand by the volume and the file number in the journal, a file also
  by the digest of its content,
- what a program of the stand wrote, by the SID of its account. Only in directories of the stand
  and in the profile that Windows made for the account. Windows never gives a SID out again, and
  a SID that someone else holds now proves nothing,
- an account and a service by everything that they were created with, a random mark included.

Links and junctions are never followed. Before anything is deleted, all local volumes are
searched for these SIDs. What is found elsewhere is only named. Whatever stays is reported with its
full path, and then the accounts, the search program and the journal stay as well.
"""
import argparse
import contextlib
import hashlib
import json
import ntpath
from pathlib import Path
import secrets
import signal
import sys
import time
from typing import NamedTuple

JOURNAL = 1  # The format. Another number for every change, removal must never guess a key.
NAME = "journal.txt"
PROGRAMS = ("service", "raise", "window", "client", "probe", "search")
ADMINISTRATORS, SYSTEM = "S-1-5-32-544", "S-1-5-18"
FULL = "(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)"
CHANGE = "0x1301bf"  # Read, write, delete, but not the access list.
MEDIUM, HIGH = 0x2000, 0x3000
FAILED = 70  # Exit code of the stand itself.


class Failure(RuntimeError):
    """The stand cannot do what was asked. The message is for the person who runs it."""


class Info(NamedTuple):
    volume: int
    number: str
    kind: str  # file, directory or link
    owner: str


class Seen:
    """What a look at the system found, and what it could not see.

    Only an empty result without gaps means that nothing is there.
    """

    def __init__(self):
        self.found, self.gaps, self.count = {}, {}, 0


def digest(data):
    return hashlib.sha256(data).hexdigest()


def service_sid(name):
    """The SID of `NT SERVICE\\name`. Windows computes it from the name alone."""
    data = hashlib.sha1(name.upper().encode("utf-16-le")).digest()
    return "S-1-5-80-" + "-".join(str(int.from_bytes(data[index:index + 4], "little"))
                                  for index in range(0, 20, 4))


class Journal:
    """Lines of `seal record`. The seal covers the line and the seal before it."""

    def __init__(self, file):
        self.file, self.length, self.seal = file, 0, ""
        self.records = []

    @staticmethod
    def sealed(before, text):
        return digest((before + text).encode())

    def add(self, *record):
        text = json.dumps(record)
        seal = self.sealed(self.seal, text)
        line = f"{seal} {text}\n".encode()
        self.file.write(line, self.length)  # Also cuts off a line that a kill left unfinished.
        self.length, self.seal = self.length + len(line), seal
        self.records.append(record)

    def load(self, path):
        """Read every complete line. An unfinished last one announced nothing yet."""
        for line in self.file.read().split(b"\n")[:-1]:
            try:
                seal, text = line.decode().split(" ", 1)
                record = json.loads(text)
            except ValueError:
                record = seal = None
            if record is None or seal != self.sealed(self.seal, text):
                raise Failure(f"{path} was changed or damaged, so it proves nothing. Nothing was "
                              "done, everything stays")
            self.length, self.seal = self.length + len(line) + 1, seal
            self.records.append(tuple(record))
        if not self.records:
            raise Failure(f"{path} has no complete line. The installation stopped before it made "
                          f"anything else. Look at {ntpath.dirname(path)} and delete it yourself")


class Stand:
    def __init__(self, host):
        self.host, self.root = host, host.root
        self.journal = self.held = None
        self.state, self.tokens = {}, {}

    def path(self, name):
        return ntpath.join(self.root, name.replace("/", "\\")) if name else self.root

    # The journal

    def note(self, part, name, /, **values):
        self.journal.add(part, name, values)
        self.merge(part, name, values)

    def merge(self, part, name, values):
        self.state.setdefault(part, {}).setdefault(name, {}).update(values)

    def part(self, name):
        return self.state.get(name, {})

    @property
    def mark(self):
        return self.part("stand")["stand"]["mark"]

    @property
    def title(self):
        return f"Pepper Vault boundary stand {self.mark}"

    def open(self):
        """Read the journal, and check that this is the directory it was written in."""
        try:
            self.held = self.host.take(self.root)
            self.journal = Journal(self.host.take(self.path(NAME), write=True))
        except FileNotFoundError:
            self.close()
            raise Failure(self.unproven()) from None
        try:
            self.read()
        except BaseException:
            self.close()
            raise

    def read(self):
        path, file = self.path(NAME), self.journal.file
        self.journal.load(path)
        kind, name, first = self.journal.records[0]
        if (kind, name) != ("stand", "stand") or first.get("version") != JOURNAL:
            raise Failure(f"{path} is from another version of the stand. Nothing was done, "
                          "everything stays. Check out the version that installed it and use its "
                          "remove")
        for record in self.journal.records:
            self.merge(*record)
        for place, known in ((self.held.info, first["root"]), (file.info, first["journal"])):
            if [place.volume, place.number] != known:
                raise Failure(f"{self.root} is not the directory that the stand made. Nothing was "
                              "done, everything stays")

    def unproven(self):
        """Without a journal nothing shows who made these objects. Name them."""
        try:
            info = self.host.look(self.root)
        except FileNotFoundError:
            return "The stand is not installed"
        found = [self.root]
        if info.kind == "directory":
            found += [self.path(name) for name in self.host.names(self.root)]
        return "No journal proves that this is from the stand, it stays: " + ", ".join(found)

    def close(self):
        """Give up everything that is open. Never deletes anything."""
        for token in self.tokens.values():
            with contextlib.suppress(OSError):
                token.close()
        self.tokens = {}
        for file in (self.journal and self.journal.file, self.held):
            if file:
                file.close()
        self.journal = self.held = None

    # Installation

    def install(self, build, person=None):
        """Create everything. Without the token of a person an account plays the owner."""
        try:
            self.host.look(self.root)
        except FileNotFoundError:
            pass
        else:
            raise Failure(f"{self.root} exists already. Run remove first")
        mark = secrets.token_hex(4)
        self.host.make_directory(self.root, f"O:BAD:P{FULL}(A;;FRFX;;;AU)")
        self.held = self.host.take(self.root)
        try:
            file = self.host.make_file(self.path(NAME), f"O:BAD:P{FULL}(A;;FR;;;AU)")
        except BaseException:
            self.held.remove()  # Made just now. It fails if anything is in there.
            self.close()
            raise
        self.journal = Journal(file)
        try:
            self.note("stand", "stand", version=JOURNAL, mark=mark, hosted=person is None,
                      root=[self.held.info.volume, self.held.info.number],
                      journal=[file.info.volume, file.info.number])
        except BaseException:
            file.remove()
            file.close()
            self.journal = None
            self.held.remove()
            self.close()
            raise
        try:
            self.build_up(Path(build), person)
        except BaseException:
            for problem in self.remove():
                print(f"Cleanup failed: {problem}", file=sys.stderr)
            raise

    def build_up(self, build, person):
        data = {name: (build / f"pvb-{name}.exe").read_bytes() for name in PROGRAMS}
        for role in ("agent", "other") + (() if person else ("owner",)):
            self.account(role)
        if person:
            self.tokens["owner"] = person
        self.note("stand", "stand", owner=person.sid if person else self.sid("owner"))
        for role in ("agent", "other", *(() if person else ("owner",))):
            self.sign_in(role)
        for name in ("bin", "service", "agent", "owner", "work"):
            self.directory(name, self.access(name, "closed"))
        for name in PROGRAMS:
            self.file(f"bin/pvb-{name}.exe", data[name])
        for name in ("service/secret.bin", "service/service.key", "owner/note.bin"):
            self.file(name, b"synthetic " + secrets.token_hex(16).encode())
        # The search has to find this one, or its silence means nothing.
        self.file(f"witness-{self.mark}.bin", b"synthetic", f"O:{self.sid('agent')}D:P{FULL}")
        for key, account in (("raise", None), ("service", f"NT SERVICE\\{self.name('service')}")):
            self.service(key, account)
        self.configure("closed")
        self.start_service()

    def name(self, role):
        return f"pvb-{role}-{self.mark}"

    @property
    def service_sid(self):
        return service_sid(self.name("service"))

    @property
    def owner(self):
        return self.part("stand")["stand"]["owner"]

    def access(self, name, mode, wide=()):
        """The access list of a directory. In the open stand the owner may do everything."""
        who = {"service": self.service_sid, "agent": self.sid("agent"), "owner": self.owner}
        extra = "(A;OICI;FRFX;;;AU)" if name == "bin" else "(A;;FRFX;;;AU)" if name in (
            "", "work") else f"(A;OICI;{CHANGE};;;{who[name]})"
        if mode == "open":
            extra += f"(A;OICI;FA;;;{self.owner})"
        return f"D:P{FULL}{extra}"

    def account(self, role):
        name = self.name(role)
        self.note("accounts", role, name=name, sid=None)
        self.host.add_account(name, self.password(), self.title)
        found = self.host.account(name)
        self.note("accounts", role, sid=found["sid"])
        groups = self.host.groups_of(name)
        if groups:
            raise Failure(f"The new account {name} is in {sorted(groups)}")

    @staticmethod
    def password():
        """A new one for each sign-in, never written down. Every policy accepts its form."""
        return "aA1!" + secrets.token_urlsafe(32)

    def sign_in(self, role, key=None):
        """A new logon session of a stand account."""
        name, password = self.name(role), self.password()
        if self.sid(role) is None:
            raise Failure(f"{name} is not the stand's own account")
        self.host.set_password(name, password)
        profile = role == "owner"  # Its registry belongs to the measurement.
        if profile and key is None:
            self.plan_profile(self.sid(role), name)
        token = self.tokens[key or role] = self.host.logon(name, password,
                                                           profile and key is None)
        if profile and key is None:
            self.list_profile(self.sid(role))
        return token

    def directory(self, name, access):
        self.note("directories", name, number=None)
        info = self.host.make_directory(self.path(name), "O:BA" + access)
        self.note("directories", name, number=info.number)

    def file(self, name, data, access="O:BA"):
        """The number is in the journal before the first byte is in the file."""
        self.note("files", name, digest=digest(data), number=None)
        with self.host.make_file(self.path(name), access) as file:
            try:
                self.note("files", name, number=file.info.number)
                file.write(data)
            except BaseException:
                file.remove()  # Made just now by this very handle.
                raise

    def replace(self, name, data, access):
        if name in self.part("files"):
            self.remove_file(name)
        self.file(name, data, access)

    def service(self, key, account):
        name = self.name(key)
        command = f'"{self.path(f"bin/pvb-{key}.exe")}"'
        self.note("services", key, name=name, title=f"{self.title} {key}", command=command,
                  account=account or "LocalSystem")
        self.host.add_service(name, f"{self.title} {key}", command, account)

    def configure(self, mode, floor=HIGH, wide=False):
        """Protect the stand, or open it to show that the attacks work without protection."""
        for name in ("bin", "service", "agent", "owner"):
            self.host.allow(self.path(name), self.access(name, mode))
        self.host.allow(self.root, self.access("", mode))
        settings = {"checks": int(mode == "closed"), "wide": int(wide), "owner": self.owner,
                    "agent": self.sid("agent"), "service": self.service_sid,
                    "channel": f"pvb-{self.mark}", "floor": floor}
        self.readable = f"O:BAD:P{FULL}(A;;FR;;;AU)" + (
            f"(A;;FA;;;{self.owner})" if mode == "open" else "")
        self.replace("settings.txt", self.lines(settings), self.readable)
        self.admit()

    def admit(self):
        """Tell the service which logon sessions of the owner and of the agent are meant."""
        self.replace("sessions.txt", self.lines(
            {role: self.tokens[role].logon for role in ("owner", "agent")}), self.readable)

    @staticmethod
    def lines(values):
        return "".join(f"{key}={value}\n" for key, value in values.items()).encode()

    def start_service(self):
        """Windows makes a profile for the account of the service at its first start."""
        sid, name = self.service_sid, self.name("service")
        first = sid not in self.part("profiles")
        if first:
            self.plan_profile(sid, name)
        with self.own_service("service") as service:
            pid = service.start()
        if first:
            self.list_profile(sid)
        return pid

    def stop_service(self):
        with self.own_service("service") as service:
            service.stop()

    def plan_profile(self, sid, name):
        service = sid == self.service_sid
        path = ntpath.join(self.host.service_users if service else self.host.users, name)
        # Windows also draws a picture for the account and names the file after it.
        picture = ntpath.join(self.host.pictures,
                              f"NT SERVICE+{name}.dat" if service else f"{name}.dat")
        for place in (path, picture):
            with contextlib.suppress(FileNotFoundError):
                self.host.look(place)
                raise Failure(f"{place} exists already")
        self.note("profiles", sid, path=path, picture=picture, numbers=None)

    def list_profile(self, sid):
        """Note what Windows has put there. Later only these objects and those of the account
        itself count as made for the stand."""
        path, picture = (self.part("profiles")[sid][key] for key in ("path", "picture"))
        registered = self.host.profile(sid)
        if registered is None:
            self.note("profiles", sid, numbers=[])
            return
        if registered.casefold() != path.casefold():
            raise Failure(f"The profile is at {registered}, not at {path}")
        numbers, waiting = [], [path, picture]
        while waiting:
            place = waiting.pop()
            try:
                info = self.host.look(place)
                names = self.host.names(place) if info.kind == "directory" else ()
            except FileNotFoundError:
                continue  # Windows is still busy with it, and this one has gone again.
            numbers.append(info.number)
            waiting += [ntpath.join(place, name) for name in names]
        self.note("profiles", sid, numbers=numbers)

    def adopt(self, name):
        """Note what a program of the owner has just made on behalf of the stand.

        On a personal computer its owner is a person, which proves nothing. Only for a new
        directory of the stand that nobody else knows, and right after the program has ended.
        """
        with self.host.take(self.path(name)) as file:
            if file.info.kind == "link" or file.info.owner not in {self.owner, *self.accounts()}:
                raise Failure(f"{self.path(name)} is not from the measurement, it stays")
            if file.info.kind == "directory":
                self.note("directories", name, number=file.info.number)
            else:
                self.note("files", name, digest=digest(file.read()), number=file.info.number)

    def confirm(self):
        """Whether each file still holds what the stand wrote. Those in `work` come and go."""
        found = {}
        for name, known in self.part("files").items():
            if name.startswith("work/"):
                continue
            with self.host.take(self.path(name)) as file:
                found[name] = digest(file.read()) == known["digest"]
        return found

    # Proof

    def sid(self, role):
        """The SID of a stand account, or None if it may be that of someone else.

        Ask right before each use. Windows does not give a SID out again, but a restored account
        database could. Whoever holds the SID now has to have our name and our mark.
        """
        known = self.part("accounts").get(role)
        if not known or not known["sid"]:
            return None
        holder = self.host.holder(known["sid"])
        if holder is None:
            return known["sid"]  # The account is gone, so what has its SID is from the stand.
        found = self.host.account(known["name"])
        if holder != known["name"] or not found or found != {"sid": known["sid"],
                                                             "comment": self.title}:
            return None
        return known["sid"]

    def own_service(self, key):
        """Open a service of the stand. Raise if it is missing or from someone else."""
        known = self.part("services").get(key)
        service = known and self.host.service(known["name"])
        if not service:
            raise Failure(f"The service {self.name(key)} is missing")
        try:
            if service.config() != {name: known[name] for name in ("title", "command", "account")}:
                raise Failure(f"The service {known['name']} was changed or is not from the stand, "
                              "it stays")
        except BaseException:
            service.close()
            raise
        return service

    def latest(self, part, name):
        """Whether this is the last object that the journal announced.

        Only that one can exist without its number in the journal.
        """
        objects = [record[:2] for record in self.journal.records if record[0] != "stand"]
        return objects[-1] == (part, name)

    # Removal

    def remove(self):
        """Undo everything in the journal. Return the problems.

        Nothing is deleted before the search is complete. After a problem the accounts, the
        programs and the journal stay, so the command can be repeated.
        """
        if self.journal is None:
            self.open()
        problems = []

        def attempt(what, action, *arguments):
            try:
                problems.extend(action(*arguments) or ())
            except Exception as error:
                problems.append(f"{what}: {error}" if isinstance(error, Failure)
                                else f"{what}: {type(error).__name__} {error}")
        for key in ("service", "raise"):
            attempt(f"service {self.name(key)}", self.remove_service, key)
        attempt("programs of the stand accounts", self.end_processes)
        for key in [*self.tokens]:  # Closing them unloads the registry of the owner account.
            attempt(f"sign-in {key}", self.tokens.pop(key).close)
        if not problems:
            attempt("registry of the stand accounts", self.unload)
        if not problems and not self.part("stand")["stand"].get("searched"):
            attempt("search", self.search)
        if not problems:
            for sid in self.part("profiles"):
                attempt(f"profile of {sid}", self.remove_profile, sid)
            for name in reversed(self.part("directories")):
                if name != "bin":
                    attempt(self.path(name), self.remove_directory, name)
        if not problems:
            for role in self.part("accounts"):
                attempt(f"account {self.name(role)}", self.remove_account, role)
        if not problems and "bin" in self.part("directories"):
            attempt(self.path("bin"), self.remove_directory, "bin")
        if not problems:
            attempt(self.root, self.remove_rest)
        if problems:
            problems.append(f"{self.root} with its journal stays until nothing else is left, and "
                            "so do the accounts of the stand")
        self.close()
        return problems

    def remove_service(self, key):
        known = self.part("services").get(key)
        if not known:
            return
        found = self.host.service(known["name"])
        if not found:
            return
        found.close()
        with self.own_service(key) as service:
            service.stop()
            service.remove()
        for _ in range(100):  # Windows forgets it once nobody has it open any more.
            again = self.host.service(known["name"])
            if not again:
                return
            again.close()
            time.sleep(0.1)
        raise Failure("Windows still has it. Close the program that has it open, for example the "
                      "list of services")

    def accounts(self):
        """{SID: what holds it} for everything that programs of the stand ran under."""
        found = {}
        for role, known in self.part("accounts").items():
            if known["sid"]:
                if self.sid(role) is None:
                    raise Failure(f"{known['sid']} of {known['name']} belongs to someone else now, "
                                  "so its programs and files stay")
                found[known["sid"]] = known["name"]
        if "service" in self.part("services"):
            found[self.service_sid] = self.name("service")
        return found

    def end_processes(self):
        for _ in range(50):
            sids = self.accounts()
            running = self.host.processes(set(sids))
            if not running:
                return
            for pid, sid in running.items():
                self.host.end_process(pid, sid)
            time.sleep(0.1)
        raise Failure("they do not end")

    def unload(self):
        """Windows keeps the registry of a virtual account loaded after its service has ended."""
        for sid in self.part("profiles"):
            if sid in self.accounts() and self.host.hive(sid):
                try:
                    self.host.unload(sid)
                except OSError as error:
                    raise Failure(f"that of {sid} is still loaded: {error}") from None

    def search(self):
        """Look everywhere for what these accounts have left. Outside, only name it."""
        if not self.part("services"):
            return []  # The installation stopped before any program of the stand could run.
        sids, witness = self.accounts(), f"witness-{self.mark}.bin"
        seen = self.host.search(self.path("bin\\pvb-search.exe"), self.mark, sorted(sids))
        found = {path.casefold(): owner for path, owner in seen.found.items()}
        if found.get(self.path(witness).casefold()) != self.part("accounts")["agent"]["sid"]:
            return ["it does not find the witness of the stand, so it proves nothing"]
        inside = [self.root, *(known[key] for known in self.part("profiles").values()
                               for key in ("path", "picture"))]
        problems = [f"{path} is from {sids.get(owner, 'nobody of the stand')} or has its mark, "
                    "it stays" for path, owner in sorted(seen.found.items())
                    if not any(self.below(path, place) for place in inside)]
        problems += [f"{path} cannot be searched: {reason}"
                     for path, reason in sorted(seen.gaps.items())]
        if not problems:
            self.note("stand", "stand", searched=seen.count)
        return problems

    @staticmethod
    def below(path, place):
        path, place = path.casefold(), place.casefold()
        return path == place or path.startswith(place + "\\")

    def remove_profile(self, sid):
        known = self.part("profiles")[sid]
        path, registered = known["path"], self.host.profile(sid)
        if registered is not None and registered.casefold() != path.casefold():
            return [f"it is registered at {registered}, not at {path}, both stay"]
        if self.host.hive(sid):
            return ["its registry is still loaded"]
        problems = []
        if known["numbers"] is None:
            for place in (path, known["picture"]):
                with contextlib.suppress(FileNotFoundError):
                    self.host.look(place)
                    problems.append(f"{place} stays. The installation stopped while Windows was "
                                    "making this profile, so nothing shows which files are from "
                                    "Windows. Look at it and delete it yourself, then repeat the "
                                    "removal")
            if problems:
                return problems
        numbers = set(known["numbers"] or ())
        problems += self.clear(path, {sid} & set(self.accounts()), numbers)
        problems += self.clear(known["picture"], set(), numbers)
        if not problems and registered is not None:
            self.host.forget_profile(sid)
        return problems

    def clear(self, path, sids, numbers):
        """Delete a file or a directory. Return a reason for each path that stays.

        An object goes if its number is known or if its owner is one of these accounts.
        """
        try:
            with self.host.take(path) as held:
                if held.info.volume != self.held.info.volume:
                    return [f"{path} is on another volume, it stays"]
                problems = []
                if held.info.kind == "directory":  # A link has another kind and is not entered.
                    for name in self.host.names(path):
                        problems += self.clear(ntpath.join(path, name), sids, numbers)
                if held.info.number not in numbers and held.info.owner not in sids:
                    return problems + [f"{path} is not from the stand, it stays"]
                if not problems:
                    held.remove()
                return problems
        except FileNotFoundError:
            return []
        except OSError as error:
            return [f"{path}: {error}, it stays"]

    def remove_directory(self, name):
        path, known = self.path(name), self.part("directories")[name]
        try:
            held = self.host.take(path)
        except FileNotFoundError:
            return []
        with held:
            fresh = known["number"] is None and self.latest("directories", name)
            if held.info.volume != self.held.info.volume or held.info.kind != "directory" or (
                    held.info.number != known["number"] and not fresh):
                return [f"{path} is not the directory that the stand made, it stays"]
            problems, sids = [], set(self.accounts())
            for entry in self.host.names(path):
                inner = f"{name}/{entry}"
                if inner in self.part("files"):
                    try:
                        self.remove_file(inner)
                    except (Failure, OSError) as error:
                        problems.append(str(error))
                elif inner not in self.part("directories"):  # Those were named already.
                    problems += self.clear(ntpath.join(path, entry), sids, set())
            if not problems:
                held.remove()
            return problems

    def remove_file(self, name):
        """Delete one file that the stand wrote, if it is the same one with the same content."""
        path, known = self.path(name), self.part("files")[name]
        try:
            held = self.host.take(path)
        except FileNotFoundError:
            return
        with held:
            fresh = known["number"] is None and self.latest("files", name)
            if held.info.volume != self.held.info.volume or held.info.kind != "file" or (
                    held.info.number != known["number"] and not fresh):
                raise Failure(f"{path} is not the file that the stand made, it stays")
            data = held.read()
            if data and digest(data) != known["digest"]:  # An empty one was never finished.
                raise Failure(f"{path} was changed or not completely written, it stays")
            held.remove()

    def remove_account(self, role):
        known = self.part("accounts")[role]
        if known["sid"] and self.host.holder(known["sid"]) not in (None, known["name"]):
            raise Failure("it has another name now, it stays")
        found = self.host.account(known["name"])
        if found is None:
            return
        if found["comment"] != self.title or known["sid"] not in (None, found["sid"]):
            raise Failure("it is not the stand's own account, it stays")
        self.host.delete_account(known["name"])

    def remove_rest(self):
        """The files next to the journal, then the journal, then the directory."""
        problems = []
        for name in self.host.names(self.root):
            if name == NAME:
                continue
            try:
                if name not in self.part("files"):
                    raise Failure(f"{self.path(name)} is not from the stand, it stays")
                self.remove_file(name)
            except (Failure, OSError) as error:
                problems.append(str(error))
        if problems:
            return problems
        self.journal.file.remove()
        self.journal.file.close()
        self.journal = None
        self.held.remove()
        return []


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    actions = parser.add_subparsers(dest="action", required=True)
    install = actions.add_parser("install")
    install.add_argument("--build", type=Path, required=True, help="directory from windows/build")
    actions.add_parser("remove")
    options = parser.parse_args()
    if sys.platform != "win32":
        parser.error("this needs Windows")
    from windows import system
    if not system.elevated():
        parser.error("run this as an administrator")
    signal.signal(signal.SIGBREAK, lambda *_: sys.exit(1))  # Unwind, so it is undone.
    host = system.Host()
    stand = Stand(host)
    try:
        host.prepare()
        if options.action == "install":
            stand.install(options.build, host.person())
            print(f"Installed in {stand.root}")
            return 0
        problems = stand.remove()
        for problem in problems:
            print(f"Not removed: {problem}", file=sys.stderr)
        return 1 if problems else 0
    except (Failure, OSError) as error:
        print(error, file=sys.stderr)
        return FAILED
    finally:
        stand.close()


if __name__ == "__main__":
    sys.exit(main())
