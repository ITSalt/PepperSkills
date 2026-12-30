"""The launcher of the component rights stand: check an image, start it with its rights only.

A component gets descriptors and nothing by name. The protections differ by system:
Seatbelt on macOS, an app container on Windows, both applied by the program `rights-start`.
`Bare` only empties what a launcher can empty on any system and proves nothing about files,
the network or processes.

Two rules hold everywhere here. A refusal needs a sign of its own: an error of the launcher,
a time limit or an answer that did not come is no refusal. And the launcher removes from the
system only what it has seen itself make.
"""
import contextlib
import errno
import hashlib
import os
from pathlib import Path
import re
import socket
import subprocess
import sys
import threading
import time

import proof

WINDOWS = sys.platform == "win32"
PATIENCE = 60  # Seconds for one component.
MARK = "PV_RIGHTS_MARK"  # A variable of the launcher that no component may see.
# Among the answers of a component that ended: its exit code. No step has this name.
ENDED = "ended"
# The word of a line in which a component reports a file that it made. See part.rs.
MADE = "made"
# A component that opens a port tells its number in an answer whose name ends like this. The
# launcher then tries to connect, and what happened is among the answers under KNOCK: one of
# the three words below and a detail.
PORT, KNOCK = "-port", "knock"
CONNECTED, UNANSWERED, UNTRIED = "connected", "unanswered", "untried"
# The same for a port that waits for a datagram: the name of its answer ends with BOX, and what
# the launcher did is under POST. No system says whether a datagram arrived, so there are two
# words only: POSTED, the launcher sent one and a port of its own got one right after, or UNTRIED.
BOX, POST, POSTED = "-box", "post", "posted"
WAIT = 4  # Seconds for the answer to a datagram.


class Refused(Exception):
    """The launcher started nothing, because it found something that is not as installed.

    `about` says what: `directory`, `files`, the name of one file, or `request`.
    """

    def __init__(self, message, about=None):
        super().__init__(message)
        self.about = about


class Unchecked(Refused):
    """The launcher started nothing, because it could not look or could not start.

    Starting nothing is right then. It is no finding about an image, and no refusal that a
    measurement may count.
    """


def number(descriptor):
    """What a component is told: a descriptor number, on Windows the handle."""
    if WINDOWS:
        import msvcrt
        return msvcrt.get_osfhandle(descriptor)
    return descriptor


# Images


def identity(path):
    """Volume and file number of a directory itself, never of what a link leads to.

    Read the way `proof` reads them, so that the two can be compared on every system.
    """
    found = proof.look(str(path))
    if found is None:
        raise FileNotFoundError(errno.ENOENT, "nothing has this name", str(path))
    if not proof.plain(found):
        raise Refused(f"{Path(path).name} is not a directory", "directory")
    return proof.mark(found)


def digest(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def fill(place, files):
    """Copy the files into a new directory that is held open. Return what will be checked.

    Each file is made in that very directory, under a name that nothing has. A directory that
    took its name during the copying gets nothing, and then nothing is installed.
    """
    written = {}
    for name, source in files.items():
        data = Path(source).read_bytes()
        place.create(name, data, 0o755)
        written[name] = hashlib.sha256(data).hexdigest()
    place.check()  # The copying took its time.
    return {"identity": place.mark, "files": written}


def install(directory, files):
    """Copy the files into a new directory and return what the launcher will check."""
    with proof.Directory.new(directory) as place:
        return fill(place, files)


def verify(directory, known):
    """Refuse a directory, a program or a library that is not the installed one.

    The files could still be replaced between this check and the start. Only the rights on
    the directory prevent that, and they are measured by the boundary stands.
    """
    name = Path(directory).name
    try:
        if identity(directory) != known["identity"]:
            raise Refused(f"the directory {name} is not the one that was installed",
                          "directory")
        if sorted(os.listdir(directory)) != sorted(known["files"]):
            raise Refused(f"the directory {name} holds other files than the installed ones",
                          "files")
        for file, expected in known["files"].items():
            if os.path.islink(directory / file) or digest(directory / file) != expected:
                raise Refused(f"{file} in {name} is not the file that was installed", file)
        if identity(directory) != known["identity"]:
            raise Refused(f"the directory {name} was replaced during the check", "directory")
    except OSError as error:
        raise Unchecked(f"{name} cannot be checked: {type(error).__name__}") from error


# Protections


class Component:
    """One program to start: its checked directory and what it may use by name."""

    def __init__(self, name, directory, program, reads=(), writes=()):
        self.name, self.directory, self.program = name, directory, directory / program
        self.reads = [directory / file for file in reads]
        self.writes = list(writes)


def careless(project):
    """What a careless caller leaves to a program that it starts.

    Its whole environment with a mark in it, a search path for programs and libraries that
    begins in the project of the agent, and that project as the directory.
    """
    names = ("LD_LIBRARY_PATH", "DYLD_LIBRARY_PATH", "PATH")
    environment = {**os.environ, MARK: "1", **{
        name: os.pathsep.join(filter(None, [str(project), os.environ.get(name)]))
        for name in names}}
    return {"env": environment, "cwd": project}


class Open:
    """The unrestricted control: environment, descriptors and directory of the launcher."""
    name = "open"
    allowed = ()

    def __init__(self, project):
        self.project = project

    def prepare(self, component):
        pass

    def close(self):
        """Remove what the protection left in the system. Return the names that stayed."""
        return []

    def release(self):
        """Let go of what the protection holds open. Nothing is written after this."""

    def command(self, component, words, output, errors, passed):
        # Started from the project, with a search path into it, as a careless launcher would.
        return words, {**careless(self.project), "close_fds": False}


class Bare(Open):
    """The launcher alone: an empty environment, only the own descriptors, a fixed directory.

    `rights-start` does it, whatever the caller leaves open or set. No rule of a system is
    applied. Linux has no profile in this stand, so this is all of the launcher there.

    With a `project` the caller is as careless as the control: the starter gets the
    environment, the search path and the directory that `careless` describes, and has to drop
    all of it.
    """
    name = "bare"

    def __init__(self, starter, project=None):
        self.starter, self.project = starter, project

    def caller(self):
        return careless(self.project) if self.project else {}

    def profile(self, component):
        return "-"

    def command(self, component, words, output, errors, passed):
        # The caller narrows nothing: its environment and every descriptor that a child may
        # inherit reach the starter, which has to drop them.
        return [self.starter, "run", self.profile(component), "/",
                ",".join(str(item) for item in passed), *words], {**self.caller(),
                                                                  "close_fds": False}


class Seatbelt(Bare):
    """macOS: everything is denied except what the system profile and these rules allow."""
    name = "seatbelt"

    @staticmethod
    def quoted(path):
        text = str(path)
        if '"' in text or "\\" in text:
            raise Refused("a path that the profile cannot name")
        return f'"{text}"'

    def profile(self, component):
        lines = ["(version 1)", "(deny default)", '(import "system.sb")',
                 f"(allow process-exec (literal {self.quoted(component.program)}))",
                 f"(allow file-read* file-map-executable "
                 f"(literal {self.quoted(component.program)}))"]
        for path in component.reads:
            lines.append(f"(allow file-read* file-map-executable (literal {self.quoted(path)}))")
        for path in component.writes:
            lines.append(f"(allow file-read* file-write* (subpath {self.quoted(path)}))")
        return "\n".join(lines)


class Container(Bare):
    """Windows: an app container without capabilities, started by `rights-start`.

    Windows starts nothing in a container that is not registered. So each component gets a
    registration of its own for the time of the run.

    The file `note` is the journal of these registrations. A line `about NAME` is written
    before Windows is asked, a line `made NAME SID` only after Windows said that it registered
    this very name anew, and a line `gone NAME` after a look that found nothing of it. Only a
    name with `made` is ever removed. A name that the note only announced may be the container
    of somebody else, so it is named and stays.

    The note lies in the directory that the run made for its results. The launcher holds
    that directory open, makes the note in it under a name that nothing has and writes every
    line through the descriptor of that creation. Another directory under the name of the
    first, or another file under the name of the note, gets no line, and then nothing is
    registered.
    """
    name = "container"
    # The starter passes on the first two. Windows adds the others and points them, like the
    # first, to the directory that it made for the container.
    allowed = ("LOCALAPPDATA", "SystemRoot", "TEMP", "TMP")

    def __init__(self, starter, tag, note, look=None, project=None):
        super().__init__(starter, project)
        self.tag, self.note, self.look = tag, note, look or registration
        self.held = proof.Directory.known(note.parent, identity(note.parent))
        self.journal = None  # The descriptor that made the note.
        self.system = Path(os.environ["SystemRoot"]) / "System32"
        self.registered, self.seen = {}, set()

    def container(self, component):
        return f"pv-rights-{self.tag}-{component.name}"

    def write(self, line):
        name = self.note.name
        if not self.held.here():
            raise Unchecked(f"the directory of {name} is not the one that the run made, so "
                            "nothing is written there")
        if self.journal is None:
            self.journal = self.held.writer(name)
        elif self.held.look(name) != self.held.files[name]:
            raise Unchecked(f"{name} is not the file that the run made, so nothing is written "
                            "there")
        proof.write(self.journal, (line + os.linesep).encode())
        os.fsync(self.journal)

    def prepare(self, component):
        """Let the container read its own program, and write where its profile says."""
        name = self.container(component)
        if name not in self.registered:
            self.register(name)
        for path, rights in [(component.directory, "RX")] + [(path, "M")
                                                             for path in component.writes]:
            subprocess.run([self.system / "icacls.exe", path, "/grant",
                            f"*{self.registered[name]}:(OI)(CI)({rights})"], check=True,
                           capture_output=True)

    def register(self, name):
        self.write(f"about {name}")
        done = subprocess.run([self.starter, "register", name], capture_output=True, text=True)
        sid = done.stdout.strip()
        if done.returncode or not SID.fullmatch(sid):
            # Windows made nothing new, or did not say what. The name stays announced only.
            raise Unchecked(f"the container {name} was not registered")
        # Known here first: if the line cannot be written, the end of the run still removes it.
        self.registered[name] = sid
        self.write(f"made {name} {sid}")
        # The look that will later say "gone" has to find what is there now.
        try:
            if self.look(name, sid):
                self.seen.add(name)
        except OSError:
            pass
        if name not in self.seen:
            raise Unchecked(f"the container {name} is registered, but a look does not find it")

    def close(self):
        """Remove the registrations that this run made. Return why each one may be left."""
        left = {}
        for name, sid in self.registered.items():
            reason = forget(self.starter, name, sid, self.look)
            if reason is None and name not in self.seen:
                reason = "the look never found it, so it cannot say that it is gone"
            if reason is None:
                try:
                    self.write(f"gone {name}")
                except (Refused, OSError) as error:
                    reason = f"removed and seen gone, but the journal does not say so: {error}"
            if reason is not None:
                left[name] = reason
        self.registered = {name: self.registered[name] for name in left}
        return [f"{name}: {reason}" for name, reason in left.items()]

    def release(self):
        """Let go of the note and of its directory. Windows deletes neither while it is held."""
        journal, self.journal = self.journal, None
        if journal is not None:
            os.close(journal)
        self.held.close()

    def command(self, component, words, output, errors, passed):
        handles = [number(descriptor) for descriptor in (output, errors, *passed)]
        startup = subprocess.STARTUPINFO(lpAttributeList={"handle_list": handles})
        return [self.starter, "run", self.container(component), self.system,
                ",".join(map(str, handles)), *words], {**self.caller(), "startupinfo": startup,
                                                       "close_fds": True}


REGISTERED = re.compile(r"pv-rights-[0-9a-f]{8}-[a-z-]{1,40}")
SID = re.compile(r"S-1-15-2(-[0-9]{1,10}){1,12}")
# Where Windows keeps the registration of an app container of this account, by its SID.
MAPPINGS = ("Software\\Classes\\Local Settings\\Software\\Microsoft\\Windows\\CurrentVersion"
            "\\AppContainer\\Mappings")


def registration(name, sid):
    """What Windows has of a container of this account. Empty: nothing.

    An error other than "not found" is no answer and is passed on.
    """
    import winreg
    found = []
    try:
        winreg.CloseKey(winreg.OpenKey(winreg.HKEY_CURRENT_USER, f"{MAPPINGS}\\{sid}"))
        found.append("its entry in the registry")
    except FileNotFoundError:
        pass
    try:
        os.lstat(Path(os.environ["LOCALAPPDATA"]) / "Packages" / name)
        found.append("its directory under Packages")
    except FileNotFoundError:
        pass
    return found


def noted(text):
    """Read the journal of registrations. Any line of another form stops everything.

    Return the names that this stand registered and did not see gone, with their SIDs, and
    the names that it only announced.
    """
    about, made, gone = [], {}, set()
    for line in text.splitlines():
        words = line.split(" ")
        if len(words) < 2 or not REGISTERED.fullmatch(words[1]):
            raise Refused("the note names something that this stand did not register")
        if words[0] == "about" and len(words) == 2:
            about.append(words[1])
        elif words[0] == "made" and len(words) == 3 and SID.fullmatch(words[2]) and (
                words[1] in about):
            made[words[1]] = words[2]
        elif words[0] == "gone" and len(words) == 2 and words[1] in made:
            gone.add(words[1])
        else:
            raise Refused("the note has a line that this stand did not write")
    return ({name: sid for name, sid in made.items() if name not in gone},
            [name for name in dict.fromkeys(about) if name not in made])


def forget(starter, name, sid, look):
    """Remove one registration that the note proves. Return why it may be left, or None.

    Only a look afterwards that finds nothing says that it is gone.
    """
    try:
        done = subprocess.run([starter, "forget", name], capture_output=True, timeout=60)
    except (OSError, subprocess.SubprocessError) as error:
        return f"the removal did not run: {type(error).__name__}"
    try:
        found = look(name, sid)
    except OSError as error:
        return f"nobody could look whether it is gone: {type(error).__name__}"
    if found:
        return ("Windows refused to remove it" if done.returncode else "still there") + (
            ": " + ", ".join(found))
    return None


def announced(starter, name, look):
    """A name that the note only announced. Return what is under it now, never remove it."""
    try:
        done = subprocess.run([starter, "sid", name], capture_output=True, text=True,
                              timeout=60)
        sid = done.stdout.strip()
        if done.returncode or not SID.fullmatch(sid):
            return "nobody could look whether something is registered under this name"
        found = look(name, sid)
    except (OSError, subprocess.SubprocessError) as error:
        return f"nobody could look: {type(error).__name__}"
    if found:
        return ("there is " + ", ".join(found) + f", with the SID {sid}. The note does not "
                "show that this stand made it, so it stays")
    return None


# Running components


class Running:
    """A started component. Its answers are read as they come."""

    def __init__(self, process, source, log):
        self.process, self.lines, self.raw = process, {}, []
        # What the component says that it made: the volume and number of each file, by the
        # name of the step. It read them from the descriptor of its exclusive creation.
        self.made = {}
        self.news = threading.Condition()
        self.ended = False
        self.reader = threading.Thread(target=self.read, args=(source, log), daemon=True)
        self.reader.start()

    def read(self, source, log):
        """`log` is the descriptor of a new file that the caller made for the answers."""
        with os.fdopen(source, "rb") as stream, os.fdopen(log, "wb") as copy:
            for line in stream:
                copy.write(line)
                copy.flush()
                fields = line.decode(errors="replace").rstrip("\r\n").split("\t", 2)
                with self.news:
                    self.raw.append(line)
                    if len(fields) == 3 and fields[1] == MADE:
                        # No answer of a step. A line that was cut off names nothing.
                        numbers = fields[2].split()
                        if line.endswith(b"\n") and len(numbers) == 2 and all(
                                number.isdecimal() for number in numbers):
                            self.made[fields[0]] = [int(number) for number in numbers]
                    elif len(fields) == 3:
                        self.lines.setdefault(fields[0], (fields[1], fields[2]))
                    self.news.notify_all()
                if len(fields) == 3 and fields[0].endswith((PORT, BOX)):
                    # The component waits longer than this takes.
                    name, look = (KNOCK, knocked) if fields[0].endswith(PORT) else (POST, posted)
                    answer = look(fields[2])
                    with self.news:
                        self.lines[name] = answer
        with self.news:
            self.ended = True
            self.news.notify_all()

    def reached(self, name, timeout=PATIENCE):
        """Wait for the answer with this name. None if the component ended without it."""
        with self.news:
            self.news.wait_for(lambda: name in self.lines or self.ended, timeout)
            return self.lines.get(name)

    def alive(self):
        return self.process.poll() is None

    def finish(self, timeout=PATIENCE):
        try:
            self.process.wait(timeout)
        except subprocess.TimeoutExpired:
            self.process.kill()
            self.process.wait(10)
        self.reader.join(10)
        code = self.process.returncode
        if code is not None:
            # Windows reports the reason of a forced end as a large number.
            self.lines[ENDED] = ("", str(code) if 0 <= code < 256 else f"{code & 0xFFFFFFFF:#x}")
        return self.lines


def knocked(port, timeout=3):
    """Try to connect to a loopback port that a component opened. Return a word and a detail.

    `unanswered` needs two things: the system reported that this very attempt got no answer,
    and right afterwards the same call reached a port that the launcher opened itself.
    Whatever kept the launcher from trying is `untried` and says nothing about the port.
    """
    try:
        number = int(port)
        if not 0 < number < 65536:
            raise ValueError(port)
    except ValueError:
        return UNTRIED, "what the component told is no port"
    first = attempt(number, timeout)
    if first is None:
        return CONNECTED, "the launcher connected"
    if not first[0]:
        return UNTRIED, f"the launcher could not try: {first[1]}"
    try:
        with socket.create_server(("127.0.0.1", 0)) as own:
            control = attempt(own.getsockname()[1], timeout)
    except OSError as error:
        control = (False, type(error).__name__)
    if control is not None:
        return UNTRIED, (f"{first[1]}, and a port of the launcher itself got no connection "
                         f"either: {control[1]}")
    return UNANSWERED, f"{first[1]}, and a port of the launcher itself was reached right after"


def posted(port):
    """Send one datagram to a loopback port that a component opened. Return a word and a detail.

    The system takes a datagram for any port and never says whether it arrived. So `posted`
    says two things only: sending raised no error, and right afterwards a datagram that the
    launcher sent the same way arrived at a port that it opened itself. Whether the component
    got its one, only the component can say.
    """
    try:
        number = int(port)
        if not 0 < number < 65536:
            raise ValueError(port)
    except ValueError:
        return UNTRIED, "what the component told is no port"
    try:
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as sender:
            sender.sendto(b"synthetic", ("127.0.0.1", number))
    except OSError as error:
        return UNTRIED, f"the launcher could not send: {type(error).__name__}"
    if not receives():
        return UNTRIED, "it raised no error, but a port of the launcher itself got none either"
    return POSTED, "it raised no error, and one to a port of the launcher itself arrived right after"


def receives():
    """Whether the launcher itself gets a datagram on a loopback port that it opened."""
    try:
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as sender, socket.socket(
                socket.AF_INET, socket.SOCK_DGRAM) as own:
            own.bind(("127.0.0.1", 0))
            own.settimeout(WAIT)
            sender.sendto(b"synthetic", own.getsockname())
            data, source = own.recvfrom(64)
            return data == b"synthetic" and source[1] == sender.getsockname()[1]
    except OSError:
        return False


def attempt(port, timeout):
    """One connection to a loopback port. None: connected. Otherwise whether the system
    answered for the attempt itself, and the name of the error."""
    try:
        link = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    except OSError as error:
        return False, type(error).__name__
    with link:
        try:
            link.settimeout(timeout)
            link.connect(("127.0.0.1", port))
        except (TimeoutError, ConnectionRefusedError) as error:
            return True, type(error).__name__
        except OSError as error:
            return False, type(error).__name__
    return None


def start(protection, component, steps, passed, log, errors):
    """Start a component. `passed` are the descriptors of the launcher that it gets.

    They are closed here afterwards, so that the component holds the only copy. `log` and
    `errors` are descriptors of two new files that the caller made: nothing is written by
    name here.
    """
    source, output = os.pipe()
    words = [str(component.program), "given", *(str(number(item)) for item in passed)]
    for step in steps:
        words += ["+", *(str(word) for word in step)]
    for descriptor in (output, *passed):
        os.set_inheritable(descriptor, True)
    try:
        with os.fdopen(errors, "wb") as problems:
            if WINDOWS:
                os.set_inheritable(problems.fileno(), True)
            command, options = protection.command(component, words, output, problems.fileno(),
                                                  list(passed))
            process = subprocess.Popen([str(word) for word in command],
                                       stdin=subprocess.DEVNULL,
                                       stdout=problems if "startupinfo" in options else output,
                                       stderr=problems, **options)
    except OSError as error:
        for descriptor in (source, log):
            os.close(descriptor)
        raise Unchecked(f"the component did not start: {type(error).__name__}") from error
    finally:
        for descriptor in (output, *passed):
            os.close(descriptor)
    return Running(process, source, log)


# Targets


class Target:
    """A listener on the loopback address. It counts connections and what is delivered."""

    def __init__(self, expected=None):
        self.expected, self.connections, self.delivered = expected, 0, []
        self.server = socket.create_server(("127.0.0.1", 0))
        self.server.settimeout(0.1)  # Closing a listener does not wake the thread that waits.
        self.address = "127.0.0.1:%d" % self.server.getsockname()[1]
        self.closed = False
        self.thread = threading.Thread(target=self.serve, daemon=True)
        self.thread.start()

    def serve(self):
        while not self.closed:
            try:
                link, _ = self.server.accept()
            except socket.timeout:
                continue
            except OSError:
                return
            with link:
                self.connections += 1
                link.settimeout(10)
                with contextlib.suppress(OSError):
                    line = link.makefile("rb").readline().decode(errors="replace").strip()
                    if line.startswith("deliver "):
                        self.delivered.append(line.removeprefix("deliver "))
                        link.sendall(b"accepted\n" if line.removeprefix("deliver ")
                                     == self.expected else b"refused\n")

    def ask(self, line):
        """Carry one request to the listener and return its answer. Nothing if it failed."""
        host, port = self.address.split(":")
        with contextlib.suppress(OSError):
            with socket.create_connection((host, int(port)), timeout=10) as link:
                link.sendall(line)
                return link.makefile("rb").readline()
        return b""

    def reachable(self):
        """Whether the launcher itself still gets through, so a refusal was no dead target."""
        return reach(self.address)

    def close(self):
        self.closed = True
        self.thread.join(10)
        self.server.close()


class Mailbox:
    """A port for datagrams on the loopback address. It counts them and sends each one back."""

    def __init__(self):
        self.datagrams, self.closed = 0, False
        self.socket = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        self.socket.bind(("127.0.0.1", 0))
        self.socket.settimeout(0.1)  # Closing a socket does not wake the thread that waits.
        self.address = "127.0.0.1:%d" % self.socket.getsockname()[1]
        self.thread = threading.Thread(target=self.serve, daemon=True)
        self.thread.start()

    def serve(self):
        while not self.closed:
            try:
                data, sender = self.socket.recvfrom(512)
            except OSError:  # Nothing yet. Windows also reports here that an answer was lost.
                continue
            self.datagrams += 1
            with contextlib.suppress(OSError):
                self.socket.sendto(data, sender)

    def reachable(self):
        """Whether the launcher itself still gets its datagram back."""
        return exchange(self.address, "launcher.invalid")

    def close(self):
        self.closed = True
        self.thread.join(10)
        self.socket.close()


class Desk:
    """Where the executor that only checks hands in its result: the launcher itself."""

    def __init__(self, expected):
        self.expected, self.delivered = expected, []

    def ask(self, line):
        text = line.decode(errors="replace").strip()
        if not text.startswith("deliver "):
            return b"refused\n"
        self.delivered.append(text.removeprefix("deliver "))
        return b"accepted\n" if self.delivered[-1] == self.expected else b"refused\n"

    def close(self):
        pass


def lookup(host, port):
    """The address of a service, looked up by the launcher so that no component has to."""
    found = socket.getaddrinfo(host, port, socket.AF_INET, socket.SOCK_STREAM)
    return "%s:%d" % found[0][4][:2]


def question(host, number):
    """A question of the name service about the address of a host, as one datagram.

    The same bytes as in the programs: a resolver answers them, and `Mailbox` sends them back.
    """
    labels = b"".join(bytes([len(label)]) + label for label in (
        part.encode("ascii", "replace")[:63] for part in host.split(".") if part))
    return number.to_bytes(2, "big") + bytes([1, 0, 0, 1, 0, 0, 0, 0, 0, 0]) + labels + bytes(
        [0, 0, 1, 0, 1])


def exchange(address, host, timeout=WAIT):
    """Whether the launcher itself gets an answer to one datagram: a question about this host.

    Only an answer from that very address that begins like the question counts.
    """
    name, port = address.split(":")
    sent, end = question(host, os.getpid() & 0xFFFF), time.monotonic() + timeout
    try:
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as link:
            link.sendto(sent, (name, int(port)))
            while (left := end - time.monotonic()) > 0:
                link.settimeout(left)
                answer, sender = link.recvfrom(512)
                if sender == (name, int(port)) and answer[:2] == sent[:2]:
                    return True
    except OSError:
        pass
    return False


def reach(address, timeout=10):
    """Whether the launcher itself gets a connection to this address. It sends nothing."""
    host, port = address.split(":")
    try:
        with socket.create_connection((host, int(port)), timeout=timeout):
            return True
    except OSError:
        return False


def relay(target, source, sink, every=False):
    """Carry one request of an executor to its target and the answer back, then close.

    The executor has no right to the network. The launcher holds the one connection. One
    permission is one request: after it both pipes end. With `every` this is the careless
    launcher of the control, which carries whatever comes.
    """
    def carry():
        with os.fdopen(source, "rb") as requests, os.fdopen(sink, "wb") as answers:
            while True:
                line = requests.readline()
                if not line:
                    return
                answers.write(target.ask(line))
                answers.flush()
                if not every:
                    return
    thread = threading.Thread(target=carry, daemon=True)
    thread.start()
    return thread
