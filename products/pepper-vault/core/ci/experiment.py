"""An experiment of this branch. It goes away before the review."""
import os
from pathlib import Path
import subprocess
import sys
import threading
import time

import watch

BEGIN = time.monotonic()
TOTAL = 95 * 60
CARGO = ["cargo", "test", "--locked", "--all-features"]
CORE = Path(__file__).resolve().parents[1]


def say(text):
    print(f"[x {time.monotonic() - BEGIN:.0f}] {text}", flush=True)


def look(root, state):
    found = watch.processes()
    mine = watch.ours(root, found)
    names = [Path(mine[pid][4].split()[0]).name for pid in watch.tests(mine)]
    top = sorted(found.items(), key=lambda one: -one[1][1])[:3]
    top = ", ".join(f"{Path(a[4].split()[0]).name}={a[1] // 1024}M" for _, a in top)
    free = watch.output("memory_pressure", "-Q", limit=8).splitlines()[-1:]
    swap = watch.output("sysctl", "-n", "vm.swapusage", "vm.loadavg", limit=8).replace("\n", " ")
    stuck = [f"{pid}:{a[4][:60]}" for pid, a in found.items() if a[3].startswith("U")]
    zombies = sum(a[3].startswith("Z") for a in found.values())
    text = (f"{len(found)} proc ({zombies} zombies, {sum('sshd' in a[4] for a in found.values())} sshd), "
            f"tests {sorted(names)}, top {top}, {' '.join(free)}, {swap}")
    if stuck:
        text += f", uninterruptible {stuck[:5]}"
    if state["round"] % 6 == 0:
        text += ", net " + watch.output("curl", "-sS", "-m", "6", "-o", "/dev/null", "-w",
                                        "%{http_code} %{time_total}", "https://github.com", limit=10)
    say(text)
    state["round"] += 1
    percent = [int(word[:-1]) for word in " ".join(free).split() if word[:-1].isdigit() and word[-1] == "%"]
    if percent and percent[0] < 6:
        return f"memory: {percent[0]}% free"
    if len(found) > 1500:
        return f"{len(found)} processes"
    return None


def stage(name, command, limit):
    say(f"=== {name}: {' '.join(command)}")
    print(f"::notice::begin {name} at {time.monotonic() - BEGIN:.0f}", flush=True)
    before = set(watch.processes())
    begin = time.monotonic()
    check = subprocess.Popen(command, cwd=CORE)
    state = {"round": 0}
    reason = None
    while check.poll() is None and reason is None:
        reason = look(check.pid, state)
        if time.monotonic() - begin > limit:
            reason = f"longer than {limit} s"
        if reason is None:
            try:
                check.wait(5)
            except subprocess.TimeoutExpired:
                pass
    if reason:
        say(f"STALL {name}: {reason}")
        print(f"::warning::STALL {name}: {reason}", flush=True)
        found = watch.processes()
        mine = watch.ours(check.pid, found)
        watch.explain(mine)
        for line in watch.output("sudo", "-n", "log", "show", "--last", "4m", "--style", "compact",
                                 "--predicate", "process == 'kernel'", limit=60).splitlines()[-150:]:
            print("[kernel]", line[:220])
        watch.end(watch.ours(check.pid, watch.processes()) or mine)
        try:
            check.wait(10)
        except subprocess.TimeoutExpired:
            say("it cannot be killed")
    left = {pid: a for pid, a in watch.processes().items() if pid not in before}
    say(f"--- {name}: code {check.poll()}, {time.monotonic() - begin:.0f} s, left behind: "
        + "; ".join(f"{pid} of {a[0]} {a[3]} {a[4][:80]}" for pid, a in left.items()))
    return reason is None and check.returncode == 0


def main():
    say(watch.output("sysctl", "hw.memsize", "hw.ncpu", "kern.maxproc", "kern.maxprocperuid", "kern.osversion"))
    subprocess.run([*CARGO, "--workspace", "--no-run"], cwd=CORE, check=True)
    access = ("access", ["-p", "pepper-vault-access"], 240)
    store = ("store", ["-p", "pepper-vault-store"], 560)
    whole = ("whole", ["--workspace"], 1000)
    results = []
    for number, (name, what, limit) in enumerate([whole] * 2 + [access] * 12 + [store] * 5 + [whole] * 9):
        if time.monotonic() - BEGIN > TOTAL:
            break
        good = stage(f"{number}-{name}", [*CARGO, *what], limit)
        results.append((name, good))
        if sum(not good for _, good in results) >= 4:
            break
    say(f"results: {results}")
    return 0 if all(good for _, good in results) else 1


if __name__ == "__main__":
    status = main()
    sys.stdout.flush()
    os._exit(status)
