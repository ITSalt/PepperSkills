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

Every change goes the one way of the stands, see `proof`. The build holds its directory open
from the creation on, and Windows keeps the name of a directory that is held open. Each
program and each note is made in that very directory under a name that nothing has. A note
replaces only the note that this build wrote before: another file under its name stays and
ends the build. The compiler works for long and by names, so the names are looked at again
after it. What stays open is the instant between such a look and the call that follows it.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import stat
import subprocess
import sys

import proof
from windows.stand import PROGRAMS

STREAM = Path(__file__).resolve().parents[1]
NOTE, DRAFT = "build.json", "build.json.new"


def digest(data):
    return hashlib.sha256(data).hexdigest()


class Taken(Exception):
    """The name of the new directory is in use. The build has changed nothing."""


class Replaced(Exception):
    """A name does not hold what the build made any more."""


class Failed(Exception):
    """The build made its directory and then failed. `kept` is what it could not remove of it."""

    def __init__(self, cause, kept):
        super().__init__(str(cause))
        self.kept = kept


def check(place):
    if not place.here():
        raise Replaced(f"{place.path} is not the directory that the build made any more. "
                       "Nothing more is changed under this name")


def note(place, made):
    """Put the note there, or replace it as a whole. A kill leaves the old one or the new one.

    The first note needs a free name. A later one replaces the note that this build wrote
    before, after a look at both the draft and that note. Anything else under one of the two
    names stays as it is.
    """
    check(place)
    try:
        place.replace(NOTE, json.dumps(made, indent=1).encode())
    except proof.NotOurs as error:
        raise Replaced(f"{error}. Nothing more is changed in {place.path}") from None


def build(destination, robot=False):
    """Make the directory and the programs in it. A build that fails removes what it made."""
    try:
        place = proof.Directory.new(destination)
    except FileExistsError:
        raise Taken(f"{destination} exists already. Nothing of it was changed. Use a name that "
                    "is not taken") from None
    # From here on the directory is of this call. It is held open, and its mark proves it
    # later.
    made = {"directory": place.mark, "target": None, "programs": {}}
    try:
        fill(place, made, robot)
    except Exception as error:
        raise Failed(error, remove(destination, made, place)) from error
    finally:
        place.close()


def fill(place, made, robot):
    check(place)
    with place.directory("target") as target:
        made["target"] = target.mark
        note(place, made)
        # The programs run under accounts that may lack the runtime library of Visual C++.
        environment = {**os.environ, "RUSTFLAGS": "-C target-feature=+crt-static"}
        subprocess.run(["cargo", "build", "--locked", "--release", "-p", "pvb-windows",
                        "--target-dir", str(target.path),
                        *(["--features", "robot"] if robot else [])], cwd=STREAM,
                       env=environment, check=True)
        # The compiler took its time and went by names.
        check(place)
        if not target.here():
            raise Replaced(f"{target.path} is not the directory that the build made any more")
        programs = {f"pvb-{name}.exe": (target.path / "release" / f"pvb-{name}.exe").read_bytes()
                    for name in PROGRAMS}
        made["programs"] = {name: digest(data) for name, data in programs.items()}
        note(place, made)  # Before the first of them is there.
        for name, data in programs.items():
            check(place)
            place.create(name, data)
        check(place)
        kept = target.clear()
        if kept:
            raise Replaced("; ".join(kept))
    made["target"] = None  # A later directory of that name is not the one that was made here.
    note(place, made)


def read(place, name):
    """The note in this file, if it is one about this very directory, and the mark of the file.

    Otherwise None. The file is read through one descriptor, which also gives the mark.
    """
    try:
        data, known = place.contents(name)
        made = json.loads(data)
    except (OSError, ValueError):
        return None
    usable = isinstance(made, dict) and isinstance(made.get("programs"), dict)
    return (made, known) if usable and made.get("directory") == place.mark else None


def remove(destination, made=None, held=None):
    """Delete what a build made in this directory.

    Return None if nothing has this name, else a reason for everything that stays. Without
    `made` the note in the directory is the proof. The build itself passes what it holds in
    memory and its open directory `held`: its note may not be there yet.
    """
    try:
        return clear(destination, made, held)
    except OSError as error:
        return [f"{destination}: {error}. Nothing more is deleted, the rest stays"]


def clear(destination, made, held):
    if proof.look(str(destination)) is None:
        return None
    if held is not None:
        if not held.here():
            return [f"{destination} is not the directory that the build made any more. It "
                    "stays with all that is in it"]
        return emptied(held, made, lambda name: held.look(name) == held.files.get(name))
    # The directory is opened once and held. Whatever is read and deleted from here on is in
    # this very directory.
    with proof.Directory(destination, proof.opened(str(destination))) as place:
        # A build that was killed before its first note was in place has left only the draft.
        last = NOTE if place.look(NOTE) is not None else DRAFT
        if place.look(last) is None:
            return [f"{destination} has no note of a build, so no build made it. It stays with "
                    "all that is in it"]
        noted = read(place, last)
        if noted is None:
            return [f"{destination} is not the directory that its note is about, or the note "
                    "cannot be read. It stays with all that is in it"]
        return emptied(place, noted[0], lambda name: True)


def emptied(place, made, own):
    """Delete what `made` proves in the open directory of a build, and then the directory.

    `own` says for a name whether what has it now is what this very call made. A later
    removal has only the note and takes every name.
    """
    destination = place.path
    last = next((name for name in (NOTE, DRAFT) if own(name) and read(place, name)), None)
    gone = [f"{destination} is not the directory of the build any more. Nothing more is deleted"]
    kept = []
    for name in place.names():
        if not place.here():
            return kept + gone
        path = destination / name
        try:
            found = proof.look(*place.at(name))
            if found is None or name == last:
                continue
            noted = read(place, name) if name == DRAFT and own(name) else None
            if noted is not None:
                place.remove(name, noted[1])
            elif name == "target" and proof.plain(found) and (
                    proof.mark(found) == made.get("target")):
                kept += place.enter(name, made["target"]).clear()
            elif name in made["programs"] and stat.S_ISREG(found.st_mode) and own(name):
                data, known = place.contents(name)
                # An empty one is a program that the build was about to write.
                if data and digest(data) != made["programs"][name]:
                    kept.append(f"{path} was changed, it stays")
                elif not place.here():
                    return kept + gone
                else:
                    place.remove(name, known)
            else:
                kept.append(f"{path} is not from the build, it stays")
        except (OSError, proof.NotOurs) as error:
            kept.append(f"{path}: {error}, it stays")
    if kept:
        return kept + [f"{destination} stays with what is in it"]
    if not place.here():
        return gone
    if last is not None:
        # Read again: the file under this name has to be the note about this directory still.
        noted = read(place, last)
        try:
            if noted is None or not place.remove(last, noted[1]):
                raise proof.NotOurs(last)
        except proof.NotOurs:
            return [f"{destination / last} is not the note of the build any more, it stays"]
    if not place.here():
        return gone
    try:
        place.discard()
    except proof.NotOurs:
        return gone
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
