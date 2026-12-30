"""Build the programs of the boundary stand, and remove such a build again.

`python -m windows.build NEW_DIRECTORY [--robot]`
`python -m windows.build --remove DIRECTORY`

Nothing is signed. `--robot` adds the window that presses its own buttons, only for runners.

The build makes its directory itself and fails if the name is taken. It leaves a note there with
the volume and the file number of that directory, of the note itself and of every program that
it made, each noted before the first byte of the program is written, and the digest of every
program. `--remove` deletes only what this note proves: the files that still have the noted
volume and number, the working directory of the compiler if a killed build left it, the note,
and then the directory if nothing else is in it. A file that took the name of a program stays,
also an empty one and one with the same bytes. A directory without such a note was not made by
a build, and nothing in it is touched.

A note says that some build made the directory, not that the call before did. So a build that
fails removes what it made itself, by what it holds in memory, and the lines of the owner ask for
`--remove` only after a build of their own that succeeded. If the name was taken, the build has
made nothing, and a note that lies there is of an earlier build.

Every change goes the one way of the stands, see `proof`. The build holds its directory open
from the creation on, and Windows keeps the name of a directory that is held open. Each
program and each note is made in that very directory under a name that nothing has. A note
replaces only the note that this build wrote before: another file under its name stays and
ends the build. The compiler works in a directory of its own, which the build makes under a
random name and which goes with all that is in it: inside the working directory from `proof
new` that the build is told to build in, or else where the account keeps its temporary files,
and then one line names it first, `Working in PATH`. It works for long and by names, so the
names are looked at again after it. What stays open
is the instant between such a look and the call that follows it, and the one between the
creation of an empty program file and the note about it: a build that is killed right there
leaves an empty file, which a removal names and does not delete.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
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
    names stays as it is. A note names the volume and number of its own file, so a copy of it
    is no note.
    """
    check(place)
    try:
        place.replace(NOTE, lambda own: json.dumps({**made, "note": own}, indent=1).encode())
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
    # later. `made` names the volume and number of every program in it.
    made = {"directory": place.mark, "target": None, "programs": {}, "made": {}}
    try:
        fill(place, made, robot)
    except Exception as error:
        raise Failed(error, remove(destination, made, place)) from error
    finally:
        place.close()


def fill(place, made, robot):
    check(place)
    # The working directory of the compiler: private, under a random name, for nothing else.
    # It is named before the compiler starts. A build into a working directory from `proof`
    # works inside that very one, which its maker named and deletes: no line then. Otherwise
    # `new` says `Working in PATH` here.
    path = proof.new("work", place.path, proof.told)
    with proof.Directory.known(path, proof.carried(path), whole=True) as target:
        made["target"] = {"path": str(target.path), "mark": target.mark}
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
        note(place, made)
        for name, data in programs.items():
            check(place)
            written = place.writer(name)
            try:
                # The note names the new file before its first byte is in it.
                made["made"][name] = place.files[name]
                note(place, made)
                proof.write(written, data)
                os.fsync(written)
            finally:
                os.close(written)
        check(place)
        kept = target.clear()
        if kept:
            raise Replaced("; ".join(kept))
    made["target"] = None  # A later directory of that name is not the one that was made here.
    note(place, made)


def read(place, name):
    """The note in this file, if it is one about this very directory and this very file.

    Otherwise None. The file is read through one descriptor, which also gives its mark. A
    note names that mark itself: a copy of a note, with the same bytes, is none.
    """
    try:
        data, known = place.contents(name)
        made = json.loads(data)
    except (OSError, ValueError):
        return None
    if not isinstance(made, dict) or made.get("directory") != place.mark or (
            made.get("note") != known):
        return None
    target, files = made.get("target"), made.get("made")
    usable = isinstance(made.get("programs"), dict) and isinstance(files, dict) and all(
        marked(known) for known in files.values()) and (target is None or (
            isinstance(target, dict) and isinstance(target.get("path"), str)
            and marked(target.get("mark"))))
    return made if usable else None


def marked(value):
    """Whether this is a volume and a number, as a note holds them."""
    return isinstance(value, list) and len(value) == 2 and all(
        isinstance(number, int) and not isinstance(number, bool) for number in value)


def remove(destination, made=None, held=None):
    """Delete what a build made in this directory.

    Return None if nothing has this name, else a reason for everything that stays. Without
    `made` the note in the directory is the proof. The build itself passes what it holds in
    memory and its open directory `held`, which keeps the list of what was made in it.
    """
    try:
        return clear(destination, made, held)
    except OSError as error:
        return [f"{destination}: {error}. Nothing more is deleted, the rest stays"]


def clear(destination, made, held):
    if proof.look(str(destination)) is None:
        return None
    if held is not None:
        # The working directory of the compiler is this build's own wherever its other
        # directory is by now.
        kept = worked(made)
        if not held.here():
            return kept + [f"{destination} is not the directory that the build made any more. "
                           "It stays with all that is in it"]
        return kept + emptied(held, made)
    # The directory is opened once and held. Whatever is read and deleted from here on is in
    # this very directory.
    with proof.Directory(destination, proof.opened(str(destination))) as place:
        # A build that was killed while it replaced its note has left the draft of the next
        # one as well. Both are of the build, and the draft is the later one.
        notes = {name: read(place, name) for name in (DRAFT, NOTE)
                 if place.look(name) is not None}
        if not notes:
            return [f"{destination} has no note of a build, so no build made it. It stays with "
                    "all that is in it"]
        proven = {name: made for name, made in notes.items() if made is not None}
        if not proven:
            return [f"{destination} is not the directory that its note is about, or the note "
                    "cannot be read. It stays with all that is in it"]
        # The list of this directory, as the build noted it: nothing else is deleted.
        for name, made in reversed(proven.items()):
            place.files.update({**made["made"], name: made["note"]})
        made = next(iter(proven.values()))
        return worked(made) + emptied(place, made)


def worked(made):
    """Delete the working directory of the compiler, if the build that noted it left it.

    With all that is in it, and only while its path leads to the directory with the noted
    volume and number.
    """
    target = made.get("target")
    if not target or proof.look(target["path"]) is None:
        return []
    try:
        return proof.Directory.known(target["path"], target["mark"], whole=True).clear()
    except proof.NotOurs as error:
        return [str(error)]


def emptied(place, made):
    """Delete what the list of the open directory of a build names, and then the directory.

    A file goes only while its name leads to the object with the noted volume and number, an
    empty one as well. One whose bytes were changed since stays too. Whatever else is in the
    directory stays and is named, and then the note and the directory stay with it. A file of
    the list that is not at its name is named as well, with its number: not there is not the
    same as deleted here, it may have been moved. That alone keeps nothing else.
    """
    destination = place.path
    gone = [f"{destination} is not the directory of the build any more. Nothing more is deleted"]
    kept, deleted, missing = [], [], []
    for name, known in sorted(place.files.items()):
        if name in (NOTE, DRAFT):
            continue
        if not place.here():
            return missing + kept + gone
        path = destination / name
        try:
            if place.look(name) is None:
                missing.append(f"{proof.named(path, known)} is not at its name any more. "
                               "This removal did not delete it")
                continue
            data, found = place.contents(name)
            if found != known:
                kept.append(f"{path} is not the file that the build made, it stays")
            elif data and digest(data) != made["programs"].get(name):
                kept.append(f"{path} was changed, it stays")
            elif place.remove(name, known):
                deleted.append(name)
        except (OSError, proof.NotOurs) as error:
            kept.append(f"{path}: {error}, it stays")
    if not place.here():
        return missing + kept + gone
    kept += [f"{destination / name} is not from the build, it stays" for name in place.names()
             if name not in place.files]
    if kept:
        kept = missing + kept
        if deleted:
            # The note names what is left, for a next try: what was deleted here is not on it
            # any more, so nobody takes it for moved away.
            made["made"] = {name: known for name, known in made["made"].items()
                            if name not in deleted}
            try:
                note(place, made)
            except (OSError, Replaced) as error:
                kept.append(f"{destination / NOTE}: {error}")
        return kept + [f"{destination} stays with what is in it"]
    for name in (DRAFT, NOTE):
        if name not in place.files or place.look(name) is None:
            continue
        try:
            # Read again: the file under this name has to be the note about this directory
            # and about itself still, with the number that was noted.
            if read(place, name) is None:
                raise proof.NotOurs(name)
            place.remove(name, place.files[name])
        except proof.NotOurs:
            return missing + [f"{destination / name} is not the note of the build any more, "
                              "it stays"]
    if not place.here():
        return missing + gone
    try:
        place.discard()
    except proof.NotOurs:
        return missing + gone
    return missing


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
