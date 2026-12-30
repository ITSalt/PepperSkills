"""What one run made, and nothing else.

The computers and the drive of the owner hold personal files. So every
directory of a run is new and has a random part in its name, the journal keeps
its path, volume and file number, and a later use takes it only if all three
are still the same. Nothing that was there before is adopted, and nothing is
removed by a pattern or as a tree. run.py writes with this, intake.py checks
the returned files with the same rules.
"""
from hashlib import sha256
import json
import os
from pathlib import Path
import re
import secrets
import stat

PASSWORD = "pv-test"
# The entry of the pinned reference that every synthetic database is built from.
ENTRY = "JHYQ9N7dSrckfQfb2hnIHA=="
HOSTILE = ("file-over", "inflated-over", "M-over", "I-over", "P-over", "header-auth", "corrupt", "truncated",
           "wrong-key", "unknown-kdf", "unknown-cipher", "dtd", "external")
FILE_LIMIT = 64 << 20
# Anything that names a person or a place of their computer.
# Built from pieces so that scripts/check-private-traces.py does not take it for a path.
PRIVATE = re.compile("|".join([
    r"[\w.+-]+@[\w-]+\.[\w.-]+",
    "/" + r"Users/[^/\s<\"']+",
    "/" + r"home/[^/\s<\"']+",
    r"[A-Za-z]:\\+" + r"Users\\+[^\\\s<\"']+",
]))


class Foreign(RuntimeError):
    """Something else stands where the run made a directory or a file."""


def digest(path):
    return sha256(Path(path).read_bytes()).hexdigest()


# Directories.

def free_names(name):
    """name, then name-2, name-3 and so on, with the ending kept."""
    stem, dot, ending = name.rpartition(".")
    stem, ending = (stem, dot + ending) if dot else (name, "")
    yield name
    for number in range(2, 1000):
        yield f"{stem}-{number}{ending}"


def free_name(folder, name):
    """A path in folder under which nothing stands, not even a link to nowhere."""
    for candidate in free_names(name):
        if not os.path.lexists(Path(folder) / candidate):
            return Path(folder) / candidate
    raise Foreign(f"no free name for {name}")


def new_file(folder, name, data):
    """Write data into a file that did not exist. What is there stays as it is."""
    for candidate in free_names(name):
        path = Path(folder) / candidate
        try:
            with open(path, "xb") as output:
                output.write(data)
        except FileExistsError:
            continue
        return path
    raise Foreign(f"no free name for {name}")


def new_directory(parent, prefix):
    """A new directory with a random part in its name, and what identifies it."""
    for _ in range(100):
        path = Path(parent) / f"{prefix}-{secrets.token_hex(4)}"
        try:
            path.mkdir()
        except FileExistsError:
            continue
        found = os.lstat(path)
        return {"path": str(path), "volume": found.st_dev, "number": found.st_ino}
    raise Foreign(f"no free name for {prefix}")


def state_of(record):
    """'ours', 'gone', or 'foreign' for a link or another object under the name."""
    try:
        found = os.lstat(record["path"])
    except FileNotFoundError:
        return "gone"
    junction = getattr(os.path, "isjunction", lambda _: False)
    ours = (stat.S_ISDIR(found.st_mode) and not junction(record["path"])
            and (found.st_dev, found.st_ino) == (record["volume"], record["number"]))
    return "ours" if ours else "foreign"


def plain(path):
    """A regular file and no link."""
    try:
        return stat.S_ISREG(os.lstat(path).st_mode)
    except OSError:
        return False


# Content.

def find_entry(node):
    for name, child in node.items():
        if name == f"Entry[{ENTRY}]":
            return child
        if name.startswith("Group["):
            found = find_entry(child)
            if found is not None:
                return found
    return None


def database_problem(data, password=PASSWORD.encode()):
    """Why data is not one of the synthetic databases, or None.

    A database of the run opens with the test key and holds the marker entry.
    """
    from guard import view
    if len(data) > FILE_LIMIT:
        return "file-limit"
    try:
        found = find_entry(view(data, password, b"")["KeePassFile"]["Root"])
    except Exception as error:
        code = str(error)
        # Only short codes, never a message that could quote content.
        return code.replace(" ", "-") if re.fullmatch(r"[a-z][a-z0-9 -]{0,30}", code) else "unreadable"
    return None if found is not None else "no-marker"


def trial_content(data):
    """What pepper-vault-durable writes into its trial file."""
    return re.fullmatch(rb"(?:synthetic round [0-9]{4}\n)+", data) is not None


# The journal.

class Journal:
    """The state of one run, replaced as a whole at every change."""

    def __init__(self, path, initial):
        self.path = Path(path)
        self.data = json.loads(self.path.read_text(encoding="utf-8")) if self.path.exists() else initial

    def save(self):
        temporary = self.path.with_name(f"{self.path.name}.{secrets.token_hex(4)}.tmp")
        with open(temporary, "x", encoding="utf-8") as output:
            json.dump(self.data, output, ensure_ascii=False, indent=1)
        os.replace(temporary, self.path)


def lock(path):
    """Held until the process ends, however it ends. None if another one holds it."""
    handle = open(path, "a+b")
    try:
        if os.name == "nt":
            import msvcrt
            handle.seek(0)
            msvcrt.locking(handle.fileno(), msvcrt.LK_NBLCK, 1)
        else:
            import fcntl
            fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except OSError:
        handle.close()
        return None
    return handle
