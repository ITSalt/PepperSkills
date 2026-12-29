"""Build the programs of the boundary stand, and remove such a build again.

`python -m windows.build NEW_DIRECTORY [--robot]`
`python -m windows.build --remove DIRECTORY`

Nothing is signed. `--robot` adds the window that presses its own buttons, only for runners.

The build makes its directory itself and fails if the name is taken. It leaves a note there with
the volume and the file number of that directory and the digest of every program. `--remove`
deletes only what this note proves: the programs with these digests, the directory of the
compiler that the build made, the note, and then the directory if nothing else is in it. A
directory without such a note was not made by a build, and nothing in it is touched.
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


def note(destination, made):
    """Put the note there, or replace it as a whole. A kill leaves the old one or the new one."""
    draft = destination / DRAFT
    with open(draft, "xb") as output:
        output.write(json.dumps(made, indent=1).encode())
        output.flush()
        os.fsync(output.fileno())
    os.replace(draft, destination / NOTE)


def build(destination, robot=False):
    destination.mkdir()  # Fails if anything has this name. Then nothing was changed.
    target = destination / "target"
    target.mkdir()
    made = {"directory": identity(destination), "target": identity(target), "programs": {}}
    note(destination, made)
    # The programs run under accounts that may lack the runtime library of Visual C++.
    environment = {**os.environ, "RUSTFLAGS": "-C target-feature=+crt-static"}
    subprocess.run(["cargo", "build", "--locked", "--release", "-p", "pvb-windows", "--target-dir",
                    str(target), *(["--features", "robot"] if robot else [])], cwd=STREAM,
                   env=environment, check=True)
    programs = {f"pvb-{name}.exe": (target / "release" / f"pvb-{name}.exe").read_bytes()
                for name in PROGRAMS}
    made["programs"] = {name: digest(data) for name, data in programs.items()}
    note(destination, made)  # Before the first of them is there.
    for name, data in programs.items():
        with open(destination / name, "xb") as output:
            output.write(data)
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


def remove(destination):
    """Delete what a build made in this directory. Return a reason for everything that stays."""
    try:
        os.lstat(destination)
    except FileNotFoundError:
        return []
    # A build that was killed before its first note was in place has left only the draft.
    name = NOTE if os.path.lexists(destination / NOTE) else DRAFT
    if not os.path.lexists(destination / name):
        return [f"{destination} has no note of a build, so no build made it. It stays with all "
                "that is in it"]
    made = read(destination / name, destination)
    if made is None:
        return [f"{destination} is not the directory that its note is about, or the note cannot "
                "be read. It stays with all that is in it"]
    kept = []
    for path in sorted(destination.iterdir()):
        try:
            found = os.lstat(path)
            if path.name == name:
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
                else:
                    path.unlink()
            else:
                kept.append(f"{path} is not from the build, it stays")
        except OSError as error:
            kept.append(f"{path}: {error}, it stays")
    if kept:
        return kept + [f"{destination} stays with what is in it"]
    (destination / name).unlink()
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
        for reason in kept:
            print(f"Not removed: {reason}", file=sys.stderr)
        return 1 if kept else 0
    try:
        build(destination, options.robot)
    except FileExistsError:
        print(f"{destination} or a file of the build exists already. Nothing of it was changed. "
              "Use a name that is not taken", file=sys.stderr)
        return 1
    except (OSError, subprocess.CalledProcessError) as error:
        print(f"The build failed: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
