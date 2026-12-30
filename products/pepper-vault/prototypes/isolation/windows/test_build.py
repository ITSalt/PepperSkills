"""The build of the Windows programs and its removal, and the commands that the owner types."""
import contextlib
import io
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

import proof
from windows import build, stand

DOCUMENTS = Path(__file__).resolve().parents[1] / "docs"


def moved_aside(directory, target):
    """Move a directory that the build holds open. False where that cannot be.

    Windows keeps the name of a directory that is held open. There the refusal is the result.
    """
    try:
        directory.rename(target)
    except PermissionError:
        if os.name != "nt":
            raise
        return False
    return True


def after_first(action):
    """Patch the removal of `proof`: `action` runs once, after the first object went."""
    real, done = proof.remove, []

    def remove(name, at, known, directory=False):
        result = real(name, at, known, directory)
        if not done:
            done.append(name)
            action()
        return result
    return patch.object(proof, "remove", remove), done


TARGETS = []  # The working directories that the builds of a test gave their compiler.


def compiler(fails=False):
    """Stand in for cargo: it fills the directory that the build gave it."""
    def run(command, **options):
        target = Path(command[command.index("--target-dir") + 1])
        TARGETS.append(target)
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
        TARGETS.clear()
        # Where the builds of this test make the working directory of their compiler.
        works = TemporaryDirectory()
        self.addCleanup(works.cleanup)
        self.works = Path(works.name).resolve()
        self.told = []  # The lines that name a working directory, as a person reads them.
        for patched in (patch.object(tempfile, "tempdir", str(self.works)),
                        patch.object(proof, "told", self.told.append)):
            patched.start()
            self.addCleanup(patched.stop)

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
        # The compiler worked in a directory of its own, which went with the build.
        self.assertEqual([target.parent for target in TARGETS], [self.works])
        self.assertEqual(os.listdir(self.works), [])
        self.assertEqual(self.main("--remove", self.place), (0, ""))
        self.assertEqual(self.tree(), {})

    def test_the_working_directory_of_the_compiler_is_named_before_it_starts(self):
        """F-15. A build that is killed in the compiler has said where the compiler worked."""
        said = []

        def run(command, **options):
            said.append((command[command.index("--target-dir") + 1], list(self.told)))
            raise KeyboardInterrupt
        with patch.object(build.subprocess, "run", run), self.assertRaises(KeyboardInterrupt):
            build.build(self.place)
        (target, told), = said
        self.assertEqual(told, [proof.NAMED["work"].format(target)])
        self.assertEqual(Path(target).parent, self.works)
        # The command for that line, and then the removal of the build by its note.
        self.assertEqual(proof.main(["discard", target]), 0)
        self.assertEqual(self.main("--remove", self.place), (0, ""))
        self.assertEqual((self.tree(), os.listdir(self.works)), ({}, []))

    def test_a_build_in_a_working_directory_works_inside_it(self):
        """F-15. The compiler gets a directory in the one that the caller made and named."""
        outer = proof.new("work", said=self.told.append)
        named = list(self.told)
        self.assertEqual(self.main(outer / "build")[0], 0)
        self.assertEqual([target.parent for target in TARGETS], [outer])
        self.assertEqual(self.told, named)  # No second line: the first one covers it.
        self.assertEqual(os.listdir(outer), ["build"])
        self.assertEqual(proof.discard(outer), [])
        self.assertEqual(os.listdir(self.works), [])

    def replaced(self, name, data):
        """Another file under the name of a program, and the program of the build beside it."""
        (self.place / name).rename(self.base / name)
        (self.place / name).write_bytes(data)

    def test_a_file_that_took_the_name_of_a_program_stays(self):
        """F-9: a later removal took every name in the directory for a program of the build.

        The note held digests only. An empty file was never compared, and a copy with the
        same bytes has the same digest: both went. Only the number tells them apart.
        """
        name = "pvb-service.exe"
        for data in (b"", b"program service", b"of a person"):
            with self.subTest(data=data):
                self.setUp()
                self.assertEqual(self.main(self.place)[0], 0)
                self.replaced(name, data)
                code, text = self.main("--remove", self.place)
                self.assertEqual(code, 1)
                self.assertIn(f"Not removed: {self.place / name} is not the file that the build "
                              "made, it stays", text)
                self.assertIn(f"{self.place} stays with what is in it", text)
                self.assertEqual((self.place / name).read_bytes(), data)
                self.assertEqual((self.base / name).read_bytes(), b"program service")
                # The note stays, and it names what is left: the other programs, which this
                # removal deleted, are not taken for moved away by the next one.
                self.assertEqual(sorted(os.listdir(self.place)), [build.NOTE, name])
                (self.place / name).unlink()
                self.moved_away(name, self.base / name)
                self.doCleanups()

    def moved_away(self, name, now):
        """The program is elsewhere and nothing has its name: the removal names it."""
        volume, number = proof.mark(proof.look(str(now)))
        code, text = self.main("--remove", self.place)
        self.assertEqual(code, 1)
        self.assertEqual(text.splitlines(), [
            f"Not removed: {self.place / name} (volume {volume}, number {number}) is not at "
            "its name any more. This removal did not delete it"])
        # Nothing else was kept for it, and the program is where it was moved to.
        self.assertEqual(self.tree(), {now.name: b"program service"})

    def test_a_program_that_was_moved_away_is_named(self):
        """F-13. Not there is not the same as removed: the program is where it was moved to.

        The removal went past a name that nothing had, deleted the rest and said that the
        build was removed.
        """
        name = "pvb-service.exe"
        self.assertEqual(self.main(self.place)[0], 0)
        (self.place / name).rename(self.base / name)
        self.moved_away(name, self.base / name)

    def test_a_copy_of_the_note_is_no_note(self):
        """A note names the volume and number of its own file."""
        self.assertEqual(self.main(self.place)[0], 0)
        note = self.place / build.NOTE
        data = note.read_bytes()
        note.rename(self.base / "note-of-the-build.json")
        note.write_bytes(data)
        before = self.tree()
        code, text = self.main("--remove", self.place)
        self.assertEqual(code, 1)
        self.assertIn(f"{self.place} is not the directory that its note is about, or the note "
                      "cannot be read", text)
        self.assertEqual(self.tree(), before)

    def test_a_program_that_no_note_names_stays(self):
        """Killed between the creation of an empty program file and the note about it.

        The file is on no list, so it stays and is named. Everything else of the build goes
        after a person took it away.
        """
        real, calls = build.note, []

        def note(place, made):
            calls.append(len(made["made"]))
            if calls[-1] == 1:
                raise KeyboardInterrupt
            return real(place, made)
        with compiler(), patch.object(build, "note", note), self.assertRaises(KeyboardInterrupt):
            build.build(self.place)
        first = self.place / f"pvb-{next(iter(stand.PROGRAMS))}.exe"
        self.assertEqual(first.read_bytes(), b"")
        code, text = self.main("--remove", self.place)
        self.assertEqual(code, 1)
        self.assertIn(f"Not removed: {first} is not from the build, it stays", text)
        self.assertEqual(sorted(os.listdir(self.place)), sorted([build.NOTE, first.name]))
        # The working directory of the compiler was the build's own, and it is gone.
        self.assertEqual(os.listdir(self.works), [])
        first.unlink()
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
        aside, kept = self.base / "aside", []
        for fails in (False, True):
            with self.subTest(fails=fails):
                def run(command, fails=fails, **options):
                    target = Path(command[command.index("--target-dir") + 1])
                    (target / "release").mkdir()
                    for name in stand.PROGRAMS:
                        (target / "release" / f"pvb-{name}.exe").write_bytes(b"program")
                    if not moved_aside(self.place, aside):
                        kept.append(fails)
                        if fails:
                            raise subprocess.CalledProcessError(101, command)
                        return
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
                    code = build.main([str(self.place)])
                if kept:
                    # Windows kept the name of the open directory: the build went on in it.
                    self.assertEqual(code, int(fails))
                    self.main("--remove", self.place)
                    self.assertEqual(self.tree(), {})
                    continue
                self.assertEqual(code, 1)
                self.assertIn("is not the directory that the build made any more", text.getvalue())
                self.assertEqual({name: data for name, data in self.tree().items()
                                  if name.startswith(self.place.name)}, before)
                self.assertEqual(len(before), 4)
                # The working directory of the compiler was the build's own, and it is gone.
                self.assertEqual(os.listdir(self.works), [])
                # The directory that the build did make is still proven by its note.
                self.assertEqual(self.main("--remove", aside), (0, ""))
                shutil.rmtree(self.place)

    def replaced_note(self, fails=False):
        """A compiler of the test that puts the file of a person under the name of the note."""
        aside = self.base / "note-of-the-build.json"

        def run(command, **options):
            target = Path(command[command.index("--target-dir") + 1])
            (target / "release").mkdir()
            for name in stand.PROGRAMS:
                (target / "release" / f"pvb-{name}.exe").write_bytes(b"program")
            (self.place / build.NOTE).rename(aside)
            (self.place / build.NOTE).write_bytes(b"of a person")
            if fails:
                raise subprocess.CalledProcessError(101, command)
        return patch.object(build.subprocess, "run", run)

    def test_a_file_that_took_the_name_of_the_note_during_the_compiler_stays(self):
        """RB-105. The directory is the same, and the next note overwrote the file of a person."""
        for fails in (False, True):
            with self.subTest(fails=fails):
                self.setUp()
                text = io.StringIO()
                with self.replaced_note(fails), contextlib.redirect_stderr(text):
                    self.assertEqual(build.main([str(self.place)]), 1)
                note = self.place / build.NOTE
                self.assertEqual(note.read_bytes(), b"of a person")
                if not fails:
                    self.assertIn(f"In {self.place}: {build.NOTE} is not the file that the "
                                  "stand wrote before. It stays as it is", text.getvalue())
                self.assertIn(f"Not removed: {note} is not the note of the build any more, it "
                              "stays", text.getvalue())
                self.assertNotIn("is removed", text.getvalue())
                # No program went into the directory, and no draft of a note stays.
                self.assertEqual(os.listdir(self.place), [build.NOTE])
                # The removal that the owner may type afterwards is no success either.
                code, text = self.main("--remove", self.place)
                self.assertEqual(code, 1)
                self.assertIn("is not the directory that its note is about, or the note cannot "
                              "be read", text)
                self.assertEqual(note.read_bytes(), b"of a person")
                self.doCleanups()

    def test_a_draft_that_was_replaced_is_not_made_the_note(self):
        """The draft is looked at right before it takes the name of the note."""
        self.main(self.place)
        real = proof.replace

        def replace(draft, name, at, new, old):
            path = self.place / build.DRAFT
            path.unlink()
            path.write_bytes(b"of a person")
            return real(draft, name, at, new, old)
        with proof.Directory.known(self.place, proof.mark(os.lstat(self.place))) as place, \
                patch.object(proof, "replace", replace):
            noted = build.read(place, build.NOTE)
            place.files[build.NOTE] = noted["note"]
            with self.assertRaisesRegex(build.Replaced, "is not the draft that the stand wrote"):
                build.note(place, noted)
        self.assertEqual((self.place / build.DRAFT).read_bytes(), b"of a person")
        self.assertEqual(build.read(proof.Directory.known(
            self.place, proof.mark(os.lstat(self.place))), build.NOTE), noted)

    def test_a_removal_stops_when_the_directory_is_replaced(self):
        """F-1. Each deletion needs the directory of the note, not only the first look."""
        self.main(self.place)
        aside, kept = self.base / "aside", []

        def replace():
            if not moved_aside(self.place, aside):
                kept.append(self.place)
                return
            self.place.mkdir()
            for other in aside.iterdir():  # The same names with the same content.
                (self.place / other.name).write_bytes(other.read_bytes())
        patched, done = after_first(replace)
        with patched:
            code, text = self.main("--remove", self.place)
        if kept:  # Windows: the directory kept its name, and the build is removed.
            self.assertEqual((code, text), (0, ""))
            return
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
        note = self.place / build.NOTE

        def replace():  # After the first program went.
            note.rename(self.base / "note-of-the-build.json")
            note.write_bytes(b"of a person")
        patched, _ = after_first(replace)
        with patched:
            code, text = self.main("--remove", self.place)
        self.assertEqual(code, 1)
        self.assertIn(f"{note} is not the note of the build any more, it stays", text)
        self.assertEqual({name: data for name, data in self.tree().items()
                          if name.startswith(self.place.name)},
                         {self.place.name: None,
                          str(Path(self.place.name) / build.NOTE): b"of a person"})

    def test_a_removal_that_cannot_look_deletes_nothing(self):
        """An error other than absence is no sign that nothing is there."""
        self.main(self.place)
        before, real = self.tree(), proof.look

        def look(name, at=None):
            if Path(name).name == build.NOTE:
                raise PermissionError(13, "Access is denied", str(name))
            return real(name, at)
        with patch.object(proof, "look", look):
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
        volume, number = proof.mark(proof.look(str(self.place / "pvb-window.exe")))
        for name in ("papers.txt", "pvb-window.exe", "target/papers.txt"):
            (self.place / name).unlink()
        (self.place / "target").rmdir()
        # The person deleted the changed program as well. The removal did not, and says so:
        # of the programs that it deleted itself the first time it says nothing.
        self.assertEqual(self.main("--remove", self.place), (1, (
            f"Not removed: {self.place / 'pvb-window.exe'} (volume {volume}, number {number}) "
            "is not at its name any more. This removal did not delete it\n")))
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

            def write(real=proof.create, count=count, step=step):
                def created(name, *more, **options):
                    if Path(name).name.endswith(".exe"):
                        count[0] += 1
                        if count[0] == step:
                            raise KeyboardInterrupt
                    return real(name, *more, **options)
                return created
            try:
                with compiler(), patch.object(build.os, "fsync", tick), \
                        patch.object(proof, "create", write()):
                    build.build(self.place)
            except KeyboardInterrupt:
                steps += 1
                self.assertEqual(self.main("--remove", self.place), (0, ""), step)
                self.assertEqual(self.tree(), {})
                self.assertEqual(os.listdir(self.works), [], step)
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
    """The lines that the owner is told to type, played as they are written."""
    TEXT = (DOCUMENTS / "windows-owner-run.md").read_text(encoding="utf-8")

    def block(self, title):
        section = self.TEXT.split(f"\n### {title}\n")[1].split("\n## ")[0].split("\n### ")[0]
        return re.search(r"```powershell\n(.*?)```", section, re.S)[1].splitlines()

    def test_the_guide_has_no_steps_to_install_by_hand(self):
        """F-14. One command for a run and one to remove. The single ones are in the help."""
        self.assertNotIn("by hand\n", self.TEXT)
        commands = sorted(set(re.findall(r"python -B -m [\w.]+(?: --?[a-z]+| [a-z]+)*", self.TEXT)))
        self.assertEqual(commands, [
            "python -B -m proof discard", "python -B -m proof new",
            "python -B -m windows.boundary --output", "python -B -m windows.build",
            "python -B -m windows.stand remove", "python -B -m windows.stand remove --build"])
        for name in ("windows-owner-run.md", "macos-owner-run.md"):
            text = (DOCUMENTS / name).read_text(encoding="utf-8")
            self.assertNotRegex(text, r"\.stand install|\.stand exec|snapshot (take|compare)")

    def test_the_working_directory_of_a_killed_run_goes_by_its_line(self):
        """F-15. The run is killed in the compiler, in each program, and after the build.

        `boundary.built` is what the run does. One line named the directory before anything
        worked in it, the compiler worked inside it, and the one command of the guide deletes
        it with the path of that line. Nothing is left where temporary files are.
        """
        from windows import boundary
        self.assertEqual(self.block("The working directory"),
                         ["python -B -m proof discard PATH"])
        steps = 0
        for step in range(1, 99):
            said, count = [], [0]

            def tick(*arguments, real=os.fsync, count=count, step=step):
                real(*arguments)
                count[0] += 1
                if count[0] == step:
                    raise KeyboardInterrupt

            def killed(path):
                """What a kill leaves: no `finally` of the run has deleted anything."""
                raise KeyboardInterrupt
            try:
                with compiler(), patch.object(build.os, "fsync", tick), \
                        patch.object(boundary, "say", said.append), \
                        patch.object(proof, "discard", killed):
                    with boundary.built(False) as programs:
                        self.assertEqual(count[0], step - 1, "the build was complete")
                        self.assertTrue((programs / "pvb-service.exe").is_file())
                        raise KeyboardInterrupt
            except KeyboardInterrupt:
                steps += 1
            (line,) = said
            (work,) = re.fullmatch(r"Working in (.+), which is deleted at the end", line).groups()
            self.assertEqual(os.listdir(self.works), [Path(work).name], step)
            self.assertEqual(self.told, [])  # The compiler worked inside it: no line of its own.
            self.assertEqual(proof.main(["discard", work]), 0)
            self.assertEqual(os.listdir(self.works), [], step)
            if count[0] < step:
                break
        self.assertGreater(steps, 6)

    def search_program(self, fails=False, stuck=False):
        """Play the lines of "The search program". An unknown line fails, so none is left out."""
        lines, ran, work = self.block("The search program"), [], None
        self.assertEqual((lines[0], lines[1], lines[-1]),
                         ("$work = python -B -m proof new", "if ($work) {", "}"))
        if not stuck:
            work = proof.new("work", said=self.told.append)
        for line in lines[2:-1] if work else ():
            self.assertTrue(line.startswith("    "), line)
            words = [word.strip('"').replace("$work", work.as_posix()) for word in line.split()]
            self.assertEqual(words[:3], ["python", "-B", "-m"], line)
            if words[3] == "windows.build":
                self.assertEqual(words[4:], [f"{work.as_posix()}/build"])
                ran.append(("build", self.main(*words[4:], fails=fails)[0]))
            elif words[3:6] == ["windows.stand", "remove", "--build"]:
                # The removal gets the programs of this very build, if there are any.
                found = Path(words[6]) / "pvb-service.exe"
                ran.append(("remove", found.is_file()))
            elif words[3:5] == ["proof", "discard"]:
                ran.append(("discard", proof.main(words[4:])))
            else:
                self.fail(f"unknown command in the document: {line}")
        return ran

    def test_the_lines_for_the_search_program(self):
        self.assertEqual(self.search_program(),
                         [("build", 0), ("remove", True), ("discard", 0)])
        self.assertEqual(len(self.told), 1)  # One line named the one directory.
        self.assertEqual((self.tree(), os.listdir(self.works)), ({}, []))

    def test_the_lines_for_the_search_program_after_a_build_that_fails(self):
        self.assertEqual(self.search_program(fails=True),
                         [("build", 1), ("remove", False), ("discard", 0)])
        self.assertEqual((self.tree(), os.listdir(self.works)), ({}, []))

    def test_without_a_working_directory_none_of_the_lines_runs(self):
        """The build would go to the root of the drive, where no line deletes it."""
        self.assertEqual(self.search_program(stuck=True), [])
        self.assertEqual((self.tree(), os.listdir(self.works)), ({}, []))

    def test_no_document_deletes_a_tree_by_name(self):
        """Not even one that the same block made: that goes by its proof, see `proof`."""
        deletes = re.compile(r"Remove-Item\b.*-Recurse|\brm\s+-\w*r|\brmdir\s+/s|\bdel\s+/s|rd\s+/s",
                             re.IGNORECASE)
        found = []
        for name in ("windows-owner-run.md", "macos-owner-run.md"):
            text = (DOCUMENTS / name).read_text(encoding="utf-8")
            for block in re.findall(r"```\w*\n(.*?)```", text, re.S):
                for line in block.splitlines():
                    if deletes.search(line):
                        found.append((name, line.strip(), block.splitlines()[0]))
        self.assertEqual(found, [])

    def test_no_guide_tells_the_owner_to_delete_a_tree_or_to_judge(self):
        """The owner is no programmer. A step is a command of the stand, a list to send, or
        about one path, with what has to be seen first.

        The table of the Mac told the owner to delete the data of an interrupted measurement
        with a recursive command and a path of their choice, and several rows of both tables
        asked whose a file is.
        """
        mac = (DOCUMENTS / "macos-owner-run.md").read_text(encoding="utf-8")
        self.assertNotRegex(mac, r"\brm\s+-\w*[rR]")
        judging = re.compile(r"(?i)decide yourself|look at (it|both|the content)|find out|"
                             r"if it is (not )?yours|delete it yourself|yours to delete|"
                             r"move it (away|out)")
        for name in ("windows-owner-run.md", "macos-owner-run.md"):
            text = (DOCUMENTS / name).read_text(encoding="utf-8")
            part = text.partition("## After an interrupted run")[2].partition("\n## ")[0]
            self.assertGreater(len(part), 2000)
            self.assertIn("send", part)
            for line in part.splitlines():
                self.assertNotRegex(line, judging, name)
        # The manual steps of the Mac that are left: one exact path each, or the one path
        # that the line of `remove` begins with.
        steps = [line for line in mac.splitlines() if re.search(r"`sudo r(m|mdir)\b", line)]
        self.assertTrue(steps)
        for line in steps:
            self.assertRegex(line, r"`sudo rm /Library/PvBoundaryStand/journal\.new`|"
                                   r"`sudo rmdir /Library/PvBoundaryStand`|"
                                   r"`sudo rm(dir)?` with (that|its|that one) path")


if __name__ == "__main__":
    unittest.main()
