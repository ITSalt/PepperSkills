"""The files and directories that the stand created, the only ones it may remove.

A name proves nothing, because a person or a sync provider can put something else under it
at any moment. An object counts as the stand's own while it is the very object that the stand
created and holds nothing but what the stand wrote. Everything else stays where it is.
"""
import errno
import os
import stat

from access.common import SYSTEM

BINARY, NOFOLLOW = getattr(os, "O_BINARY", 0), getattr(os, "O_NOFOLLOW", 0)


class NotOurs(RuntimeError):
    """The name now belongs to something that the stand cannot prove to be its own."""


class Occupied(RuntimeError):
    """A directory of the stand still holds something."""


def identity(state):
    return state.st_dev, state.st_ino, stat.S_IFMT(state.st_mode)


class Entry:
    def __init__(self, identity, pin=None, proves=None, written=None):
        self.identity, self.pin, self.proves, self.written = identity, pin, proves, written


class Owned:
    def __init__(self, root):
        self.root, self.entries = root, {}  # In order of creation, by name inside the stand.

    def directory(self, name, mode=None):
        (self.root / name).mkdir()  # Fails when the name is taken, and nothing is recorded.
        self.adopt(name)
        if mode is not None:
            (self.root / name).chmod(mode)

    def file(self, name, data=b"", mode=None, proves=None):
        """Create a file. `proves` replaces the comparison for files that others write as well."""
        handle = os.open(self.root / name, os.O_WRONLY | os.O_CREAT | os.O_EXCL | BINARY, 0o666)
        with open(handle, "wb") as output:
            # A part of the data is ours too: the write may be interrupted.
            written = bytearray(data)
            entry = self.adopt(name, proves or written.startswith, written)
            # Windows keeps the name in place while the file is open, POSIX does not.
            if SYSTEM != "windows" and identity(os.fstat(handle)) != entry.identity:
                self.forget(name)
                raise NotOurs("replaced while it was created")
            output.write(data)
        if mode is not None:
            (self.root / name).chmod(mode)

    def append(self, name, data):
        """Extend a file of the stand, never one that has taken its name."""
        handle = os.open(self.root / name, os.O_WRONLY | os.O_APPEND | BINARY | NOFOLLOW)
        with open(handle, "ab") as output:
            if not self.present(name):
                raise NotOurs("removed by someone else")
            self.entries[name].written.extend(data)
            output.write(data)

    def adopt(self, name, proves=None, written=None):
        """Record the object that the stand has just created or rewritten under this name."""
        self.forget(name)
        path, pin = self.root / name, None
        if SYSTEM == "windows":  # File IDs hold a sequence number and are not reused.
            state = os.lstat(path)
        else:  # An open descriptor keeps the inode number from being given to a new file.
            pin = os.open(path, os.O_RDONLY | NOFOLLOW)
            state = os.fstat(pin)
        self.entries[name] = Entry(identity(state), pin, proves, written)
        return self.entries[name]

    def adopt_socket(self, name, value):
        """Record a socket by the identity its creator reported. It cannot be held open."""
        self.entries[name] = Entry(tuple(value))

    def forget(self, name):
        entry = self.entries.pop(name, None)
        if entry and entry.pin is not None:
            os.close(entry.pin)

    def present(self, name):
        """Whether the object is still there. Raise if something else has its name."""
        try:
            state = os.lstat(self.root / name)
        except FileNotFoundError:
            return False
        if identity(state) != self.entries[name].identity:
            raise NotOurs("another object has its name, left in place")
        return True

    def remove(self, name):
        entry, path = self.entries[name], self.root / name
        try:
            if not self.present(name):
                return
            if stat.S_ISDIR(entry.identity[2]):
                self.remove_directory(path)
                return
            if entry.proves and not entry.proves(path.read_bytes()):
                raise NotOurs("its content is not the stand's, left in place")
            if self.present(name):  # Again, right before the only step that cannot be undone.
                os.unlink(path)
        finally:
            self.forget(name)

    @staticmethod
    def remove_directory(path):
        try:
            os.rmdir(path)  # Never recursive.
        except OSError as error:
            if error.errno in (errno.ENOTEMPTY, errno.EEXIST):
                raise Occupied from error
            raise
