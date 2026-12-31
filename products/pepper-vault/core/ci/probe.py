"""An experiment of this branch: whom does sudo stop when its command is stopped?
Everything under test is in a session of its own, so the runner cannot be hit."""
import collections
import os
import signal
import subprocess
import sys
import time

# In one group: a neighbour and sudo, or sudo in a group of its own.
SAME = "import subprocess,time\nn=subprocess.Popen(['sleep','60'])\ns=subprocess.Popen(['sudo','-n','sleep','60'],stdin=subprocess.DEVNULL{own})\nprint(n.pid,s.pid,flush=True)\ntime.sleep(60)"


def ps(*pids):
    text = subprocess.run(["ps", "-o", "pid=,ppid=,pgid=,sess=,stat=,command=", "-p", ",".join(map(str, pids))],
                          stdout=subprocess.PIPE, timeout=10).stdout.decode()
    return {int(line.split()[0]): line.strip()[:150] for line in text.splitlines()}


def child_of(pid):
    for _ in range(100):
        found = subprocess.run(["pgrep", "-P", str(pid), "sleep"], stdout=subprocess.PIPE).stdout.split()
        if found:
            return int(found[0])
        time.sleep(0.05)
    return None


def trial(own, order, show):
    leader = subprocess.Popen([sys.executable, "-c", SAME.format(own=",process_group=0" if own else "")],
                              stdout=subprocess.PIPE, stdin=subprocess.DEVNULL, start_new_session=True)
    neighbour, sudo = map(int, leader.stdout.readline().split())
    assert os.getpgid(neighbour) == leader.pid != os.getpgid(0)
    child = child_of(sudo)
    if child is None:
        print("sudo has started no child:", ps(sudo))
        os.killpg(leader.pid, signal.SIGKILL)
        return "no child"
    targets = {"child": [child], "both": [sudo, child]}[order]
    subprocess.run(["sudo", "-n", "kill", "-STOP", *map(str, targets)], check=True)
    time.sleep(0.7)
    states = ps(leader.pid, neighbour, sudo, child)
    if show:
        print("\n".join(f"    {states.get(pid)}" for pid in (leader.pid, neighbour, sudo, child)))
    stopped = "T" in states[neighbour].split()[4]
    subprocess.run(["sudo", "-n", "kill", "-KILL", str(sudo), str(child), str(neighbour), str(leader.pid)])
    leader.wait()
    return "NEIGHBOUR STOPPED" if stopped else "neighbour runs"


print(subprocess.run(["sudo", "-V"], stdout=subprocess.PIPE).stdout.decode().splitlines()[0], flush=True)
print("this process and its ancestors: pid ppid pgid sess stat command")
pid = os.getpid()
while pid > 1:
    line = ps(pid).get(pid, "")
    print("   ", line)
    pid = int(line.split()[1]) if line else 0
for own in (False, True):
    for order in ("child", "both"):
        count = collections.Counter(trial(own, order, number == 0) for number in range(12))
        print(f"sudo {'in its own group' if own else 'in the group of the others'}, stopped: {order}: {dict(count)}", flush=True)
