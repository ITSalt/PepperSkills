"""Require an executed test, even if Cargo reports success."""
import re
import sys


def check(lines):
    passed = False
    for line in lines:
        print(line, end="")
        if re.match(r"^test result: ok\. [1-9]\d* passed;", line):
            passed = True
    if not passed:
        raise ValueError("No Rust tests passed")


if __name__ == "__main__":
    check(sys.stdin)
