"""The launcher of the component rights stand: check an image, start it with its rights only.

A component gets descriptors and nothing by name. The protections differ by system:
Seatbelt on macOS, an app container on Windows, both applied by the program `rights-start`.
`Bare` only empties what a launcher can empty on any system and proves nothing about files,
the network or processes.
"""
import contextlib
import hashlib
import os
from pathlib import Path
import re
import shutil
import socket
import stat
import subprocess
import sys
import threading

WINDOWS = sys.platform == "win32"
PATIENCE = 60  # Seconds for one component.
MARK = "PV_RIGHTS_MARK"  # A variable of the launcher that no component may see.
# Among the answers of a component that ended: its exit code. No step has this name.
ENDED = "ended"
# A component that opens a port tells its number in an answer whose name ends like this. The
# launcher then tries to connect, and what happened is among the answers under KNOCK.
PORT, KNOCK = "-port", "knock"


class Refused(Exception):
    """The launcher started nothing. The message is the reason."""


def number(descriptor):
    """What a component is told: a descriptor number, on Windows the handle."""
    if WINDOWS:
        import msvcrt
        return msvcrt.get_osfhandle(descriptor)
    return descriptor


# Images


def identity(path):
    """Volume and file number of a directory itself, never of what a link leads to."""
    found = os.lstat(path)
    reparse = getattr(found, "st_file_attributes", 0) & getattr(
        stat, "FILE_ATTRIBUTE_REPARSE_POINT", 0)
    if not stat.S_ISDIR(found.st_mode) or reparse:
        raise Refused(f"{Path(path).name} is not a directory")
    return [found.st_dev, found.st_ino]


def digest(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def install(directory, files):
    """Copy the files into a new directory and return what the launcher will check."""
    directory.mkdir()
    for name, source in files.items():
        shutil.copyfile(source, directory / name)
        (directory / name).chmod(0o755)
    return {"identity": identity(directory),
            "files": {name: digest(directory / name) for name in files}}


def verify(directory, known):
    """Refuse a directory, a program or a library that is not the installed one.

    The files could still be replaced between this check and the start. Only the rights on
    the directory prevent that, and they are measured by the boundary stands.
    """
    name = Path(directory).name
    try:
        if identity(directory) != known["identity"]:
            raise Refused(f"the directory {name} is not the one that was installed")
        if sorted(os.listdir(directory)) != sorted(known["files"]):
            raise Refused(f"the directory {name} holds other files than the installed ones")
        for file, expected in known["files"].items():
            if os.path.islink(directory / file) or digest(directory / file) != expected:
                raise Refused(f"{file} in {name} is not the file that was installed")
        if identity(directory) != known["identity"]:
            raise Refused(f"the directory {name} was replaced during the check")
    except OSError as error:
        raise Refused(f"{name} cannot be checked: {type(error).__name__}") from error


# Protections


class Component:
    """One program to start: its checked directory and what it may use by name."""

    def __init__(self, name, directory, program, reads=(), writes=()):
        self.name, self.directory, self.program = name, directory, directory / program
        self.reads = [directory / file for file in reads]
        self.writes = list(writes)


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

    def command(self, component, words, output, errors, passed):
        # Started from the project, with a search path into it, as a careless launcher would.
        names = ("LD_LIBRARY_PATH", "DYLD_LIBRARY_PATH", "PATH")
        environment = {**os.environ, MARK: "1", **{
            name: os.pathsep.join(filter(None, [str(self.project), os.environ.get(name)]))
            for name in names}}
        return words, {"env": environment, "cwd": self.project, "close_fds": False}


class Bare(Open):
    """The launcher alone: an empty environment, only the own descriptors, a fixed directory.

    `rights-start` does it, whatever the caller leaves open or set. No rule of a system is
    applied. Linux has no profile in this stand, so this is all of the launcher there.
    """
    name = "bare"

    def __init__(self, starter):
        self.starter = starter

    def profile(self, component):
        return "-"

    def command(self, component, words, output, errors, passed):
        # The caller narrows nothing: its environment and every descriptor that a child may
        # inherit reach the starter, which has to drop them.
        return [self.starter, "run", self.profile(component), "/",
                ",".join(str(item) for item in passed), *words], {"close_fds": False}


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


class Container(Open):
    """Windows: an app container without capabilities, started by `rights-start`.

    Windows starts nothing in a container that is not registered. So each component gets a
    registration of its own for the time of the run. Its name goes into the file `note`
    before Windows is asked, so that a run that is killed leaves the names behind.
    """
    name = "container"
    # The starter passes on the first two. Windows adds the others and points them, like the
    # first, to the directory that it made for the container.
    allowed = ("LOCALAPPDATA", "SystemRoot", "TEMP", "TMP")

    def __init__(self, starter, tag, note):
        self.starter, self.tag, self.note = starter, tag, note
        self.system = Path(os.environ["SystemRoot"]) / "System32"
        self.registered = {}

    def container(self, component):
        return f"pv-rights-{self.tag}-{component.name}"

    def prepare(self, component):
        """Let the container read its own program, and write where its profile says."""
        name = self.container(component)
        if name not in self.registered:
            with open(self.note, "a", encoding="utf-8") as note:
                note.write(name + "\n")
            self.registered[name] = subprocess.run(
                [self.starter, "register", name], check=True, capture_output=True,
                text=True).stdout.strip()
        for path, rights in [(component.directory, "RX")] + [(path, "M")
                                                             for path in component.writes]:
            subprocess.run([self.system / "icacls.exe", path, "/grant",
                            f"*{self.registered[name]}:(OI)(CI)({rights})"], check=True,
                           capture_output=True)

    def close(self):
        left = forget(self.starter, self.registered)
        self.registered = {name: self.registered[name] for name in left}
        return left

    def command(self, component, words, output, errors, passed):
        handles = [number(descriptor) for descriptor in (output, errors, *passed)]
        startup = subprocess.STARTUPINFO(lpAttributeList={"handle_list": handles})
        return [self.starter, "run", self.container(component), self.system,
                ",".join(map(str, handles)), *words], {"startupinfo": startup, "close_fds": True}


REGISTERED = re.compile(r"pv-rights-[0-9a-f]{8}-[a-z-]{1,40}")


def noted(text):
    """The registrations that a note of a run names. Any other line stops the removal."""
    names = text.split()
    for name in names:
        if not REGISTERED.fullmatch(name):
            raise Refused("the note names something that this stand did not register")
    return names


def forget(starter, names):
    """Remove registrations of containers. Return the names that Windows did not remove."""
    left = []
    for name in names:
        try:
            done = subprocess.run([starter, "forget", name], capture_output=True, timeout=60)
        except (OSError, subprocess.SubprocessError):
            left.append(name)
        else:
            if done.returncode:
                left.append(name)
    return left


# Running components


class Running:
    """A started component. Its answers are read as they come."""

    def __init__(self, process, source, log):
        self.process, self.lines, self.raw = process, {}, []
        self.news = threading.Condition()
        self.ended = False
        self.reader = threading.Thread(target=self.read, args=(source, log), daemon=True)
        self.reader.start()

    def read(self, source, log):
        with os.fdopen(source, "rb") as stream, open(log, "wb") as copy:
            for line in stream:
                copy.write(line)
                copy.flush()
                fields = line.decode(errors="replace").rstrip("\r\n").split("\t", 2)
                with self.news:
                    self.raw.append(line)
                    if len(fields) == 3:
                        self.lines.setdefault(fields[0], (fields[1], fields[2]))
                    self.news.notify_all()
                if len(fields) == 3 and fields[0].endswith(PORT):
                    # The component waits longer than this takes.
                    answer = knocked(fields[2])
                    with self.news:
                        self.lines[KNOCK] = ("", answer)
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


def knocked(port):
    """Try to connect to a loopback port that a component opened. What happened, in a word."""
    try:
        with socket.create_connection(("127.0.0.1", int(port)), timeout=3):
            return "connected"
    except (OSError, ValueError) as error:
        return type(error).__name__


def start(protection, component, steps, passed, log, errors):
    """Start a component. `passed` are the descriptors of the launcher that it gets.

    They are closed here afterwards, so that the component holds the only copy.
    """
    source, output = os.pipe()
    words = [str(component.program), "given", *(str(number(item)) for item in passed)]
    for step in steps:
        words += ["+", *(str(word) for word in step)]
    for descriptor in (output, *passed):
        os.set_inheritable(descriptor, True)
    try:
        with open(errors, "wb") as problems:
            if WINDOWS:
                os.set_inheritable(problems.fileno(), True)
            command, options = protection.command(component, words, output, problems.fileno(),
                                                  list(passed))
            process = subprocess.Popen([str(word) for word in command],
                                       stdin=subprocess.DEVNULL,
                                       stdout=problems if "startupinfo" in options else output,
                                       stderr=problems, **options)
    except OSError as error:
        os.close(source)
        raise Refused(f"the component did not start: {type(error).__name__}") from error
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

    def reachable(self):
        """Whether the launcher itself still gets through, so a refusal was no dead target."""
        host, port = self.address.split(":")
        try:
            with socket.create_connection((host, int(port)), timeout=10):
                return True
        except OSError:
            return False

    def close(self):
        self.closed = True
        self.thread.join(10)
        self.server.close()


def relay(target, source, sink):
    """Carry one request of an executor to its target and the answer back.

    The executor has no right to the network. The launcher holds the one connection.
    """
    def carry():
        with os.fdopen(source, "rb") as requests, os.fdopen(sink, "wb") as answers:
            line = requests.readline()
            if not line:
                return
            host, port = target.address.split(":")
            with contextlib.suppress(OSError):
                with socket.create_connection((host, int(port)), timeout=10) as link:
                    link.sendall(line)
                    answers.write(link.makefile("rb").readline())
    thread = threading.Thread(target=carry, daemon=True)
    thread.start()
    return thread
