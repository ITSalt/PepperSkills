"""The build of the Windows programs and its removal, and the commands that the owner types."""
import contextlib
import io
import os
from pathlib import Path
import re
import shutil
import subprocess
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

from windows import build, stand

DOCUMENTS = Path(__file__).resolve().parents[1] / "docs"


def compiler(fails=False):
    """Stand in for cargo: it fills the directory that the build gave it."""
    def run(command, **options):
        target = Path(command[command.index("--target-dir") + 1])
        (target / "release" / "deps").mkdir(parents=True)
        (target / "release" / "deps" / "part.o").write_bytes(b"object")
        if fails:
            raise subprocess.CalledProcessError(101, command)
        for name in stand.PROGRAMS:
            (target / "release" / f"pvb-{name}.exe").write_bytes(f"program {name}".encode())
    return patch.object(build.subprocess, "run", run)


class Case(unittest.TestCase):
    def setUp(self):
        temporary = TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.base = Path(temporary.name).resolve()
        self.place = self.base / "pv-build-1"

    def main(self, *arguments, fails=False):
        text = io.StringIO()
        with compiler(fails), contextlib.redirect_stderr(text), \
                contextlib.redirect_stdout(io.StringIO()):
            return build.main([str(part) for part in arguments]), text.getvalue()

    def tree(self):
        return {str(path.relative_to(self.base)): path.read_bytes() if path.is_file() else None
                for path in self.base.rglob("*")}


class BuildTests(Case):
    def test_a_build_and_its_removal(self):
        self.assertEqual(self.main(self.place)[0], 0)
        self.assertEqual(sorted(path.name for path in self.place.iterdir()),
                         sorted([build.NOTE, *(f"pvb-{name}.exe" for name in stand.PROGRAMS)]))
        self.assertEqual(self.main("--remove", self.place), (0, ""))
        self.assertEqual(self.tree(), {})

    def test_a_directory_that_was_there_before_is_not_touched(self):
        """RB-79. The build fails, and no removal deletes what it did not make."""
        self.place.mkdir()
        (self.place / "papers.txt").write_bytes(b"of a person")
        (self.place / "target").mkdir()
        (self.place / "pvb-service.exe").write_bytes(b"of a person")
        before = self.tree()
        code, text = self.main(self.place)
        self.assertEqual(code, 1)
        self.assertIn("exists already. Nothing of it was changed", text)
        self.assertEqual(self.tree(), before)
        code, text = self.main("--remove", self.place)
        self.assertEqual(code, 1)
        self.assertIn(f"{self.place} has no note of a build", text)
        self.assertEqual(self.tree(), before)

    def test_a_failed_build_removes_what_it_made(self):
        code, text = self.main(self.place, fails=True)
        self.assertEqual(code, 1)
        self.assertIn("The build failed", text)
        self.assertIn(f"What it had made in {self.place} is removed", text)
        self.assertEqual(self.tree(), {})

    def test_a_failed_build_leaves_what_it_did_not_make(self):
        """It removes by what it made itself, not by the names in its directory."""
        def run(command, **options):
            target = Path(command[command.index("--target-dir") + 1])
            (target / "part.o").write_bytes(b"object")
            (self.place / "papers.txt").write_bytes(b"of a person")
            (self.place / "pvb-service.exe").write_bytes(b"of a person")
            raise subprocess.CalledProcessError(101, command)
        text = io.StringIO()
        with patch.object(build.subprocess, "run", run), contextlib.redirect_stderr(text):
            self.assertEqual(build.main([str(self.place)]), 1)
        for name in ("papers.txt", "pvb-service.exe"):
            self.assertIn(f"Not removed: {self.place / name} is not from the build", text.getvalue())
        self.assertNotIn("is removed", text.getvalue())
        self.assertEqual(sorted(path.name for path in self.place.iterdir()),
                         [build.NOTE, "papers.txt", "pvb-service.exe"])

    def test_a_build_changes_nothing_in_a_directory_that_took_its_name(self):
        """F-1. Every write and the removal after a failure need the directory of this call."""
        aside = self.base / "aside"
        for fails in (False, True):
            with self.subTest(fails=fails):
                def run(command, fails=fails, **options):
                    target = Path(command[command.index("--target-dir") + 1])
                    (target / "release").mkdir()
                    for name in stand.PROGRAMS:
                        (target / "release" / f"pvb-{name}.exe").write_bytes(b"program")
                    self.place.rename(aside)
                    self.place.mkdir()
                    (self.place / "papers.txt").write_bytes(b"of a person")
                    (self.place / "target").mkdir()
                    (self.place / build.NOTE).write_bytes((aside / build.NOTE).read_bytes())
                    if fails:
                        raise subprocess.CalledProcessError(101, command)
                before, text = None, io.StringIO()

                def look(*arguments, real=run, **options):
                    nonlocal before
                    try:
                        real(*arguments, **options)
                    finally:
                        before = {name: data for name, data in self.tree().items()
                                  if name.startswith(self.place.name)}
                with patch.object(build.subprocess, "run", look), \
                        contextlib.redirect_stderr(text):
                    self.assertEqual(build.main([str(self.place)]), 1)
                self.assertIn("is not the directory that the build made any more", text.getvalue())
                self.assertEqual({name: data for name, data in self.tree().items()
                                  if name.startswith(self.place.name)}, before)
                self.assertEqual(len(before), 4)
                self.assertTrue((aside / "target/release/pvb-service.exe").exists())
                # The directory that the build did make is still proven by its note.
                self.assertEqual(self.main("--remove", aside), (0, ""))
                shutil.rmtree(self.place)

    def test_a_removal_stops_when_the_directory_is_replaced(self):
        """F-1. Each deletion needs the directory of the note, not only the first look."""
        self.main(self.place)
        aside, real, done = self.base / "aside", Path.unlink, []

        def unlink(path, *arguments, **options):
            real(path, *arguments, **options)
            if not done:
                done.append(path)
                self.place.rename(aside)
                self.place.mkdir()
                for other in aside.iterdir():  # The same names with the same content.
                    (self.place / other.name).write_bytes(other.read_bytes())
        with patch.object(Path, "unlink", unlink):
            code, text = self.main("--remove", self.place)
        self.assertEqual(code, 1)
        self.assertIn(f"{self.place} is not the directory of the build any more. Nothing more "
                      "is deleted", text)
        self.assertEqual(len(done), 1)
        self.assertEqual(sorted(path.name for path in self.place.iterdir()),
                         sorted(path.name for path in aside.iterdir()))
        self.assertEqual(len(list(aside.iterdir())), len(stand.PROGRAMS))

    def test_a_file_that_took_the_name_of_the_note_stays(self):
        """The note is read again right before it goes. Another file under its name stays."""
        self.main(self.place)
        note, real, done = self.place / build.NOTE, Path.unlink, []

        def unlink(path, *arguments, **options):
            real(path, *arguments, **options)
            if not done:  # After the first program went.
                done.append(path)
                real(note)
                note.write_bytes(b"of a person")
        with patch.object(Path, "unlink", unlink):
            code, text = self.main("--remove", self.place)
        self.assertEqual(code, 1)
        self.assertIn(f"{note} is not the note of the build any more, it stays", text)
        self.assertEqual(self.tree(), {self.place.name: None,
                                       str(Path(self.place.name) / build.NOTE): b"of a person"})

    def test_a_removal_that_cannot_look_deletes_nothing(self):
        """An error other than absence is no sign that nothing is there."""
        self.main(self.place)
        before, real = self.tree(), os.lstat

        def lstat(path, *arguments, **options):
            if Path(path).name == build.NOTE:
                raise PermissionError(13, "Access is denied", str(path))
            return real(path, *arguments, **options)
        with patch.object(build.os, "lstat", lstat):
            code, text = self.main("--remove", self.place)
        self.assertEqual(code, 1)
        self.assertIn("Access is denied", text)
        self.assertIn("Nothing more is deleted", text)
        self.assertEqual(self.tree(), before)

    def test_what_somebody_else_put_there_stays(self):
        self.main(self.place)
        (self.place / "papers.txt").write_bytes(b"of a person")
        (self.place / "pvb-window.exe").write_bytes(b"edited by a person")
        (self.place / "target").mkdir()  # Not the one that the build made and deleted.
        (self.place / "target" / "papers.txt").write_bytes(b"of a person")
        code, text = self.main("--remove", self.place)
        self.assertEqual(code, 1)
        for name, reason in (("papers.txt", "is not from the build"), ("target", "is not from"),
                             ("pvb-window.exe", "was changed")):
            self.assertIn(f"{self.place / name} {reason}", text)
        self.assertIn(f"{self.place} stays with what is in it", text)
        self.assertEqual(sorted(path.name for path in self.place.iterdir()),
                         [build.NOTE, "papers.txt", "pvb-window.exe", "target"])
        self.assertEqual((self.place / "target/papers.txt").read_bytes(), b"of a person")
        for name in ("papers.txt", "pvb-window.exe", "target/papers.txt"):
            (self.place / name).unlink()
        (self.place / "target").rmdir()
        self.assertEqual(self.main("--remove", self.place), (0, ""))
        self.assertEqual(self.tree(), {})

    def test_a_note_proves_only_its_own_directory(self):
        """A copy of a build, or another directory under the old name, was not made by a build."""
        self.main(self.place)
        copy, aside = self.base / "copy", self.base / "aside"
        copy.mkdir()
        for path in self.place.iterdir():
            (copy / path.name).write_bytes(path.read_bytes())
        self.place.rename(aside)
        self.place.mkdir()
        (self.place / build.NOTE).write_bytes((aside / build.NOTE).read_bytes())
        (self.place / "papers.txt").write_bytes(b"of a person")
        before = self.tree()
        for place in (copy, self.place):
            code, text = self.main("--remove", place)
            self.assertEqual(code, 1)
            self.assertIn(f"{place} is not the directory that its note is about", text)
        self.assertEqual(self.tree(), before)
        self.assertEqual(self.main("--remove", aside), (0, ""))

    def test_a_link_is_not_followed(self):
        self.main(self.place)
        link = self.base / "link"
        try:
            link.symlink_to(self.place, target_is_directory=True)
        except OSError:
            self.skipTest("this account cannot make links")
        code, text = self.main("--remove", link)
        self.assertEqual(code, 1)
        self.assertTrue(link.is_symlink())
        self.assertTrue((self.place / "pvb-service.exe").exists())

    def test_a_damaged_note_proves_nothing(self):
        self.main(self.place)
        for data in (b"", b"{", b"[]", b'{"directory": [0, 0], "programs": {}}'):
            (self.place / build.NOTE).write_bytes(data)
            before = self.tree()
            self.assertEqual(self.main("--remove", self.place)[0], 1)
            self.assertEqual(self.tree(), before)

    def test_a_killed_build_can_be_removed(self):
        """The note is there before each object that it proves."""
        steps = 0
        for step in range(1, 99):
            self.setUp()
            count, real = [0], os.fsync

            def tick(*arguments, count=count, real=real, step=step):
                real(*arguments)
                count[0] += 1
                if count[0] == step:
                    raise KeyboardInterrupt

            def write(name, real=open, count=count, step=step):
                def opened(path, mode="r", *more, **options):
                    if "x" in mode and Path(path).name.endswith(".exe"):
                        count[0] += 1
                        if count[0] == step:
                            raise KeyboardInterrupt
                    return real(path, mode, *more, **options)
                return opened
            try:
                with compiler(), patch.object(build.os, "fsync", tick), \
                        patch.object(build, "open", write("x"), create=True):
                    build.build(self.place)
            except KeyboardInterrupt:
                steps += 1
                self.assertEqual(self.main("--remove", self.place), (0, ""), step)
                self.assertEqual(self.tree(), {})
            else:
                break
        self.assertGreater(steps, 3)

    def test_nothing_there(self):
        output = io.StringIO()
        with contextlib.redirect_stdout(output):
            self.assertEqual(build.main(["--remove", str(self.place)]), 0)
        self.assertEqual(output.getvalue(),
                         f"Nothing has the name {self.place}, so nothing was removed\n")


class DocumentTests(Case):
    """RB-79. The lines that the owner is told to type, played as they are written."""
    TEXT = (DOCUMENTS / "windows-owner-run.md").read_text(encoding="utf-8")

    def play(self, fails=False):
        """Interpret the block. An unknown line fails, so none is left out."""
        section = self.TEXT.split("\n## Install and remove by hand\n")[1].split("\n## ")[0]
        lines = re.search(r"```powershell\n(.*?)```", section, re.S)[1].splitlines()
        self.assertEqual(lines[0], '$build = Join-Path $env:TEMP "pv-build-$(Get-Random)"')
        code, skipping, ran = 0, False, []
        for line in lines[1:]:
            words = line.split()
            if line == "if ($LASTEXITCODE -eq 0) {":
                skipping = code != 0
            elif line == "}":
                skipping = False
            elif skipping:
                continue
            elif words[:4] == ["python", "-B", "-m", "windows.build"]:
                self.assertEqual(words[-1], "$build")
                code = self.main(*words[4:-1], self.place, fails=fails)[0]
                ran.append(" ".join(words[3:-1]))
            elif words[:4] == ["python", "-B", "-m", "windows.stand"]:
                code = 0
                ran.append(" ".join(words[3:5]))
            else:
                self.fail(f"unknown command in the document: {line}")
        return ran

    def test_the_usual_way(self):
        self.assertEqual(self.play(), ["windows.build", "windows.stand install",
                                       "windows.stand remove", "windows.build --remove"])
        self.assertEqual(self.tree(), {})

    def test_the_name_is_taken(self):
        self.place.mkdir()
        (self.place / "papers.txt").write_bytes(b"of a person")
        before = self.tree()
        self.assertEqual(self.play(), ["windows.build"])
        self.assertEqual(self.tree(), before)

    def test_an_earlier_build_under_the_name_stays(self):
        """F-1. Its note is valid, and it is not the build of these lines."""
        self.assertEqual(self.main(self.place)[0], 0)
        before = self.tree()
        self.assertEqual(len(before), 2 + len(stand.PROGRAMS))  # With the directory and the note.
        self.assertEqual(self.play(), ["windows.build"])
        self.assertEqual(self.tree(), before)

    def test_the_compiler_fails(self):
        self.assertEqual(self.play(fails=True), ["windows.build"])
        self.assertEqual(self.tree(), {})

    def test_a_removal_follows_only_a_build_that_succeeded(self):
        """In every block of both documents, not only in the one that is played here."""
        gate, found = "if ($LASTEXITCODE -eq 0) {", 0
        for name in ("windows-owner-run.md", "macos-owner-run.md", "component-rights.md"):
            text = (DOCUMENTS / name).read_text(encoding="utf-8")
            for block in re.findall(r"```\w*\n(.*?)```", text, re.S):
                lines = block.splitlines()
                for number, line in enumerate(lines):
                    if "windows.build --remove" not in line:
                        continue
                    if line.split()[-1] != "$build":
                        continue  # A directory that a person names after looking at it.
                    found += 1
                    self.assertTrue(line.startswith("    "), line)
                    opened = max(index for index in range(number) if lines[index] == gate)
                    self.assertNotIn("}", lines[opened:number])
                    self.assertEqual(lines[opened - 1], "python -B -m windows.build $build")
        self.assertEqual(found, 1)

    def test_no_document_deletes_a_tree_by_name(self):
        """The one exception is a directory that `mktemp -d` made in the same block."""
        deletes = re.compile(r"Remove-Item\b.*-Recurse|\brm\s+-\w*r|\brmdir\s+/s|\bdel\s+/s|rd\s+/s",
                             re.IGNORECASE)
        found = []
        for name in ("windows-owner-run.md", "macos-owner-run.md"):
            text = (DOCUMENTS / name).read_text(encoding="utf-8")
            for block in re.findall(r"```\w*\n(.*?)```", text, re.S):
                for line in block.splitlines():
                    if deletes.search(line):
                        found.append((name, line.strip(), block.splitlines()[0]))
        self.assertEqual(found, [("macos-owner-run.md", 'rm -rf "$work"',
                                  "if work=$(mktemp -d); then")])


if __name__ == "__main__":
    unittest.main()
