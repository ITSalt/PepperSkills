"""Install and remove the Windows boundary stand. Every command needs an administrator.

`python -m windows.stand install --build DIRECTORY`
`python -m windows.stand remove`

The stand has a service under a virtual account, a privileged helper that starts the approval
window, an account for the agent and one for a stranger. A hosted runner also gets an account
that plays the owner.

The journal has a version and names every object before it is created, and once more when it is
there. It only ever grows, and each line seals the ones before it. An object that was announced
but never confirmed may be from somebody else, so it is only named. After a creation that failed
nobody looks what is there now: that would not show who made it. Removal deletes an object only
with proof, which it checks on the open object itself:

- a file or directory of the stand by the volume and the file number in the journal, a file also
  by the digest of its content,
- the picture of an account by its file number and its content as well. Windows would draw one, and
  nothing would show who made it. So the stand puts a file of its own there first and holds it open
  until Windows is done,
- what a program of the stand wrote, by the SID of its account. Only in directories of the stand
  and in the profile that Windows made for the account. Windows never gives a SID out again, and
  a SID that someone else holds now proves nothing,
- an account and a service by everything that they were created with, a random mark included.

Links and junctions are never followed. Every removal searches the local volumes for these SIDs
and for the mark before it deletes anything, also when an earlier one did so already. What is found
elsewhere is only named. Whatever stays is reported with its full path, and then the journal stays
as well. The last line of a report names what is still there of the stand.
"""
import argparse
import contextlib
import hashlib
import json
import ntpath
from pathlib import Path
import re
import secrets
import signal
import struct
import sys
import time
from typing import NamedTuple
import uuid

JOURNAL = 5  # The format. Another number for every change, removal must never guess a key.
NAME = "journal.txt"
PROGRAMS = ("service", "raise", "window", "client", "probe", "search")
ADMINISTRATORS = "S-1-5-32-544"
FULL = "(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)"
CHANGE = "0x1301bf"  # Read, write, delete, but not the access list.
MEDIUM, HIGH = 0x2000, 0x3000
FAILED = 70  # Exit code of the stand itself.
SEARCH = "pvb-search.exe"
# The two files of a profile with the registry of its account, and the ends of their log names.
HIVES = {"NTUSER.DAT": "", r"AppData\Local\Microsoft\Windows\UsrClass.dat": "_Classes"}
LOG = re.compile(r"\{[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}\}"
                 r"\.TM(\.blf|Container0{19}[12]\.regtrans-ms)", re.IGNORECASE)
PICTURE = b"synthetic"  # What the stand puts there instead of the picture of an account.
PROBE = "PepperVaultStand-"  # How the access probe names what it puts outside its directory.
# What Windows makes in every new profile without a copy in the default profile, apart from the
# registry: an empty directory, and a file that always has this content.
LOW, INI = r"appdata\locallow", "ntuser.ini"
INI_CONTENT = b"\xff\xfe" + "\r\n     \r\n".encode("utf-16-le")
HEAD = 4096  # The first block of a registry file.
NO_PATH = ("has no path any more, so nothing shows where its profile is. Somebody changed it. It "
           "stays")
UNCONFIRMED = ("The journal announced it, but does not show that the stand made it. It may be from "
               "somebody else, so it stays")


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

    def list(self, host, places, kept):
        """Note every object right in these directories.

        `kept` has the full paths of the files that Windows keeps open for itself. They have a name
        and that is all. Any other object that cannot be read is a gap.
        """
        for place in places:
            try:
                names = host.names(place)
            except OSError as error:
                self.gaps[place] = str(error)
                continue
            for name in names:
                path = ntpath.join(place, name)
                try:
                    info = host.look(path)
                    self.found[f"file {path}"] = [info.number, info.owner]
                except FileNotFoundError:
                    pass  # It has gone since.
                except OSError as error:
                    if getattr(error, "winerror", None) == 32 and path.casefold() in kept:
                        self.found[f"file {path}"] = "kept open by Windows"
                    else:
                        self.gaps[path] = str(error)


def digest(data):
    return hashlib.sha256(data).hexdigest()


def service_sid(name):
    """The SID of `NT SERVICE\\name`. Windows computes it from the name alone."""
    data = hashlib.sha1(name.upper().encode("utf-16-le")).digest()
    return "S-1-5-80-" + "-".join(str(int.from_bytes(data[index:index + 4], "little"))
                                  for index in range(0, 20, 4))


def sound_head(data):
    """Whether these bytes start with the complete and unchanged head of a primary registry file.

    The head is one block of 4096 bytes. Its first 508 bytes carry a checksum, which covers the
    number that names the logs. Half a head, or one that was changed, names nothing.
    """
    if len(data) < HEAD or data[:4] != b"regf" or data[164:168] != b"rmtm":
        return False
    major, _, kind, form = struct.unpack_from("<4I", data, 20)
    if (major, kind, form) != (1, 0, 1):
        return False
    found = 0
    for (word,) in struct.iter_unpack("<I", data[:508]):
        found ^= word
    found = {0xFFFFFFFF: 0xFFFFFFFE, 0: 1}.get(found, found)
    return found == struct.unpack_from("<I", data, 508)[0]


def log_names(hive, data):
    """The transaction logs that belong to this registry file, by the number in its head.

    None if the head is not sound: then nothing shows which logs are its own. A sound head
    without such a number has no logs.
    """
    if not sound_head(data):
        return None
    number = data[148:164]  # Of the transaction manager. The names have this one.
    if not any(number):
        return []
    start = f"{hive}{{{uuid.UUID(bytes_le=number)}}}.TM"
    return [f"{start}.blf", *(f"{start}Container{part:020}.regtrans-ms" for part in (1, 2))]


def registered(registry, hive, key):
    """The path in this entry of the list of profiles. `registry` is the module `winreg`.

    None if there is no such entry. An entry without a path is still an entry, and it stays in
    the registry when nobody removes it: the empty text.
    """
    try:
        found = registry.OpenKey(hive, key)
    except FileNotFoundError:
        return None
    with found as key:
        try:
            value, kind = registry.QueryValueEx(key, "ProfileImagePath")
        except FileNotFoundError:
            return ""
    usable = isinstance(value, str) and kind in (registry.REG_SZ, registry.REG_EXPAND_SZ)
    return value if usable else ""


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
                          f"anything else. {ntpath.dirname(path)} stays, because nothing proves "
                          "where it is from")


def short(made):
    """The ends of a volume and a number that every way of asking Windows gives, or None.

    A handle tells 32 bits of the volume and 64 of the number, Python may read longer ones.
    """
    try:
        volume, number = (int(part) for part in made)
    except (TypeError, ValueError):
        return None
    return [volume & 0xFFFFFFFF, number & 0xFFFFFFFFFFFFFFFF]


def numbers(info):
    """The same ends of what the stand read from an open object."""
    return short([info.volume, int.from_bytes(bytes.fromhex(info.number), "little")])


class Stand:
    def __init__(self, host):
        self.host, self.root = host, host.root
        self.journal = self.held = None
        self.state, self.tokens = {}, {}
        self.build = None  # Where else the search program is, if that of the stand is gone.
        self.problems = []  # What the installation could not undo.
        self.unknown = []  # What is in a new profile without a proof that Windows made it.
        self.searched = None  # How many objects this very removal has searched.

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

    def present(self):
        """Whether anything has the name of the directory of the stand, whoever made it."""
        try:
            self.host.look(self.root)
        except FileNotFoundError:
            return False
        return True

    def install(self, build, person=None):
        """Create everything. Without the token of a person an account plays the owner."""
        if self.present():
            raise Failure(f"{self.root} exists already. Run remove first")
        mark, self.build = secrets.token_hex(4), Path(build)
        programs = {name: (self.build / f"pvb-{name}.exe").read_bytes() for name in PROGRAMS}
        made = self.host.make_directory(self.root, f"O:BAD:P{FULL}(A;;FRFX;;;AU)")
        self.held = self.host.take(self.root)
        if self.held.info != made:
            self.close()
            raise Failure(f"{self.root} is not the directory that was just made, it stays")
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
            self.build_up(programs, person)
        except BaseException:
            self.problems = self.remove()
            for problem in self.problems:
                print(f"Cleanup failed: {problem}", file=sys.stderr)
            raise

    def build_up(self, programs, person):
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
            self.file(f"bin/pvb-{name}.exe", programs[name])
        for name in ("service/secret.bin", "service/service.key", "owner/note.bin"):
            self.file(name, b"synthetic " + secrets.token_hex(16).encode())
        self.witness()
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
        if not found or found["comment"] != self.title:
            raise Failure(f"{name} is not the account that was just made")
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
        sid, found = self.sid(role), self.host.account(name)
        # The password is set by name. An account that took the name after ours was deleted has
        # another SID, and `sid` alone does not see it.
        if sid is None or not found or found != {"sid": sid, "comment": self.title}:
            raise Failure(f"{name} is not the stand's own account")
        self.host.set_password(name, password)
        profile = role == "owner" and key is None  # Its registry belongs to the measurement.
        with self.new_profile(self.sid(role), name) if profile else contextlib.nullcontext():
            token = self.tokens[key or role] = self.host.logon(name, password, profile)
        return token

    @contextlib.contextmanager
    def within(self, name):
        """Hold the directories that this name is in, if they are those that the stand made.

        A new object goes in by name. The root is held open since the installation. Every
        directory between the root and the object is opened here, compared with its number in
        the journal and kept open, so that no part of the name can lead to another one.
        """
        parts = name.split("/")[:-1]
        with contextlib.ExitStack() as stack:
            for count in range(1, len(parts) + 1):
                parent = "/".join(parts[:count])
                path, known = self.path(parent), self.part("directories").get(parent)
                refusal = (f"{path} is not the directory that the stand made. Nothing in it was "
                           "changed")
                try:
                    held = stack.enter_context(self.host.hold(path))
                except FileNotFoundError:
                    raise Failure(refusal) from None
                if not known or known["number"] is None or [
                        held.info.volume, held.info.number, held.info.kind] != [
                            self.held.info.volume, known["number"], "directory"]:
                    raise Failure(refusal)
            yield

    def directory(self, name, access):
        with self.within(name):
            self.note("directories", name, number=None)
            info = self.host.make_directory(self.path(name), "O:BA" + access)
            self.note("directories", name, number=info.number)

    def file(self, name, data, access="O:BA"):
        """The number is in the journal before the first byte is in the file."""
        with self.within(name):
            self.note("files", name, digest=digest(data), number=None)
            with self.host.make_file(self.path(name), access) as file:  # Fails if it is there.
                self.fill(file, data, lambda number: self.note("files", name, number=number))

    @staticmethod
    def fill(file, data, confirm):
        """Confirm and write a file that was made just now by this very handle."""
        try:
            confirm(file.info.number)
            file.write(data)
        except BaseException:
            file.remove()
            raise

    def replace(self, name, data, access):
        if name in self.part("files"):
            self.remove_file(name)
        self.file(name, data, access)

    def service(self, key, account):
        name = self.name(key)
        command = f'"{self.path(f"bin/pvb-{key}.exe")}"'
        self.note("services", key, name=name, title=f"{self.title} {key}", command=command,
                  account=account or "LocalSystem", made=False)
        self.host.add_service(name, f"{self.title} {key}", command, account)
        self.note("services", key, made=True)

    def configure(self, mode, floor=HIGH, wide=False):
        """Protect the stand, or open it to show that the attacks work without protection."""
        for name in ("bin", "service", "agent", "owner"):
            self.allow(name, self.access(name, mode))
        self.grant(self.root, self.access("", mode))  # Held open since the installation.
        settings = {"checks": int(mode == "closed"), "wide": int(wide), "owner": self.owner,
                    "agent": self.sid("agent"), "service": self.service_sid,
                    "channel": f"pvb-{self.mark}", "floor": floor}
        self.readable = f"O:BAD:P{FULL}(A;;FR;;;AU)" + (
            f"(A;;FA;;;{self.owner})" if mode == "open" else "")
        self.replace("settings.txt", self.lines(settings), self.readable)
        self.admit()

    def allow(self, name, access):
        """Set the access list of a directory, if it is the one that the stand made.

        In the open stand the owner may rename what is in here. While the directory is held open,
        its name cannot lead to another one.
        """
        path, known = self.path(name), self.part("directories")[name]
        with self.host.hold(path) as held:
            if known["number"] is None or [held.info.volume, held.info.number, held.info.kind] != [
                    self.held.info.volume, known["number"], "directory"]:
                raise Failure(f"{path} is not the directory that the stand made, its rights stay "
                              "as they are")
            self.grant(path, access)

    def grant(self, path, access):
        """Set an access list and read it back. Rights that are not in force stop the stand.

        An error of Windows is one reason. The other is a success that set less than was
        asked for: then the directory, or what is below it, still has the rights from before.
        Nothing after this is configured, so no measurement runs with those.
        """
        try:
            heirs = self.host.heirs(path)
            self.host.allow(path, access)
            missing = self.host.unapplied(path, access, heirs)
        except OSError as error:
            raise Failure(f"Windows did not set the rights of {path}: {error}. The stand is not "
                          "configured, and nothing after this was changed") from None
        if missing:
            raise Failure(f"Windows reported no error, but the rights that the stand asked for "
                          f"are not in force on {', '.join(missing)}. The stand is not "
                          "configured, and nothing after this was changed")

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
        with self.new_profile(sid, name) if first else contextlib.nullcontext():
            with self.own_service("service") as service:
                pid = service.start()
        return pid

    def stop_service(self):
        with self.own_service("service") as service:
            service.stop()

    @contextlib.contextmanager
    def new_profile(self, sid, name):
        """In here Windows makes a profile. After an error its objects are not looked at."""
        service = sid == self.service_sid
        path = ntpath.join(self.host.service_users if service else self.host.users, name)
        # Windows also draws a picture for the account and names the file after it.
        picture = ntpath.join(self.host.pictures,
                              f"NT SERVICE+{name}.dat" if service else f"{name}.dat")
        for place in (path, picture):
            with contextlib.suppress(FileNotFoundError):
                self.host.look(place)
                raise Failure(f"{place} exists already")
        if self.host.profile(sid) is not None or self.host.hive(sid):
            raise Failure(f"Windows has a profile for {sid} already")
        self.note("profiles", sid, path=path, picture=picture, drawn=None, objects=None,
                  registered=False)
        # Nothing about a picture tells who made it. Windows would delete this file and draw a new
        # one, but nobody can while it is open. A later one is not the stand's.
        with self.host.make_file(picture, "O:BA") as file:
            self.fill(file, PICTURE, lambda number: self.note("profiles", sid, drawn=number))
            yield
            self.list_profile(sid)

    def list_profile(self, sid):
        """Note what Windows has put there, right after it reported success.

        Whoever owns an object may have got it from any program. So each one needs its own proof,
        see `origin`. What has none is not noted, and removal keeps it.
        """
        path, registered = self.part("profiles")[sid]["path"], self.host.profile(sid)
        if registered is None:
            self.note("profiles", sid, objects={})
            return
        if not registered:
            raise Failure(f"The entry {sid} in the list of profiles has no path")
        if registered.casefold() != path.casefold():
            raise Failure(f"The profile is at {registered}, not at {path}")
        objects, waiting = {}, [""]
        while waiting:
            inner = waiting.pop()
            place = ntpath.join(path, inner) if inner else path
            try:
                info = self.host.look(place)
                names = self.host.names(place) if info.kind == "directory" else ()
            except FileNotFoundError:
                continue  # Windows is still busy with it, and this one has gone again.
            proof = "directory"
            if inner:
                try:
                    proof = self.origin(sid, path, inner, info)
                except OSError:  # Not in the default profile, or nobody can read it now.
                    proof = None
            if proof:
                objects[inner.casefold()] = [info.number, proof]
            elif info.owner != sid:
                self.unknown.append(f"{place}, {info.kind} of {info.owner}")
            waiting += [ntpath.join(inner, name) for name in names]
        self.note("profiles", sid, objects=objects, registered=True)

    def origin(self, sid, path, inner, info):
        """What shows that Windows made this object for the new profile, or None.

        Windows copies the default profile, so the same object is there. Two more it always makes
        itself. The registry of the account differs from any copy, but Windows says which files
        that is, and nobody can read them now.
        """
        place = ntpath.join(path, inner)
        for hive, suffix in HIVES.items():
            rest = inner[len(hive):]
            if inner.casefold().startswith(hive.casefold()) and info.kind == "file" and (
                    self.host.registry_file(sid + suffix) or "").casefold() == ntpath.join(
                        path, hive).casefold():
                if rest.upper() in ("", ".LOG1", ".LOG2") and self.host.in_use(place):
                    return "registry"
                if LOG.fullmatch(rest):
                    return "log"  # Its name still has to fit, see `registry_logs`.
        if inner.casefold() == LOW and info.kind == "directory":
            return "directory"
        if inner.casefold() == INI and info.kind == "file":
            with self.host.take(place) as file:
                return digest(INI_CONTENT) if file.info.number == info.number and (
                    file.read() == INI_CONTENT) else None
        twin = ntpath.join(self.host.default_profile, inner)
        if self.host.look(twin).kind != info.kind:
            return None
        if info.kind == "directory":
            return "directory"
        if info.kind == "link":
            target = self.host.target(place).casefold()
            wanted = self.host.target(twin).casefold().replace(
                self.host.default_profile.casefold(), path.casefold())
            return f"link {target}" if target == wanted else None
        with self.host.take(place) as file, self.host.take(twin) as model:
            data = file.read()
            return digest(data) if file.info.number == info.number and (
                data == model.read()) else None

    def registry_logs(self, sid):
        """The exact names of the logs that the registry of this account has made.

        The head of its file has the number that is part of these names. It can only be read once
        Windows has closed it. The journal keeps the names, because that file may go first.
        """
        known, names, unsound = self.part("profiles")[sid], [], []
        if known.get("logs") is not None:
            return
        for hive in HIVES:
            number, proof = known["objects"].get(hive.casefold(), (None, None))
            if proof != "registry":
                continue
            with contextlib.suppress(FileNotFoundError), self.host.take(
                    ntpath.join(known["path"], hive)) as file:
                if file.info.number == number:
                    found = log_names(hive, file.read())
                    if found is None:
                        unsound.append(hive)
                    names += found or []
        self.note("profiles", sid, logs=[name.casefold() for name in names], unsound=unsound)

    def from_windows(self, sid, path, file):
        """Whether this open object of a profile is one that Windows made, and still the same."""
        known = self.part("profiles")[sid]
        inner = path[len(known["path"]) + 1:].casefold()
        number, proof = (known["objects"] or {}).get(inner, (None, None))
        if proof is None or file.info.number != number:
            return False
        if proof == "directory":
            return file.info.kind == "directory"
        if proof.startswith("link "):
            return file.info.kind == "link" and (
                f"link {self.host.target(path).casefold()}" == proof)
        if file.info.kind != "file":
            return False
        return proof == "registry" or (inner in known["logs"] if proof == "log"
                                       else digest(file.read()) == proof)

    def adopt(self, name, made):
        """Note what a program of the owner has made on behalf of the stand.

        On a personal computer its owner is a person, which proves nothing, and neither does a
        look at the name afterwards. `made` is the volume and the number that the program itself
        reported: it read them from the descriptor of the call that made the object under a
        name that nothing had. Whatever has the name with other numbers is not noted and stays.
        """
        with self.within(name), self.host.take(self.path(name)) as file:
            if file.info.kind == "link" or file.info.volume != self.held.info.volume or (
                    file.info.owner not in {self.owner, *self.accounts()}) or (
                        numbers(file.info) != short(made)):
                raise Failure(f"{self.path(name)} is not from the measurement, it stays")
            if file.info.kind == "directory":
                self.note("directories", name, number=file.info.number)
            else:
                self.note("files", name, digest=digest(file.read()), number=file.info.number)

    def confirm(self):
        """Whether each file still holds what the stand wrote. Those in `work` come and go."""
        found = {}
        for name in self.part("files"):
            if name.startswith("work/"):
                continue
            found[name] = self.unchanged(name)
        return found

    def unchanged(self, name):
        """Whether this is the very file that the stand wrote, with the same content."""
        known = self.part("files")[name]
        with self.host.take(self.path(name)) as file:
            return ([file.info.volume, file.info.number, digest(file.read())]
                    == [self.held.info.volume, known["number"], known["digest"]])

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
            if not known["made"]:
                raise Failure(f"{known['name']}: {UNCONFIRMED}")
            if service.config() != {name: known[name] for name in ("title", "command", "account")}:
                raise Failure(f"The service {known['name']} was changed or is not from the stand, "
                              "it stays")
        except BaseException:
            service.close()
            raise
        return service

    # Removal

    def remove(self, build=None):
        """Undo everything in the journal. Return the problems.

        No file and no account is deleted before the search is complete. After a problem the
        journal stays, so the command can be repeated. `build` has the search program for the case
        that the one of the stand is gone.
        """
        self.searched = None
        self.build = Path(build) if build else self.build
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
        attempt("journal", self.unconfirmed)
        attempt("access probe", self.look_outside)
        if not problems:
            attempt("registry of the stand accounts", self.unload)
        if not problems:  # Every time. What an earlier removal saw may be different now.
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
        if not problems:
            attempt(self.root, self.remove_rest)
        if problems and self.journal:
            problems.append(self.remains())
        self.close()
        return problems

    def remains(self):
        """What there still is of the stand, by a look at it. Its journal is one of these things."""
        found, unknown = [self.path(NAME)], []

        def look(what, action):
            try:
                there = action()
            except FileNotFoundError:
                return
            except OSError:
                unknown.append(what)
                return
            if there:
                found.append(what)
        for part, what in (("accounts", "account"), ("services", "service")):
            for known in self.part(part).values():
                name = known["name"]
                if part == "accounts":
                    look(f"{what} {name}", lambda: self.host.account(name))
                else:
                    look(f"{what} {name}", lambda: self.there(name))
        for sid, known in self.part("profiles").items():
            look(known["path"], lambda: self.host.look(known["path"]))
            look(known["picture"], lambda: self.host.look(known["picture"]))
            look(f"entry {sid} in the list of profiles",
                 lambda: self.host.profile(sid) is not None)
        for part in ("directories", "files"):
            for name in self.part(part):
                if "/" not in name or name == f"bin/{SEARCH}":
                    look(self.path(name), lambda: self.host.look(self.path(name)))
        text = "Still there under a name of the stand: " + ", ".join(found)
        return text + (f". Could not be looked at: {', '.join(unknown)}" if unknown else "")

    def there(self, name):
        service = self.host.service(name)
        if service:
            service.close()
        return bool(service)

    def unconfirmed(self):
        """Name what the journal announced but never confirmed, before anything is deleted."""
        problems = []
        for part in ("directories", "files"):
            for name, known in self.part(part).items():
                if known["number"] is None:
                    with contextlib.suppress(FileNotFoundError):
                        self.host.look(self.path(name))
                        problems.append(f"{self.path(name)} stays. {UNCONFIRMED}")
        for role, known in self.part("accounts").items():
            if not known["sid"] and self.host.account(known["name"]):
                problems.append(f"The account {known['name']} stays. {UNCONFIRMED}")
        for sid in self.part("profiles"):
            problems += self.unconfirmed_profile(sid)
        return problems

    def unconfirmed_profile(self, sid):
        """The three things that Windows makes for an account, as far as nothing proves it."""
        known, problems = self.part("profiles")[sid], []
        with contextlib.suppress(FileNotFoundError):
            if known["objects"] is None and self.host.look(known["path"]):
                problems.append(f"{known['path']} stays. {UNCONFIRMED}")
        with contextlib.suppress(FileNotFoundError):
            number = self.host.look(known["picture"]).number
            if known["drawn"] is None:
                problems.append(f"{known['picture']} stays. {UNCONFIRMED}")
            elif number != known["drawn"]:
                problems.append(f"{known['picture']} is not the file that the stand put there, "
                                "it stays")
        if not known["registered"] and self.host.profile(sid) is not None:
            problems.append(f"The entry {sid} in the list of profiles stays. {UNCONFIRMED}")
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
        if self.part("services").get("service", {}).get("made"):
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
        """Windows keeps the registry of a virtual account loaded after its service has ended.

        By force it goes only from a runner that is thrown away. No document of Microsoft describes
        that call, so on the computer of a person the registry stays until the next restart.
        """
        for sid in self.part("profiles"):
            if sid in self.accounts() and self.host.hive(sid):
                try:
                    self.host.unload(sid, self.hosted)
                except OSError as error:
                    raise Failure(f"HKEY_USERS\\{sid} is still loaded, Windows has it open. "
                                  "Restart the computer and repeat the removal: "
                                  f"{error}") from None

    @property
    def hosted(self):
        return self.part("stand")["stand"]["hosted"]

    def look_outside(self):
        """Name what an interrupted access probe may have left in the account of a person.

        It puts a registry key, an entry in Credential Manager and a text in the clipboard there.
        The last two end with the sign-in.
        """
        if self.hosted:
            return []  # The owner is an account of the stand. All of it goes with that account.
        problems = []
        for known in self.part("outside").values():
            if known["gone"]:
                continue
            try:
                keys = self.host.keys(self.owner, known["name"] or PROBE)
            except FileNotFoundError:
                raise Failure(f"The registry of {self.owner} is not loaded, so nobody can look "
                              "into it. Sign in with that account and repeat the "
                              "removal") from None
            for key, value in keys.items():
                ours = known["name"] == key and value is not None and value == known["digest"]
                problems.append(f"HKEY_USERS\\{self.owner}\\Software\\{key} stays. " + (
                    "Its value is the one that the access probe wrote" if ours else
                    "Nothing shows that it is from the access probe"))
            if self.host.signed_in(known["session"]):
                problems.append(f"Credential Manager of {self.owner} may still have "
                                f"{known['name'] or PROBE + '...'}, and the clipboard a synthetic "
                                "text. Both end with the sign-in. Sign out of Windows, sign in "
                                "and repeat the removal")
        return problems

    def search_program(self):
        name = f"bin/{SEARCH}"
        with contextlib.suppress(FileNotFoundError):
            if name in self.part("files") and self.unchanged(name):
                return self.path(name)
        if self.build:
            return str(self.build / SEARCH)
        raise Failure(f"{self.path(name)} is missing or was changed, so nothing shows what is "
                      "left. Build the programs again and repeat the removal with --build")

    def witness(self):
        """The search has to find this file, or its silence means nothing. Return path and owner."""
        name = f"witness-{self.mark}.bin"
        try:
            return self.path(name), self.host.look(self.path(name)).owner
        except FileNotFoundError:  # An installation or a removal may have stopped without it.
            owner = next(iter(self.accounts()), ADMINISTRATORS)
            self.file(name, b"synthetic", f"O:{owner}D:P{FULL}")
            return self.path(name), owner

    def search(self):
        """Look for what these accounts have left and for the mark. Outside, only name it.

        Also without any account: the journal cannot tell what else happened before it stopped.
        """
        program, sids, (witness, holder) = self.search_program(), self.accounts(), self.witness()
        seen = self.host.search(program, self.mark, sorted(sids))
        if {path.casefold(): sid for path, sid in seen.found.items()}.get(
                witness.casefold()) != holder:
            return ["it does not find the witness of the stand, so it proves nothing"]
        self.searched = seen.count
        inside = [self.root, *(known[key] for known in self.part("profiles").values()
                               for key in ("path", "picture"))]
        problems = [f"{path} belongs to {sids[owner]} but is outside the stand, it stays"
                    if owner in sids else
                    f"{path} has the mark of the stand in its name but belongs to "
                    f"{owner or 'an unknown account'}. That does not show who made it, it stays"
                    for path, owner in sorted(seen.found.items())
                    if not any(self.below(path, place) for place in inside)]
        return problems + [f"{path} cannot be searched: {reason}"
                           for path, reason in sorted(seen.gaps.items())]

    @staticmethod
    def below(path, place):
        path, place = path.casefold(), place.casefold()
        return path == place or path.startswith(place + "\\")

    def remove_profile(self, sid):
        known = self.part("profiles")[sid]
        path, registered = known["path"], self.host.profile(sid)
        problems = self.unconfirmed_profile(sid)
        if problems:
            return problems
        if registered == "":
            return [f"The entry {sid} in the list of profiles {NO_PATH}, and so does {path}"]
        if registered is not None and registered.casefold() != path.casefold():
            return [f"it is registered at {registered}, not at {path}, both stay"]
        if self.host.hive(sid):
            return ["its registry is still loaded"]
        if known["objects"]:
            self.registry_logs(sid)
        problems = self.clear(path, {sid} & set(self.accounts()),
                              lambda place, file: self.from_windows(sid, place, file))
        if problems and known.get("unsound"):
            problems.append(
                f"The head of {' and '.join(known['unsound'])} in {path} is incomplete or was "
                "changed, so nothing shows which transaction logs are its own. Files with such "
                "names stay")
        problems += self.remove_picture(known)
        if not problems and registered is not None:
            self.host.forget_profile(sid)
            if self.host.profile(sid) is not None:  # Only a look shows that it is gone.
                problems.append(f"The entry {sid} in the list of profiles is still there")
        return problems

    def remove_picture(self, known):
        try:
            taken = self.host.take(known["picture"])
        except FileNotFoundError:
            return []
        with taken as held:
            if [held.info.volume, held.info.number] != [self.held.info.volume, known["drawn"]] or (
                    held.read() not in (PICTURE, b"")):  # An empty one was never finished.
                return [f"{known['picture']} is not the file that the stand put there, it stays"]
            held.remove()
        return []

    def clear(self, path, sids, proven=lambda path, file: False):
        """Delete a file or a directory. Return a reason for each path that stays.

        An object goes if its owner is one of these accounts of the stand or if it is proven
        otherwise. A directory stays with what is in it.
        """
        try:
            taken = self.host.take(path)
        except FileNotFoundError:
            return []
        except OSError as error:
            return [f"{path}: {error}, it stays"]
        try:
            with taken as held:
                if held.info.volume != self.held.info.volume:
                    return [f"{path} is on another volume, it stays"]
                problems = []
                if held.info.kind == "directory":  # A link has another kind and is not entered.
                    for name in self.host.names(path):
                        problems += self.clear(ntpath.join(path, name), sids, proven)
                if held.info.owner not in sids and not proven(path, held):
                    return problems + [f"{path} is not from the stand, it stays"]
                if problems:
                    return problems + [f"{path} stays with what is in it"]
                held.remove()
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
            if known["number"] is None:
                return [f"{path} stays. {UNCONFIRMED}"]
            if [held.info.volume, held.info.number, held.info.kind] != [
                    self.held.info.volume, known["number"], "directory"]:
                return [f"{path} is not the directory that the stand made, it stays"]
            problems, sids = [], set(self.accounts())
            for entry in sorted(self.host.names(path), key=lambda entry: entry == SEARCH):
                inner = f"{name}/{entry}"
                if entry == SEARCH and problems:
                    break  # The next removal needs it.
                if inner in self.part("files"):
                    try:
                        self.remove_file(inner)
                    except (Failure, OSError) as error:
                        problems.append(str(error))
                elif inner not in self.part("directories"):  # Those were named already.
                    problems += self.clear(ntpath.join(path, entry), sids)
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
            if known["number"] is None:
                raise Failure(f"{path} stays. {UNCONFIRMED}")
            if [held.info.volume, held.info.number, held.info.kind] != [
                    self.held.info.volume, known["number"], "file"]:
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
        if not known["sid"]:
            raise Failure(UNCONFIRMED)
        if found != {"sid": known["sid"], "comment": self.title}:
            raise Failure("it is not the stand's own account, it stays")
        self.host.delete_account(known["name"])

    def remove_rest(self):
        """The files next to the journal, the programs, the journal, and the directory.

        The search program goes right before the journal, because a repeated removal needs it.
        """
        problems = []
        for name in self.host.names(self.root):
            if name == NAME or name in self.part("directories"):
                continue
            try:
                if name not in self.part("files"):
                    raise Failure(f"{self.path(name)} is not from the stand, it stays")
                self.remove_file(name)
            except (Failure, OSError) as error:
                problems.append(str(error))
        if not problems and "bin" in self.part("directories"):
            problems = self.remove_directory("bin")
        if problems:
            return problems
        self.journal.file.remove()
        self.journal.file.close()
        self.journal = None
        self.held.remove()
        return []


def removed(stand, build):
    """Remove the stand and say how it ended. Only a search in this very call allows success."""
    problems = stand.remove(build)
    if stand.searched is None:
        problems.append("The volumes were not searched, so nothing shows what else is left")
    for problem in problems:
        print(f"Not removed: {problem}", file=sys.stderr)
    if problems:
        return 1
    print(f"The volumes were searched, {stand.searched} objects, and the stand is removed")
    return 0


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    actions = parser.add_subparsers(dest="action", required=True)
    install = actions.add_parser("install")
    install.add_argument("--build", type=Path, required=True, help="directory from windows/build")
    remove = actions.add_parser("remove")
    remove.add_argument("--build", type=Path, help="directory from windows/build, only if the "
                                                   "search program of the stand is gone")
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
        return removed(stand, options.build)
    except (Failure, OSError) as error:
        print(error, file=sys.stderr)
        return FAILED
    finally:
        stand.close()


if __name__ == "__main__":
    sys.exit(main())
