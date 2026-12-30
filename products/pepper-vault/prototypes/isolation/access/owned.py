"""The files and directories that the stand created, the only ones it writes to or removes.

A person or a sync provider can put something else under any name of the stand at any moment.
A wrong guess may therefore leave something behind, but it must never destroy anything.

- Ownership comes from the call that created the object, never from a later look at its name.
- Writing goes through the descriptor of the creation.
- A file is removed only while it holds exactly the bytes that the stand wrote.
- Nothing is deleted under a name that others use. POSIX moves the object to a new private
  directory, checks it there and moves it back if anything differs. Windows opens the object
  so that nobody else can write, move or replace it, checks it and deletes that very object.
"""
import contextlib
import ctypes
import errno
import os
from pathlib import Path
import secrets
import stat
import threading

from access.common import SYSTEM

if SYSTEM == "windows":
    from access import windows as native
else:
    native = None

BINARY, NOFOLLOW = getattr(os, "O_BINARY", 0), getattr(os, "O_NOFOLLOW", 0)
DIRECTORY, NONBLOCK = getattr(os, "O_DIRECTORY", 0), getattr(os, "O_NONBLOCK", 0)


class NotOurs(RuntimeError):
    """Something that the stand cannot prove to be its own. It stays, the text says where."""


class Occupied(RuntimeError):
    """A directory of the stand still holds something. The text is its path."""


def identity(state):
    return state.st_dev, state.st_ino, stat.S_IFMT(state.st_mode)


def made(descriptor):
    """The identity of an object that was just created, read once through its descriptor.

    An error of the system may pass: without the identity the object could not be recorded,
    and what is not recorded is never removed.
    """
    for last in (False, False, True):
        try:
            return identity(os.fstat(descriptor))
        except OSError:
            if last:
                raise


def new_name():
    """A name that nobody else can expect, short because socket paths are limited."""
    return secrets.token_hex(4)


def move(source, target, source_at=None, target_at=None):
    """Rename, but never replace anything that already has the target name."""
    if SYSTEM == "windows":
        os.rename(source, target)  # Refuses an existing target, unlike on POSIX.
        return
    name, flag, here = (("renameatx_np", 4, -2) if SYSTEM == "macos"  # RENAME_EXCL
                        else ("renameat2", 1, -100))                  # RENAME_NOREPLACE
    call = getattr(ctypes.CDLL(None, use_errno=True), name, None)
    if call is None:
        raise OSError(errno.ENOTSUP, f"{name} is missing")
    call.argtypes = (ctypes.c_int, ctypes.c_char_p, ctypes.c_int, ctypes.c_char_p, ctypes.c_uint)
    if call(here if source_at is None else source_at, os.fsencode(source),
            here if target_at is None else target_at, os.fsencode(target), flag):
        raise OSError(ctypes.get_errno(), os.strerror(ctypes.get_errno()))


def content(descriptor):
    os.lseek(descriptor, 0, os.SEEK_SET)
    parts = []
    while part := os.read(descriptor, 1 << 20):
        parts.append(part)
    return b"".join(parts)


class Entry:
    """An object of the stand. The open descriptor keeps its inode number from being reused.

    Windows does not reuse file IDs, so only files that still grow stay open there.
    """

    def __init__(self, found, descriptor=None, written=None):
        self.identity, self.descriptor, self.written = found, descriptor, written

    @property
    def is_directory(self):
        return stat.S_ISDIR(self.identity[2])

    def close(self):
        descriptor, self.descriptor = self.descriptor, None
        if descriptor is not None:
            os.close(descriptor)

    def unchanged(self, descriptor):
        return self.written is None or content(descriptor) == self.written

    def elsewhere(self):
        """Say where a file of the stand went when its name no longer leads to it."""
        if native or not self.written or not os.fstat(self.descriptor).st_nlink:
            return ""
        try:
            if SYSTEM == "macos":
                import fcntl
                path = fcntl.fcntl(self.descriptor, fcntl.F_GETPATH, bytes(1024))
                path = os.fsdecode(path.split(b"\0")[0])
            else:
                path = os.readlink(f"/proc/self/fd/{self.descriptor}")
        except OSError:
            path = "an unknown place"
        return f"the stand's own file is now at {path}"


class Owned:
    def __init__(self, root):
        self.root, self.entries = root, {}  # In order of creation, by name inside the stand.
        self.base = None                    # Descriptor of the root, POSIX only.
        self.room = self.room_name = None   # The private directory for removals, POSIX only.
        self.lock = threading.RLock()       # The event counter grows in another thread.

    def at(self, name):
        """Return the parent's descriptor and the name in it, or None and the path on Windows.

        A directory that replaced one of the stand's is never entered this way.
        """
        if native:
            return None, str(self.root / name)
        parent, _, last = name.rpartition("/")
        if parent:
            return self.entries[parent].descriptor, last
        if self.base is None:
            self.base = os.open(self.root, os.O_RDONLY | DIRECTORY)
        return self.base, last

    # Creation. A taken name raises FileExistsError and nothing is recorded.

    def directory(self, name, mode=None):
        """Create a directory under a random name, record it and only then give it its name."""
        at, last = self.at(name)
        draft = str(Path(last).with_name(new_name()))
        os.mkdir(draft, dir_fd=at)
        descriptor = self.open_directory(draft, at)
        try:
            entry = Entry(made(descriptor), descriptor)
            if not entry.is_directory:
                raise NotOurs("replaced while it was created")
            if mode is not None and not native:
                os.fchmod(descriptor, mode)
            move(draft, last, at, at)
        except BaseException:
            os.close(descriptor)
            with contextlib.suppress(OSError):
                os.rmdir(draft, dir_fd=at)  # Only ever an empty directory.
            raise
        if native:
            entry.close()
        self.entries[name] = entry

    @staticmethod
    def open_directory(path, at=None):
        if native:
            return native.open_object(path)
        return os.open(path, os.O_RDONLY | DIRECTORY | NOFOLLOW, dir_fd=at)

    def file(self, name, data=b"", mode=None, grows=False):
        at, last = self.at(name)
        writer = os.open(last, os.O_RDWR | os.O_CREAT | os.O_EXCL | os.O_APPEND | BINARY, 0o666,
                         dir_fd=at)
        entry = self.entries[name] = Entry(made(writer), writer, bytearray())
        self.write(entry, data)
        if mode is not None and not native:
            os.fchmod(writer, mode)
        if grows:
            return
        if native:
            entry.close()
            return
        # A program cannot be started while a descriptor may write to it.
        reader = os.open(last, os.O_RDONLY | NOFOLLOW | NONBLOCK, dir_fd=at)
        if identity(os.fstat(reader)) != entry.identity:
            os.close(reader)
            raise NotOurs("replaced while it was created")
        entry.descriptor = reader
        os.close(writer)

    def adopt_socket(self, name, found):
        """Record a socket by what its creator saw under a random name. It holds no data."""
        if not stat.S_ISSOCK(found[2]):
            raise NotOurs("not a socket")
        self.entries[name] = Entry(tuple(found))

    # Writing

    @staticmethod
    def write(entry, data):
        rest = memoryview(data)
        while rest:
            count = os.write(entry.descriptor, rest)
            entry.written += rest[:count]  # Exactly what arrived, also if the next part fails.
            rest = rest[count:]

    def growing(self, name):
        """Return a growing file, unless someone else has replaced or edited it."""
        entry = self.entries.get(name)
        if (entry is None or not self.present(name)
                or os.fstat(entry.descriptor).st_size != len(entry.written)):
            raise NotOurs(f"{name} is no longer the stand's own")
        return entry

    def append(self, name, data):
        with self.lock:
            self.write(self.growing(name), data)

    def touch(self, name):
        with self.lock:
            entry = self.growing(name)
            # An open file keeps its name on Windows, which cannot set times by descriptor.
            os.utime(self.root / name if native else entry.descriptor)

    # Removal

    def look(self, name):
        """Return the identity of whatever has this name now, or None."""
        at, last = self.at(name)
        try:
            if not native:
                return identity(os.stat(last, dir_fd=at, follow_symlinks=False))
            descriptor = native.open_object(last)
        except FileNotFoundError:
            return None
        try:
            return identity(os.fstat(descriptor))
        finally:
            os.close(descriptor)

    def present(self, name):
        """Whether the object still has its name. Raise if something else has it."""
        found = self.look(name)
        if found not in (None, self.entries[name].identity):
            raise NotOurs("another object has its name and stays")
        return found is not None

    def remove(self, name):
        with self.lock:
            entry = self.entries[name]
            try:
                if self.present(name):
                    (self.remove_on_windows if native else self.remove_on_posix)(name, entry)
                elif entry.elsewhere():
                    raise NotOurs("it was moved")
            except NotOurs as error:
                raise NotOurs("; ".join(filter(None, (str(error), entry.elsewhere())))) from error
            except OSError as error:
                if entry.is_directory and error.errno in (errno.ENOTEMPTY, errno.EEXIST):
                    raise Occupied(str(self.root / name)) from error
                raise
            finally:
                entry.close()
                del self.entries[name]

    def remove_on_windows(self, name, entry):
        entry.close()
        # Nobody else can have a file open from here on. A directory goes only when empty.
        descriptor = native.open_object(str(self.root / name), remove=True,
                                        alone=not entry.is_directory)
        try:
            if identity(os.fstat(descriptor)) != entry.identity:
                raise NotOurs("replaced during the removal, the new object stays")
            if not entry.is_directory and not entry.unchanged(descriptor):
                raise NotOurs("its content was changed, it stays")
            native.remove_object(descriptor)
        finally:
            os.close(descriptor)

    def remove_on_posix(self, name, entry):
        at, last = self.at(name)
        if entry.is_directory and os.listdir(entry.descriptor):
            raise Occupied(str(self.root / name))  # Without moving a person's files at all.
        room, held = self.private_room(), new_name()
        os.rename(last, held, src_dir_fd=at, dst_dir_fd=room)
        try:
            if identity(os.stat(held, dir_fd=room, follow_symlinks=False)) != entry.identity:
                raise NotOurs("replaced during the removal, the new object stays")
            if entry.is_directory:
                os.rmdir(held, dir_fd=room)
                return
            if not entry.unchanged(entry.descriptor):
                raise NotOurs("its content was changed, it stays")
            os.unlink(held, dir_fd=room)
        except (OSError, NotOurs):
            self.give_back(held, at, last)
            raise
        if entry.written is None:
            return
        # Someone may have opened the file earlier and changed it after the comparison.
        if not entry.unchanged(entry.descriptor):
            self.rescue(held, entry)
            self.give_back(held, at, last)
            raise NotOurs("its content was changed during the removal, a copy stays")
        if os.fstat(entry.descriptor).st_nlink:
            raise NotOurs("another link to it remains")

    def private_room(self):
        if self.room is None:
            at, _ = self.at("")
            name = new_name()
            os.mkdir(name, 0o700, dir_fd=at)
            self.room_name, self.room = name, self.open_directory(name, at)
        return self.room

    def rescue(self, held, entry):
        copy = os.open(held, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600, dir_fd=self.room)
        with open(copy, "wb") as output:
            output.write(content(entry.descriptor))

    def give_back(self, held, at, last):
        try:
            move(held, last, self.room, at)
        except OSError as error:  # For example because the name was taken again.
            raise NotOurs(f"kept at {self.root / self.room_name / held}, "
                          f"{type(error).__name__}") from error

    def finish(self):
        """Give up the private directory and the descriptors that all removals share."""
        try:
            if self.room is not None:
                os.close(self.room)
                self.room = None
                os.rmdir(self.room_name, dir_fd=self.base)
        except OSError as error:
            if error.errno in (errno.ENOTEMPTY, errno.EEXIST):
                raise Occupied(str(self.root / self.room_name)) from error
            raise
        finally:
            if self.base is not None:
                os.close(self.base)
                self.base = None
