"""Use a session as a person does: in a terminal, with keys, and close its window at the end."""
import fcntl
import os
import pty
import re
import select
import struct
import sys
import termios
import time

LAUNCHER = sys.argv[1]


class Terminal:
    def __init__(self, *words):
        self.seen = ""
        self.pid, self.window = pty.fork()
        if not self.pid:
            time.sleep(0.5)  # The size comes first.
            os.execv(LAUNCHER, [LAUNCHER, "session", *words])
        self.size(33, 101)

    def size(self, rows, columns):
        fcntl.ioctl(self.window, termios.TIOCSWINSZ, struct.pack("4H", rows, columns, 0, 0))

    def wait(self, text, seconds=30):
        """Letters and digits only: a full-screen program places its words one by one."""
        end = time.monotonic() + seconds
        while text not in re.sub(r"\x1b\[[0-9;?<>=]*[A-Za-z]|[^A-Za-z0-9]", "", self.seen):
            if time.monotonic() > end:
                sys.exit(f"no {text!r} in the terminal, only {self.seen!r}")
            if select.select([self.window], [], [], 1)[0]:
                try:
                    self.seen += os.read(self.window, 65536).decode(errors="replace")
                except OSError:
                    end = 0

    def keys(self, text):
        os.write(self.window, text.encode())

    def close(self):
        os.close(self.window)
        os.waitpid(self.pid, 0)


shell = Terminal("--", "/bin/bash", "-c", "trap 'echo caught' INT; stty size; sleep 25;"
                 "read b; echo; echo \"<$b>\"; stty size; exit 7")
shell.wait("33101")
time.sleep(0.5)  # Until it sleeps.
shell.keys("\x03")  # Control-C belongs to the program of the agent.
shell.wait("caught")
shell.size(44, 120)
time.sleep(1)
shell.keys("two\r")
shell.wait("two44120")
status = os.waitstatus_to_exitcode(os.waitpid(shell.pid, 0)[1])
if status != 7:
    sys.exit(f"the exit code of the program is lost: {status}")

claude = Terminal()
claude.wait("ClaudeCode")
claude.close()
print("a terminal of the right size, keys, the exit code and the screen of Claude Code")
