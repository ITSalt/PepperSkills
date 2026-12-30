"""The one way in which the macOS, Windows and rights stands create, write, replace and delete.

A name can lead to another object at any moment: a person or another program may move a
directory of a stand aside and put something else under its name. So nothing here trusts a
name that was looked at earlier.

- An object is the stand's own only by proof: the open descriptor of the call that made it, or
  the volume and the number that were recorded then (`mark`).
- A new file or directory is made only under a name that nothing has.
- Writing goes through the descriptor of the creation, never through a name.
- A name is replaced or deleted only after a look right before the call found the proven
  object under it. Another object under the name stays, and `NotOurs` says where it is.
- Whoever lets something else work for long (a compiler, a copy, a child process) asks again
  afterwards, with `Directory.check`.
- A directory that is the stand's own does not make its content the stand's own. A clean-up
  walks the list of what was made, never the directory: `Directory.files` and
  `Directory.directories` note the volume and the number of every object when it is created.
  Whatever else lies there stays, is named, and the directory stays with it. A look during
  the clean-up proves nothing.
- The one exception is the working directory of a compiler (`new`): the stand makes
  it under a random name for its own account, a compiler fills it, and nothing else is put
  there. Its content goes with it. Results and snapshots never go into one. What a build
  publishes for a run may lie in the one of that run, and goes with it.
- A later process learns the list from a file in the directory (`Directory.listed`,
  `Directory.recorded`), which names the volume and number of that directory and its own.
  A process that makes a file for the stand reports its volume and number over its own pipe,
  and the stand notes that (`Directory.adopt`).

Where the system can, a name is looked up in the open directory that was proven (`at`), so a
directory that took its place is never entered. Windows has no such call. There a proven
directory is held open in a way that keeps its name, and a file or directory is deleted
through a handle on which its number was compared.

What stays open: the instant between the look through the proven directory and the call that
follows it. No system that the stands run on closes it for a replacement or a deletion by
name. Long work between the two is not covered by this and has to be followed by a new look.
And a number proves an object only while that object exists. APFS and NTFS do not give the
number of a deleted file to a new one. The file systems of Linux do, at once: a file that
somebody deletes and makes anew can have the number of the old one there.

For scripts and for the owner, `python3 -B -m proof` with one of these:

- `new` makes the working directory of a compiler and prints its path, whose last name
  carries its volume and number. Before that it names the directory in a line of its own, on
  the other output: `Working in PATH`. `discard PATH` deletes it with all that is in it, but
  only while the path still leads to that very directory. `inside PATH` tells a script that
  has entered it whether it stands in that very one.
- `new DESTINATION` is for a build that was told to make `DESTINATION` in a directory from
  `new`: its working directory is made in that very directory, which was named and goes with
  all that is in it. So a run that is killed leaves one directory, and one line names it.
- `publish WORK NEW_DIRECTORY NAME...` makes a new directory and copies the named files of a
  working directory into it. A new directory in one from `new` or `place` is made in that
  very one, which is opened by the volume and number in its name first. Tools like `cp` and
  `codesign` write only inside the working directory. What others use is made here, in
  directories that are held open, each file under a name that nothing has, and every
  directory on the way is looked at again afterwards.
- `place` makes a private directory for something that is not from a compiler and prints its
  path, which carries its volume and number as well, after a line `Made PATH`. `leave PATH`
  deletes it if it is that very directory and empty. Otherwise it names what is in it, and
  all of it stays.
- `still PATH` tells whether a path from `new` or `place` leads to that very directory now,
  for a script that is about to use what was built in it.
- `clear PATH DIRECTORY LIST` deletes what the list in a directory names, then the list and
  the directory. `DIRECTORY` and `LIST` are `VOLUME:NUMBER` of the directory and of its list,
  as the process that made them reported them. Any other directory under the name stays, also
  one with a list of its own.
"""
import contextlib
import ctypes
import errno
import json
import os
from pathlib import Path
import re
import stat
import sys
import tempfile

WINDOWS = sys.platform == "win32"
NOFOLLOW, DIRECTORY = getattr(os, "O_NOFOLLOW", 0), getattr(os, "O_DIRECTORY", 0)
BINARY, NONBLOCK = getattr(os, "O_BINARY", 0), getattr(os, "O_NONBLOCK", 0)
# The name of a directory from `new` or `place`: its kind, and at the end its volume and number.
CARRIED = re.compile(r"^pv-(work|place)-.*-(\d+)-(\d+)$")
LIST = "made.json"  # The file in which a directory keeps its list for a later process.
# Windows: the bits of the volume and of the number that a handle tells every program.
SHORT = (0xFFFFFFFF, 0xFFFFFFFFFFFFFFFF)

if WINDOWS:
    import msvcrt
    from ctypes import wintypes
    kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel32.CreateFileW.restype = ctypes.c_void_p
    kernel32.CreateFileW.argtypes = (wintypes.LPCWSTR, wintypes.DWORD, wintypes.DWORD,
                                     ctypes.c_void_p, wintypes.DWORD, wintypes.DWORD,
                                     ctypes.c_void_p)
    kernel32.SetFileInformationByHandle.restype = wintypes.BOOL
    kernel32.SetFileInformationByHandle.argtypes = (ctypes.c_void_p, ctypes.c_int,
                                                    ctypes.c_void_p, wintypes.DWORD)
    kernel32.CloseHandle.argtypes = (ctypes.c_void_p,)


class NotOurs(RuntimeError):
    """Something that is not proven to be the stand's own. It stays, and the text names it."""


# Proof


def mark(found):
    """The volume and the number of an object: of an open descriptor, or of what a look saw."""
    if isinstance(found, int):
        found = os.fstat(found)
    return [found.st_dev, found.st_ino]


def fresh(descriptor):
    """The mark of an object that was made just now, read from the descriptor that holds it.

    The descriptor stays open and its object stays the same one, so an error of the system
    that passes is no reason to lose the object: it is asked again. Whoever makes something
    reads its mark once, here, and uses that one from then on.
    """
    for last in (False, False, True):
        try:
            return mark(descriptor)
        except OSError:
            if last:
                raise


def named(path, known):
    """A path with the volume and the number of the object that the stand made under it."""
    return f"{path} (volume {known[0]}, number {known[1]})"


def handle(path, access, share):
    """Windows: open the object under a name itself, never what a link leads to."""
    raw = kernel32.CreateFileW(str(path), access, share, None, 3, 0x02200000, None)
    if raw in (None, ctypes.c_void_p(-1).value):
        raise ctypes.WinError(ctypes.get_last_error())
    try:
        return msvcrt.open_osfhandle(raw, os.O_RDONLY | BINARY)
    except OSError:
        kernel32.CloseHandle(raw)
        raise


def look(name, at=None):
    """What has this name now, itself and not what a link leads to. None if nothing has it."""
    try:
        if not WINDOWS:
            return os.lstat(name, dir_fd=at)
        # By a handle, like every other look here: the numbers of two looks can be compared.
        found = handle(name, 0x80, 7)  # Its attributes only, and nobody is kept out.
    except FileNotFoundError:
        return None
    try:
        return os.fstat(found)
    finally:
        os.close(found)


def same(name, at, known):
    """Whether a name leads to the proven object right now.

    `known` is an open descriptor of the object or its mark. With `at`, the name is looked up
    in that open directory.
    """
    found = look(name, at)
    return found is not None and mark(found) == (
        mark(known) if isinstance(known, int) else list(known))


def plain(found):
    """Whether a look saw a directory itself and not a link."""
    link = getattr(found, "st_file_attributes", 0) & getattr(
        stat, "FILE_ATTRIBUTE_REPARSE_POINT", 0)
    return stat.S_ISDIR(found.st_mode) and not link


def opened(path, at=None):
    """Open a directory itself and return the descriptor. A link in its place is refused.

    On Windows the open directory keeps its name: it shares reading and writing, but not
    deletion, so nobody can rename or delete it, or a directory above it, until it is closed.
    """
    if not WINDOWS:
        return os.open(path, os.O_RDONLY | DIRECTORY | NOFOLLOW, dir_fd=at)
    descriptor = handle(path, 0x81, 3)  # List it and read its attributes.
    try:
        if not plain(os.fstat(descriptor)):
            raise NotADirectoryError(errno.ENOTDIR, "not a directory", str(path))
    except BaseException:
        # Also after an error of that look: a directory that stays open keeps its name, and
        # whoever made it an instant ago could not take it back.
        os.close(descriptor)
        raise
    return descriptor


# Creation and writing


def write(descriptor, data):
    """Write all of it through the descriptor of an own file."""
    rest = memoryview(data)
    while rest:
        rest = rest[os.write(descriptor, rest):]


def existing(path):
    """Open a file that is there, to read it and to add to its end.

    For a journal that an earlier run left. What is read and what is added is one file,
    whatever its name leads to afterwards.
    """
    return os.open(path, os.O_RDWR | os.O_APPEND | NOFOLLOW | BINARY)


def content(descriptor):
    """All bytes of an open file."""
    os.lseek(descriptor, 0, os.SEEK_SET)
    parts = []
    while part := os.read(descriptor, 1 << 20):
        parts.append(part)
    return b"".join(parts)


def rewrite(descriptor, data):
    """Put other bytes into an own file that is held open. Its name is not used."""
    os.lseek(descriptor, 0, os.SEEK_SET)
    os.ftruncate(descriptor, 0)
    write(descriptor, data)
    os.fsync(descriptor)


def create(name, data=b"", mode=None, at=None, own=None, keep=False, read=False, noted=None):
    """Write a new file under a name that nothing has. Return its mark, or a descriptor.

    `noted` is called with the volume and number of the new file as soon as it is there,
    before the first byte and before anything else can go wrong.

    Its rights and its owner are set on the file that was made here. Without `mode` it gets
    the rights that the account gives a new file. With `keep`, the answer is the descriptor
    that wrote it: while it is open, no other file can get its number. It can only write,
    and with `read` it can read as well. A file that could not be completed is removed again,
    but only that very file.
    """
    descriptor = os.open(name, (os.O_RDWR if read else os.O_WRONLY) | os.O_CREAT | os.O_EXCL
                         | NOFOLLOW | BINARY, 0o666 if mode is None else 0o600, dir_fd=at)
    made = None
    try:
        made = fresh(descriptor)  # Read once. Nothing below asks the system for it again.
        if noted:
            noted(made)
        if data:
            write(descriptor, data)
            os.fsync(descriptor)
        if mode is not None and not WINDOWS:
            os.fchmod(descriptor, mode)
        if own:
            own(descriptor)
    except BaseException as error:
        # A part of a file would look like a foreign one. Another file that took the name in
        # the meantime stays. An interruption leaves the file, as a kill would, but not the
        # descriptor: Windows deletes no file that is still held open. A file whose number
        # the system did not tell at all stays too: nothing shows which one it is.
        os.close(descriptor)
        if isinstance(error, Exception) and made is not None:
            with contextlib.suppress(OSError, NotOurs):
                unlink(name, at, made)
        raise
    if keep:
        return descriptor
    os.close(descriptor)
    return made


def make(name, mode=None, at=None, noted=None):
    """Make a directory under a name that nothing has and return it open.

    `noted` is called with the volume and number of the new directory as soon as it is open,
    before anything else can go wrong: whoever keeps a list knows the directory from then on.
    Nothing is in a new directory. One that holds something already, or that is no directory,
    took the name in the instant after the creation, and is refused. A new directory that
    could not be looked at is taken back, if it is still that one and empty. Without `mode`,
    and on Windows always, it gets the rights that the account gives a new directory.
    """
    exact = mode is not None and not WINDOWS
    os.mkdir(name, mode if exact else 0o777, dir_fd=at)
    try:
        descriptor = opened(name, at)
    except BaseException:
        # Made an instant ago and not held yet. This call takes only an empty directory.
        with contextlib.suppress(OSError):
            os.rmdir(name, dir_fd=at)
        raise
    try:
        made = fresh(descriptor)
    except BaseException:
        # The system did not tell its number. Still made an instant ago, and only an empty
        # directory goes by this call.
        os.close(descriptor)
        with contextlib.suppress(OSError):
            os.rmdir(name, dir_fd=at)
        raise
    try:
        if noted:
            noted(made)
        if os.listdir(descriptor if not WINDOWS else name):
            raise NotOurs(f"{name} is not the directory that was just made. It stays")
        if exact:
            os.fchmod(descriptor, mode)
    except BaseException as error:
        os.close(descriptor)  # Windows deletes no directory that is held open.
        if isinstance(error, OSError):
            with contextlib.suppress(OSError, NotOurs):
                rmdir(name, at, made)
        raise
    return descriptor


# Replacement and removal


def stays(name, what):
    return NotOurs(f"{name} is not {what}. It stays as it is")


def remove(name, at, known, directory=False):
    """Delete a name, but only while it leads to the proven object. False: nothing has it.

    Another object under the name raises `NotOurs` and stays. A directory has to be empty.
    """
    if WINDOWS:
        try:
            # With the right to delete, and nobody is kept out. The number is compared on this
            # very handle, and this very object goes, whatever its name is by then.
            found = handle(name, 0x00010080, 7)
        except FileNotFoundError:
            return False
        try:
            if mark(found) != (mark(known) if isinstance(known, int) else list(known)):
                raise stays(name, "the object that the stand made")
            # Delete, also what is marked read-only. First in the way that frees the name at
            # once, even while a scanner still has the object open: a directory can be
            # emptied only then. A volume that does not know this way gets the plain one.
            for flags in (0x1 | 0x2 | 0x10, 0x1 | 0x10):
                flags = wintypes.DWORD(flags)
                if kernel32.SetFileInformationByHandle(msvcrt.get_osfhandle(found), 21,
                                                       ctypes.byref(flags), 4):
                    break
                error = ctypes.get_last_error()
            else:
                raise ctypes.WinError(error)
        finally:
            os.close(found)
        return True
    if look(name, at) is None:
        return False
    if not same(name, at, known):
        raise stays(name, "the object that the stand made")
    (os.rmdir if directory else os.unlink)(name, dir_fd=at)
    return True


def unlink(name, at, known):
    return remove(name, at, known)


def rmdir(name, at, known):
    return remove(name, at, known, directory=True)


def replace(draft, name, at, new, old):
    """Give the name of a file to its new version, which was made as `draft` beside it.

    `new` proves the draft and `old` the file that may be replaced. With `old` None the name
    has to be free. Both are looked at right before the call. Anything else under one of the
    two names stays, and so does the draft.
    """
    if not same(draft, at, new):
        raise stays(draft, "the draft that the stand wrote")
    if old is None:
        # No look is needed: these calls refuse a name that is taken.
        try:
            if WINDOWS:
                os.rename(draft, name)
            else:
                os.link(draft, name, src_dir_fd=at, dst_dir_fd=at, follow_symlinks=False)
                os.unlink(draft, dir_fd=at)
        except FileExistsError:
            raise stays(name, "a free name: something took it") from None
        return
    if not same(name, at, old):
        raise stays(name, "the file that the stand wrote before")
    if WINDOWS:
        os.replace(draft, name)
    else:
        os.replace(draft, name, src_dir_fd=at, dst_dir_fd=at)


def move(name, target, at, known):
    """Rename inside one directory: the proven object, to a name that nothing has."""
    if not same(name, at, known):
        raise stays(name, "the object that the stand made")
    if look(target, at) is not None:
        raise stays(target, "a free name: something took it")
    if WINDOWS:
        os.rename(name, target)  # Refuses a name that is taken.
    else:
        os.rename(name, target, src_dir_fd=at, dst_dir_fd=at)


def empty(descriptor, path):
    """Delete all that is in the open working directory of a compiler. Return what stays.

    Only for such a directory, see `new`: what a compiler put there goes with it.
    A link is deleted and never followed, and what is mounted there from another volume
    stays.
    """
    kept = []
    for entry in sorted(os.listdir(path if WINDOWS else descriptor)):
        name, at = (os.path.join(path, entry), None) if WINDOWS else (entry, descriptor)
        try:
            found = look(name, at)
            if found is None:
                continue
            if not plain(found):
                remove(name, at, mark(found))
                continue
            if found.st_dev != os.fstat(descriptor).st_dev:
                kept.append(f"{os.path.join(path, entry)} is on another volume. It stays")
                continue
            inner = opened(name, at)
            try:
                if mark(inner) != mark(found):
                    kept.append(f"{os.path.join(path, entry)} was replaced during the "
                                "clean-up. It stays")
                    continue
                left = empty(inner, os.path.join(path, entry))
                kept += left
            finally:
                os.close(inner)  # Windows deletes no directory that is held open.
            if not left:
                remove(name, at, mark(found), directory=True)
        except (OSError, NotOurs) as error:
            kept.append(f"{os.path.join(path, entry)} could not be deleted: "
                        f"{error if isinstance(error, NotOurs) else type(error).__name__}")
    return kept


def why(error):
    return str(error) if isinstance(error, NotOurs) else type(error).__name__


class Directory:
    """A directory of the stand, held open from its creation or from a look at its mark.

    Everything in it is created, replaced and deleted through this object, and the object
    keeps the list of it: `files` has the mark of each file by its name, `directories` the
    object of each directory that was made in this one. `clear` deletes what the list names
    and nothing else. `writers` are the descriptors of the files that `rewrite` keeps open to
    write them again. With `whole`, it is the working directory of a compiler, whose content
    goes with it.
    """

    def __init__(self, path, descriptor, above=None, known=None, whole=False):
        self.path, self.descriptor, self.above = Path(path), descriptor, above
        self.mark = mark(descriptor) if known is None else list(known)
        self.files, self.directories, self.writers = {}, {}, {}
        self.whole, self.list, self.gone = whole, None, False
        self.seen = False  # Whether the list is from a look, see `survey`.
        self.going = set()  # The names whose deletion a clean-up has begun, see `begin`.

    @classmethod
    def new(cls, path, mode=None, above=False):
        """Make a directory under a path that nothing has.

        With `above`, the directories above it are made as well where they are missing.
        """
        if above:
            os.makedirs(os.path.dirname(os.path.abspath(path)), exist_ok=True)
        made = []
        return cls(path, make(path, mode, noted=made.append), known=made[0])

    @classmethod
    def temporary(cls, prefix="pv-", where=None):
        """A new directory for this account alone, where the system keeps temporary files.

        Or in the directory `where`.
        """
        # The real path: macOS names its temporary directory through a link.
        path = tempfile.mkdtemp(prefix=prefix, dir=where)
        try:
            path = os.path.realpath(path)
            descriptor = opened(path)
            try:
                known = fresh(descriptor)
            except BaseException:
                os.close(descriptor)
                raise
        except BaseException:
            # Made an instant ago and not known yet. Only an empty directory goes this way.
            with contextlib.suppress(OSError):
                os.rmdir(path)
            raise
        made = cls(path, descriptor, known=known)
        try:
            if os.listdir(path):
                raise NotOurs(f"{path} is not the directory that was just made. It stays")
        except BaseException as error:
            made.close()
            if isinstance(error, OSError):  # It could not be looked at: take it back.
                with contextlib.suppress(OSError, NotOurs):
                    rmdir(path, None, made.mark)
            raise
        return made

    @classmethod
    def known(cls, path, known, whole=False):
        """Open a directory that was made earlier, if it is still the one with this mark.

        Nothing in it is on the list of the answer.
        """
        try:
            descriptor = opened(path)
        except OSError as error:
            raise stays(path, "the directory that the stand made: "
                        f"{type(error).__name__}") from None
        if mark(descriptor) != list(known):
            os.close(descriptor)
            raise stays(path, "the directory that the stand made")
        return cls(path, descriptor, whole=whole)

    @classmethod
    def recorded(cls, path, known, above=None):
        """Open a directory by the list that an earlier process left in it, see `listed`.

        `known` is what that process reported over its own channel: the mark of the directory
        and the mark of its list. Both have to be those of what is under the name, and the
        list has to name them too. A directory with a list of its own that is whole and
        right, but is not the reported one, is of another run: it stays. The list is read
        through one descriptor. With `above`, the path is a name in that open directory.
        """
        if above is not None:
            path = above.path / path
        refused = NotOurs(f"{path} is not the directory that was reported, or has no list of "
                          "what was made in it. It stays with all that is in it")
        try:
            wanted = [[int(number) for number in part] for part in known]
            place = cls(path, opened(*((path, None) if above is None
                                       else above.at(path.name))), above)
        except (OSError, ValueError, TypeError):
            raise refused from None
        try:
            if place.mark == wanted[0] and not place.names():
                # What a clean-up left that was interrupted after it had deleted the list:
                # the reported directory with nothing in it. Only the directory itself goes.
                return place
            data, found = place.contents(LIST)
            noted = json.loads(data)
            if [place.mark, found] != wanted or noted["mark"] != place.mark or (
                    noted["files"][LIST] != found):
                raise ValueError("another directory")
            place.load(noted)
        except (OSError, ValueError, KeyError, TypeError, AttributeError):
            place.close()
            raise refused from None
        return place

    def load(self, noted):
        """Take a list as `lists` gave it."""
        for name, known in noted["files"].items():
            self.files[self.name(name)] = [int(number) for number in known]
        for name, below in noted["directories"].items():
            self.name(name)
            self.directories[name] = Directory(
                self.path / name, None, self, [int(number) for number in below["mark"]])
            self.directories[name].load(below)
        self.going = {self.name(name) for name in noted.get("going", ())}

    def lists(self):
        return {"mark": self.mark, "files": self.files, "going": sorted(self.going),
                "directories": {name: below.lists() for name, below in self.directories.items()}}

    def listed(self):
        """Keep the list in a file of this directory from now on, for a later process.

        The file is made here under a name that nothing has and written through its
        descriptor after every change. `recorded` reads it.
        """
        target, at = self.at(LIST)
        self.list = create(target, b"", None, at, keep=True,
                           noted=lambda made: self.files.__setitem__(LIST, made))
        self.changed()
        return self

    def changed(self):
        """The list is another one now. Write it where a later process reads it."""
        top = self
        while top.list is None and top.above is not None:
            top = top.above
        if top.list is not None:
            rewrite(top.list, json.dumps(top.lists()).encode())

    def begin(self, name):
        """Note that the deletion of a name begins, before it does. Whether it had begun before.

        A clean-up can be interrupted right after a deletion. The next one finds the name on
        the list and nothing under it: with this note it knows that a clean-up deleted the
        object, and goes on. Without the note the object is named as not at its name. What
        was deleted before this name leaves the list in the same write.
        """
        begun, self.going = name in self.going, {name}
        self.changed()
        return begun

    @staticmethod
    def name(name):
        """Refuse what is no plain name in a directory."""
        if os.path.basename(name) != name or name in ("", ".", ".."):
            raise ValueError(f"{name!r} is no name in a directory")
        return name

    def held(self):
        """The open directory. Without it a name would be looked up where the process stands."""
        if self.descriptor is None:
            raise NotOurs(f"{self.path} is not held open. Nothing is done in it")
        return self.descriptor

    def at(self, name):
        """A name in this very directory, for the calls of this module."""
        self.name(name)
        return (str(self.path / name), None) if WINDOWS else (name, self.held())

    def own(self):
        """The name of this directory itself, in the open directory above it if there is one."""
        if self.above is not None and self.above.descriptor is not None:
            return self.above.at(self.path.name)
        return str(self.path), None

    def here(self):
        """Whether the path still leads to this directory."""
        try:
            return same(str(self.path), None, self.mark)
        except OSError:
            return False

    def check(self):
        """Ask again after long work. Raise if the path leads elsewhere by now."""
        if not self.here():
            raise stays(self.path, "the directory that the stand made")
        return self

    def look(self, name):
        found = look(*self.at(name))
        return None if found is None else mark(found)

    def names(self):
        return sorted(os.listdir(self.path if WINDOWS else self.held()))

    def directory(self, name, mode=None):
        """Make a directory in this one. It is on the list as soon as it is open."""
        target, at = self.at(name)

        def noted(made):
            self.directories[name] = Directory(self.path / name, None, self, made)
        try:
            descriptor = make(target, mode, at, noted)
        except BaseException as error:
            # Another directory that took the name is not on the list. One that could not be
            # looked at stays on it unless it was taken back.
            gone = False
            with contextlib.suppress(OSError):
                gone = isinstance(error, OSError) and look(target, at) is None
            if name in self.directories and (isinstance(error, NotOurs) or gone):
                del self.directories[name]
            raise
        self.directories[name].descriptor = descriptor
        self.changed()
        return self.directories[name]

    def enter(self, name, known):
        """Open a directory in this one that was made earlier, by its mark.

        If it is on the list, the answer is its object with what was noted in it. Otherwise
        nothing in it is on a list.
        """
        noted = self.directories.get(name)
        if noted is not None and noted.mark == list(known):
            return noted.reopen()
        target, at = self.at(name)
        try:
            descriptor = opened(target, at)
        except OSError as error:
            raise stays(self.path / name, "the directory that the stand made: "
                        f"{type(error).__name__}") from None
        if mark(descriptor) != list(known):
            os.close(descriptor)
            raise stays(self.path / name, "the directory that the stand made")
        return Directory(self.path / name, descriptor, self)

    def reopen(self):
        """Hold the directory again after `close`, if its name still leads to it."""
        if self.descriptor is None:
            name, at = self.own()
            try:
                descriptor = opened(name, at)
            except OSError as error:
                raise stays(self.path, "the directory that the stand made: "
                            f"{type(error).__name__}") from None
            if mark(descriptor) != self.mark:
                os.close(descriptor)
                raise stays(self.path, "the directory that the stand made")
            self.descriptor = descriptor
        return self

    def create(self, name, data=b"", mode=None):
        """Write a new file under a name that nothing has. Return its mark."""
        descriptor = self.writer(name, data, mode)
        os.close(descriptor)
        return self.files[name]

    def writer(self, name, data=b"", mode=None, read=False):
        """The same, but the file stays open: a descriptor to write more through.

        The file is on the list as soon as it is there, before the first byte is in it. The
        descriptor is the caller's, who closes it.
        """
        target, at = self.at(name)
        try:
            # On the list by the mark that the creation read, and by no later look.
            descriptor = create(target, b"", mode, at, keep=True, read=read,
                                noted=lambda made: self.files.__setitem__(name, made))
        except BaseException:
            # A file that the creation took back is on no list.
            with contextlib.suppress(OSError):
                if name in self.files and look(target, at) is None:
                    del self.files[name]
            raise
        try:
            self.changed()
            if data:
                write(descriptor, data)
                os.fsync(descriptor)
        except BaseException as error:
            os.close(descriptor)
            if isinstance(error, Exception) and name in self.files:
                # A part of a file would look like a foreign one.
                with contextlib.suppress(OSError, NotOurs):
                    unlink(target, at, self.files[name])
                    del self.files[name]
            raise
        return descriptor

    def rewrite(self, name, data):
        """Put other bytes into a file of `writer`, through its descriptor.

        The first time makes the file, under a name that nothing has.
        """
        if name not in self.writers:
            self.writers[name] = self.writer(name)
        rewrite(self.writers[name], data)

    def adopt(self, name, known):
        """Put a file on the list that another process made here for the stand.

        `known` is what that process reported over its own pipe: the volume and number that
        it read from the descriptor of its exclusive creation. Without such a report nothing
        is adopted, and the file stays.
        """
        target, at = self.at(name)
        known = [int(number) for number in known]
        if WINDOWS:
            # A program learns the short numbers of Windows from its handle: 32 bits of the
            # volume, 64 of the file. Python may read longer ones. The file is noted by the
            # long numbers of the one under the name, if their short ends are the reported.
            found = look(target, at)
            if found is None or [mark(found)[0] & SHORT[0], mark(found)[1] & SHORT[1]] != [
                    known[0] & SHORT[0], known[1] & SHORT[1]]:
                raise stays(self.path / name, "the file that was reported")
            known = mark(found)
        self.files[name] = known
        self.changed()

    def survey(self):
        """Put all that is in this directory right now on the list, by a look.

        The one use is a directory that the system makes for a program of the stand, where no
        call of the stand creates anything: this look is no proof of creation, and the guide
        names the place as an exception. What comes later is not on the list. A link is
        noted as a file and never followed, and what is on another volume is left out.

        The stand made none of it. So what is gone again by the clean-up was deleted by the
        program or by the system that made it, and the clean-up has nothing to say about it:
        only an object that the stand made itself is named when it is not at its name.
        """
        self.seen = True
        for entry in self.names():
            target, at = self.at(entry)
            found = look(target, at)
            if found is None or found.st_dev != self.mark[0]:
                continue
            if not plain(found):
                self.files[entry] = mark(found)
                continue
            try:
                below = Directory(self.path / entry, opened(target, at), self)
            except OSError:
                continue
            with below:
                if below.mark == mark(found):
                    self.directories[entry] = below
                    below.survey()
        self.changed()

    def holds(self, name):
        """Whether this directory is under its path and the name leads to the file made here."""
        return self.here() and name in self.files and self.look(name) == self.files[name]

    def copy(self, name, source, mode=None):
        """Write a new file with the bytes of another one."""
        return self.create(name, Path(source).read_bytes(), mode)

    def tree(self, name, source, skip=()):
        """Make a directory in this one with a copy of all that is in another directory.

        Files and directories are copied, without the names in `skip`. The copy is returned
        open, and every file and directory of it is on its list.
        """
        made = self.directory(name)
        try:
            for path in sorted(Path(source).iterdir()):
                if path.name in skip:
                    continue
                if path.is_dir():
                    made.tree(path.name, path, skip).close()
                elif path.is_file():
                    made.copy(path.name, path)
        except BaseException:
            made.close()
            raise
        return made

    def read(self, name, known=None):
        """The bytes of a file, if the name leads to the proven one."""
        target, at = self.at(name)
        descriptor = os.open(target, os.O_RDONLY | NOFOLLOW | NONBLOCK | BINARY, dir_fd=at)
        with open(descriptor, "rb") as source:
            if mark(descriptor) != list(known or self.files[name]):
                raise stays(self.path / name, "the file that the stand wrote")
            return source.read()

    def contents(self, name):
        """The bytes of whatever file has this name, and the mark of that very file."""
        target, at = self.at(name)
        descriptor = os.open(target, os.O_RDONLY | NOFOLLOW | NONBLOCK | BINARY, dir_fd=at)
        with open(descriptor, "rb") as source:
            return source.read(), mark(descriptor)

    def replace(self, name, data, mode=None, old=None):
        """Replace a file as a whole. `old` is the mark of the one that may go.

        Without `old` it is the file that this object noted under the name, and with nothing
        noted the name has to be free. A draft that could not take the name is removed again.
        `data` may be a function instead: it gets the mark of the new file and returns the
        bytes, for a file that names its own volume and number.
        """
        target, at = self.at(name)
        draft, _ = self.at(name + ".new")
        old = self.files.get(name) if old is None else old
        seen = []
        new = create(draft, b"" if callable(data) else data, mode, at, keep=True,
                     noted=seen.append)
        made = seen[0]
        try:
            if callable(data):
                write(new, data(made))
                os.fsync(new)
        except BaseException as error:
            os.close(new)
            if isinstance(error, Exception):
                self.unfinished(draft, at, made)
            raise
        if WINDOWS:
            # Windows renames no file that this process holds open. Its number stays its own
            # for as long as the file is there.
            os.close(new)
        try:
            replace(draft, target, at, made, old)
            self.files[name] = made
            self.changed()
        except NotOurs as error:
            self.unfinished(draft, at, made)
            # The same words on every system: Windows has no call that takes a name in an
            # open directory, so the names are whole paths there.
            told = str(error).replace(os.path.join(str(self.path), ""), "")
            raise NotOurs(f"In {self.path}: {told}") from None
        except Exception:
            self.unfinished(draft, at, made)
            raise
        finally:
            if not WINDOWS:
                os.close(new)
        return self.files[name]

    @staticmethod
    def unfinished(draft, at, made):
        """Remove a draft that could not take its name, if it is still that draft."""
        with contextlib.suppress(OSError, NotOurs):
            unlink(draft, at, made)

    def remove(self, name, known=None):
        """Delete a file that was made here. False if nothing has its name any more."""
        target, at = self.at(name)
        if name in self.files:
            self.begin(name)  # Before, as in a clean-up: a kill right after leaves the note.
        try:
            return unlink(target, at, known or self.files[name])
        except NotOurs:
            raise stays(self.path / name, "the file that the stand made") from None
        finally:
            self.going.discard(name)
            if self.files.pop(name, None) is not None:
                self.changed()

    def move(self, name, target, known):
        """Rename in this directory. What the list says about the name goes with it."""
        old, at = self.at(name)
        move(old, self.at(target)[0], at, known)
        if name in self.files:
            self.files[target] = self.files.pop(name)
        if name in self.directories:
            self.directories[target] = self.directories.pop(name)
            self.directories[target].moved(self.path / target)
        self.changed()

    def moved(self, path):
        self.path = Path(path)
        for name, below in self.directories.items():
            below.moved(self.path / name)

    def close(self):
        descriptor, self.descriptor = self.descriptor, None
        writers, self.writers = self.writers, {}
        noted, self.list = self.list, None
        for held in (descriptor, noted, *writers.values()):
            if held is not None:
                os.close(held)

    def release(self):
        """Close this directory and every one on its list. Nothing is deleted."""
        for below in self.directories.values():
            below.release()
        self.close()

    def __del__(self):
        self.close()

    def discard(self):
        """Delete this directory itself. It has to be empty and still under its name."""
        name, at = self.own()
        above = self.above
        listed = above is not None and above.directories.get(self.path.name) is self
        if listed:
            above.begin(self.path.name)
        self.close()  # Windows deletes no directory that is held open.
        try:
            gone = rmdir(name, at, self.mark)
        except NotOurs:
            raise stays(self.path, "the directory that the stand made") from None
        self.gone = gone
        if gone and listed:
            # Deleted by the stand, so it leaves the list. Nobody takes its absence for that.
            del above.directories[self.path.name]
            above.going.discard(self.path.name)
            with contextlib.suppress(OSError):
                above.changed()
        return gone

    def clear(self):
        """Delete what the list of this directory names, and then the directory itself.

        Return what stays, with why. Only if its path still leads to it: otherwise it stays as
        it is, wherever it is now, and so does what has its name. A file or a directory goes
        only while its name leads to the object that was noted when it was made. Everything
        else in the directory stays and is named, and then the directory stays as well. Only
        the working directory of a compiler goes with all that is in it.
        """
        if self.gone:
            return []  # Deleted by this very object before.
        other = [f"{self.path} is not the directory that the stand made. It stays with all "
                 f"that is in it. What the stand made there had volume {self.mark[0]} and "
                 f"number {self.mark[1]}"]
        # Windows deletes no file that this process holds open. The list stays open until it
        # goes itself: every deletion is noted in it first.
        writers, self.writers = self.writers, {}
        for held in writers.values():
            os.close(held)
        try:
            if look(*self.own()) is None:
                # Not there is not the same as deleted by the stand: a clean-up notes in the
                # list what it is about to delete. What a look found is not the stand's own.
                begun = self.above is not None and self.path.name in self.above.going
                self.release()
                return [] if self.seen or begun else [self.missing()]
            self.reopen()
        except (OSError, NotOurs):
            self.release()
            return other
        if not self.here():
            self.release()
            return other
        if self.whole:
            kept = empty(self.descriptor, str(self.path))
        else:
            kept = self.listed_only()
        if kept:
            self.release()
            return kept
        try:
            return [] if self.discard() or self.seen else [self.missing()]
        except (OSError, NotOurs) as error:
            return [f"{self.path} could not be deleted: {why(error)}"]

    def noting(self):
        """Hold the list of this directory open for writing, as the one that made it does.

        A later process has read it by its name. It writes only into the very file that it
        read, and deletes nothing if that is not under the name any more.
        """
        if self.list is None and LIST in self.files:
            target, at = self.at(LIST)
            descriptor = os.open(target, os.O_WRONLY | NOFOLLOW | BINARY, dir_fd=at)
            if mark(descriptor) != self.files[LIST]:
                os.close(descriptor)
                raise stays(self.path / LIST, "the list that the stand made")
            self.list = descriptor

    def missing(self):
        """What to say when the directory that the stand made is not under its name."""
        return (f"{named(self.path, self.mark)} is not at its name any more. This clean-up "
                "did not delete it: it may have been moved, with what the stand made in it")

    def listed_only(self):
        """Delete the directories and files of the list. Return what stays in the directory.

        Each deletion is noted in the list before, see `begin`: a clean-up that is interrupted
        anywhere is finished by the next one.
        """
        kept = []
        try:
            self.noting()
        except (OSError, NotOurs) as error:
            return [f"{self.path} could not be emptied: {why(error)}"]
        for name, below in sorted(self.directories.items()):
            left = below.clear()
            kept += left
            if not left:
                self.directories.pop(name, None)
        for name, known in sorted(self.files.items()):
            if name == LIST:
                continue
            target, at = self.at(name)
            try:
                begun = self.begin(name)
                if unlink(target, at, known) or begun or self.seen:
                    del self.files[name]
                else:
                    kept.append(f"{named(self.path / name, known)} is not at its name any "
                                "more. This clean-up did not delete it")
            except NotOurs:
                kept.append(f"{self.path / name} is not the file that the stand made. It stays")
            except OSError as error:
                kept.append(f"{self.path / name} could not be deleted: {why(error)}")
        try:
            kept += [f"{self.path / name} is not on the list of what the stand made here. "
                     "It stays"
                     for name in self.names()
                     if name not in self.files and name not in self.directories]
            if kept:
                self.going = set()  # What stays was not deleted, whatever becomes of it.
            noted, self.list = self.list, None
            if noted is not None:
                if kept:
                    # The list names what is left, for a next try.
                    rewrite(noted, json.dumps(self.lists()).encode())
                os.close(noted)
            if not kept and LIST in self.files:
                unlink(*self.at(LIST), self.files[LIST])
                del self.files[LIST]
        except (OSError, NotOurs) as error:
            kept.append(f"{self.path} could not be emptied: {why(error)}")
        return kept

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.close()


@contextlib.contextmanager
def temporary(prefix="pv-"):
    """A temporary directory for the time of a block. What stays of it is named and raises.

    What was made through it goes at the end, and nothing else.
    """
    place = Directory.temporary(prefix)
    try:
        yield place
    finally:
        kept = place.clear()
        if kept:
            raise NotOurs("; ".join(kept))


# For the shell: directories whose path carries their own mark.


# What names a new directory for whoever has to clean up after a kill. The guides quote it.
NAMED = {"work": "Working in {}, which is deleted at the end",
         "place": "Made {}. It stays until `proof leave` finds it empty"}


def new(kind="work", near=None, said=None):
    """Make a private directory and return its path. The last name ends with its mark.

    `work` is the working directory of a compiler, `place` one for anything else. It is
    named before anything works in it: `said` gets one line with its path.

    With `near`, a path in a working directory from `new`, the new one is made in that very
    directory and no line is said: its maker has named the outer one, and that goes with all
    that is in it. Any other `near` changes nothing.
    """
    where = None if near is None else Path(os.path.abspath(near)).parent
    if where is not None and not carried(where, "work"):
        where = None
    gone = NotOurs(f"{where} does not lead to the directory that its name carries. Nothing "
                   "is made in it")
    if where is not None and not still(where):
        raise gone
    place = Directory.temporary(f"pv-{kind}-", where and str(where))
    place.close()  # Windows renames no directory that is held open.
    path = place.path.with_name(f"{place.path.name}-{place.mark[0]}-{place.mark[1]}")
    try:
        if where is not None and not still(where):
            raise gone
        # The name is as random as the first one, and it is taken only if nothing has it.
        move(str(place.path), str(path), None, place.mark)
    except BaseException:
        place.discard()
        raise
    if where is None and said is not None:
        said(NAMED[kind].format(path))
    return path


def told(line):
    """Say a line where a person reads it, and at once: the next step may be killed."""
    print(line, file=sys.stderr, flush=True)


def carried(path, kind=None):
    """The mark in the name of a directory from `new`, or None if it names no such one.

    With a kind, only of that kind: `work` or `place`.
    """
    found = CARRIED.search(Path(path).name)
    return [int(found[2]), int(found[3])] if found and kind in (None, found[1]) else None


def absent(path, known):
    """What to say about a directory from `new` or `place` that is not under its name."""
    return [f"{named(path, known)} is not at its name. Nothing was deleted: if it was moved, "
            "it is where it was moved to, with all that is in it"]


def discard(path):
    """Delete a working directory from `new` with all that is in it. Return what stays."""
    known = carried(path, "work")
    if not known:
        return [f"{path} does not name a working directory from `new`. It stays"]
    try:
        place = Directory.known(path, known, whole=True)
    except NotOurs as error:
        return absent(path, known) if look(str(path)) is None else [str(error)]
    return place.clear()


def leave(path):
    """Delete a directory from `place` if it is empty. Return what stays, with why."""
    known = carried(path, "place")
    if not known:
        return [f"{path} does not name a directory from `place`. It stays"]
    try:
        place = Directory.known(path, known)
    except NotOurs as error:
        return absent(path, known) if look(str(path)) is None else [str(error)]
    return place.clear()


def still(path):
    """Whether a path from `new` or `place` leads to that very directory right now."""
    known = carried(path)
    return bool(known) and same(str(path), None, known)


def inside(path):
    """Whether the caller stands in the directory from `new` that this path names."""
    known = carried(path, "work")
    return bool(known) and mark(look(".")) == known


def publish(source, destination, names):
    """Copy files of a working directory from `new` into a new directory.

    The destination is made here under a name that nothing has, and held open. Each file is
    made in it, or in a directory that is made in it and held as well, under a name that
    nothing has. Afterwards every directory on the way is looked at again. If anything goes
    wrong, what was made here is deleted again, and nothing else.

    A destination in a directory from `new` or `place` is made in that very directory: its
    name carries its volume and number, it is opened and compared first, the destination is
    made through its descriptor, and it is looked at again at the end. Another directory that
    took its name during the build gets nothing.
    """
    known = carried(source, "work")
    if not known:
        raise NotOurs(f"{source} does not name a working directory from `new`")
    destination = Path(destination)
    outer = carried(destination.parent)
    with Directory.known(source, known, whole=True) as built, contextlib.ExitStack() as held:
        around = held.enter_context(Directory.known(destination.parent, outer)) if outer else None
        try:
            place = (around.directory(destination.name) if around is not None
                     else Directory.new(destination))
        except FileExistsError:
            raise NotOurs(f"{destination} exists already. Nothing of it was changed. Use a "
                          "name that nothing has") from None
        try:
            for name in names:
                *above, last = Path(name).parts
                target = place
                for part in above:
                    target = target.directories.get(part) or target.directory(part)
                where = name if not WINDOWS else str(built.path / name)
                descriptor = os.open(where, os.O_RDONLY | NOFOLLOW | NONBLOCK | BINARY,
                                     dir_fd=None if WINDOWS else built.descriptor)
                with open(descriptor, "rb") as file:
                    runs = os.fstat(descriptor).st_mode & 0o111
                    target.create(last, file.read(), 0o755 if runs else 0o644)
            built.check()
            if around is not None:
                around.check()
            checked(place)
        except BaseException as error:
            kept = place.clear()
            if kept and isinstance(error, Exception):
                raise NotOurs(f"{why(error)}. Not removed: " + "; ".join(kept)) from None
            raise
        finally:
            place.release()


def checked(place):
    """Ask for a directory and for every directory on its list whether it is under its path."""
    place.check()
    for below in place.directories.values():
        checked(below)


COMMANDS = {"place": 0, "discard": 1, "leave": 1, "inside": 1, "still": 1, "clear": 3}


def main(arguments):
    verb, rest = (arguments[0], arguments[1:]) if arguments else (None, [])
    if verb == "publish" and len(rest) >= 3:
        try:
            publish(rest[0], rest[1], rest[2:])
        except (OSError, NotOurs, ValueError) as error:
            print(f"Nothing was published: {error if isinstance(error, NotOurs) else repr(error)}",
                  file=sys.stderr)
            return 1
        return 0
    if COMMANDS.get(verb) != len(rest) and (verb != "new" or len(rest) > 1):
        print(__doc__, file=sys.stderr)
        return 2
    if verb in ("new", "place"):
        try:
            made = new("work" if verb == "new" else "place", rest[0] if rest else None, told)
        except NotOurs as error:
            print(error, file=sys.stderr)
            return 1
        # For a shell on any system: forward slashes, and a line end without a carriage return.
        sys.stdout.buffer.write(made.as_posix().encode() + b"\n")
        return 0
    if verb == "inside":
        if inside(rest[0]):
            return 0
        print(f"This is not the directory that {rest[0]} names. Nothing was done in it",
              file=sys.stderr)
        return 1
    if verb == "still":
        if still(rest[0]):
            return 0
        print(f"{rest[0]} does not lead to the directory that its name carries. Nothing of it "
              "is used", file=sys.stderr)
        return 1
    if verb == "clear":
        try:
            known = [[int(number) for number in part.split(":")] for part in rest[1:]]
            if [len(part) for part in known] != [2, 2]:
                raise ValueError(rest[1:])
        except ValueError:
            print(__doc__, file=sys.stderr)
            return 2
        try:
            kept = (absent(rest[0], known[0]) if look(rest[0]) is None
                    else Directory.recorded(rest[0], known).clear())
        except NotOurs as error:
            kept = [str(error)]
    else:
        kept = (discard if verb == "discard" else leave)(rest[0])
    if kept:
        print("\n".join(kept), file=sys.stderr)
    return 1 if kept else 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
