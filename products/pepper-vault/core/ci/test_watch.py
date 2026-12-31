"""A test that never ends is named and ended, with what it has started."""
from pathlib import Path
import subprocess
import sys
import tempfile
import time
import unittest
from unittest import mock

import watch

NAME = "a_test_that_never_ends"
HANG = f"""
#[test]
fn {NAME}() {{
    std::process::Command::new("sleep").arg("600").spawn().unwrap();
    loop {{ std::thread::park(); }}
}}
"""


class Watch(unittest.TestCase):
    def run_watch(self, limit, *command):
        begin = time.monotonic()
        done = subprocess.run([sys.executable, watch.__file__, str(limit), *command],
                              stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=90)
        return done.returncode, done.stdout.decode(errors="replace"), time.monotonic() - begin

    def test_the_code_of_a_check_is_passed_on(self):
        for code in (0, 3):
            self.assertEqual(self.run_watch(30, "bash", "-c", f"exit {code}")[0], code)

    def test_nobody_waits_for_a_program_that_cannot_be_ended(self):
        begin = time.monotonic()
        with mock.patch.object(subprocess.Popen, "kill") as kill:
            self.assertIn("timed out", watch.output("sleep", "15", limit=1))
        kill.assert_called_once()
        self.assertLess(time.monotonic() - begin, 10)

    def test_a_report_that_hangs_is_ended(self):
        # Nothing answers, and nothing is ended.
        code = ("import time, watch; watch.LAST = 1; watch.processes = lambda: time.sleep(20); "
                "watch.watch(1, ['sleep', '20'])")
        begin = time.monotonic()
        done = subprocess.run([sys.executable, "-B", "-c", code], cwd=Path(watch.__file__).parent,
                              stdout=subprocess.DEVNULL, timeout=60)
        self.assertEqual(done.returncode, 1)
        self.assertLess(time.monotonic() - begin, 15)

    def test_a_hang_is_named_and_ended(self):
        Path(watch.TARGET).mkdir(exist_ok=True)
        with tempfile.TemporaryDirectory(dir=watch.TARGET) as place:
            program = Path(place).resolve() / "hang"
            subprocess.run(["rustc", "+stable", "--test", "-o", program, "-"],
                           input=HANG.encode(), check=True)
            # The pipe is held open as by the filter of the real check.
            code, text, seconds = self.run_watch(4, "bash", "-c", f"'{program}' | cat")
            # The log of a job shows what such a report looks like.
            print(text.replace("::error::", "error: "))
            self.assertEqual(code, 1, text)
            self.assertLess(seconds, 60)
            self.assertIn("::error::", text)
            self.assertIn("sleep 600", text)
            if sys.platform == "darwin":
                self.assertRegex(text, rf"Threads of \d+: .*{NAME}")
            left = [about for about in watch.processes().values() if str(program) in about[4]]
            self.assertEqual(left, [])


if __name__ == "__main__":
    unittest.main()
