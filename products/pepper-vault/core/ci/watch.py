"""Run a check and end it if it takes far too long.

A lost runner keeps no log, and nobody learns where it was. So this ends first,
prints which tests are running and where they are, and fails. It cannot help if
the whole machine stops: then only a limit in the workflow ends the job.

    watch.py SECONDS COMMAND...
"""
import os
from pathlib import Path
import signal
import subprocess
import sys
import threading
import time

EVERY = 60
# The report may take this long. Then everything is ended.
REPORT = 90
# And this long after the limit it is over, even if the report itself hangs.
LAST = 180
TARGET = str(Path(__file__).resolve().parents[1] / "target") + "/"


def output(*command, limit=20):
    """What a program prints. Next to a process that hangs in the system, it can
    hang there too, and then nothing ends it. So nobody waits for it: `run` would."""
    try:
        program = subprocess.Popen(command, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                                   stderr=subprocess.STDOUT)
    except OSError as error:
        return f"({error})"
    try:
        return program.communicate(timeout=limit)[0].decode(errors="replace").strip()
    except subprocess.TimeoutExpired as error:
        program.kill()
        return f"({error})"


def processes():
    """Number to parent, memory in KiB, age, state and command line."""
    found = {}
    for line in output("ps", "-axo", "pid=,ppid=,rss=,etime=,stat=,args=").splitlines():
        parts = line.split(None, 5)
        if len(parts) == 6 and parts[0].isdigit():
            found[int(parts[0])] = (int(parts[1]), int(parts[2]), *parts[3:])
    return found


def ours(root, found):
    """The check with all that it has started. What has lost its parent counts if
    the build has made it."""
    mine = {root} | set(tests(found))
    while more := {pid for pid, about in found.items() if about[0] in mine} - mine:
        mine |= more
    return {pid: found[pid] for pid in sorted(mine) if pid in found}


def tests(found):
    """The programs that the build has made: the tests and what they start of it."""
    return [pid for pid, about in found.items() if about[4].startswith(TARGET)]


def describe(begin, mine, found):
    running = sorted({Path(mine[pid][4].split()[0]).name for pid in tests(mine)})
    memory = output("memory_pressure", "-Q").splitlines()[-1:] if sys.platform == "darwin" else []
    return (f"[watch] {time.monotonic() - begin:.0f} s, {len(found)} processes, "
            f"{' '.join(running) or 'no test'}. {' '.join(memory)}")


def explain(mine):
    until = time.monotonic() + REPORT
    print("[watch] What is running:")
    for pid, (parent, memory, age, state, command) in mine.items():
        print(f"[watch]   {pid} of {parent}, {memory} KiB, {age}, {state}: {command[:300]}")
    for pid in tests(mine):
        if time.monotonic() > until:
            print("[watch] No time for the others")
            break
        # Libtest names the thread of a test after the test.
        lines = output("sample", str(pid), "1", "-mayDie").splitlines()
        named = [line.split(": ", 1)[1].strip() for line in lines if "Thread_" in line and ": " in line]
        print(f"[watch] Threads of {pid}: {', '.join(named) or 'without names'}")
        print("\n".join(f"[stack] {line[:200]}" for line in lines[:400]))


def end(mine):
    others = []
    for pid in mine:
        try:
            os.kill(pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        except PermissionError:
            others.append(str(pid))
    if others:  # The tests start sshd as root.
        output("sudo", "-n", "kill", "-KILL", *others)


def give_up():
    os.write(1, b"\n::error::The check hangs, and so does the report about it.\n")
    os._exit(1)


def watch(limit, command):
    begin = time.monotonic()
    last = threading.Timer(limit + LAST, give_up)
    last.daemon = True
    last.start()
    check = subprocess.Popen(command)
    while True:
        left = limit - (time.monotonic() - begin)
        try:
            return check.wait(max(0, min(EVERY, left)))
        except subprocess.TimeoutExpired:
            found = processes()
            mine = ours(check.pid, found)
            print(describe(begin, mine, found), flush=True)
        if left <= EVERY:
            print(f"::error::The check has not ended within {limit} s. The log names the tests "
                  "that were running.", flush=True)
            explain(mine)
            sys.stdout.flush()
            # Something new can have started meanwhile.
            end(ours(check.pid, processes()) or mine)
            check.kill()  # Also if nobody could list the processes.
            return 1


if __name__ == "__main__":
    # Not `sys.exit`: nothing may wait for a process that cannot be ended.
    status = watch(int(sys.argv[1]), sys.argv[2:])
    sys.stdout.flush()
    os._exit(status if status >= 0 else 128 - status)
