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

Where the system can, a name is looked up in the open directory that was proven (`at`), so a
directory that took its place is never entered. Windows has no such call. There a proven
directory is held open in a way that keeps its name, and a file or directory is deleted
through a handle on which its number was compared.

What stays open: the instant between the look through the proven directory and the call that
follows it. No system that the stands run on closes it for a replacement or a deletion by
name. Long work between the two is not covered by this and has to be followed by a new look.

`python3 -B -m proof new` makes a temporary directory and prints its path, whose last name
carries its volume and number. `python3 -B -m proof discard PATH` deletes such a directory
with all that is in it, but only while the path still leads to that very directory.
`python3 -B -m proof inside PATH` tells a script that has entered such a directory whether it
stands in that very one.
"""
import contextlib
import ctypes
import errno
import os
from pathlib import Path
import re
import stat
import sys
import tempfile

WINDOWS = sys.platform == "win32"
NOFOLLOW, DIRECTORY = getattr(os, "O_NOFOLLOW", 0), getattr(os, "O_DIRECTORY", 0)
BINARY, NONBLOCK = getattr(os, "O_BINARY", 0), getattr(os, "O_NONBLOCK", 0)
CARRIED = re.compile(r"-(\d+)-(\d+)$")  # The end of the name of a directory from `new`.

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
    if not plain(os.fstat(descriptor)):
        os.close(descriptor)
        raise NotADirectoryError(errno.ENOTDIR, "not a directory", str(path))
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


def create(name, data=b"", mode=None, at=None, own=None, keep=False, read=False):
    """Write a new file under a name that nothing has. Return its mark, or a descriptor.

    Its rights and its owner are set on the file that was made here. Without `mode` it gets
    the rights that the account gives a new file. With `keep`, the answer is the descriptor
    that wrote it: while it is open, no other file can get its number. It can only write,
    and with `read` it can read as well. A file that could not be completed is removed again,
    but only that very file.
    """
    descriptor = os.open(name, (os.O_RDWR if read else os.O_WRONLY) | os.O_CREAT | os.O_EXCL
                         | NOFOLLOW | BINARY, 0o666 if mode is None else 0o600, dir_fd=at)
    try:
        if data:
            write(descriptor, data)
            os.fsync(descriptor)
        if mode is not None and not WINDOWS:
            os.fchmod(descriptor, mode)
        if own:
            own(descriptor)
        made = mark(descriptor)
    except BaseException as error:
        # A part of a file would look like a foreign one. Another file that took the name in
        # the meantime stays. An interruption leaves the file, as a kill would, but not the
        # descriptor: Windows deletes no file that is still held open.
        made = mark(descriptor)
        os.close(descriptor)
        if isinstance(error, Exception):
            with contextlib.suppress(OSError, NotOurs):
                unlink(name, at, made)
        raise
    if keep:
        return descriptor
    os.close(descriptor)
    return made


def make(name, mode=None, at=None):
    """Make a directory under a name that nothing has and return it open.

    Nothing is in a new directory. One that holds something already, or that is no directory,
    took the name in the instant after the creation, and is refused. Without `mode`, and on
    Windows always, it gets the rights that the account gives a new directory.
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
        if os.listdir(descriptor if not WINDOWS else name):
            raise NotOurs(f"{name} is not the directory that was just made. It stays")
        if exact:
            os.fchmod(descriptor, mode)
    except BaseException:
        os.close(descriptor)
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
    """Delete all that is in an open directory that was proven. Return what stays, with why.

    What lies in a directory of the stand goes with it. A link is deleted and never followed,
    and what is mounted there from another volume stays.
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


class Directory:
    """A directory of the stand, held open from its creation or from a look at its mark.

    Everything in it is created, replaced and deleted through this object. `files` notes what
    was made through it: the mark of each file by its name. `writers` are the descriptors of
    the files that `rewrite` keeps open to write them again.
    """

    def __init__(self, path, descriptor, above=None):
        self.path, self.descriptor, self.above = Path(path), descriptor, above
        self.mark, self.files, self.writers = mark(descriptor), {}, {}

    @classmethod
    def new(cls, path, mode=None, above=False):
        """Make a directory under a path that nothing has.

        With `above`, the directories above it are made as well where they are missing.
        """
        if above:
            os.makedirs(os.path.dirname(os.path.abspath(path)), exist_ok=True)
        return cls(path, make(path, mode))

    @classmethod
    def temporary(cls, prefix="pv-", where=None):
        """A new directory for this account alone, where the system keeps temporary files.

        Or in the directory `where`.
        """
        # The real path: macOS names its temporary directory through a link.
        path = os.path.realpath(tempfile.mkdtemp(prefix=prefix, dir=where))
        descriptor = opened(path)
        if os.listdir(path):
            os.close(descriptor)
            raise NotOurs(f"{path} is not the directory that was just made. It stays")
        return cls(path, descriptor)

    @classmethod
    def known(cls, path, known):
        """Open a directory that was made earlier, if it is still the one with this mark."""
        try:
            descriptor = opened(path)
        except OSError as error:
            raise stays(path, "the directory that the stand made: "
                        f"{type(error).__name__}") from None
        if mark(descriptor) != list(known):
            os.close(descriptor)
            raise stays(path, "the directory that the stand made")
        return cls(path, descriptor)

    def at(self, name):
        """A name in this very directory, for the calls of this module."""
        if os.path.basename(name) != name or name in ("", ".", ".."):
            raise ValueError(f"{name!r} is no name in a directory")
        return (str(self.path / name), None) if WINDOWS else (name, self.descriptor)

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
        return sorted(os.listdir(self.path if WINDOWS else self.descriptor))

    def directory(self, name, mode=None):
        """Make a directory in this one."""
        target, at = self.at(name)
        return Directory(self.path / name, make(target, mode, at), self)

    def enter(self, name, known):
        """Open a directory in this one that was made earlier, by its mark."""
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

    def create(self, name, data=b"", mode=None):
        """Write a new file under a name that nothing has. Return its mark."""
        target, at = self.at(name)
        self.files[name] = create(target, data, mode, at)
        return self.files[name]

    def writer(self, name, data=b"", mode=None):
        """The same, but the file stays open: a descriptor to write more through.

        It is the caller's, who closes it.
        """
        target, at = self.at(name)
        descriptor = create(target, data, mode, at, keep=True)
        self.files[name] = mark(descriptor)
        return descriptor

    def rewrite(self, name, data):
        """Put other bytes into a file of `writer`, through its descriptor.

        The first time makes the file, under a name that nothing has.
        """
        if name not in self.writers:
            self.writers[name] = self.writer(name)
        rewrite(self.writers[name], data)

    def holds(self, name):
        """Whether this directory is under its path and the name leads to the file made here."""
        return self.here() and name in self.files and self.look(name) == self.files[name]

    def copy(self, name, source, mode=None):
        """Write a new file with the bytes of another one."""
        return self.create(name, Path(source).read_bytes(), mode)

    def tree(self, name, source, skip=()):
        """Make a directory in this one with a copy of all that is in another directory.

        Files and directories are copied, without the names in `skip`. The copy is returned
        open, and its `files` note what is right in it.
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
        """
        target, at = self.at(name)
        draft, _ = self.at(name + ".new")
        old = self.files.get(name) if old is None else old
        new = create(draft, data, mode, at, keep=True)
        made = mark(new)
        if WINDOWS:
            # Windows renames no file that this process holds open. Its number stays its own
            # for as long as the file is there.
            os.close(new)
        try:
            replace(draft, target, at, made, old)
            self.files[name] = made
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
        try:
            return unlink(target, at, known or self.files[name])
        except NotOurs:
            raise stays(self.path / name, "the file that the stand made") from None
        finally:
            self.files.pop(name, None)

    def move(self, name, target, known):
        old, at = self.at(name)
        move(old, self.at(target)[0], at, known)

    def close(self):
        descriptor, self.descriptor = self.descriptor, None
        writers, self.writers = self.writers, {}
        for held in (descriptor, *writers.values()):
            if held is not None:
                os.close(held)

    def __del__(self):
        self.close()

    def discard(self):
        """Delete this directory itself. It has to be empty and still under its name."""
        if self.above is not None and self.above.descriptor is not None:
            name, at = self.above.at(self.path.name)
        else:
            name, at = str(self.path), None
        self.close()  # Windows deletes no directory that is held open.
        try:
            return rmdir(name, at, self.mark)
        except NotOurs:
            raise stays(self.path, "the directory that the stand made") from None

    def clear(self):
        """Delete this directory with all that is in it. Return what stays, with why.

        Only if its path still leads to it: otherwise it stays as it is, wherever it is now,
        and so does what has its name.
        """
        if self.descriptor is None:
            return [f"{self.path} is no longer held. It stays with all that is in it"]
        # Windows deletes no file that this process holds open.
        writers, self.writers = self.writers, {}
        for held in writers.values():
            os.close(held)
        if not self.here():
            self.close()
            return [f"{self.path} is not the directory that the stand made. It stays with all "
                    "that is in it"]
        kept = empty(self.descriptor, str(self.path))
        if kept:
            self.close()
            return kept
        try:
            self.discard()
        except (OSError, NotOurs) as error:
            return [f"{self.path} could not be deleted: "
                    f"{error if isinstance(error, NotOurs) else type(error).__name__}"]
        return []

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.close()


@contextlib.contextmanager
def temporary(prefix="pv-"):
    """A temporary directory for the time of a block. What stays of it is named and raises."""
    place = Directory.temporary(prefix)
    try:
        yield place
    finally:
        kept = place.clear()
        if kept:
            raise NotOurs("; ".join(kept))


# For the shell: a temporary directory whose path carries its own mark.


def new(prefix="pv-work-"):
    """Make a temporary directory and return its path. The last name ends with its mark."""
    place = Directory.temporary(prefix)
    place.close()  # Windows renames no directory that is held open.
    carried = place.path.with_name(f"{place.path.name}-{place.mark[0]}-{place.mark[1]}")
    try:
        # The name is as random as the first one, and it is taken only if nothing has it.
        move(str(place.path), str(carried), None, place.mark)
    except BaseException:
        place.discard()
        raise
    return carried


def discard(path):
    """Delete a directory from `new` with all that is in it. Return what stays, with why."""
    carried = CARRIED.search(Path(path).name)
    if not carried:
        return [f"{path} does not name a directory from `new`. It stays"]
    try:
        place = Directory.known(path, [int(carried[1]), int(carried[2])])
    except NotOurs as error:
        return [] if look(str(path)) is None else [str(error)]
    return place.clear()


def inside(path):
    """Whether the caller stands in the directory from `new` that this path names."""
    carried = CARRIED.search(Path(path).name)
    return bool(carried) and mark(look(".")) == [int(carried[1]), int(carried[2])]


def main(arguments):
    if arguments[:1] == ["new"] and len(arguments) <= 2:
        # For a shell on any system: forward slashes, and a line end without a carriage return.
        sys.stdout.buffer.write(new(*arguments[1:]).as_posix().encode() + b"\n")
        return 0
    if arguments[:1] == ["discard"] and len(arguments) == 2:
        kept = discard(arguments[1])
        print("\n".join(kept), file=sys.stderr)
        return 1 if kept else 0
    if arguments[:1] == ["inside"] and len(arguments) == 2:
        if inside(arguments[1]):
            return 0
        print(f"This is not the directory that {arguments[1]} names. Nothing was done in it",
              file=sys.stderr)
        return 1
    print(__doc__, file=sys.stderr)
    return 2


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
