"""Build the programs of the boundary stand, and remove such a build again.

`python -m windows.build NEW_DIRECTORY [--robot]`
`python -m windows.build --remove DIRECTORY`

Nothing is signed. `--robot` adds the window that presses its own buttons, only for runners.

The build makes its directory itself and fails if the name is taken. It leaves a note there with
the volume and the file number of that directory and the digest of every program. `--remove`
deletes only what this note proves: the programs with these digests, the directory of the
compiler that the build made, the note, and then the directory if nothing else is in it. A
directory without such a note was not made by a build, and nothing in it is touched.

A note says that some build made the directory, not that the call before did. So a build that
fails removes what it made itself, by what it holds in memory, and the lines of the owner ask for
`--remove` only after a build of their own that succeeded. If the name was taken, the build has
made nothing, and a note that lies there is of an earlier build.

Python on Windows cannot work inside an open directory. Every change here goes by name, right
after a look that the name still holds the directory that the build made. That narrows the time
in which somebody can put another directory there, and does not close it.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import stat
import subprocess
import sys

from windows.stand import PROGRAMS

STREAM = Path(__file__).resolve().parents[1]
NOTE, DRAFT = "build.json", "build.json.new"


def identity(path):
    """The volume and the number of the object under this name itself, not of a link target."""
    info = os.lstat(path)
    return [info.st_dev, info.st_ino]


def digest(data):
    return hashlib.sha256(data).hexdigest()


def there(path):
    """Whether anything has this name. An error other than its absence is not an answer."""
    try:
        os.lstat(path)
    except FileNotFoundError:
        return False
    return True


class Taken(Exception):
    """The name of the new directory is in use. The build has changed nothing."""


class Replaced(Exception):
    """The name does not hold the directory that the build made any more."""


class Failed(Exception):
    """The build made its directory and then failed. `kept` is what it could not remove of it."""

    def __init__(self, cause, kept):
        super().__init__(str(cause))
        self.kept = kept


def proven(destination, made):
    """Whether this name still holds the directory that the build made."""
    try:
        return identity(destination) == made["directory"]
    except FileNotFoundError:
        return False


def check(destination, made):
    if not proven(destination, made):
        raise Replaced(f"{destination} is not the directory that the build made any more. "
                       "Nothing more is changed under this name")


def note(destination, made):
    """Put the note there, or replace it as a whole. A kill leaves the old one or the new one."""
    draft = destination / DRAFT
    check(destination, made)
    with open(draft, "xb") as output:
        output.write(json.dumps(made, indent=1).encode())
        output.flush()
        os.fsync(output.fileno())
    check(destination, made)
    os.replace(draft, destination / NOTE)


def build(destination, robot=False):
    """Make the directory and the programs in it. A build that fails removes what it made."""
    try:
        destination.mkdir()
    except FileExistsError:
        raise Taken(f"{destination} exists already. Nothing of it was changed. Use a name that "
                    "is not taken") from None
    # From here on the directory is of this call, and this is what proves it later.
    made = {"directory": identity(destination), "target": None, "programs": {}}
    try:
        fill(destination, made, robot)
    except Exception as error:
        raise Failed(error, remove(destination, made)) from error


def fill(destination, made, robot):
    target = destination / "target"
    check(destination, made)
    target.mkdir()
    made["target"] = identity(target)
    note(destination, made)
    # The programs run under accounts that may lack the runtime library of Visual C++.
    environment = {**os.environ, "RUSTFLAGS": "-C target-feature=+crt-static"}
    subprocess.run(["cargo", "build", "--locked", "--release", "-p", "pvb-windows", "--target-dir",
                    str(target), *(["--features", "robot"] if robot else [])], cwd=STREAM,
                   env=environment, check=True)
    check(destination, made)
    if identity(target) != made["target"]:
        raise Replaced(f"{target} is not the directory that the build made any more")
    programs = {f"pvb-{name}.exe": (target / "release" / f"pvb-{name}.exe").read_bytes()
                for name in PROGRAMS}
    made["programs"] = {name: digest(data) for name, data in programs.items()}
    note(destination, made)  # Before the first of them is there.
    for name, data in programs.items():
        check(destination, made)
        with open(destination / name, "xb") as output:
            output.write(data)
    check(destination, made)
    if identity(target) != made["target"]:
        raise Replaced(f"{target} is not the directory that the build made any more")
    shutil.rmtree(target)
    made["target"] = None  # A later directory of that name is not the one that was made here.
    note(destination, made)


def read(path, directory):
    """The note in this file, if it is one about this very directory. Otherwise None."""
    try:
        made = json.loads(path.read_bytes())
    except (OSError, ValueError):
        return None
    usable = isinstance(made, dict) and isinstance(made.get("programs"), dict)
    return made if usable and made.get("directory") == identity(directory) else None


def remove(destination, made=None):
    """Delete what a build made in this directory.

    Return None if nothing has this name, else a reason for everything that stays. Without
    `made` the note in the directory is the proof. The build itself passes what it holds in
    memory: its note may not be there yet.
    """
    try:
        return clear(destination, made)
    except OSError as error:
        return [f"{destination}: {error}. Nothing more is deleted, the rest stays"]


def clear(destination, made):
    if not there(destination):
        return None
    if made is None:
        # A build that was killed before its first note was in place has left only the draft.
        last = NOTE if there(destination / NOTE) else DRAFT
        if not there(destination / last):
            return [f"{destination} has no note of a build, so no build made it. It stays with "
                    "all that is in it"]
        made = read(destination / last, destination)
        if made is None:
            return [f"{destination} is not the directory that its note is about, or the note "
                    "cannot be read. It stays with all that is in it"]
    elif not proven(destination, made):
        return [f"{destination} is not the directory that the build made any more. It stays "
                "with all that is in it"]
    else:
        last = next((name for name in (NOTE, DRAFT) if there(destination / name)
                     and read(destination / name, destination) is not None), None)
    gone = [f"{destination} is not the directory of the build any more. Nothing more is deleted"]
    kept = []
    for path in sorted(destination.iterdir()):
        if not proven(destination, made):
            return kept + gone
        try:
            found = os.lstat(path)
            if path.name == last:
                continue
            if path.name == DRAFT and read(path, destination) is not None:
                path.unlink()
            elif path.name == "target" and stat.S_ISDIR(found.st_mode) and (
                    identity(path) == made.get("target")):
                shutil.rmtree(path)
            elif path.name in made["programs"] and stat.S_ISREG(found.st_mode):
                data = path.read_bytes()
                # An empty one is a program that the build was about to write.
                if data and digest(data) != made["programs"][path.name]:
                    kept.append(f"{path} was changed, it stays")
                elif not proven(destination, made):
                    return kept + gone
                else:
                    path.unlink()
            else:
                kept.append(f"{path} is not from the build, it stays")
        except OSError as error:
            kept.append(f"{path}: {error}, it stays")
    if kept:
        return kept + [f"{destination} stays with what is in it"]
    if not proven(destination, made):
        return gone
    if last is not None:
        # Read again: the file under this name has to be the note about this directory still.
        if read(destination / last, destination) is None:
            return [f"{destination / last} is not the note of the build any more, it stays"]
        (destination / last).unlink()
    if not proven(destination, made):
        return gone
    destination.rmdir()
    return []


def main(arguments=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("destination", type=Path)
    parser.add_argument("--robot", action="store_true")
    parser.add_argument("--remove", action="store_true",
                        help="delete what an earlier build made in this directory")
    options = parser.parse_args(arguments)
    destination = options.destination.absolute()
    if options.remove:
        kept = remove(destination)
        for reason in kept or ():
            print(f"Not removed: {reason}", file=sys.stderr)
        if kept is None:
            print(f"Nothing has the name {destination}, so nothing was removed")
        elif not kept:
            print(f"The build in {destination} is removed")
        return 1 if kept else 0
    try:
        build(destination, options.robot)
    except Taken as error:
        print(error, file=sys.stderr)
        return 1
    except Failed as error:
        print(f"The build failed: {error}", file=sys.stderr)
        for reason in error.kept or ():
            print(f"Not removed: {reason}", file=sys.stderr)
        if not error.kept:
            print(f"What it had made in {destination} is removed", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
