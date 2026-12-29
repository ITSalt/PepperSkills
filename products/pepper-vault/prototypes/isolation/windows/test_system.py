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

STREAM = Path(__file__).resolve().parents[1]
PROGRAMS = os.environ.get("PVB_PROGRAMS")
OPEN = "O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)"


def windows_session(system):
    """The number of the sign-in that runs these tests."""
    raw = system.P()
    system.advapi32.OpenProcessToken(system.kernel32.GetCurrentProcess(), 0x8,
                                     system.ctypes.byref(raw))
    token = system.Token(raw.value)
    try:
        return token.session_id
    finally:
        token.close()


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

    def remove(self):
        """Every removal needs a search. Here it only has to look at the directory of the test."""
        if not PROGRAMS:
            self.skipTest("needs the built programs")
        again = self.reopen()
        with patch.object(self.host, "volumes", lambda: [f"{self.base}\\"]):
            problems = again.remove(PROGRAMS)
        self.assertGreater(again.searched or 0, 0, problems)
        return problems

    def test_everything_goes_after_the_program_was_started_again(self):
        self.assertEqual(self.remove(), [])
        self.assertEqual(sorted(path.name for path in self.base.iterdir()), ["outside"])

    def test_a_journal_without_any_account_is_searched_for_as_well(self):
        left = self.base / "left-abcdabcd.txt"
        left.write_text("synthetic")
        problems = self.remove()
        self.assertTrue(any(str(left) in text for text in problems), problems)
        self.assertTrue(left.is_file())
        left.unlink()
        self.assertEqual(self.remove(), [])

    def test_a_junction_is_named_and_not_entered(self):
        import _winapi
        link = self.root / "work" / "link"
        _winapi.CreateJunction(str(self.outside), str(link))
        self.assertEqual(self.host.look(str(link)).kind, "link")
        self.assertEqual(self.host.target(str(link)).casefold(), str(self.outside).casefold())
        problems = self.remove()
        self.assertTrue(any(str(link) in text for text in problems), problems)
        self.assertEqual((self.outside / "papers.txt").read_text(), "papers")
        os.rmdir(link)
        self.assertEqual(self.remove(), [])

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
            problems = self.remove()
            self.assertTrue(any(str(place) in text for text in problems), problems)
            self.assertEqual(sorted(os.listdir(other)), entries)
        finally:
            subprocess.run(["mountvol", str(place), "/D"], check=True)

    def test_a_replaced_file_has_another_number(self):
        path = self.root / "work" / "own.txt"
        path.unlink()
        path.write_bytes(b"own")
        problems = self.remove()
        self.assertTrue(any("is not the file that the stand made" in text for text in problems))
        self.assertEqual(path.read_bytes(), b"own")

    def test_a_replaced_directory_stays_with_its_content(self):
        place = self.root / "work"
        self.stand.close()
        os.rename(place, self.base / "moved")
        place.mkdir()
        (place / "own.txt").write_bytes(b"papers")
        problems = self.remove()
        self.assertTrue(any("is not the directory that the stand made" in text
                            for text in problems), problems)
        self.assertEqual((place / "own.txt").read_bytes(), b"papers")
        self.assertEqual((self.base / "moved/own.txt").read_bytes(), b"own")

    def test_a_file_goes_only_into_a_directory_that_the_stand_made(self):
        place = self.root / "work"
        self.stand.file("work/first.txt", b"synthetic")
        os.rename(place, self.base / "moved")
        place.mkdir()
        for action in (lambda: self.stand.file("work/second.txt", b"synthetic"),
                       lambda: self.stand.directory("work/second", OPEN[4:])):
            with self.assertRaisesRegex(stand.Failure, "is not the directory that the stand made. "
                                        "Nothing in it was changed"):
                action()
        self.assertEqual(os.listdir(place), [])
        self.assertEqual(sorted(os.listdir(self.base / "moved")), ["first.txt", "own.txt"])

    def test_a_held_directory_keeps_its_name(self):
        """What `within` and `allow` rely on while they work by name."""
        inner = self.root / "work" / "inner"
        inner.mkdir()
        with self.host.hold(str(inner)):
            for action in (lambda: os.rename(inner, self.base / "moved"), lambda: os.rmdir(inner)):
                with self.assertRaises(PermissionError):
                    action()
            (inner / "new.txt").write_bytes(b"synthetic")  # Others can still work in it.
        self.assertEqual(os.listdir(inner), ["new.txt"])
        os.rename(inner, self.base / "moved")  # The control: without the handle it moves.

    def test_an_access_list_reaches_the_file_below_a_held_directory(self):
        """The handle that keeps the name must not stop Windows from passing the list on."""
        sid = "S-1-5-21-1-2-3-1234"  # Nobody has it, so `icacls` shows it as it is.
        path = self.root / "work" / "own.txt"

        def shown():
            return subprocess.run(["icacls", str(path)], capture_output=True, text=True,
                                  check=True).stdout
        self.assertNotIn(sid, shown())
        self.stand.allow("work", f"D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FR;;;{sid})")
        self.assertIn(sid, shown())

    def test_an_access_list_that_is_not_in_force_is_named(self):
        """RB-83. What `unapplied` reads back, on the directory and on what is below it."""
        sids = ["S-1-5-21-1-2-3-1234", "S-1-5-21-1-2-3-1235"]  # Nobody has them.
        lists = [f"D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FR;;;{sid})" for sid in sids]
        work = str(self.root / "work")
        below = sorted([str(self.root / "work" / "inner"), str(self.root / "work" / "own.txt")])
        (self.root / "work" / "inner").mkdir()
        apart = str(self.root / "work" / "apart.txt")
        self.stand.file("work/apart.txt", b"own", OPEN)  # It takes nothing from above.
        heirs = self.host.heirs(work)
        self.assertEqual(sorted(heirs), below)
        self.host.allow(work, lists[0])
        self.assertEqual(self.host.unapplied(work, lists[0], heirs), [])
        self.assertEqual(sorted(self.host.heirs(work)), below)
        # Another list was asked for than the one that is in force.
        self.assertEqual(sorted(self.host.unapplied(work, lists[1], heirs)), [work, *below])
        # An entry for the directory alone is passed on to nothing.
        alone = f"D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;;FR;;;{sids[1]})"
        self.host.allow(work, alone)
        self.assertEqual(self.host.unapplied(work, alone, heirs), [])
        self.assertEqual(self.host.unapplied(work, lists[0], heirs)[0], work)
        # What took entries from above before the call, and has a list of its own after it.
        self.assertEqual(self.host.unapplied(work, alone, [*heirs, apart]), [apart])

    def test_the_stand_goes_on_only_with_what_another_look_shows(self):
        """RB-83. Somebody holds the directory with the right to delete it.

        `hold` says why that matters: Windows may then set the list of the directory alone.
        Whatever this Windows does, the stand goes on only if `icacls` shows the new entry on
        the file below.
        """
        sid = "S-1-5-21-1-2-3-1236"  # Nobody has it, so `icacls` shows it as it is.
        wanted = f"D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FR;;;{sid})"
        work, below = str(self.root / "work"), str(self.root / "work" / "own.txt")

        def lists():
            with self.system.File(below, 0x00020080, 7, 3) as held:
                have, inherits = self.system.access_list(held.raw)
            return [(kind, flags, hex(rights), who.hex()) for kind, flags, rights, who
                    in have], inherits
        before, stopped = lists(), ""
        with self.host.take(work):
            try:
                self.stand.grant(work, wanted)
            except stand.Failure as failure:
                stopped = str(failure)
        shown = subprocess.run(["icacls", below], capture_output=True, text=True,
                               check=True).stdout
        seen = {"stopped": stopped, "icacls": shown, "before": before, "after": lists()}
        if sid in shown:
            self.assertEqual(stopped, "", seen)
        else:
            self.assertRegex(stopped, r"Windows did not set the rights of .*work|"
                                      r"are not in force on .*own\.txt", seen)

    def test_every_directory_above_a_new_object_is_held(self):
        self.stand.directory("work/inner", OPEN[4:])
        real, seen = self.host.make_file, []

        def make(path, sddl):
            for place in (self.root / "work", self.root / "work" / "inner"):
                try:
                    os.rename(place, self.base / "moved")
                except PermissionError:
                    seen.append(place.name)
            return real(path, sddl)
        with patch.object(self.host, "make_file", make):
            self.stand.file("work/inner/new.txt", b"synthetic")
        self.assertEqual(seen, ["work", "inner"])
        self.assertEqual((self.root / "work/inner/new.txt").read_bytes(), b"synthetic")

    def test_an_open_stand_cannot_be_replaced(self):
        for path in (self.root, self.root / stand.NAME):
            with self.assertRaises(PermissionError):
                os.rename(path, self.base / "moved")

    def test_a_new_file_cannot_be_replaced_while_it_is_open(self):
        """So Windows cannot put its own picture of an account there."""
        path = self.base / "picture.dat"
        with self.host.make_file(str(path), "O:BA") as file:
            file.write(b"synthetic")
            for action in (path.unlink, lambda: os.replace(self.outside / "papers.txt", path),
                           lambda: path.write_bytes(b"other")):
                with self.assertRaises(PermissionError):
                    action()
        self.assertEqual(self.host.look(str(path)).number, file.info.number)
        self.assertEqual(path.read_bytes(), b"synthetic")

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

    @unittest.skipUnless(PROGRAMS, "needs the built programs")
    def test_the_search_finds_names_and_owners_and_enters_no_link(self):
        import _winapi
        sid, mark = "S-1-5-21-1-2-3-4321", "abcdabcd"
        program = self.root / "bin" / "pvb-search.exe"
        program.parent.mkdir()
        shutil.copyfile(Path(PROGRAMS, program.name), program)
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

    def test_a_file_in_use_is_a_gap_unless_windows_keeps_it(self):
        """The same error for a file of Windows and for one of a program."""
        look, program = self.host.look, os.path.join(os.environ["ProgramFiles"], "locked.txt")
        paging = os.environ["SystemDrive"] + "\\pagefile.sys"
        names = self.host.names

        def refuse(path):
            if path in (program, paging):
                raise PermissionError(13, "in use", path, 32)
            return look(path)

        def more(place):
            return sorted({*names(place), *(os.path.basename(path) for path in (program, paging)
                                            if os.path.dirname(path) == place)})
        with patch.object(self.host, "look", refuse), patch.object(self.host, "names", more):
            seen = self.host.facts()
        self.assertEqual(seen.gaps.keys(), {program})
        self.assertIn(f"file {paging}", seen.found)
        self.assertNotIn(f"file {program}", seen.found)

    def test_what_the_access_probe_leaves_is_found(self):
        import winreg
        from access import windows
        name, value = f"{stand.PROBE}test-{os.getpid()}", "synthetic"
        path, own = f"Software\\{name}", windows.own_sid()

        def left():
            return subprocess.run(
                [sys.executable, "-B", str(STREAM / "windows" / "leftovers.py"), name],
                env={**os.environ, "PYTHONPATH": str(STREAM)}, capture_output=True, text=True,
                check=True).stdout.strip()
        self.assertEqual((left(), self.host.keys(own, name)), ("nothing left", {}))
        with winreg.CreateKey(winreg.HKEY_CURRENT_USER, path) as key:
            self.addCleanup(winreg.DeleteKey, winreg.HKEY_CURRENT_USER, path)
            self.assertEqual(self.host.keys(own, name), {name: None})
            winreg.SetValueEx(key, "value", 0, winreg.REG_SZ, value)
        self.assertEqual(left(), "left: the registry key")
        self.assertEqual(self.host.keys(own, name), {name: common.digest(value)})
        self.assertEqual(self.host.facts().found[f"HKU\\{own}\\{path}"], common.digest(value))
        windows.credential_write(name, value)
        self.addCleanup(windows.credential_delete, name)
        self.assertEqual(left(), "left: the registry key, the credential")

    def test_the_registry_file_of_an_account(self):
        from access import windows
        own = self.host.registry_file(windows.own_sid())
        self.assertEqual(os.path.basename(own).casefold(), "ntuser.dat")
        self.assertTrue(self.host.in_use(own))
        self.assertFalse(self.host.in_use(str(self.outside / "papers.txt")))
        self.assertIsNone(self.host.registry_file("S-1-5-21-1-2-3-4321"))

    def test_the_logs_are_named_in_the_registry_file(self):
        place = self.host.default_profile
        with self.host.take(os.path.join(place, "NTUSER.DAT")) as file:
            names = stand.log_names("NTUSER.DAT", file.read())
        self.assertEqual(len(names), 3)
        self.assertLessEqual({name.casefold() for name in names},
                             {name.casefold() for name in os.listdir(place)})

    def test_a_changed_head_names_no_log(self):
        """RB-77, on a head that Windows wrote: the checksum covers the number of the logs."""
        with self.host.take(os.path.join(self.host.default_profile, "NTUSER.DAT")) as file:
            data = bytearray(file.read())
        self.assertTrue(stand.sound_head(bytes(data)))
        self.assertIsNone(stand.log_names("NTUSER.DAT", bytes(data[:stand.HEAD - 1])))
        data[148:164] = bytes(16)
        self.assertIsNone(stand.log_names("NTUSER.DAT", bytes(data)))

    def test_an_entry_in_the_list_of_profiles(self):
        """RB-78, on the registry of Windows: no key, a key without a path, a key with one."""
        import winreg
        name = f"Software\\{stand.PROBE}test-{os.getpid()}"
        hive = winreg.HKEY_CURRENT_USER
        self.assertIsNone(stand.registered(winreg, hive, name))
        winreg.CreateKey(hive, name).Close()
        self.addCleanup(winreg.DeleteKey, hive, name)
        self.assertEqual(stand.registered(winreg, hive, name), "")
        with winreg.OpenKey(hive, name, 0, winreg.KEY_SET_VALUE) as key:
            winreg.SetValueEx(key, "ProfileImagePath", 0, winreg.REG_DWORD, 7)
            self.assertEqual(stand.registered(winreg, hive, name), "")
            winreg.SetValueEx(key, "ProfileImagePath", 0, winreg.REG_EXPAND_SZ, r"%TEMP%\x")
        self.assertEqual(stand.registered(winreg, hive, name), r"%TEMP%\x")
        self.assertIsNone(self.host.profile("S-1-5-21-1-2-3-4321"))
        self.assertTrue(self.host.profile(self.system.token_user(self.own_token())))

    def own_token(self):
        raw = self.system.P()
        self.system.advapi32.OpenProcessToken(self.system.kernel32.GetCurrentProcess(), 0x8,
                                              self.system.ctypes.byref(raw))
        self.addCleanup(self.system.kernel32.CloseHandle, raw)
        return raw

    def test_a_directory_that_cannot_be_read_does_not_stay_open(self):
        place = self.base / "place"
        place.mkdir()
        with self.host.take(str(place)) as held, self.assertRaises(OSError):
            held.read()
        with self.host.take(str(place)) as held:
            held.remove()
        self.assertFalse(place.exists())

    def test_a_sign_in_is_known_while_it_lasts(self):
        own = windows_session(self.system)
        self.assertTrue(self.host.signed_in(own))
        self.assertFalse(self.host.signed_in("ff" * 8))

    def test_the_snapshot_sees_what_windows_has(self):
        seen = self.host.facts()
        for what in ("service EventLog", r"HKU\S-1-5-18"):
            self.assertIn(what, seen.found)
        # The built-in administrator may have any name, but always this number.
        users = [sid for what, sid in seen.found.items() if what.startswith("user ")]
        administrator = next(sid for sid in users if sid.endswith("-500"))
        self.assertTrue(any(administrator in members for what, members in seen.found.items()
                            if what.startswith("members of ")))
        self.assertEqual(seen.gaps, {})


if __name__ == "__main__":
    unittest.main()
