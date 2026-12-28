"""Compare the system before and after the stand. Needs root to see every directory.

`python3 -m macos.snapshot take FILE` before the installation.
`python3 -m macos.snapshot compare FILE NUMBER...` after the removal, with the numbers of the
former stand accounts. `find FILE NUMBER...` only searches, in /Library. On an installed stand
it must find something, which shows that the search works.

`compare` ends with 0 if nothing is left, with 1 if something is, and with 3 if it found nothing
but could not search everything. It names what it could not search.
"""
import argparse
from concurrent.futures import ThreadPoolExecutor
from fnmatch import fnmatch
import json
import os
from pathlib import Path
import subprocess
import sys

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
UNUSED = 64123
NAMES = ("*pvboundary*", "*pv-boundary*")
LEFT, INCOMPLETE = 1, 3


def is_gone(error):
    """Files come and go on a live system. Any other error hides a part of it."""
    return isinstance(error, FileNotFoundError)


def listing(place, depth):
    """Return the paths, and the directories that could not be read."""
    found, lost = [], []
    for path, directories, files in os.walk(
            place, onerror=lambda error: is_gone(error) or lost.append(str(error.filename))):
        level = len(Path(path).relative_to(place).parts) + 1
        found += [os.path.join(path, name) for name in directories + files]
        if level >= depth:
            directories.clear()
    return found, lost


def second_level(place):
    """The directories to search one by one, and those that could not be read."""
    found, lost, device = [], [], os.stat(place).st_dev
    for upper in os.scandir(place):
        try:
            # Other volumes are mounted in some of them. They are not a part of this one.
            if (upper.is_dir(follow_symlinks=False)
                    and upper.stat(follow_symlinks=False).st_dev == device):
                found += [path.path for path in os.scandir(upper)
                          if path.is_dir(follow_symlinks=False)
                          and path.stat(follow_symlinks=False).st_dev == device]
        except OSError as error:
            if not is_gone(error):
                lost.append(upper.path)
    return found, lost


def failures(place, answer):
    """Return the directories that find could not read. Without a clear reason it is the place."""
    lost = set()
    for line in answer.stderr.splitlines():
        path, _, reason = line.removeprefix("find: ").rpartition(": ")
        if not path.startswith("/"):
            lost.add(place)
        elif reason != "No such file or directory":
            lost.add(path)
    if answer.returncode not in (0, 1) or answer.returncode and not answer.stderr.strip():
        lost.add(place)
    return lost


def search(host, tests, places):
    """Run find on the places. Return the paths, and the directories that were not searched."""
    def find(place, *depth):
        try:
            answer = host.run("/usr/bin/find", "-x", place, *depth, "(", *tests, ")", "-print",
                              timeout=600, check=False)
        except subprocess.TimeoutExpired:
            return [], {place}
        return answer.stdout.splitlines(), failures(place, answer)
    found, lost, below = [], set(), []
    # The two upper levels first, then everything below each directory of the second one.
    for place in places:
        directories, unread = second_level(place)
        below += directories
        paths, failed = find(place, "-maxdepth", "2")
        found += paths
        lost |= failed.union(unread)
    with ThreadPoolExecutor(4) as pool:
        for paths, failed in pool.map(lambda place: find(place, "-mindepth", "1"), below):
            found += paths
            lost |= failed
    return found, lost


def either(*tests):
    return [part for test in tests for part in ("-o", *test)][1:]


NAMED = tuple(("-iname", name) for name in NAMES)


def earlier(host, places):
    """What would look like a trace although it is older than the stand.

    These are paths with such a name, and files of removed accounts with a possible number.
    """
    possible = {number for numbers in stand.NUMBERS.values() for number in numbers}

    def fits(path):
        if any(fnmatch(Path(path).name.lower(), name) for name in NAMES):
            return True
        try:
            return not possible.isdisjoint(host.numbers(Path(path)))
        except OSError:
            return False
    found, _ = search(host, either(*NAMED, ("-nouser",), ("-nogroup",)), places)
    return sorted(filter(fits, found))


def take(host):
    """Return the state, and the directories that could not be read."""
    members = host.run("/usr/bin/dscl", ".", "-list", "/Groups", "GroupMembership").stdout
    files, lost = [], set()
    for place, depth in PLACES.items():
        found, unread = listing(place, depth)
        files += found
        lost.update(unread)
    return {"users": host.accounts("Users"), "groups": host.accounts("Groups"),
            "members": sorted(members.splitlines()), "files": sorted(files)}, lost


def differences(before, after):
    found = []
    for part, old in before.items():
        old, new = ({json.dumps(item) for item in (value.items() if isinstance(value, dict)
                                                   else value)} for value in (old, after[part]))
        found += [f"{part}: new {item}" for item in sorted(new - old)]
        found += [f"{part}: missing {item}" for item in sorted(old - new)]
    return found


def traces(host, numbers, places, known=()):
    """Search the places, the processes and launchd.

    Return the traces, and the directories that were not searched. An empty list of traces means
    something only if both are empty. Paths that were there before the stand are only noted.
    """
    paths, lost = search(host, either(*((option, str(number)) for number in numbers
                                        for option in ("-uid", "-gid")), *NAMED), places)
    for path in sorted(set(paths) & set(known)):
        print(f"Note: older than the stand: {path}", file=sys.stderr)
    found = [f"file: {path}" for path in paths if path not in known]
    for number in numbers:
        for pid in host.processes(number):
            name = host.run("/bin/ps", "-o", "comm=", "-p", str(pid), check=False).stdout.strip()
            found.append(f"process: {pid} {name}")
    targets = [f"system/{label}" for label in (stand.SERVICE_LABEL, stand.AGENT_LABEL)]
    return found + [f"launchd: {target}" for target in targets if host.loaded(target)], lost


def compare(host, before, numbers):
    """Print the verdict and return the exit code."""
    known = set(before.pop("earlier"))
    after, unread = take(host)
    found, lost = traces(host, numbers, [VOLUME], known)
    found, lost = differences(before, after) + found, lost | unread
    # Not a difference by itself. The answer for a number that nobody ever used tells more.
    for number in (*numbers, UNUSED):
        answer = host.run("/bin/launchctl", "print", f"user/{number}", check=False)
        print(f"Note: launchd on the domain user/{number}: code {answer.returncode}, "
              f"{len(answer.stdout.splitlines())} lines", file=sys.stderr)
    vaults = {path for path in lost if host.vault(path)}
    for path in sorted(vaults):
        print(f"Note: a data vault of macOS, closed to the stand as well: {path}",
              file=sys.stderr)
    for path in sorted(lost - vaults):
        print(f"Not searched: {path}", file=sys.stderr)
    if found:
        print("\n".join(found))
        return LEFT
    if lost - vaults:
        print("Nothing found, but the search is incomplete, so this proves nothing")
        return INCOMPLETE
    print("Before and after are the same: users, groups, services, files")
    return 0


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("action", choices=("take", "compare", "find"))
    parser.add_argument("file", type=Path)
    parser.add_argument("numbers", type=int, nargs="*")
    options = parser.parse_args()
    if sys.platform != "darwin" or os.geteuid():
        parser.error("this needs macOS and root")
    host = stand.Host()
    if options.action == "take":
        if os.path.lexists(options.file):
            parser.error(f"{options.file} exists already")
        state = {**take(host)[0], "earlier": earlier(host, [VOLUME])}
        # It lists the accounts of the computer, so only root may read it.
        stand.Stand.create(options.file, json.dumps(state).encode(), 0o600)
        return 0
    if options.action == "find":
        found, _ = traces(host, options.numbers, [VOLUME + "/Library"])
        print("\n".join(found))
        return 0 if found else LEFT
    return compare(host, json.loads(options.file.read_text(encoding="utf-8")), options.numbers)


if __name__ == "__main__":
    sys.exit(main())
