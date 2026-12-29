"""The file proofs of the boundary stand on a real Windows. Needs an administrator."""
import os
from pathlib import Path
import shutil
import subprocess
import sys
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

from access import common
from windows import stand

OPEN = "O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)"


@unittest.skipUnless(sys.platform == "win32", "needs Windows")
class RealFiles(unittest.TestCase):
    def setUp(self):
        from windows import system
        self.system = system
        self.host = system.Host()
        self.host.prepare()
        temporary = TemporaryDirectory(prefix="pv-")
        self.addCleanup(temporary.cleanup)
        self.base = Path(temporary.name).resolve()
        self.outside = self.base / "outside"
        self.outside.mkdir()
        (self.outside / "papers.txt").write_text("papers")
        self.root = self.base / "stand"
        self.stand = self.made()

    def made(self):
        """A stand with a journal and directories, but without accounts and services."""
        self.host.root = str(self.root)
        made = stand.Stand(self.host)
        self.addCleanup(made.close)
        self.host.make_directory(made.root, OPEN)
        made.held = self.host.take(made.root)
        made.journal = stand.Journal(self.host.make_file(made.path(stand.NAME), OPEN))
        made.note("stand", "stand", version=stand.JOURNAL, mark="abcdabcd", hosted=True,
                  root=[made.held.info.volume, made.held.info.number],
                  journal=[made.journal.file.info.volume, made.journal.file.info.number])
        made.directory("work", "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)")
        made.file("work/own.txt", b"own")
        return made

    def reopen(self):
        self.stand.close()
        again = stand.Stand(self.host)
        self.addCleanup(again.close)
        return again

    def test_everything_goes_after_the_program_was_started_again(self):
        self.assertEqual(self.reopen().remove(), [])
        self.assertEqual(sorted(path.name for path in self.base.iterdir()), ["outside"])

    def test_a_junction_is_named_and_not_entered(self):
        import _winapi
        link = self.root / "work" / "link"
        _winapi.CreateJunction(str(self.outside), str(link))
        self.assertEqual(self.host.look(str(link)).kind, "link")
        problems = self.reopen().remove()
        self.assertTrue(any(str(link) in text for text in problems), problems)
        self.assertEqual((self.outside / "papers.txt").read_text(), "papers")
        os.rmdir(link)
        self.assertEqual(self.reopen().remove(), [])

    @unittest.skipUnless(common.disposable(), "mounts a volume, only on a hosted runner")
    def test_another_volume_is_named_and_not_entered(self):
        other = next((name for name in self.host.volumes()
                      if not self.base.drive or not name.startswith(self.base.drive)), None)
        if other is None:
            self.skipTest("this computer has a single volume")
        volume = subprocess.run(["mountvol", other, "/L"], capture_output=True, text=True,
                                check=True).stdout.strip()
        place = self.root / "work" / "volume"
        place.mkdir()
        subprocess.run(["mountvol", str(place), volume], check=True)
        try:
            entries = sorted(os.listdir(other))
            problems = self.reopen().remove()
            self.assertTrue(any(str(place) in text for text in problems), problems)
            self.assertEqual(sorted(os.listdir(other)), entries)
        finally:
            subprocess.run(["mountvol", str(place), "/D"], check=True)

    def test_a_replaced_file_has_another_number(self):
        path = self.root / "work" / "own.txt"
        path.unlink()
        path.write_bytes(b"own")
        problems = self.reopen().remove()
        self.assertTrue(any("is not the file that the stand made" in text for text in problems))
        self.assertEqual(path.read_bytes(), b"own")

    def test_a_replaced_directory_stays_with_its_content(self):
        place = self.root / "work"
        self.stand.close()
        os.rename(place, self.base / "moved")
        place.mkdir()
        (place / "own.txt").write_bytes(b"papers")
        problems = self.reopen().remove()
        self.assertTrue(any("is not the directory that the stand made" in text
                            for text in problems), problems)
        self.assertEqual((place / "own.txt").read_bytes(), b"papers")
        self.assertEqual((self.base / "moved/own.txt").read_bytes(), b"own")

    def test_an_open_stand_cannot_be_replaced(self):
        for path in (self.root, self.root / stand.NAME):
            with self.assertRaises(PermissionError):
                os.rename(path, self.base / "moved")

    def test_a_copy_of_the_stand_proves_nothing(self):
        self.stand.close()
        os.rename(self.root, self.base / "original")
        self.root.mkdir()
        (self.root / stand.NAME).write_bytes((self.base / "original" / stand.NAME).read_bytes())
        with self.assertRaisesRegex(stand.Failure, "is not the directory that the stand made"):
            self.reopen().remove()
        self.assertTrue((self.root / stand.NAME).is_file())

    def test_the_checked_object_goes_and_not_its_name(self):
        path = str(self.root / "work" / "own.txt")
        with self.host.take(path) as held:
            with self.assertRaises(PermissionError):
                os.replace(self.outside / "papers.txt", path)
            held.remove()
        self.assertFalse(os.path.exists(path))
        self.assertTrue((self.outside / "papers.txt").is_file())

    def test_a_directory_with_content_cannot_be_removed(self):
        with self.host.take(str(self.outside)) as held, self.assertRaises(OSError):
            held.remove()
        self.assertTrue((self.outside / "papers.txt").is_file())

    @unittest.skipUnless(os.environ.get("PVB_PROGRAMS"), "needs the built programs")
    def test_the_search_finds_names_and_owners_and_enters_no_link(self):
        import _winapi
        sid, mark = "S-1-5-21-1-2-3-4321", "abcdabcd"
        program = self.root / "bin" / "pvb-search.exe"
        program.parent.mkdir()
        shutil.copyfile(Path(os.environ["PVB_PROGRAMS"], program.name), program)
        place = self.base / "place"
        deep = place / "a" / "b"
        deep.mkdir(parents=True)
        (deep / f"X-{mark.upper()}.txt").write_text("named")
        (deep / "unrelated.txt").write_text("unrelated")
        self.host.make_file(str(deep / "owned.txt"), f"O:{sid}{OPEN.removeprefix('O:BA')}").close()
        self.host.make_file(str(self.outside / "owned.txt"),
                            f"O:{sid}{OPEN.removeprefix('O:BA')}").close()
        _winapi.CreateJunction(str(self.outside), str(place / "link"))
        for number in range(2000):  # More than one buffer of the listing.
            (place / f"{number:04}-{'long' * 20}").touch()
        with patch.object(self.host, "volumes", lambda: [f"{place}\\"]):
            seen = self.host.search(str(program), mark, [sid])
        found = {os.path.basename(path): owner for path, owner in seen.found.items()}
        self.assertEqual(found.keys(), {f"X-{mark.upper()}.txt", "owned.txt"})
        self.assertEqual(found["owned.txt"], sid)
        self.assertEqual((len(seen.found), seen.count, seen.gaps), (2, 2006, {}))

    def test_questions_about_what_is_not_there(self):
        self.assertIsNone(self.host.account("pvb-nobody"))
        self.assertIsNone(self.host.service("pvb-nothing"))
        self.assertIsNone(self.host.holder("S-1-5-21-1-2-3-4321"))
        self.assertIsNone(self.host.profile("S-1-5-21-1-2-3-4321"))
        self.assertFalse(self.host.hive("S-1-5-21-1-2-3-4321"))
        self.assertEqual(self.host.processes({"S-1-5-21-1-2-3-4321"}), {})

    def test_the_snapshot_sees_what_windows_has(self):
        seen = self.host.facts()
        for what in (r"HKLM\SYSTEM\CurrentControlSet\Services\EventLog", r"HKU\S-1-5-18"):
            self.assertIn(what, seen.found)
        # The built-in administrator may have any name, but always this number.
        users = [sid for what, sid in seen.found.items() if what.startswith("user ")]
        administrator = next(sid for sid in users if sid.endswith("-500"))
        self.assertTrue(any(administrator in members for what, members in seen.found.items()
                            if what.startswith("members of ")))
        self.assertEqual(seen.gaps, {})


if __name__ == "__main__":
    unittest.main()
