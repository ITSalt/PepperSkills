"""Install, use and remove the macOS boundary stand. Every command needs root.

`sudo python3 -m macos.stand install --build DIRECTORY [--mode open]`
`sudo python3 -m macos.stand remove`

The protected stand has a service account and an agent account. The open one creates no account
and runs everything as the owner, to show that the attacks work without the boundary.

The journal names every object before it is created. Removal deletes an object only with proof:

- a file by its digest in the journal,
- an account by the GUID that the stand gave it,
- what a stand account wrote by its number, which owned nothing in these places before.

Without a journal there is no proof, and nothing is deleted. Whatever stays is reported with its
full path.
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

SERVICE_LABEL, AGENT_LABEL = "local.pv-boundary.service", "local.pv-boundary.agent"
CHANNELS = (SERVICE_LABEL + ".agent", SERVICE_LABEL + ".approval")
SERVICE_USER, AGENT_USER = "pvboundary_service", "pvboundary_agent"
# Each account gets the first number from here on that nothing uses.
NUMBERS = {SERVICE_USER: range(400, 499), AGENT_USER: range(700, 799)}
OUTPUT = ("io/out", "io/err", "io/status")
PROGRAMS = {"service": "{mode}/service", "window": "{mode}/window", "client": "common/client",
            "probe": "common/probe", "target": "common/target",
            "forged-client": "common/forged-client", "forged-window": "common/forged-window"}
# macOS gives home directories to the group staff, so its members may enter those of others.
FORBIDDEN_GROUPS = {"wheel", "admin", "staff", "_developer"}
FAILED = 70  # Exit code of the stand itself, to tell it from that of a command of the agent.
NOFOLLOW = getattr(os, "O_NOFOLLOW", 0)


class Failure(RuntimeError):
    """The stand cannot do what was asked. The message is for the person who runs it."""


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

    def own(self, target, uid, gid):
        os.chown(target, uid, gid)

    def owner(self, path):
        return path.lstat().st_uid

    def numbers(self, path):
        """The account and the group that own this path."""
        found = path.lstat()
        return {found.st_uid, found.st_gid}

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

    def accounts(self, kind):
        """Return {name: number} of all local Users or Groups."""
        number = {"Users": "UniqueID", "Groups": "PrimaryGroupID"}[kind]
        lines = self.run("/usr/bin/dscl", ".", "-list", f"/{kind}", number).stdout.splitlines()
        return {name.strip(): int(value) for name, value in
                (line.rsplit(None, 1) for line in lines if line.strip())}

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

    def loaded(self, target):
        answer = self.run("/bin/launchctl", "print", target, check=False)
        if answer.returncode and answer.returncode != 113 and (
                "Could not find service" not in answer.stdout + answer.stderr):
            raise Failure(f"launchd did not tell whether it has {target}, "
                          f"code {answer.returncode}")
        return not answer.returncode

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
        self.remove_draft()
        draft = self.root / "journal.new"
        self.create(draft, sealed(self.journal), 0o644)
        draft.replace(self.journal_path)

    def load(self):
        try:
            data = self.journal_path.read_bytes()
        except FileNotFoundError:
            raise Failure("The stand is not installed") from None
        journal = unsealed(data)
        if journal is None:
            raise Failure(f"{self.journal_path} is damaged or was changed, so it proves nothing. "
                          f"Nothing was done, {self.root} stays")
        self.journal = journal
        return journal

    def remove_draft(self):
        """Delete a draft of the journal that a killed process left.

        Only a complete one of this very stand shows where it came from.
        """
        draft = self.root / "journal.new"
        if not os.path.lexists(draft):
            return
        with open(os.open(draft, os.O_RDONLY | NOFOLLOW | os.O_NONBLOCK), "rb") as source:
            journal = unsealed(source.read())
        if not journal or journal.get("id") != self.journal["id"]:
            raise Failure(f"{draft} is incomplete or not from the stand, it stays")
        draft.unlink()

    def note(self, part, name, value):
        self.journal[part][name] = value
        self.save()

    # Installation

    def leftovers(self):
        """Everything that already has a name of the stand, whoever made it."""
        found = [str(path) for path in (self.root, self.daemon) if os.path.lexists(path)]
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
        self.root.mkdir(mode=0o755)
        self.journal = {"id": str(uuid.uuid4()), "mode": mode, "owner": owner, "accounts": {},
                        "directories": {}, "files": {}, "daemon": None, "agent": None,
                        "unsearched": []}
        try:
            self.root.chmod(0o755)
            self.save()
        except BaseException:
            self.root.rmdir()  # Made just now. It fails if anything is in there.
            raise
        try:
            self.build_up(Path(build), mode, owner, forged_service)
        except BaseException:
            for problem in self.remove():
                print(f"Cleanup failed: {problem}", file=sys.stderr)
            raise

    def build_up(self, build, mode, owner, forged_service):
        if mode == "closed":
            used, unsearched = self.used_numbers()
            self.journal["unsearched"] = sorted(unsearched)
            self.save()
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
        self.journal["daemon"] = digest(plist)
        self.save()
        self.create(self.daemon, plist, 0o644)
        self.host.load(self.daemon)

    def name_of(self, uid):
        for name, number in self.host.accounts("Users").items():
            if number == uid:
                return name
        raise Failure("The owner has no local account")

    def used_numbers(self):
        """Return the owners of everything in the places that removal cleans by number.

        A removed account leaves files behind, and macOS gives its number away again. The
        directories that could not be searched come second. What is in them stays unproven.
        """
        used, unsearched = set(), set()

        def failed(error):
            if not isinstance(error, FileNotFoundError):  # Others work there at the same time.
                unsearched.add(str(error.filename))
        for place in (self.host.folders, *self.host.shared):
            for path, directories, files in os.walk(place, onerror=failed):
                for name in directories + files:
                    try:
                        used |= self.host.numbers(Path(path, name))
                    except OSError as error:
                        failed(error)
        return used, unsearched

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
        self.note("directories", name, uid)
        path = self.root / name
        path.mkdir(mode=0o700)
        self.host.own(path, uid, self.group(uid) if group is None else group)
        path.chmod(mode)

    def group(self, uid):
        """The group of a stand account has the same number. Everyone else keeps to wheel."""
        numbers = {account["number"] for account in self.journal["accounts"].values()}
        return uid if uid in numbers else 0

    @staticmethod
    def create(path, data, mode):
        descriptor = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL | NOFOLLOW, 0o600)
        try:
            with open(descriptor, "wb") as output:
                output.write(data)
                output.flush()
                os.fsync(output.fileno())
            path.chmod(mode)
        except BaseException:
            path.unlink()  # Just created here. A part of a file would look like a foreign one.
            raise

    def file(self, name, data, uid, mode, group=None):
        self.note("files", name, digest(data))
        path = self.root / name
        self.create(path, data, mode)
        self.host.own(path, uid, self.group(uid) if group is None else group)

    def replace(self, name, data):
        (self.root / name).unlink()
        self.file(name, data, 0, 0o755)

    # A command of the agent

    def execute(self, command, directory, timeout):
        """Run a command as the agent in its own launchd job and audit session.

        `sudo -u` would leave it in the login session of the owner, clipboard included.
        """
        number = self.load()["accounts"].get(AGENT_USER, {}).get("number")
        if number is None:
            raise Failure("The open stand has no agent account")
        if self.host.loaded(f"system/{AGENT_LABEL}"):
            raise Failure("Another command of the agent is running")
        output = {Path(name).name: self.root / name for name in OUTPUT}
        plist = self.root / "agent.plist"
        for path in (*output.values(), plist):  # Left by a command that was killed.
            if os.path.lexists(path):
                self.remove_file(path)
        job = plistlib.dumps({
            "Label": AGENT_LABEL, "UserName": AGENT_USER, "GroupName": AGENT_USER,
            "SessionCreate": True, "RunAtLoad": True, "WorkingDirectory": str(directory),
            "EnvironmentVariables": {"HOME": str(self.root / "agent"), "USER": AGENT_USER,
                                     "LOGNAME": AGENT_USER, "PYTHONUTF8": "1",
                                     "PATH": "/usr/bin:/bin:/usr/sbin:/sbin"},
            "StandardOutPath": str(output["out"]), "StandardErrorPath": str(output["err"]),
            "ProgramArguments": ["/bin/sh", "-c", '"$@"; echo "$?" > "$0"',
                                 str(output["status"]), *command]})
        self.journal["agent"] = digest(job)
        self.save()
        deadline, status, made = time.monotonic() + timeout, "", []
        try:
            for path in output.values():
                self.create(path, b"", 0o600)
                made.append(path)
                self.host.own(path, number, number)
            self.create(plist, job, 0o644)
            made.append(plist)
            self.host.load(plist)
            while not status.endswith("\n"):
                if time.monotonic() > deadline:
                    raise Failure(f"The agent did not finish in {timeout} seconds")
                time.sleep(0.1)
                code = self.host.ended(f"system/{AGENT_LABEL}")
                status = output["status"].read_text()  # After the look at the job.
                if code is not None and not status:
                    raise Failure(f"launchd did not run the command, exit code {code}. "
                                  "Can the agent enter the working directory?")
            return int(status), output["out"].read_bytes(), output["err"].read_bytes()
        finally:
            self.host.unload(f"system/{AGENT_LABEL}")
            self.end_processes(number)  # Whatever the command left running.
            for path in made:
                path.unlink(missing_ok=True)

    def confirm(self):
        """Whether each file still holds what the stand wrote. Root can always read it."""
        self.load()
        return {name: digest((self.root / name).read_bytes()) == wanted
                for name, wanted in self.journal["files"].items()}

    # Removal

    def end_processes(self, uid):
        """End every process of a stand account, and never those of anyone else."""
        accounts = self.journal["accounts"]
        names = [name for name, account in accounts.items() if account["number"] == uid]
        if not names or uid < 400 or uid in (os.getuid(), self.journal["owner"]):
            raise Failure("not an account of the stand")
        if self.host.guid("Users", names[0]) != accounts[names[0]]["Users"]:
            raise Failure(f"{names[0]} is not the stand's own account")
        quiet = 0
        for _ in range(100):
            running = self.host.processes(uid)
            for pid in running:
                with contextlib.suppress(ProcessLookupError):
                    self.host.kill(pid)
            quiet = 0 if running else quiet + 1
            if quiet == 3:  # launchd may have started a helper once more in between.
                return
            time.sleep(self.host.pause)
        raise Failure(f"processes of {names[0]} do not end")

    def remove(self):
        """Undo everything in the journal. Return the problems, each step runs regardless.

        After a problem the journal stays, so the command can be repeated.
        """
        if not os.path.lexists(self.journal_path):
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
        attempt("agent job", self.stop_job, AGENT_LABEL)
        if self.journal["daemon"]:
            attempt("service", self.stop_job, SERVICE_LABEL)
            attempt(str(self.daemon), self.remove_daemon)
        own = set()  # The numbers that still belong to an account of the stand.
        busy = set()  # An account must outlive its processes and files.

        def look(name, account):
            if self.host.guid("Users", name) == account["Users"]:
                own.add(account["number"])
        for name, account in accounts.items():
            number = account["number"]
            if not (attempt(f"Users/{name}", look, name, account)
                    and (number not in own
                         or attempt(f"processes of {name}", self.end_domain, number))
                    and attempt(f"temporary files of {name}", self.remove_temporary, number,
                                number in own)):
                busy.add(number)
        for name in reversed(list(self.journal["directories"])):
            if not attempt(str(self.root / name), self.remove_directory, name, own):
                busy.add(self.journal["directories"][name])
        for name, account in accounts.items():
            for kind in ("Users", "Groups"):
                if account["number"] not in busy:
                    attempt(f"{kind}/{name}", self.remove_account, kind, name, account[kind])
        attempt(str(self.root), self.remove_root, bool(problems))
        return problems

    def unproven(self):
        """Without a journal nothing shows who made these objects. Name them all."""
        found = self.leftovers()
        if self.root.is_dir() and not self.root.is_symlink():
            found += sorted(str(path) for path in self.root.iterdir())
        if not found:
            raise Failure("The stand is not installed")
        return [f"{item}: no journal proves that it is from the stand, it stays"
                for item in found]

    def stop_job(self, label):
        if self.host.loaded(f"system/{label}"):
            self.host.unload(f"system/{label}")

    def end_domain(self, uid):
        self.host.end_helpers(uid)
        self.end_processes(uid)

    def remove_daemon(self):
        try:
            data = self.daemon.read_bytes()
        except FileNotFoundError:
            return
        if self.daemon.is_symlink() or digest(data) != self.journal["daemon"]:
            raise Failure("changed by someone else, it stays")
        self.daemon.unlink()

    def remove_temporary(self, uid, own):
        """The per-user directories of macOS, /var/folders/XX/YYYY, and shared directories.

        Only root and the account itself can move its entries there, and it has no process left.
        """
        places, kept = list(self.host.shared), []
        unsearched = set(self.journal["unsearched"])
        try:
            places += [Path(upper.path) for upper in os.scandir(self.host.folders)
                       if upper.is_dir(follow_symlinks=False)]
        except OSError as error:
            kept.append(f"{self.host.folders} cannot be searched: {error.strerror}")
        for place in places:
            proven = own and not unsearched & {str(place), str(place.parent)}
            try:
                descriptor = os.open(place, os.O_RDONLY | os.O_DIRECTORY | NOFOLLOW)
            except FileNotFoundError:
                continue
            except OSError as error:
                kept.append(f"{place} cannot be searched: {error.strerror}")
                continue
            try:
                for path in sorted(place / name for name in os.listdir(descriptor)):
                    with contextlib.suppress(FileNotFoundError):  # Of someone else, just gone.
                        if self.host.owner(path) == uid:
                            kept += self.clear(descriptor, path, uid) if proven else [
                                f"{path} may be older than the stand or of another account, "
                                "it stays"]
            finally:
                os.close(descriptor)
        if kept:
            raise Failure("; ".join(kept))

    def clear(self, at, path, uid):
        """Delete an entry of a directory. Return a reason for each path that stays.

        What a stand account wrote goes by its number, which owned nothing here before the
        installation. The owner is checked for every single object. Without a number, and for
        the files that the stand itself wrote, only the journal counts.
        """
        try:
            found = os.stat(path.name, dir_fd=at, follow_symlinks=False)
            if uid is None or (path.is_relative_to(self.root)
                               and str(path.relative_to(self.root)) in self.journal["files"]):
                self.remove_file(path, at)
                return []
            if self.host.owner(path) != uid:
                return [f"{path} belongs to another account, it stays"]
            if (str(path) in self.journal["unsearched"]
                    or found.st_dev != os.fstat(at).st_dev):
                return [f"{path} may be older than the stand, it stays"]
            if not stat.S_ISDIR(found.st_mode):
                os.unlink(path.name, dir_fd=at)
                return []
            descriptor = os.open(path.name, os.O_RDONLY | os.O_DIRECTORY | NOFOLLOW, dir_fd=at)
            kept = None
            try:
                os.fchmod(descriptor, 0o700)  # From here on nobody else can put anything in.
                kept = [reason for name in sorted(os.listdir(descriptor))
                        for reason in self.clear(descriptor, path / name, uid)]
            finally:
                if kept != []:  # Whoever has a file in there must still reach it.
                    os.fchmod(descriptor, stat.S_IMODE(found.st_mode))
                os.close(descriptor)
            if not kept:
                os.rmdir(path.name, dir_fd=at)
            return kept
        except FileNotFoundError:
            return []
        except Failure as error:
            return [str(error)]
        except OSError as error:
            return [f"{path}: {error.strerror}, it stays"]

    def remove_directory(self, name, own):
        path, uid = self.root / name, self.journal["directories"][name]
        try:
            descriptor = os.open(path, os.O_RDONLY | os.O_DIRECTORY | NOFOLLOW)
        except FileNotFoundError:
            return
        before = os.fstat(descriptor)
        try:
            # From here on nobody else can change names in it. Its parent belongs to root.
            os.fchmod(descriptor, 0o700)
            self.host.own(descriptor, 0, 0)
            kept = [reason for entry in sorted(os.listdir(descriptor)) for reason in
                    self.clear(descriptor, path / entry, uid if uid in own else None)]
            if kept:
                raise Failure("; ".join(kept))
        except BaseException:  # Whoever has a file in there must still reach it.
            self.host.own(descriptor, before.st_uid, before.st_gid)
            os.fchmod(descriptor, stat.S_IMODE(before.st_mode))
            raise
        finally:
            os.close(descriptor)
        path.rmdir()

    def remove_file(self, path, at=None):
        """Delete one file in the directory of the stand, and only with proof."""
        name, target = str(path.relative_to(self.root)), path if at is None else path.name
        if name in OUTPUT:  # The agent writes them. Only the stand can give it a file there.
            agent = self.journal["accounts"].get(AGENT_USER, {}).get("number")
            if agent is None or self.host.owner(path) != agent:
                raise Failure(f"{path} is not from the stand, it stays")
        else:
            wanted = (self.journal["agent"] if name == "agent.plist"
                      else self.journal["files"].get(name))
            if wanted is None:
                raise Failure(f"{path} is not from the stand, it stays")
            with open(os.open(target, os.O_RDONLY | NOFOLLOW | os.O_NONBLOCK, dir_fd=at),
                      "rb") as source:
                if (not stat.S_ISREG(os.fstat(source.fileno()).st_mode)
                        or digest(source.read()) != wanted):
                    raise Failure(f"{path} was changed, it stays")
        os.unlink(target, dir_fd=at)

    def remove_account(self, kind, name, guid):
        found = self.host.guid(kind, name)
        if found is None and name not in self.host.accounts(kind):
            return
        if found != guid:
            raise Failure("not the stand's own record, it stays")
        self.host.delete_record(kind, name)

    def remove_root(self, incomplete):
        kept = []
        for path in sorted(self.root.iterdir()):
            # The directories that are still there have been reported.
            if path == self.journal_path or path.name in self.journal["directories"]:
                continue
            try:
                if path.name == "journal.new":
                    self.remove_draft()
                else:
                    self.remove_file(path)
            except Failure as error:
                kept.append(str(error))
            except OSError as error:
                kept.append(f"{path}: {error.strerror}, it stays")
        if kept:
            raise Failure("; ".join(kept))
        if not incomplete:
            self.journal_path.unlink()
            self.root.rmdir()


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    actions = parser.add_subparsers(dest="action", required=True)
    install = actions.add_parser("install")
    install.add_argument("--build", type=Path, required=True, help="directory made by macos/build")
    install.add_argument("--mode", choices=("closed", "open"), default="closed")
    install.add_argument("--forged-service", action="store_true",
                         help="start a service with other code than the settings name")
    actions.add_parser("remove")
    actions.add_parser("confirm")
    execute = actions.add_parser("exec", help="run a command as the agent")
    execute.add_argument("--timeout", type=int, default=150)
    execute.add_argument("--directory", type=Path, default=Path.cwd(),
                         help="working directory, which the agent must be able to enter")
    execute.add_argument("command", nargs="+")
    options = parser.parse_args()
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
