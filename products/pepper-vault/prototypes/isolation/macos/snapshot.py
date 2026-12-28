"""Compare the system before and after the stand. Needs root to see every directory.

`python3 -m macos.snapshot take FILE` before the installation.
`python3 -m macos.snapshot compare FILE NUMBER...` after the removal, with the numbers of the
former stand accounts. `find FILE NUMBER...` only searches, in /Library. On an installed stand
it must find something, which shows that the search works.
"""
import argparse
from concurrent.futures import ThreadPoolExecutor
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


def listing(place, depth):
    found = []
    for path, directories, files in os.walk(place):
        level = len(Path(path).relative_to(place).parts) + 1
        found += [os.path.join(path, name) for name in directories + files]
        if level >= depth:
            directories.clear()
    return found


def second_level(place):
    found = []
    for upper in os.scandir(place):
        if upper.is_dir(follow_symlinks=False):
            found += [path.path for path in os.scandir(upper) if path.is_dir(follow_symlinks=False)]
    return found


def take(host, places=None):
    members = host.run("/usr/bin/dscl", ".", "-list", "/Groups", "GroupMembership").stdout
    return {"users": host.accounts("Users"), "groups": host.accounts("Groups"),
            "members": sorted(members.splitlines()),
            "files": sorted(path for place, depth in (places or PLACES).items()
                            for path in listing(place, depth))}


def differences(before, after):
    found = []
    for part, old in before.items():
        old, new = ({json.dumps(item) for item in (value.items() if isinstance(value, dict)
                                                   else value)} for value in (old, after[part]))
        found += [f"{part}: new {item}" for item in sorted(new - old)]
        found += [f"{part}: missing {item}" for item in sorted(old - new)]
    return found


def traces(host, numbers, places=(VOLUME,)):
    """Search the places, by default the whole data volume, the processes and launchd."""
    tests = [part for number in numbers for option in ("-uid", "-gid")
             for part in ("-o", option, str(number))]
    tests += [part for name in NAMES for part in ("-o", "-iname", name)]
    def find(place, *depth):
        # Files disappear while find runs, so its exit code says little.
        return host.run("/usr/bin/find", "-x", place, *depth, "(", *tests[1:], ")", "-print",
                        timeout=600, check=False).stdout.splitlines()
    # The two upper levels first, then everything below each directory of the second one.
    found = [path for place in places for path in find(place, "-maxdepth", "2")]
    with ThreadPoolExecutor(4) as pool:
        for paths in pool.map(lambda place: find(place, "-mindepth", "1"),
                              [path for place in places for path in second_level(place)]):
            found += paths
    found = [f"file: {path}" for path in found]
    for number in numbers:
        for pid in host.processes(number):
            name = host.run("/bin/ps", "-o", "comm=", "-p", str(pid), check=False).stdout.strip()
            found.append(f"process: {pid} {name}")
    targets = [f"system/{label}" for label in (stand.SERVICE_LABEL, stand.AGENT_LABEL)]
    return found + [f"launchd: {target}" for target in targets if host.loaded(target)]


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
        options.file.write_text(json.dumps(take(host)), encoding="utf-8")
        return 0
    if options.action == "find":
        found = traces(host, options.numbers, [VOLUME + "/Library"])
        print("\n".join(found))
        return 0 if found else 1
    found = differences(json.loads(options.file.read_text(encoding="utf-8")), take(host))
    found += traces(host, options.numbers)
    # Not a difference by itself. The answer for a number that nobody ever used tells more.
    for number in (*options.numbers, UNUSED):
        answer = host.run("/bin/launchctl", "print", f"user/{number}", check=False)
        print(f"Note: launchd on the domain user/{number}: code {answer.returncode}, "
              f"{len(answer.stdout.splitlines())} lines", file=sys.stderr)
    print("\n".join(found) or "Before and after are the same: users, groups, services, files")
    return 1 if found else 0


if __name__ == "__main__":
    sys.exit(main())
