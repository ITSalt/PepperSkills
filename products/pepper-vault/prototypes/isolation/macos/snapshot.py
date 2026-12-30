"""Compare the system before and after the stand. Needs root to see every directory.

`python3 -m macos.snapshot take FILE` before the installation.
`python3 -m macos.snapshot compare FILE NUMBER...` after the removal, with the numbers of the
former stand accounts. `find FILE NUMBER...` only searches, in /Library. On an installed stand
it must find something, which shows that the search works.

`compare` ends with 0 if nothing is left, with 1 if something is, and with 3 if it found nothing
but could not see everything, now or before the installation. It names what it could not see.

The search takes minutes. So `take` and `compare` open the directory of the file before it
starts, and make, read and delete the snapshot through that open directory: another directory
that takes its name meanwhile gets nothing and loses nothing. `--directory VOLUME:NUMBER`
names the directory that the caller made, and a directory from `proof place` carries both in
its name: then only that very directory is used. `take` prints the volume and number of the
snapshot, `compare --made` reads only that very file, and with `--delete` deletes it
afterwards, and nothing else under its name.
"""
import argparse
from concurrent.futures import ThreadPoolExecutor
from fnmatch import fnmatch
import json
import os
from pathlib import Path
import stat
import subprocess
import sys

import proof
from macos import stand

# Places where an installation would show, with the depth to list. A live system changes many
# others by itself. There the search for the owner and the name of a file finds the stand.
PLACES = {"/Library": 1, "/Library/LaunchDaemons": 9, "/Library/LaunchAgents": 9,
          "/Library/PrivilegedHelperTools": 9, "/private/etc": 9, "/private/var/at": 9,
          "/private/var/db/com.apple.xpc.launchd": 9,
          "/private/var/db/dslocal/nodes/Default/users": 1,
          "/private/var/db/dslocal/nodes/Default/groups": 1,
          "/usr/local/bin": 1, str(Path("/") / "Users"): 1}
VOLUME = "/System/Volumes/Data"
NAMES = ("*pvboundary*", "*pv-boundary*")
LEFT, INCOMPLETE = 1, 3
VERSION = 2  # The format of the file. Another number for every change.


def read_answer(host, place, answer):
    """Turn an answer of find into what it saw and what it did not see."""
    seen = stand.Seen()
    seen.found = dict.fromkeys(answer.stdout.splitlines())
    for line in answer.stderr.splitlines():
        path, _, reason = line.removeprefix("find: ").rpartition(": ")
        if path.startswith("/"):
            host.miss(seen, path, reason)
        else:
            seen.gaps[place] = line
    if answer.returncode not in (0, 1) or answer.returncode and not answer.stderr.strip():
        seen.gaps[place] = f"find ended with {answer.returncode}"
    return seen


def named(path):
    return any(fnmatch(Path(path).name.lower(), name) for name in NAMES)


def search(host, tests, numbers, places):
    """Return the paths that find selects by these tests, or that have such a name or number.

    The places have to exist. The program looks at the two upper levels itself, and find at
    everything below each directory of the second one. Other volumes are mounted in some of
    them. They are not a part of this one.
    """
    def find(place):
        try:
            answer = host.run("/usr/bin/find", "-x", place, "-mindepth", "1", "(", *tests, ")",
                              "-print", timeout=600, check=False)
        except subprocess.TimeoutExpired:
            seen = stand.Seen()
            seen.gaps[place] = "find did not finish"
            return seen
        return read_answer(host, place, answer)
    seen, below = stand.Seen(), []
    for place in places:
        device = host.look(place).st_dev
        upper = host.tree(place, 2)
        below += [path for path, info in upper.found.items()
                  if stat.S_ISDIR(info.st_mode) and info.st_dev == device
                  and len(Path(path).relative_to(place).parts) == 2]
        upper.found = {path: None for path, info in upper.found.items()
                       if named(path) or not {info.st_uid, info.st_gid}.isdisjoint(numbers)}
        seen.add(upper)
    with ThreadPoolExecutor(4) as pool:
        for part in pool.map(find, below):
            seen.add(part)
    return seen


def either(*tests):
    return [part for test in tests for part in ("-o", *test)][1:]


NAMED = tuple(("-iname", name) for name in NAMES)


def identity(host, path):
    """A path says little. Another file at the same place differs in one of these."""
    info = host.look(path)
    return [info.st_dev, info.st_ino, info.st_uid, info.st_gid,
            getattr(info, "st_birthtime", None)]


def earlier(host, places):
    """What would look like a trace although it is older than the stand: {path: identity}.

    These are paths with such a name, and files of removed accounts with a possible number.
    """
    possible = {number for numbers in stand.NUMBERS.values() for number in numbers}
    seen = search(host, either(*NAMED, ("-nouser",), ("-nogroup",)), possible, places)
    paths, seen.found = seen.found, {}
    for path in paths:
        try:
            known = identity(host, path)
        except OSError as error:
            host.miss(seen, path, error)
            continue
        if named(path) or not possible.isdisjoint(known[2:4]):
            seen.found[path] = known
    return seen


def facts(host):
    """The state of the places where an installation would show, as {what: value}."""
    seen = stand.Seen()
    for kind in ("Users", "Groups"):
        guids = host.values(kind, "GeneratedUID")
        for name, number in host.accounts(kind).items():
            seen.found[f"{kind}/{name}"] = [number, guids.get(name)]
    members = host.run("/usr/bin/dscl", ".", "-list", "/Groups", "GroupMembership").stdout
    for name, *users in map(str.split, filter(str.strip, members.splitlines())):
        seen.found[f"members of {name}"] = sorted(users)
    for place, depth in PLACES.items():
        files = host.tree(place, depth)
        files.found = {f"file {path}": [info.st_uid, info.st_gid]
                       for path, info in files.found.items()}
        seen.add(files)
    return seen


def differences(before, after):
    return ([f"new: {what} {after[what]}" for what in sorted(after.keys() - before.keys())]
            + [f"missing: {what} {before[what]}" for what in sorted(before.keys() - after.keys())]
            + [f"changed: {what} {before[what]} {after[what]}"
               for what in sorted(before.keys() & after.keys()) if before[what] != after[what]])


def traces(host, numbers, places, known=()):
    """Search the places, the processes and launchd for what is left of the stand.

    A path from before the installation is only noted, if the same object is still there.
    """
    seen = search(host, either(*((option, str(number)) for number in numbers
                                 for option in ("-uid", "-gid")), *NAMED),
                  numbers, places)
    paths, seen.found = sorted(seen.found), {}
    for path in paths:
        try:
            old = path in known and identity(host, path) == known[path]
        except OSError:
            old = False
        if old:
            print(f"Note: older than the stand: {path}", file=sys.stderr)
        else:
            seen.found[f"file: {path}"] = None
    for number in numbers:
        for pid in host.processes(number):
            name = host.run("/bin/ps", "-o", "comm=", "-p", str(pid), check=False).stdout.strip()
            seen.found[f"process: {pid} {name}"] = None
    for label in (stand.SERVICE_LABEL, stand.AGENT_LABEL):
        if host.loaded(f"system/{label}"):
            seen.found[f"launchd: system/{label}"] = None
    return seen


def take(host):
    """Everything that the comparison needs. What cannot be seen now is a gap later as well."""
    state, old = facts(host), earlier(host, [VOLUME])
    return {"version": VERSION, "facts": state.found, "earlier": old.found,
            "gaps": {**state.gaps, **old.gaps}, "vaults": sorted(state.vaults | old.vaults)}


def compare(host, before, numbers):
    """The only place that decides. Print the verdict and return the exit code."""
    if before.get("version") != VERSION:
        raise stand.Failure("the file is from another version of the stand, compare with that one")
    state = facts(host)
    left = differences(before["facts"], state.found)
    seen = traces(host, numbers, [VOLUME], before["earlier"])
    left += seen.found
    gaps = {f"{path} ({when} {reason})" for when, missed in (
        ("before the installation:", before["gaps"]), ("after the removal:", state.gaps),
        ("after the removal:", seen.gaps)) for path, reason in missed.items()}
    for path in sorted({*before["vaults"], *state.vaults, *seen.vaults}):
        print(f"Note: a data vault of macOS, closed to the stand as well: {path}",
              file=sys.stderr)
    for gap in sorted(gaps):
        print(f"Not searched: {gap}", file=sys.stderr)
    if left:
        print("\n".join(left))
        return LEFT
    if gaps:
        print("Nothing found, but the search is incomplete, so this proves nothing")
        return INCOMPLETE
    print("Before and after are the same: users, groups, services, files")
    return 0


def written(known):
    """The volume and the number of the snapshot that `take` wrote, as one word."""
    return ":".join(str(number) for number in known)


def numbers(word):
    """The volume and the number in a word as `written` gives it."""
    parts = word.split(":")
    if len(parts) != 2 or not all(part.isdigit() for part in parts):
        raise stand.Failure(f"{word} is not a volume and a number")
    return [int(part) for part in parts]


def held(file, known=None):
    """The directory of the snapshot, opened now and held for as long as the search takes.

    With `known`, or if its name carries its volume and number as one from `proof place`
    does, only that very directory. The snapshot is made, read and deleted through this open
    directory: whatever takes its name during the search gets nothing and loses nothing.
    """
    file = file.absolute()
    known = numbers(known) if known else proof.carried(file.parent, "place")
    try:
        if known:
            return proof.Directory.known(file.parent, known)
        return proof.Directory(file.parent, proof.opened(str(file.parent)))
    except proof.NotOurs as error:
        raise stand.Failure(f"{error}. Nothing was written or read there") from None


def taken(place, name, made=None):
    """The bytes of the snapshot. With `made`, only of the very file that `take` wrote.

    They are read through one descriptor, whose volume and number are compared first. Another
    file under the name is not read as a snapshot, and stays.
    """
    try:
        return place.read(name, numbers(made)) if made else place.contents(name)[0]
    except proof.NotOurs:
        raise stand.Failure(f"{place.path / name} is not the file that take wrote. It stays "
                            "as it is") from None


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("action", choices=("take", "compare", "find"))
    parser.add_argument("file", type=Path)
    parser.add_argument("numbers", type=int, nargs="*")
    parser.add_argument("--made", metavar="VOLUME:NUMBER", help="what `take` printed. `compare` "
                        "then reads only the very file that `take` wrote")
    parser.add_argument("--directory", metavar="VOLUME:NUMBER", help="the volume and number of "
                        "the directory of the file, as whoever made it noted them. Another "
                        "directory under its name is refused")
    parser.add_argument("--delete", action="store_true", help="`compare` deletes the snapshot "
                        "afterwards, if it is the file that --made names")
    options = parser.parse_args()
    if sys.platform != "darwin" or os.geteuid():
        parser.error("this needs macOS and root")
    if options.delete and not (options.action == "compare" and options.made):
        parser.error("--delete needs compare and --made")
    host = stand.Host()
    try:
        if options.action == "find":
            found = traces(host, options.numbers, [VOLUME + "/Library"]).found
            print("\n".join(found))
            return 0 if found else LEFT
        # Opened before the search, which takes minutes.
        with held(options.file, options.directory) as place:
            name = options.file.name
            if options.action == "take":
                state = json.dumps(take(host)).encode()
                # It lists the accounts of the computer, so only root may read it. The file
                # is new, and its volume and number are printed: whoever deletes or compares
                # it later can tell it from another file under its name.
                os.close(place.writer(name, state, 0o600))
                # The number that was read once, right after the file was made.
                print(written(place.files[name]))
                return 0
            code = compare(host, json.loads(taken(place, name, options.made)), options.numbers)
            if options.delete:
                try:
                    if not place.remove(name, numbers(options.made)):
                        # Not there is not the same as deleted here.
                        print(f"Not deleted: "
                              f"{proof.named(place.path / name, numbers(options.made))} is not "
                              "at its name any more. If it was moved, the snapshot has another "
                              "name now and lists the accounts of this computer",
                              file=sys.stderr)
                        return code or INCOMPLETE
                except proof.NotOurs:
                    print(f"Not deleted: {place.path / name} is not the file that take wrote "
                          "any more. It stays as it is. The snapshot itself has another name "
                          "now and lists the accounts of this computer", file=sys.stderr)
                    return code or INCOMPLETE
            return code
    except (stand.Failure, OSError, ValueError, KeyError, subprocess.SubprocessError) as error:
        print(f"Not searched: {options.action} stopped. {type(error).__name__}: {error}",
              file=sys.stderr)
        return INCOMPLETE


if __name__ == "__main__":
    sys.exit(main())
