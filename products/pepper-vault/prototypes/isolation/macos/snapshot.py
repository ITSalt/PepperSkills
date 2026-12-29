"""Compare the system before and after the stand. Needs root to see every directory.

`python3 -m macos.snapshot take FILE` before the installation.
`python3 -m macos.snapshot compare FILE NUMBER...` after the removal, with the numbers of the
former stand accounts. `find FILE NUMBER...` only searches, in /Library. On an installed stand
it must find something, which shows that the search works.

`compare` ends with 0 if nothing is left, with 1 if something is, and with 3 if it found nothing
but could not see everything, now or before the installation. It names what it could not see.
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


def written(descriptor):
    """The volume and the number of the snapshot that `take` wrote, as one word."""
    return ":".join(str(number) for number in proof.mark(descriptor))


def taken(file, made=None):
    """The bytes of the snapshot. With `made`, only of the very file that `take` wrote.

    They are read through one descriptor, whose volume and number are compared first. Another
    file under the name is not read as a snapshot, and stays.
    """
    with open(os.open(file, os.O_RDONLY | stand.NOFOLLOW | os.O_NONBLOCK), "rb") as source:
        if made is not None and written(source.fileno()) != made:
            raise stand.Failure(f"{file} is not the file that take wrote. It stays as it is")
        return source.read()


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("action", choices=("take", "compare", "find"))
    parser.add_argument("file", type=Path)
    parser.add_argument("numbers", type=int, nargs="*")
    parser.add_argument("--made", metavar="VOLUME:NUMBER", help="what `take` printed. `compare` "
                        "then reads only the very file that `take` wrote")
    options = parser.parse_args()
    if sys.platform != "darwin" or os.geteuid():
        parser.error("this needs macOS and root")
    host = stand.Host()
    try:
        if options.action == "take":
            state = json.dumps(take(host)).encode()
            # It lists the accounts of the computer, so only root may read it. The file is
            # new, and its volume and number are printed: whoever deletes or compares it
            # later can tell it from another file under its name.
            made = proof.create(str(options.file), state, 0o600, keep=True)
            try:
                print(written(made))
            finally:
                os.close(made)
            return 0
        if options.action == "find":
            found = traces(host, options.numbers, [VOLUME + "/Library"]).found
            print("\n".join(found))
            return 0 if found else LEFT
        return compare(host, json.loads(taken(options.file, options.made)), options.numbers)
    except (stand.Failure, OSError, ValueError, KeyError, subprocess.SubprocessError) as error:
        print(f"Not searched: {options.action} stopped. {type(error).__name__}: {error}",
              file=sys.stderr)
        return INCOMPLETE


if __name__ == "__main__":
    sys.exit(main())
