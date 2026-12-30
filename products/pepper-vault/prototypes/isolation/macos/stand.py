"""Install, use and remove the macOS boundary stand. Every command needs root.

`sudo python3 -m macos.stand install --build DIRECTORY [--mode open]`
`sudo python3 -m macos.stand remove`

The protected stand has a service account and an agent account. The open one creates no account
and runs everything as the owner, to show that the attacks work without the boundary.

The journal names every object before it is created. Removal deletes an object only with proof:

- a file by its digest in the journal,
- a directory of the stand by the volume and the number that it had right after its creation.
  They are compared on the open directory, before its rights, its owner or its content change.
  This holds for every command, not only for removal: `install`, `exec` and `expect` create,
  replace and delete files only through a directory that was opened and compared like this,
- an account by the GUID and the number that the stand gave it,
- what a stand account wrote by its number, which no other account has now. This counts only on
  the volume of the stand, in a place that was searched completely before the installation, and
  for an object that is not older than the stand,
- a job by its definition, a file with its digest in the journal.

Without a journal there is no proof, and nothing is deleted. Whatever stays is reported with its
full path. The accounts and the journal go last, and only if nothing else is left.
"""
import argparse
import contextlib
import hashlib
import json
import os
from pathlib import Path
import plistlib
import re
import secrets
import signal
import stat
import subprocess
import sys
import time
import uuid

import proof

SERVICE_LABEL, AGENT_LABEL = "local.pv-boundary.service", "local.pv-boundary.agent"
CHANNELS = (SERVICE_LABEL + ".agent", SERVICE_LABEL + ".approval")
SERVICE_USER, AGENT_USER = "pvboundary_service", "pvboundary_agent"
# Each account gets the first number from here on that nothing uses.
NUMBERS = {SERVICE_USER: range(400, 499), AGENT_USER: range(700, 799)}
JOURNAL = 5  # The format. Another number for every change, removal must never guess a key.
OUTPUT = ("io/out", "io/err", "io/status")
PROGRAMS = {"service": "{mode}/service", "window": "{mode}/window", "client": "common/client",
            "probe": "common/probe", "target": "common/target", "job": "common/job",
            "forged-client": "common/forged-client", "forged-window": "common/forged-window"}
# macOS gives home directories to the group staff, so its members may enter those of others.
FORBIDDEN_GROUPS = {"wheel", "admin", "staff", "_developer"}
FAILED = 70  # Exit code of the stand itself, to tell it from that of a command of the agent.
MISMATCH = 79  # Exit code of `bin/job`: its directory or a file is not what the stand made.
UNCONFIRMED = ("The journal announced it, but does not show that the stand made it. It may be from "
               "somebody else, so it stays")
# What the owner does with a list of what stays. Nothing in it is for the owner to judge.
SEND = ("Do not delete it yourself. Send these lines to whoever asked you to run the stand, and "
        "run `remove` again when you are told to")
NOFOLLOW = getattr(os, "O_NOFOLLOW", 0)


class Failure(RuntimeError):
    """The stand cannot do what was asked. The message is for the person who runs it."""


class Seen:
    """What a look at the system found, and what it could not see.

    Only an empty result without gaps means that nothing is there. Every search returns both in
    this one object, so that a gap gets as far as the result does.
    """

    def __init__(self):
        self.found = {}
        self.gaps = {}  # The reason for each path.
        self.vaults = set()  # Not a gap, see Host.vault.

    def add(self, other):
        self.found.update(other.found)
        self.gaps.update(other.gaps)
        self.vaults |= other.vaults
        return self


class Host:
    """The system calls and places of the stand. Tests replace them."""

    root = Path("/Library/PvBoundaryStand")
    daemons = Path("/Library/LaunchDaemons")
    folders = Path("/private/var/folders")
    shared = (Path("/private/tmp"), Path("/private/var/tmp"), Path("/") / "Users" / "Shared")
    pause = 0.1

    def run(self, *command, timeout=60, check=True):
        answer = subprocess.run(command, capture_output=True, text=True, errors="replace",
                                stdin=subprocess.DEVNULL, timeout=timeout)
        if check and answer.returncode:
            raise Failure(f"{Path(command[0]).name} {command[1]} failed with code "
                          f"{answer.returncode}: {answer.stderr.strip()[-300:]}")
        return answer

    def own(self, target, uid, gid, path=None):
        """Give an open object to an account. The path only tells a test which one it is."""
        os.fchown(target, uid, gid)

    def identity(self, descriptor, path=None):
        """The volume and the number of an open object. Its name can lead elsewhere later."""
        info = os.fstat(descriptor)
        return [info.st_dev, info.st_ino]

    # Looking at files

    def look(self, path, at=None):
        """The object under this name itself. With `at`, its last name in that open directory."""
        return os.lstat(path) if at is None else os.lstat(Path(path).name, dir_fd=at)

    def gone(self, path):
        """Whether the system says so. An error is no such answer."""
        try:
            self.look(path)
        except FileNotFoundError:
            return True
        except OSError:
            pass
        return False

    def miss(self, seen, path, reason):
        """Note what could not be read. Files come and go, so one that is gone is no gap."""
        if self.gone(path):
            return
        if self.vault(path):
            seen.vaults.add(str(path))
        else:
            seen.gaps[str(path)] = str(getattr(reason, "strerror", None) or reason)

    def entries(self, directory):
        """Look at each entry of a directory by itself, so that one cannot hide the others."""
        seen = Seen()
        try:
            names = os.listdir(directory)
        except OSError as error:
            self.miss(seen, directory, error)
            return seen
        for name in names:
            path = os.path.join(directory, name)
            try:
                seen.found[path] = self.look(path)
            except OSError as error:
                self.miss(seen, path, error)
        return seen

    def tree(self, directory, depth=None):
        """Look at everything below a directory on the same volume, down to this depth."""
        seen = Seen()
        try:
            device = self.look(directory).st_dev
        except OSError as error:
            self.miss(seen, directory, error)
            return seen
        waiting = [(str(directory), 1)]
        while waiting:
            path, level = waiting.pop()
            here = self.entries(path)
            seen.add(here)
            if level != depth:
                waiting += [(name, level + 1) for name, info in here.found.items()
                            if stat.S_ISDIR(info.st_mode) and info.st_dev == device]
        return seen

    def vault(self, path):
        """Whether macOS keeps this directory from every program without an entitlement of Apple.

        UF_DATAVAULT in sys/stat.h. Neither root nor a stand account can put anything there.
        """
        try:
            return bool(getattr(os.lstat(path), "st_flags", 0) & 0x80)
        except OSError:
            return False

    def kill(self, pid):
        os.kill(pid, signal.SIGKILL)

    # Accounts, in the local directory only

    def values(self, kind, key):
        """Return {name: value or None} for one key of all local Users or Groups."""
        lines = self.run("/usr/bin/dscl", ".", "-list", f"/{kind}", key).stdout.splitlines()
        parts = [line.rsplit(None, 1) for line in lines if line.strip()]
        return {part[0].strip(): part[1] if part[1:] else None for part in parts}

    def accounts(self, kind):
        """Return {name: number}. An unfinished record has None."""
        key = {"Users": "UniqueID", "Groups": "PrimaryGroupID"}[kind]
        return {name: value and int(value) for name, value in self.values(kind, key).items()}

    def guid(self, kind, name):
        answer = self.run("/usr/bin/dscl", ".", "-read", f"/{kind}/{name}", "GeneratedUID",
                          check=False)
        # An error is no proof that the record is missing, so the list has to agree.
        if (answer.returncode and "eDSRecordNotFound" not in answer.stdout + answer.stderr
                and name in self.accounts(kind)):
            raise Failure(f"cannot read {kind}/{name}: {answer.stderr.strip()[-300:]}")
        found = re.search(r"GeneratedUID:\s*(\S+)", answer.stdout)
        return found and found[1]

    def set_record(self, kind, name, key, value):
        self.run("/usr/bin/dscl", ".", "-create", f"/{kind}/{name}", key, value)

    def delete_record(self, kind, name):
        self.run("/usr/bin/dscl", ".", "-delete", f"/{kind}/{name}")

    def groups_of(self, name):
        return set(self.run("/usr/bin/id", "-Gn", name).stdout.split())

    def empty_password_works(self, name):
        return not self.run("/usr/bin/dscl", ".", "-authonly", name, "", check=False).returncode

    def processes(self, uid):
        """PIDs whose effective or real account is this one."""
        lines = self.run("/bin/ps", "-A", "-o", "pid=,uid=,ruid=").stdout.splitlines()
        return [int(pid) for pid, *owners in map(str.split, lines) if str(uid) in owners]

    # launchd

    def job(self, target):
        """Return the file that defines a loaded job, or None if launchd does not have it."""
        answer = self.run("/bin/launchctl", "print", target, check=False)
        if not answer.returncode:
            found = re.search(r"^\s*path = (.+)$", answer.stdout, re.M)
            return found[1] if found else "unknown"
        if answer.returncode != 113 and (
                "Could not find service" not in answer.stdout + answer.stderr):
            raise Failure(f"launchd did not tell whether it has {target}, "
                          f"code {answer.returncode}")
        return None

    def loaded(self, target):
        return self.job(target) is not None

    def ended(self, target):
        """Return the exit code of a job that has run and stopped, otherwise None."""
        text = self.run("/bin/launchctl", "print", target, check=False).stdout
        found = re.search(r"^\s*last exit code = (.+)$", text, re.M)
        running = re.search(r"^\s*state = running$", text, re.M)
        return found[1] if found and not running and "never" not in found[1] else None

    def end_helpers(self, uid):
        """Ask launchd to stop what macOS runs for every account that was active.

        Afterwards launchd still answers for the domain, but it does so for any number, even one
        that nobody ever used. Only the processes tell whether something is left.
        """
        self.run("/bin/launchctl", "bootout", f"user/{uid}", check=False)

    def load(self, plist):
        self.run("/bin/launchctl", "bootstrap", "system", str(plist))

    def unload(self, target):
        """Stop a job and wait until launchd has forgotten it."""
        self.run("/bin/launchctl", "bootout", target, check=False)
        for _ in range(100):
            with contextlib.suppress(Failure):  # No answer while the job is ending.
                if not self.loaded(target):
                    return
            time.sleep(0.1)
        raise Failure(f"launchd still has {target}")

    def requirement(self, program):
        """Pin the exact code. An ad hoc signature has no other stable property."""
        text = self.run("/usr/bin/codesign", "-d", "-vvv", str(program)).stderr
        name = re.search(r"^Identifier=([\w.-]+)$", text, re.M)
        code = re.search(r"^CDHash=([0-9a-f]{40})$", text, re.M)
        if not name or not code:
            raise Failure(f"no usable signature on {program.name}")
        return f'identifier "{name[1]}" and cdhash H"{code[1]}"'


def digest(data):
    return hashlib.sha256(data).hexdigest()


def sealed(journal):
    """The journal as bytes that show whether they are complete and unchanged."""
    seal = digest(json.dumps(journal).encode())
    return json.dumps({**journal, "seal": seal}, indent=1).encode()


def unsealed(data):
    """Return the journal in these bytes, or None if they are incomplete or were changed."""
    try:
        journal = json.loads(data)
        seal = journal.pop("seal")
    except (ValueError, KeyError, TypeError, AttributeError):
        return None
    return journal if seal == digest(json.dumps(journal).encode()) else None


class Stand:
    def __init__(self, host):
        self.host, self.root = host, host.root
        self.journal_path = self.root / "journal.json"
        self.daemon = host.daemons / f"{SERVICE_LABEL}.plist"
        self.journal = {}

    # The journal

    def save(self):
        """Replace the journal as a whole. What it replaces has to be the journal of this stand."""
        with self.inside() as root:
            self.remove_draft(root)
            old = self.own_journal(root)
            made, new = [], None
            try:
                # Every version of the journal names its own volume and number, read from the
                # descriptor of its creation. A copy of it, byte for byte, is another file
                # and proves nothing.
                new = self.create(self.root / "journal.new", b"", 0o644, at=root, keep=True,
                                  noted=made.append)
                self.journal["self"] = made[0]
                proof.write(new, sealed(self.journal))
                os.fsync(new)
                # Both are looked at right before the name changes hands. Without an old
                # journal the name has to be free.
                proof.replace("journal.new", self.journal_path.name, root, new, old)
            except proof.NotOurs:
                raise Failure(f"{self.journal_path} or its draft was replaced while the stand "
                              "wrote it. Both stay as they are") from None
            except Exception:
                # A part of a journal would look like a foreign file. Only that very draft.
                if made:
                    with contextlib.suppress(OSError, proof.NotOurs):
                        proof.unlink("journal.new", root, made[0])
                raise
            finally:
                for descriptor in (old, new):
                    if descriptor is not None:
                        os.close(descriptor)

    def own_journal(self, root):
        """Open the journal in this directory. None if there is none yet.

        Another file under its name is neither replaced nor deleted.
        """
        try:
            descriptor = os.open(self.journal_path.name, os.O_RDONLY | NOFOLLOW | os.O_NONBLOCK,
                                 dir_fd=root)
        except FileNotFoundError:
            return None
        except OSError as error:
            raise Failure(f"{self.journal_path} cannot be opened: {error.strerror}. It stays as "
                          "it is") from None
        try:
            journal = self.whole(descriptor)
        except OSError:
            journal = None
        if not journal or journal.get("id") != self.journal.get("id"):
            os.close(descriptor)
            raise Failure(f"{self.journal_path} is not the journal of this stand. It stays as it "
                          "is")
        return descriptor

    def whole(self, descriptor):
        """The journal in an open file, if that very file is one that the stand wrote.

        It is complete and unchanged, and it names the volume and number of the file that
        holds it. None otherwise: the same bytes in another file are a copy.
        """
        if not stat.S_ISREG(os.fstat(descriptor).st_mode):
            return None
        journal = unsealed(self.read(descriptor))
        return journal if journal and journal.get("self") == proof.mark(descriptor) else None

    @staticmethod
    def same(name, at, descriptor):
        """Whether a name still leads to the very object that this descriptor holds open.

        Asked right before a name is deleted or replaced. With `at`, the name is looked up in
        that open directory.
        """
        return proof.same(name, at, descriptor)

    def load(self):
        try:
            with self.opened(self.root) as root:
                found = self.host.identity(root, self.root)
                with open(os.open(self.journal_path.name, os.O_RDONLY | NOFOLLOW | os.O_NONBLOCK,
                                  dir_fd=root), "rb") as source:
                    data, written = source.read(), proof.mark(source.fileno())
        except FileNotFoundError:
            raise Failure("The stand is not installed") from None
        except OSError as error:
            raise Failure(f"{self.root} or its journal cannot be opened: {error.strerror}. "
                          "Nothing was done, everything stays") from None
        journal = unsealed(data)
        if journal is None:
            raise Failure(f"{self.journal_path} is damaged, was changed or is from an early "
                          "version of the stand, so it proves nothing. "
                          f"Nothing was done, {self.root} stays")
        if journal.get("version") != JOURNAL:
            raise Failure(f"{self.journal_path} is from another version of the stand. Nothing was "
                          "done, everything stays. Check out the version that installed it and "
                          "use its remove")
        if journal.get("self") != written:
            raise Failure(f"{self.journal_path} is not the file that the stand wrote: it names "
                          "the volume and number of another file, so it is a copy and proves "
                          f"nothing. Nothing was done, {self.root} stays")
        if journal.get("root") != found:
            raise Failure(f"{self.root} is not the directory that the stand made. Nothing was "
                          "done, everything stays")
        self.journal = journal
        return journal

    @staticmethod
    @contextlib.contextmanager
    def opened(path, at=None):
        """A directory itself, never what a link in its place leads to."""
        descriptor = os.open(path, os.O_RDONLY | os.O_DIRECTORY | NOFOLLOW, dir_fd=at)
        try:
            yield descriptor
        finally:
            os.close(descriptor)

    @contextlib.contextmanager
    def inside(self, name=None):
        """Open the directory of the stand, or one inside it, to change what is in it.

        A name can lead to another directory since the stand made its own. So every command
        that creates, replaces or deletes anything compares the open directory with the
        journal first, and then works through this descriptor and never through the name.
        Another directory under the name is not changed at all.
        """
        with self.opened(self.root) as root:
            if self.host.identity(root, self.root) != self.journal.get("root"):
                raise Failure(f"{self.root} is not the directory that the stand made. Nothing in "
                              "it was changed")
            if name is None:
                yield root
                return
            path, known = self.root / name, self.journal["directories"].get(name)
            try:
                descriptor = os.open(name, os.O_RDONLY | os.O_DIRECTORY | NOFOLLOW, dir_fd=root)
            except OSError as error:
                raise Failure(f"{path} is not the directory that the stand made: "
                              f"{error.strerror}. Nothing in it was changed") from None
            try:
                if (not known or known["identity"] is None
                        or self.host.identity(descriptor, path) != known["identity"]):
                    raise Failure(f"{path} is not the directory that the stand made. Nothing in "
                                  "it was changed")
                yield descriptor
            finally:
                os.close(descriptor)

    def held(self, name):
        """`inside` for the directory that holds this file of the stand, and its last name."""
        parent = Path(name).parent
        return self.inside(None if parent == Path(".") else str(parent)), Path(name).name

    def remove_draft(self, root):
        """Delete a draft of the journal that a killed process left.

        Only a complete one of this very stand shows where it came from.
        """
        draft = self.root / "journal.new"
        try:
            descriptor = os.open(draft.name, os.O_RDONLY | NOFOLLOW | os.O_NONBLOCK, dir_fd=root)
        except FileNotFoundError:
            return
        with open(descriptor, "rb") as source:
            journal = self.whole(descriptor)
            if not journal or journal.get("id") != self.journal["id"]:
                raise Failure(f"{draft} is incomplete or not from the stand, it stays")
            try:
                proof.unlink(draft.name, root, descriptor)
            except proof.NotOurs:
                raise Failure(f"{draft} was replaced while the stand looked at it, it "
                              "stays") from None

    def note(self, part, name, value):
        self.journal[part][name] = value
        self.save()

    # Installation

    def leftovers(self):
        """Everything that already has a name of the stand, whoever made it."""
        found = [str(path) for path in (self.root, self.daemon) if not self.host.gone(path)]
        for kind in ("Users", "Groups"):
            found += [f"{kind}/{name}" for name in (SERVICE_USER, AGENT_USER)
                      if name in self.host.accounts(kind)]
        return found + [label for label in (SERVICE_LABEL, AGENT_LABEL)
                        if self.host.loaded(f"system/{label}")]

    def install(self, build, mode, owner, forged_service=False):
        if owner < 500:
            raise Failure("Run this through sudo from the account of the owner")
        found = self.leftovers()
        if found:
            raise Failure("Already there, remove it first: " + ", ".join(found))
        try:
            root = proof.make(str(self.root), 0o755)
        except FileExistsError:
            raise
        except (OSError, proof.NotOurs) as error:
            raise Failure(f"{self.root} is not the directory that was just made: "
                          f"{getattr(error, 'strerror', error)}. It stays") from None
        try:
            self.journal = {
                "version": JOURNAL, "id": str(uuid.uuid4()), "mode": mode, "owner": owner,
                "root": self.host.identity(root, self.root), "accounts": {},
                "directories": {}, "files": {}, "daemon": None, "agent": None,
                "searched": [], "unsearched": [], "expected": {}}
            self.save()
        except BaseException:
            # Made just now. Only that very directory goes, and only if nothing is in it.
            with contextlib.suppress(proof.NotOurs):
                proof.rmdir(str(self.root), None, root)
            raise
        finally:
            os.close(root)
        try:
            self.build_up(Path(build), mode, owner, forged_service)
        except BaseException:
            for problem in self.remove():
                print(f"Cleanup failed: {problem}", file=sys.stderr)
            raise

    def build_up(self, build, mode, owner, forged_service):
        if mode == "closed":
            before = self.search()
            self.journal["searched"] = [str(place) for place in self.places()]
            self.journal["unsearched"] = sorted({*before.gaps, *before.vaults})
            self.save()
            used = {number for info in before.found.values()
                    for number in (info.st_uid, info.st_gid)}
            service, agent = (self.account(name, used) for name in (SERVICE_USER, AGENT_USER))
            programs = 0
        else:
            service = agent = programs = owner
        self.directory("bin", programs, 0o755)
        self.directory("service", service, 0o700)
        self.directory("agent", agent, 0o700)
        self.directory("io", 0, 0o755)
        self.directory("owner", owner, 0o750, group=20)  # Like a home directory of macOS.
        for name, source in PROGRAMS.items():
            self.file(f"bin/{name}", (build / source.format(mode=mode)).read_bytes(), programs,
                      0o755)
        pins = {key: self.host.requirement(self.root / "bin" / name)
                for key, name in (("Client", "client"), ("Window", "window"),
                                  ("Daemon", "service"))}
        if forged_service:  # The same source, but not the code that the settings name.
            self.replace("bin/service", (build / "open/service").read_bytes())
        self.file("config.plist", plistlib.dumps(
            {"Checks": mode == "closed", "Owner": owner, "Agent": agent, "Service": service,
             **pins}), programs, 0o644)
        for name in ("service/secret.bin", "service/service.key"):
            self.file(name, b"synthetic " + secrets.token_hex(16).encode(), service, 0o600)
        self.file("owner/note.bin", b"synthetic " + secrets.token_hex(16).encode(), owner, 0o640,
                  group=20)
        plist = plistlib.dumps({
            "Label": SERVICE_LABEL, "ProgramArguments": [str(self.root / "bin/service")],
            "UserName": SERVICE_USER if mode == "closed" else self.name_of(owner),
            "MachServices": dict.fromkeys(CHANNELS, True), "RunAtLoad": True})
        self.journal["daemon"] = {"digest": digest(plist), "mark": None}
        self.save()
        self.create(self.daemon, plist, 0o644, noted=lambda made: self.made("daemon", made))
        self.host.load(self.daemon)

    def name_of(self, uid):
        for name, number in self.host.accounts("Users").items():
            if number == uid:
                return name
        raise Failure("The owner has no local account")

    def places(self):
        return (self.host.folders, *self.host.shared)

    def search(self):
        """Look at all places that removal cleans by number, before the installation and then.

        A removed account leaves files behind, and macOS gives its number away again. So a
        number proves something only if it owned nothing here before the installation. Another
        volume that is mounted in a place, or as a place, is a gap both times.
        """
        seen, volume = Seen(), self.host.look(self.root).st_dev
        for place in self.places():
            try:
                same = self.host.look(place).st_dev == volume
            except OSError as error:
                self.host.miss(seen, place, error)
                continue
            if not same:
                seen.gaps[str(place)] = "another volume is mounted there"
                continue
            part = self.host.tree(place)
            part.gaps.update({path: "another volume is mounted there"
                              for path, info in part.found.items() if info.st_dev != volume})
            seen.add(part)
        return seen

    def doubt(self, path, info):
        """Why an object may not be from the stand, although it has the number, or None."""
        root, above = self.host.look(self.root), {str(path), *map(str, path.parents)}
        if info.st_dev != root.st_dev:
            return "is on another volume"
        if str(self.root) not in above and (above.isdisjoint(self.journal["searched"])
                                            or not above.isdisjoint(self.journal["unsearched"])):
            return "was not searched before the installation"
        # For example moved here from a place that nobody searched.
        return "is older than the stand" if info.st_birthtime < root.st_birthtime else None

    def number(self, name):
        """Return the number of a stand account, or None if it may be that of someone else.

        The live record needs the GUID and the number of the journal, and no other record may
        have this number. Ask right before each use of the number.
        """
        account = self.journal["accounts"].get(name)
        if not account:
            return None
        holders = [other for other, number in self.host.accounts("Users").items()
                   if number == account["number"]]
        if holders != [name] or self.host.guid("Users", name) != account["Users"]:
            return None
        return account["number"]

    def account(self, name, used):
        """Create a group and a user of the same number. Nobody can log in as this user."""
        used = used.union(*(self.host.accounts(kind).values() for kind in ("Users", "Groups")))
        number = next((number for number in NUMBERS[name]
                       if number not in used and not self.host.processes(number)), None)
        if number is None:
            raise Failure(f"No free number for {name}")
        guids = {kind: str(uuid.uuid4()).upper() for kind in ("Groups", "Users")}
        self.note("accounts", name, {"number": number, **guids})
        for kind in ("Groups", "Users"):
            # The record starts with our own GUID, so it can always be told from another one.
            self.host.set_record(kind, name, "GeneratedUID", guids[kind])
            if self.host.guid(kind, name) != guids[kind]:
                raise Failure(f"The new record {kind}/{name} has another GUID")
        self.host.set_record("Groups", name, "PrimaryGroupID", str(number))
        self.host.set_record("Groups", name, "Password", "*")
        home = self.root / ("agent" if name == AGENT_USER else "service")
        for key, value in (("Password", "*"), ("UniqueID", str(number)),
                           ("PrimaryGroupID", str(number)), ("NFSHomeDirectory", str(home)),
                           ("RealName", "Pepper Vault boundary stand"), ("IsHidden", "1"),
                           ("UserShell", "/bin/zsh" if name == AGENT_USER else "/usr/bin/false")):
            self.host.set_record("Users", name, key, value)
        for _ in range(100):  # The directory service answers with a delay.
            with contextlib.suppress(Failure):
                groups = self.host.groups_of(name)
                break
            time.sleep(0.1)
        else:
            raise Failure(f"macOS does not know {name}")
        if groups & FORBIDDEN_GROUPS:
            raise Failure(f"{name} is in {sorted(groups & FORBIDDEN_GROUPS)}")
        if self.host.empty_password_works(name):
            raise Failure(f"{name} can log in without a password")
        return number

    def directory(self, name, uid, mode, group=None):
        """Make a directory and note which one it is, before it gets its owner and its rights.

        A name can lead to another directory later. Removal touches only the one noted here.
        """
        self.note("directories", name, {"owner": uid, "identity": None})
        path = self.root / name
        with self.inside() as root:
            try:
                descriptor = proof.make(name, 0o700, root)
            except proof.NotOurs:
                raise Failure(f"{path} is not the directory that was just made. It "
                              "stays") from None
            try:
                self.note("directories", name,
                          {"owner": uid, "identity": self.host.identity(descriptor, path)})
                self.host.own(descriptor, uid, self.group(uid) if group is None else group, path)
                os.fchmod(descriptor, mode)
            finally:
                os.close(descriptor)

    def group(self, uid):
        """The group of a stand account has the same number. Everyone else keeps to wheel."""
        numbers = {account["number"] for account in self.journal["accounts"].values()}
        return uid if uid in numbers else 0

    @staticmethod
    def create(path, data, mode, own=None, at=None, keep=False, noted=None):
        """Write a new file. Its rights and its owner are set on the file that was made here.

        Its directory may belong to an account that could put another object under the name.
        With `at`, the open directory that was proven to be the one of the stand, only the
        last name of the path is used. With `keep`, return a descriptor of the new file for
        reading: as long as it is open, no other file can get the number of this one.
        `noted` gets the volume and number of the new file, before its first byte.
        """
        target = str(path) if at is None else path.name
        made = proof.create(target, data, mode, at, own, keep=True, read=True, noted=noted)
        if keep:
            if proof.same(target, at, made):
                return made
            os.close(made)
            raise Failure(f"{path} was replaced while the stand made it. What is under this "
                          "name now stays")
        os.close(made)
        return None

    def file(self, name, data, uid, mode, group=None):
        """Write a file of the stand, and note which one it is.

        The journal announces it first. As soon as the file is there, before its first byte,
        the journal has its volume and number: removal deletes that very file and no other
        one, whatever it holds.
        """
        wanted = {"digest": digest(data), "mark": None}
        self.note("files", name, wanted)
        path, gid = self.root / name, self.group(uid) if group is None else group
        directory, _ = self.held(name)
        with directory as at:
            self.create(path, data, mode,
                        lambda descriptor: self.host.own(descriptor, uid, gid, path), at,
                        noted=lambda made: self.note("files", name, {**wanted, "mark": made}))

    def made(self, job, mark):
        """Note the volume and number of the definition of a job, right after its creation."""
        self.journal[job] = {**self.journal[job], "mark": mark}
        self.save()

    def written(self, path, wanted, at=None):
        """Whether a name leads to the file that the stand wrote under it, unchanged.

        `wanted` is what the journal has: the volume and number from the creation of the
        file, and the digest of its bytes. The same bytes in another file are not it.
        """
        try:
            descriptor = os.open(str(path) if at is None else path.name,
                                 os.O_RDONLY | NOFOLLOW | os.O_NONBLOCK, dir_fd=at)
        except OSError:
            return False
        try:
            return (stat.S_ISREG(os.fstat(descriptor).st_mode)
                    and proof.mark(descriptor) == wanted["mark"]
                    and digest(self.read(descriptor)) == wanted["digest"])
        finally:
            os.close(descriptor)

    def replace(self, name, data):
        directory, _ = self.held(name)
        with directory as at:
            self.remove_file(self.root / name, at)
        self.file(name, data, 0, 0o755)

    @staticmethod
    def discard(name, at, made):
        """Delete a file that this very call created, if the name still leads to it.

        `made` is the descriptor that `create` kept. Another file under the name stays.
        """
        try:
            proof.unlink(name, at, made)
        except proof.NotOurs:
            pass
        finally:
            os.close(made)

    # A command of the agent

    def execute(self, command, directory, timeout):
        """Run a command as the agent in its own launchd job and audit session.

        `sudo -u` would leave it in the login session of the owner, clipboard included.
        """
        self.load()
        number = self.number(AGENT_USER)
        if number is None:
            raise Failure("The stand has no agent account of its own. The open one never has")
        if self.host.loaded(f"system/{AGENT_LABEL}"):
            raise Failure("Another command of the agent is running")
        output = {Path(name).name: self.root / name for name in OUTPUT}
        plist = self.root / "agent.plist"
        # Both stay open and proven for the whole command. Nothing below goes by a name alone.
        with self.inside() as root, self.inside("io") as io:
            places = [*((path, io) for path in output.values()), (plist, root)]
            for path, at in places:  # Left by a command that was killed.
                try:
                    os.lstat(path.name, dir_fd=at)
                except FileNotFoundError:
                    continue
                self.remove_file(path, at)
            deadline, status, made = time.monotonic() + timeout, "", []
            try:
                for path in output.values():
                    made.append((path.name, io, self.create(
                        path, b"", 0o600, lambda descriptor, path=path: self.host.own(
                            descriptor, number, number, path), io, True)))
                mine = {name: descriptor for name, _, descriptor in made}
                # launchd and a shell would open the output by its paths, and a path can lead
                # elsewhere by the time the job starts. So the job names no output at all. It
                # starts `bin/job`, which opens the directory and the files itself and starts
                # the command only if they are the very ones that are open here.
                job = plistlib.dumps({
                    "Label": AGENT_LABEL, "UserName": AGENT_USER, "GroupName": AGENT_USER,
                    "SessionCreate": True, "RunAtLoad": True,
                    "WorkingDirectory": str(directory),
                    "EnvironmentVariables": {
                        "HOME": str(self.root / "agent"), "USER": AGENT_USER,
                        "LOGNAME": AGENT_USER, "PYTHONUTF8": "1",
                        "PATH": "/usr/bin:/bin:/usr/sbin:/sbin"},
                    "ProgramArguments": [
                        str(self.root / "bin/job"), str(self.root / "io"), self.mark(io),
                        *(self.mark(mine[name]) for name in ("status", "out", "err")),
                        *command]})
                self.journal["agent"] = {"digest": digest(job), "mark": None}
                self.save()
                made.append((plist.name, root, self.create(
                    plist, job, 0o644, at=root, keep=True,
                    noted=lambda mark: self.made("agent", mark))))
                # launchd reaches the job description by its name. The name has to lead to
                # the directory that is open here, now that the file is in it.
                with self.inside("io"):
                    self.host.load(plist)
                while not status.endswith("\n"):
                    if time.monotonic() > deadline:
                        raise Failure(f"The agent did not finish in {timeout} seconds")
                    time.sleep(0.1)
                    code = self.host.ended(f"system/{AGENT_LABEL}")
                    # After the look at the job.
                    status = self.read(mine["status"]).decode(errors="replace")
                    if code is not None and not status:
                        if str(code).split(":")[0].strip() == str(MISMATCH):
                            raise Failure(
                                f"{self.root / 'io'} or a file of this command in it is not "
                                "what the stand made any more. The job wrote nothing and did "
                                "not start the command")
                        raise Failure(f"launchd did not run the command, exit code {code}. "
                                      "Can the agent enter the working directory?")
                return int(status), self.read(mine["out"]), self.read(mine["err"])
            finally:
                self.stop_job(AGENT_LABEL, plist, self.journal["agent"])
                self.end_processes(AGENT_USER)  # Whatever the command left running.
                for name, at, identity in made:
                    self.discard(name, at, identity)

    @staticmethod
    def mark(descriptor):
        """Device and inode of an open object, as `bin/job` compares them."""
        info = os.fstat(descriptor)
        return f"{info.st_dev}:{info.st_ino}"

    @staticmethod
    def read(descriptor):
        """All of a file that this command made, whatever its name leads to by now."""
        size = os.fstat(descriptor).st_size
        return os.pread(descriptor, size, 0)

    def expect(self, paths, made=None):
        """Note where a measurement is about to keep its data, before anything is there.

        The measurement deletes the data itself. With `made` it tells, once it has made the
        directory, the volume and number of the directory and of the list that it keeps in
        it of what it makes there. After an interruption removal deletes what that list
        names, and names the rest. Without `made` it only names the directory.
        """
        self.load()
        for path in map(str, paths):
            if made is None and path in self.journal["expected"]:
                raise Failure(f"{path} was announced before")
            if made is not None and self.journal["expected"].get(path, 0) is not None:
                raise Failure(f"{path} was not announced, or its numbers are noted already")
            self.journal["expected"][path] = made
        self.save()

    def confirm(self):
        """Whether each file still holds what the stand wrote. Root can always read it."""
        self.load()
        return {name: digest((self.root / name).read_bytes()) == wanted["digest"]
                for name, wanted in self.journal["files"].items()}

    # Removal

    def end_processes(self, name):
        """End every process of a stand account, and never those of anyone else."""
        quiet = 0
        for _ in range(100):
            number = self.number(name)
            if number not in NUMBERS[name] or number in (os.getuid(), self.journal["owner"]):
                raise Failure(f"{name} is not the stand's own account, its processes stay")
            running = self.host.processes(number)
            for pid in running:
                with contextlib.suppress(ProcessLookupError):
                    self.host.kill(pid)
            quiet = 0 if running else quiet + 1
            if quiet == 3:  # launchd may have started a helper once more in between.
                return
            time.sleep(self.host.pause)
        raise Failure(f"processes of {name} do not end")

    def remove(self):
        """Undo everything in the journal. Return the problems, each step runs regardless.

        After a problem the accounts and the journal stay, so the command can be repeated.
        """
        if self.host.gone(self.journal_path):
            return self.unproven()
        self.load()
        problems = []

        def attempt(what, action, *arguments):
            try:
                action(*arguments)
                return True
            except Exception as error:
                problems.append(f"{what}: {error}" if isinstance(error, Failure)
                                else f"{what}: {type(error).__name__} {error}")
                return False
        accounts = self.journal["accounts"]
        attempt("agent job", self.stop_job, AGENT_LABEL, self.root / "agent.plist",
                self.journal["agent"])
        # The definition is the proof for the job, so it stays as long as the job does.
        if attempt("service", self.stop_job, SERVICE_LABEL, self.daemon, self.journal["daemon"]):
            attempt(str(self.daemon), self.remove_daemon)
        for name in accounts:
            attempt(f"processes of {name}", self.end_domain, name)
            attempt(f"temporary files of {name}", self.remove_temporary, name)
        for name in reversed(list(self.journal["directories"])):
            attempt(str(self.root / name), self.remove_directory, name)
        for path in self.journal["expected"]:
            attempt("data of an interrupted measurement", self.remove_data, path)
        attempt(str(self.root), self.remove_files)
        if not problems:
            for name in accounts:
                for kind in ("Users", "Groups"):
                    attempt(f"{kind}/{name}", self.remove_account, kind, name)
        if not problems:
            attempt(str(self.root), self.finish)
        if problems:
            problems.append(f"{self.root} and its journal stay until nothing else is left"
                            + "".join(f", the account {name} as well" for name in accounts))
        return problems

    def unproven(self):
        """Without a journal nothing shows who made these objects. Name them all."""
        found = self.leftovers()
        if not self.root.is_symlink():
            found += sorted(self.host.entries(self.root).found)
        if not found:
            raise Failure("The stand is not installed")
        return [f"{item}: no journal proves that it is from the stand, it stays"
                for item in found]

    def stop_job(self, label, plist, wanted):
        """Stop a job only if its definition is the file that the stand wrote for it."""
        running = self.host.job(f"system/{label}")
        if running is None:
            return
        if not wanted or running != str(plist) or not self.written(plist, wanted):
            raise Failure(f"system/{label} is not the job of this stand, it keeps running. "
                          f"Its definition stays: {running}")
        self.host.unload(f"system/{label}")

    def end_domain(self, name):
        number = self.number(name)
        if number is None:
            number, users = self.journal["accounts"][name]["number"], self.host.accounts("Users")
            # An interrupted installation may have made no complete account. Then all is well.
            if (users.get(name) is not None or number in users.values()
                    or self.host.processes(number)):
                raise Failure(f"{name} is no longer the only account with the number {number}, "
                              "so its processes and files may be of someone else and stay")
            return
        self.host.end_helpers(number)
        self.end_processes(name)

    def remove_daemon(self):
        """Delete the job description of the service, if it is the file that the stand wrote."""
        if not self.journal["daemon"]:
            return
        name = self.daemon.name
        try:
            place = os.open(self.daemon.parent, os.O_RDONLY | os.O_DIRECTORY)
        except FileNotFoundError:
            return
        try:
            try:
                descriptor = os.open(name, os.O_RDONLY | NOFOLLOW | os.O_NONBLOCK, dir_fd=place)
            except FileNotFoundError:
                return
            except OSError:  # A link, for example.
                raise Failure("changed by someone else, it stays") from None
            try:
                wanted = self.journal["daemon"]
                if wanted["mark"] is None:
                    raise Failure(f"{self.daemon} stays. {UNCONFIRMED}")
                if (not stat.S_ISREG(os.fstat(descriptor).st_mode)
                        or proof.mark(descriptor) != wanted["mark"]):
                    raise Failure("not the file that the stand made, it stays")
                if digest(self.read(descriptor)) != wanted["digest"]:
                    raise Failure("changed by someone else, it stays")
                try:
                    proof.unlink(name, place, descriptor)
                except proof.NotOurs:
                    raise Failure("replaced while the stand looked at it, it stays") from None
            finally:
                os.close(descriptor)
        finally:
            os.close(place)

    def remove_temporary(self, name):
        """The per-user directories of macOS, /var/folders/XX/YYYY, and shared directories.

        Only root and the account itself can move its entries there, and it has no process left.
        Afterwards everything that still has this number is named, however deep it is.
        """
        number, kept = self.journal["accounts"][name]["number"], []
        for path, info in sorted(self.search().found.items()):
            above = Path(path).parent
            if ((above in self.host.shared or above.parent == self.host.folders)
                    and info.st_uid == number and self.number(name) == number):
                kept += self.clear(Path(path), number)
        left, named = self.search(), "; ".join(kept)
        kept += [f"{path} has the number {number} of {name}, it stays"
                 for path, info in sorted(left.found.items())
                 if info.st_uid == number and path not in named]
        kept += [f"{path} cannot be searched: {reason}"
                 for path, reason in sorted(left.gaps.items())]
        if kept:
            raise Failure("; ".join(kept))

    def clear(self, path, uid, at=None):
        """Delete a file or a directory. Return a reason for each path that stays.

        What a stand account wrote goes by its number, unless there is a doubt. Both are checked
        for every single object. Without a number, and for the files that the stand itself
        wrote, only the journal counts.
        """
        if at is None:
            # A place of the system. The look and the deletion go through the same open
            # directory, so that both mean the same object.
            try:
                above = os.open(path.parent, os.O_RDONLY | os.O_DIRECTORY)
            except FileNotFoundError:
                return []
            except OSError as error:
                return [f"{path}: {error.strerror}, it stays"]
            try:
                return self.clear(path, uid, above)
            finally:
                os.close(above)
        target = path.name
        try:
            found = self.host.look(path, at)
            if uid is None or (path.is_relative_to(self.root)
                               and str(path.relative_to(self.root)) in self.journal["files"]):
                self.remove_file(path, at)
                return []
            if found.st_uid != uid:
                return [f"{path} belongs to another account, it stays"]
            doubt = self.doubt(path, found)
            if doubt:
                return [f"{path} {doubt}, it stays"]
            if not stat.S_ISDIR(found.st_mode):
                # The very object that was judged above. Another one under the name stays.
                proof.unlink(target, at, self.judged(path, at, found))
                return []
            descriptor = os.open(target, os.O_RDONLY | os.O_DIRECTORY | NOFOLLOW, dir_fd=at)
            try:
                if os.fstat(descriptor).st_ino != found.st_ino:
                    return [f"{path} was replaced while the stand looked at it, it stays"]
                os.fchmod(descriptor, 0o700)  # From here on nobody else can put anything in.
                gone = False
                try:
                    kept = [reason for name in sorted(os.listdir(descriptor))
                            for reason in self.clear(path / name, uid, descriptor)]
                    if not kept:
                        try:
                            # Only while the name still leads to the directory that was
                            # emptied here.
                            gone = proof.rmdir(target, at, descriptor)
                        except proof.NotOurs:
                            gone = False
                        if not gone:
                            kept = [f"{path} is not the directory that was emptied any more, "
                                    "it stays"]
                    return kept
                finally:
                    if not gone:  # Whoever has a file in there must still reach it.
                        os.fchmod(descriptor, stat.S_IMODE(found.st_mode))
            finally:
                os.close(descriptor)
        except FileNotFoundError:
            return []
        except proof.NotOurs:
            return [f"{path} was replaced while the stand looked at it, it stays"]
        except Failure as error:
            return [str(error)]
        except OSError as error:
            return [f"{path}: {error.strerror}, it stays"]

    def remove_directory(self, name):
        """Empty and delete a directory of the stand, if it is the one that the stand made.

        The volume and the number of the open directory have to be those of the journal. Another
        directory under this name keeps its rights, its owner and all that is in it.
        """
        path, known = self.root / name, self.journal["directories"][name]
        uid = self.number({"service": SERVICE_USER, "agent": AGENT_USER}.get(name))
        with self.inside() as root:
            if not self.empty_directory(name, path, known, uid, root):
                return
            # The name is deleted only while it still leads to the directory emptied here.
            with self.opened(name, at=root) as again:
                if self.host.identity(again, path) != known["identity"]:
                    raise Failure(f"{path} is not the directory that the stand made any more. "
                                  "It stays")
                try:
                    proof.rmdir(name, root, again)
                except proof.NotOurs:
                    raise Failure(f"{path} is not the directory that the stand made any more. "
                                  "It stays") from None

    def empty_directory(self, name, path, known, uid, root):
        """Return whether the directory was there. It is empty then, or a Failure says why not."""
        try:
            if self.host.look(path).st_dev != self.host.look(self.root).st_dev:
                raise Failure(f"{path} is on another volume, it stays")
            descriptor = os.open(name, os.O_RDONLY | os.O_DIRECTORY | NOFOLLOW, dir_fd=root)
        except FileNotFoundError:
            return False
        except OSError as error:
            raise Failure(f"{path} is not the directory that the stand made: {error.strerror}. "
                          "It stays") from None
        try:
            if known["identity"] is None:
                raise Failure(f"{path} stays. {UNCONFIRMED}")
            if self.host.identity(descriptor, path) != known["identity"]:
                raise Failure(f"{path} is not the directory that the stand made. It stays with "
                              "what is in it, nothing of it was changed")
        except BaseException:
            os.close(descriptor)
            raise
        before = os.fstat(descriptor)
        try:
            # From here on nobody else can change names in it. Its parent belongs to root.
            os.fchmod(descriptor, 0o700)
            self.host.own(descriptor, 0, 0)
            kept = [reason for entry in sorted(os.listdir(descriptor)) for reason in
                    self.clear(path / entry, uid, descriptor)]
            if kept:
                raise Failure("; ".join(kept))
        except BaseException:  # Whoever has a file in there must still reach it.
            self.host.own(descriptor, before.st_uid, before.st_gid)
            os.fchmod(descriptor, stat.S_IMODE(before.st_mode))
            raise
        finally:
            os.close(descriptor)
        return True

    def remove_file(self, path, at):
        """Delete one file in the directory of the stand, and only with proof.

        `at` is the open directory that holds it. The proof is read through it, and the name is
        deleted in it.
        """
        name, target = str(path.relative_to(self.root)), path.name
        if name in OUTPUT:  # The agent writes them. Only the stand can give it a file there.
            agent, found = self.number(AGENT_USER), self.host.look(path, at)
            if agent is None or found.st_uid != agent or self.doubt(path, found):
                raise Failure(f"{path} is not from the stand, it stays")
            try:
                # The very object that was judged above.
                proof.unlink(target, at, self.judged(path, at, found))
            except proof.NotOurs:
                raise Failure(f"{path} was replaced while the stand looked at it, it "
                              "stays") from None
            return
        wanted = (self.journal["agent"] if name == "agent.plist"
                  else self.journal["files"].get(name))
        if wanted is None:
            raise Failure(f"{path} is not from the stand, it stays")
        descriptor = os.open(target, os.O_RDONLY | NOFOLLOW | os.O_NONBLOCK, dir_fd=at)
        try:
            # The file that the journal noted when the stand made it, by volume and number.
            # The same bytes in another file are not it.
            if wanted["mark"] is None:
                raise Failure(f"{path} stays. {UNCONFIRMED}")
            if (not stat.S_ISREG(os.fstat(descriptor).st_mode)
                    or proof.mark(descriptor) != wanted["mark"]):
                raise Failure(f"{path} is not the file that the stand made, it stays")
            if digest(self.read(descriptor)) != wanted["digest"]:
                raise Failure(f"{path} was changed, it stays")
            try:
                proof.unlink(target, at, descriptor)
            except proof.NotOurs:
                raise Failure(f"{path} was replaced while the stand looked at it, it "
                              "stays") from None
        finally:
            os.close(descriptor)

    @staticmethod
    def judged(path, at, found):
        """The mark of the object that a look of the host has judged, for its deletion.

        The numbers come from the system itself, and the name has to lead to the object of
        that look still.
        """
        seen = proof.look(path.name, at)
        if seen is None or seen.st_ino != found.st_ino:
            raise Failure(f"{path} was replaced while the stand looked at it, it stays")
        return proof.mark(seen)

    def remove_data(self, path):
        """What an interrupted measurement left where it had announced its data.

        A measurement that ends deletes its data itself, and then nothing is there. Otherwise
        only what the list of the directory names goes, and only if the directory and the
        list are the very ones whose volume and number the measurement noted here after it
        had made them. The rest is named, each with its path. None of it is for the owner to
        judge.
        """
        known = self.journal["expected"][path]
        if self.host.gone(path):
            return
        if known is None:
            raise Failure(f"{path}, it stays. {SEND}")
        try:
            kept = proof.Directory.recorded(path, known).clear()
        except proof.NotOurs as error:
            kept = [str(error)]
        if kept:
            raise Failure("; ".join(kept) + f". {SEND}")

    def remove_account(self, kind, name):
        account, numbers = self.journal["accounts"][name], self.host.accounts(kind)
        guid = self.host.guid(kind, name)
        if guid is None and name not in numbers:
            return
        if guid != account[kind] or numbers.get(name) not in (None, account["number"]):
            raise Failure("not the stand's own record any more, it stays")
        self.host.delete_record(kind, name)

    def remove_files(self):
        """The files next to the journal. The directories that are still there were named."""
        kept = []
        with self.inside() as root:
            for path in sorted(self.root / name for name in os.listdir(root)):
                if path == self.journal_path or path.name in self.journal["directories"]:
                    continue
                try:
                    if path.name == "journal.new":
                        self.remove_draft(root)
                    elif path.name == "agent.plist" and self.host.loaded(
                            f"system/{AGENT_LABEL}"):
                        raise Failure(f"{path} defines a job that is still there, it stays")
                    else:
                        self.remove_file(path, root)
                except Failure as error:
                    kept.append(str(error))
                except OSError as error:
                    kept.append(f"{path}: {error.strerror}, it stays")
        if kept:
            raise Failure("; ".join(kept))

    def finish(self):
        with self.inside() as root:
            rest = sorted(str(self.root / name) for name in os.listdir(root)
                          if name != self.journal_path.name)
            if rest:
                raise Failure(f"not empty: {rest}")
            journal = self.own_journal(root)
            try:
                if journal is None or not self.same(self.journal_path.name, root, journal):
                    raise Failure(f"{self.journal_path} is not the journal of this stand any "
                                  "more. It stays")
                proof.unlink(self.journal_path.name, root, journal)
            except proof.NotOurs:
                raise Failure(f"{self.journal_path} is not the journal of this stand any "
                              "more. It stays") from None
            finally:
                if journal is not None:
                    os.close(journal)
            # The name goes only while it still leads to the proven directory that is open.
            try:
                if not proof.rmdir(str(self.root), None, root):
                    raise proof.NotOurs(self.root)
            except proof.NotOurs:
                raise Failure(f"{self.root} is not the directory that the stand made any more. "
                              "It stays") from None


# What a run says that finds a stand. That stand is not of this run: another run may be
# using it, or an earlier one was killed. The guide quotes the command.
INSTALLED = ("A stand is installed already: {}. This run stops here and leaves it as it is. "
             "If another run is going on, let it end. Otherwise remove that stand with "
             "`sudo python3 -B -m macos.stand remove`, then start the run again")


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    actions = parser.add_subparsers(dest="action", required=True)
    install = actions.add_parser("install")
    install.add_argument("--build", type=Path, required=True, help="directory made by macos/build")
    install.add_argument("--mode", choices=("closed", "open"), default="closed")
    install.add_argument("--forged-service", action="store_true",
                         help="start a service with other code than the settings name")
    actions.add_parser("remove")
    actions.add_parser("absent", help="tell whether anything has a name of the stand, as "
                                      "any account")
    actions.add_parser("confirm")
    expect = actions.add_parser("expect", help="note where a measurement will keep its data")
    expect.add_argument("paths", type=Path, nargs="+")
    expect.add_argument("--made", nargs=2, metavar="VOLUME:NUMBER",
                        help="of the directory that was made there, and of the list in it")
    execute = actions.add_parser("exec", help="run a command as the agent")
    execute.add_argument("--timeout", type=int, default=150)
    execute.add_argument("--directory", type=Path, default=Path.cwd(),
                         help="working directory, which the agent must be able to enter")
    execute.add_argument("command", nargs="+")
    options = parser.parse_args()
    if options.action == "absent":
        # What a run asks before it builds or changes anything. It changes nothing itself.
        if sys.platform != "darwin":
            parser.error("this needs macOS")
        try:
            found = Stand(Host()).leftovers()
        except Failure as error:  # No answer is no proof that nothing is there.
            print(f"{error}. Nothing shows whether a stand is installed, so this run stops "
                  "here", file=sys.stderr)
            return FAILED
        if found:
            print(INSTALLED.format(", ".join(found)), file=sys.stderr)
        return FAILED if found else 0
    if sys.platform != "darwin" or os.geteuid():
        parser.error("this needs macOS and root")
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(1))  # Unwind, so an installation is undone.
    stand = Stand(Host())
    try:
        if options.action == "install":
            stand.install(options.build, options.mode, int(os.environ.get("SUDO_UID", 0)),
                          options.forged_service)
        elif options.action == "confirm":
            print(json.dumps(stand.confirm()))
        elif options.action == "expect":
            try:
                made = options.made and [[int(number) for number in part.split(":")]
                                         for part in options.made]
                if made and [len(part) for part in made] != [2, 2]:
                    raise ValueError(options.made)
            except ValueError:
                parser.error("--made takes VOLUME:NUMBER twice")
            stand.expect(options.paths, made)
        elif options.action == "exec":
            code, output, errors = stand.execute(options.command, options.directory,
                                                 options.timeout)
            sys.stdout.buffer.write(output)
            sys.stderr.buffer.write(errors)
            return code
        else:
            problems = stand.remove()
            for problem in problems:
                print(f"Not removed: {problem}", file=sys.stderr)
            return 1 if problems else 0
    except Failure as error:
        print(error, file=sys.stderr)
        return FAILED
    return 0


if __name__ == "__main__":
    sys.exit(main())
