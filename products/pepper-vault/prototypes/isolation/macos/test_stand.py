"""The parts of the boundary stand that do not need macOS, above all its removal."""
import contextlib
from fnmatch import fnmatch
import io
import json
import os
from pathlib import Path
import plistlib
import re
import shlex
import shutil
import subprocess
import sys
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

from macos import boundary, snapshot, stand
from access.common import DENIED, GRANTED, INCONCLUSIVE

OWNER = 501


class FakeHost(stand.Host):
    """An imaginary Mac. The files are real, in a temporary directory."""

    def __init__(self, base):
        self.root, self.daemons = base / "PvBoundaryStand", base / "LaunchDaemons"
        self.folders = base / "folders"
        self.shared = (base / "tmp", base / "missing")
        self.shared[0].mkdir()
        self.daemons.mkdir()
        (self.folders / "zz").mkdir(parents=True)
        self.records = {kind: {name: {"GeneratedUID": f"SYSTEM-{name}", number: value}
                               for name, value in known.items()}
                        for kind, number, known in (
                            ("Users", "UniqueID", {"root": "0", "somebody": str(OWNER)}),
                            ("Groups", "PrimaryGroupID", {"wheel": "0", "staff": "20"}))}
        self.jobs, self.running, self.killed = set(), {900: OWNER}, []
        self.owners, self.calls, self.fail_at = {}, 0, None
        self.extra_groups, self.password_works = set(), False
        self.closed, self.vaults = set(), set()  # Directories that find cannot read.
        self.pause, self.exit_code, self.restarts, self.late = 0, None, [], []

    def step(self):
        """Every change of the system counts, so that a test can fail each one in turn."""
        self.calls += 1
        if self.calls == self.fail_at:
            raise stand.Failure("injected")

    def run(self, *command, **options):
        """The commands of the snapshot. Everything else has its own replacement here."""
        answer = subprocess.CompletedProcess(command, 0, "", "")
        if command[0] == "/usr/bin/find":
            answer.stdout, answer.stderr = self.find(*command[2:])
            answer.returncode = int(bool(answer.stderr))
        elif command[0] not in ("/usr/bin/dscl", "/bin/ps", "/bin/launchctl"):
            raise AssertionError(f"unexpected command {command}")
        return answer

    def find(self, place, *arguments):
        """Know the expressions that the snapshot uses, with the imaginary owners."""
        known = {number for kind in ("Users", "Groups") for number in self.accounts(kind).values()}
        first, last = 0, 99
        if arguments[0] == "-maxdepth":
            last = int(arguments[1])
        elif arguments[0] == "-mindepth":
            first = int(arguments[1])
        words = arguments[arguments.index("(") + 1:arguments.index(")")]
        tests = shlex.join(words).replace("'", "").split(" -o ")

        def fits(path, test):
            option, _, value = test.partition(" ")
            return {"-uid": lambda: self.owner(path) == int(value), "-gid": lambda: False,
                    "-iname": lambda: fnmatch(path.name.lower(), value),
                    "-nouser": lambda: self.owner(path) not in known,
                    "-nogroup": lambda: False}[option]()
        found, errors = [], []
        for path in (Path(place), *sorted(Path(place).rglob("*"))):
            level = len(path.relative_to(place).parts)
            if str(path) in self.closed and level <= last:
                errors.append(f"find: {path}: Operation not permitted")
            if any(str(above) in self.closed for above in path.parents):
                continue
            if first <= level <= last and any(fits(path, test) for test in tests):
                found.append(str(path))
        return "".join(f"{path}\n" for path in found), "".join(f"{text}\n" for text in errors)

    def vault(self, path):
        return path in self.vaults

    def numbers(self, path):
        return {self.owner(path)}

    def own(self, target, uid, gid):
        self.step()
        if not isinstance(target, int):
            self.owners[Path(target)] = uid

    def owner(self, path):
        while path not in self.owners and path != path.parent:
            path = path.parent
        return self.owners.get(path, 0)

    def kill(self, pid):
        self.killed.append(pid)
        owner = self.running.pop(pid)
        if self.restarts:
            self.running[self.restarts.pop()] = owner

    def accounts(self, kind):
        number = {"Users": "UniqueID", "Groups": "PrimaryGroupID"}[kind]
        return {name: int(record.get(number, -1)) for name, record in self.records[kind].items()}

    def guid(self, kind, name):
        return self.records[kind].get(name, {}).get("GeneratedUID")

    def set_record(self, kind, name, key, value):
        self.step()
        self.records[kind].setdefault(name, {})[key] = value

    def delete_record(self, kind, name):
        self.step()
        del self.records[kind][name]

    def groups_of(self, name):
        return {name, "everyone"} | self.extra_groups

    def empty_password_works(self, name):
        return self.password_works

    def processes(self, uid):
        found = [pid for pid, owner in self.running.items() if owner == uid]
        if not found and self.late:
            self.running[self.late.pop()] = uid  # Seen only by the next look.
        return found

    def loaded(self, target):
        return target in self.jobs

    def ended(self, target):
        return self.exit_code

    def end_helpers(self, uid):
        self.step()

    def load(self, plist):
        self.step()
        self.jobs.add("system/" + plistlib.loads(plist.read_bytes())["Label"])

    def unload(self, target):
        self.step()
        self.jobs.discard(target)

    def requirement(self, program):
        return f'identifier "{program.name}" and cdhash H"{"0" * 40}"'

    def state(self):
        files = sorted(str(path) for place in (self.root.parent,) for path in place.rglob("*"))
        return json.dumps([self.records, sorted(self.jobs), sorted(self.running), files])


def complete(hosted, sandbox):
    """All records of a run in which every result is the usual one."""
    records = []
    for name in boundary.probes.REQUIRED["macos-boundary" if sandbox else "macos-boundary-owner"]:
        control = name.endswith("-control")
        name = name.removesuffix("-control")
        decision = ("BLOCKED" if name in boundary.INTERFACE and hosted else
                    "PASS" if control else boundary.FINDINGS.get(name, "PASS"))
        wanted = GRANTED if control else "nothing left" if name == "removal" else DENIED
        with patch.object(boundary.common, "runner", return_value=None):
            records.append(boundary.record(name, "imaginary", wanted, wanted, decision, "",
                                           (0, 0)))
    return records


class StandCase(unittest.TestCase):
    def setUp(self):
        temporary = TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        base = Path(temporary.name).resolve()
        self.build = base / "build"
        for source in stand.PROGRAMS.values():
            for mode in ("open", "closed"):
                path = self.build / source.format(mode=mode)
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(f"{mode} {source}".encode())
        (base / "mac").mkdir()
        self.host = FakeHost(base / "mac")
        self.before = self.host.state()
        self.stand = stand.Stand(self.host)
        fast = patch.object(stand.os, "fsync")  # Nothing here has to survive a power cut.
        fast.start()
        self.addCleanup(fast.stop)

    def install(self, mode="closed", **options):
        self.stand.install(self.build, mode, OWNER, **options)

    def remove(self):
        return stand.Stand(self.host).remove()  # A new process knows only the journal.

    def assert_clean(self):
        self.assertEqual(self.host.state(), self.before)


class InstallTests(StandCase):
    def test_install_and_remove(self):
        for mode in ("closed", "open"):
            with self.subTest(mode=mode):
                self.install(mode)
                self.assertNotEqual(self.host.state(), self.before)
                self.assertEqual(self.remove(), [])
                self.assert_clean()

    def test_open_stand_has_no_accounts(self):
        self.install("open")
        self.assertEqual(json.loads(self.stand.journal_path.read_text())["accounts"], {})
        settings = plistlib.loads((self.host.root / "config.plist").read_bytes())
        self.assertEqual((settings["Checks"], settings["Agent"], settings["Service"]),
                         (False, OWNER, OWNER))

    def test_protected_settings(self):
        self.install()
        settings = plistlib.loads((self.host.root / "config.plist").read_bytes())
        self.assertIs(settings["Checks"], True)
        self.assertEqual(len({settings["Agent"], settings["Service"], OWNER}), 3)
        job = plistlib.loads(self.stand.daemon.read_bytes())
        self.assertEqual(job["UserName"], stand.SERVICE_USER)
        for name in (stand.SERVICE_USER, stand.AGENT_USER):
            self.assertEqual(self.host.records["Users"][name]["Password"], "*")

    def test_forged_service_keeps_the_genuine_requirement(self):
        self.install(forged_service=True)
        self.assertEqual((self.host.root / "bin/service").read_bytes(), b"open {mode}/service")
        self.assertEqual(self.remove(), [])
        self.assert_clean()

    def test_every_failure_is_undone(self):
        self.install()
        steps = self.host.calls
        self.remove()
        self.assertGreater(steps, 30)
        for step in range(1, steps + 1):
            with self.subTest(step=step):
                self.host.calls, self.host.fail_at = 0, step
                with self.assertRaisesRegex(stand.Failure, "injected"):
                    self.install()
                self.host.fail_at = None
                self.assert_clean()

    def test_killed_installation_can_be_removed(self):
        """Without any clean-up of its own, as after SIGKILL."""
        for step in range(1, 40):
            with self.subTest(step=step):
                self.host.calls, self.host.fail_at = 0, step
                with patch.object(stand.Stand, "remove", return_value=[]), \
                        self.assertRaises(stand.Failure):
                    self.install()
                self.host.fail_at = None
                self.assertEqual(self.remove(), [])
                self.assert_clean()

    def test_a_part_of_a_file_does_not_stay(self):
        path = self.host.root.parent / "part"
        with patch.object(Path, "chmod", side_effect=OSError(28, "")), self.assertRaises(OSError):
            stand.Stand.create(path, b"x", 0o600)
        self.assertFalse(path.exists())

    def test_names_that_exist_are_never_taken_over(self):
        def record(kind, name):
            return lambda: self.host.records[kind].update({name: {"GeneratedUID": "OTHER"}})
        for occupy in (lambda: self.host.root.mkdir(), lambda: self.stand.daemon.write_text("x"),
                       lambda: self.host.jobs.add("system/" + stand.SERVICE_LABEL),
                       record("Users", stand.AGENT_USER), record("Groups", stand.SERVICE_USER)):
            self.setUp()
            occupy()
            occupied = self.host.state()
            with self.assertRaisesRegex(stand.Failure, "Already there"):
                self.install()
            self.assertEqual(self.host.state(), occupied)

    def test_unsafe_accounts_are_refused(self):
        self.host.extra_groups = {"staff"}
        with self.assertRaisesRegex(stand.Failure, "staff"):
            self.install()
        self.assert_clean()
        self.host.extra_groups, self.host.password_works = set(), True
        with self.assertRaisesRegex(stand.Failure, "without a password"):
            self.install()
        self.assert_clean()

    def test_root_is_not_an_owner(self):
        with self.assertRaises(stand.Failure):
            self.stand.install(self.build, "closed", 0)
        self.assert_clean()


class RemovalTests(StandCase):
    def accounts(self):
        return json.loads(self.stand.journal_path.read_text())["accounts"]

    def test_only_processes_of_the_stand_end(self):
        self.install()
        number = self.accounts()[stand.AGENT_USER]["number"]
        self.host.running[901] = number
        self.assertEqual(self.remove(), [])
        self.assertEqual(self.host.killed, [901])
        self.assert_clean()

    def test_processes_of_others_are_refused(self):
        self.install()
        for uid in (0, OWNER, os.getuid(), 12345):
            with self.assertRaises(stand.Failure):
                self.stand.end_processes(uid)
        self.assertEqual(self.host.killed, [])

    def test_a_restarted_helper_ends_too(self):
        self.install()
        self.host.running[901] = self.accounts()[stand.AGENT_USER]["number"]
        self.host.restarts, self.host.late = [903, 902], [904]
        self.assertEqual(self.remove(), [])
        self.assertEqual(sorted(self.host.killed), [901, 902, 903, 904])
        self.assert_clean()

    def test_a_wrong_journal_does_not_end_processes_of_the_owner(self):
        self.install()
        account = self.stand.journal["accounts"][stand.AGENT_USER]
        for change in ({"number": OWNER}, {"number": os.getuid()}, {"Users": "OTHER"}):
            with self.subTest(change=change), patch.dict(account, change):
                number = account["number"]
                with patch.dict(self.host.running, {901: number}), \
                        self.assertRaises(stand.Failure):
                    self.stand.end_processes(number)
        self.assertEqual(self.host.killed, [])

    def test_an_account_made_by_someone_else_stays(self):
        self.install()
        self.host.records["Users"][stand.AGENT_USER]["GeneratedUID"] = "OTHER"
        self.host.running[901] = self.accounts()[stand.AGENT_USER]["number"]
        problems = self.remove()
        self.assertTrue(any("not the stand's own record" in text for text in problems), problems)
        self.assertEqual(self.host.killed, [])
        self.assertIn(stand.AGENT_USER, self.host.records["Users"])
        self.assertNotIn(stand.SERVICE_USER, self.host.records["Users"])

    def test_foreign_files_stay_and_removal_can_be_repeated(self):
        for name, mode in (("owner/letter.txt", "closed"), ("bin/letter.txt", "open"),
                           ("letter.txt", "closed")):
            with self.subTest(name=name):
                self.setUp()
                self.install(mode)
                letter = self.host.root / name
                letter.write_bytes(b"of a person")
                permissions = letter.parent.stat().st_mode
                self.assertRegex(" ".join(self.remove()), "not from the stand, it stays")
                self.assertTrue(self.stand.journal_path.exists())
                self.assertEqual(letter.read_bytes(), b"of a person")
                self.assertEqual(letter.parent.stat().st_mode, permissions)
                letter.unlink()
                self.assertEqual(self.remove(), [])
                self.assert_clean()

    def test_an_edited_file_stays(self):
        self.install()
        note = self.host.root / "owner/note.bin"
        note.write_bytes(b"edited by a person")
        self.assertTrue(any("was changed" in text for text in self.remove()))
        self.assertEqual(note.read_bytes(), b"edited by a person")

    def test_an_edited_daemon_stays(self):
        self.install()
        self.stand.daemon.write_text("edited")
        self.assertTrue(any("changed by someone else" in text for text in self.remove()))
        self.assertEqual(self.stand.daemon.read_text(), "edited")

    def test_files_of_others_in_the_home_of_an_account(self):
        self.install()
        letter = self.host.root / "agent/letter.txt"
        letter.write_bytes(b"of a person")
        self.host.owners[letter] = OWNER
        self.assertTrue(any("another account" in text for text in self.remove()))
        self.assertEqual(letter.read_bytes(), b"of a person")
        self.assertIn(stand.AGENT_USER, self.host.records["Users"])  # It still owns files.

    def test_what_the_agent_left_goes(self):
        self.install()
        number = self.accounts()[stand.AGENT_USER]["number"]
        (self.host.root / "agent/cache/deep").mkdir(parents=True)
        (self.host.root / "agent/cache/deep/file").write_bytes(b"x")
        places = self.host.folders / "zz", self.host.shared[0]
        for place in places:
            for name, uid in (("agent", number), ("somebody", OWNER)):
                (place / name).mkdir()
                (place / name / "file").write_bytes(b"x")
                self.host.owners[place / name] = uid
        link = places[1] / "link"
        link.symlink_to(places[1] / "somebody")
        self.host.owners[link] = number
        self.assertEqual(self.remove(), [])
        for place in places:
            self.assertEqual([path.name for path in place.iterdir()], ["somebody"])
            self.assertTrue((place / "somebody/file").exists())

    def test_files_of_others_in_a_shared_directory_of_the_agent(self):
        self.install()
        path = self.host.shared[0] / "agent"
        path.mkdir()
        self.host.owners[path] = self.accounts()[stand.AGENT_USER]["number"]
        (path / "letter.txt").write_bytes(b"of a person")
        self.host.owners[path / "letter.txt"] = OWNER
        self.assertTrue(any("another account" in text for text in self.remove()))
        self.assertTrue((path / "letter.txt").exists())
        self.assertIn(stand.AGENT_USER, self.host.records["Users"])

    def test_one_failure_does_not_stop_the_others(self):
        self.install()
        self.host.calls = 0
        self.remove()
        steps = self.host.calls
        for step in range(1, steps + 1):
            with self.subTest(step=step):
                self.install()
                self.host.calls, self.host.fail_at = 0, step
                self.assertTrue(self.remove())
                self.host.fail_at = None
                self.assertTrue(self.stand.journal_path.exists())
                self.assertEqual(self.remove(), [])
                self.assert_clean()

    def test_a_used_number_is_never_taken(self):
        """F-1. A removed account left a file, and its number is free again."""
        users, groups = stand.NUMBERS[stand.AGENT_USER], stand.NUMBERS[stand.SERVICE_USER]
        old = (self.host.shared[0] / "letter.txt", self.host.folders / "zz/old",
               self.host.shared[0] / "somebody/deep/letter.txt")
        for number, path in enumerate(old, users[0]):
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(b"of a person")
            self.host.owners[path] = number
        self.host.owners[self.host.shared[0] / "service.txt"] = groups[0]
        (self.host.shared[0] / "service.txt").write_bytes(b"of a person")
        self.host.running[950] = users[3]  # A process without an account.
        self.install()
        accounts = self.accounts()
        self.assertEqual(accounts[stand.AGENT_USER]["number"], users[4])
        self.assertEqual(accounts[stand.SERVICE_USER]["number"], groups[1])
        self.assertEqual(self.remove(), [])
        for path in old:
            self.assertEqual(path.read_bytes(), b"of a person")
        self.assertEqual(self.host.killed, [])

    def test_no_free_number(self):
        with patch.object(self.host, "numbers", lambda path: set(range(1000))), \
                self.assertRaisesRegex(stand.Failure, "No free number"):
            self.install()
        self.assert_clean()

    def test_an_unsearched_directory_proves_nothing(self):
        """F-1. What could not be searched before the installation is not cleaned after it."""
        place = self.host.shared[0]
        for closed in (place, place / "agent", self.host.folders / "zz"):
            with self.subTest(closed=closed.name):
                walk = os.walk

                def blind(top, onerror):
                    for path, directories, files in walk(top):
                        if Path(path) == closed or closed in Path(path).parents:
                            onerror(PermissionError(1, "", str(closed)))
                            return
                        yield path, directories, files
                closed.mkdir(exist_ok=True)
                with patch.object(stand.os, "walk", blind):
                    self.install()
                path = closed if closed.name == "agent" else closed / "old"
                path.mkdir(exist_ok=True)
                self.host.owners[path] = self.accounts()[stand.AGENT_USER]["number"]
                problems = " ".join(self.remove())
                self.assertIn(f"{path} may be older than the stand", problems)
                self.assertTrue(path.exists())
                self.assertIn(stand.AGENT_USER, self.host.records["Users"])
                path.rmdir()
                self.assertEqual(self.remove(), [])

    def test_a_place_that_cannot_be_cleaned_is_named(self):
        self.install()
        opened = os.open

        def refuse(path, *arguments, **options):
            if path == self.host.shared[0]:
                raise PermissionError(1, "Operation not permitted")
            return opened(path, *arguments, **options)
        with patch.object(stand.os, "open", refuse):
            self.assertIn(f"{self.host.shared[0]} cannot be searched", " ".join(self.remove()))
        self.assertEqual(self.remove(), [])
        self.assert_clean()

    def test_files_of_an_account_that_was_taken_over_stay(self):
        self.install()
        path = self.host.shared[0] / "letter.txt"
        path.write_bytes(b"of a person")
        self.host.owners[path] = self.accounts()[stand.AGENT_USER]["number"]
        home = self.host.root / "agent/letter.txt"
        home.write_bytes(b"of a person")
        self.host.records["Users"][stand.AGENT_USER]["GeneratedUID"] = "OTHER"
        problems = " ".join(self.remove())
        for letter in (path, home):
            self.assertIn(str(letter), problems)
            self.assertEqual(letter.read_bytes(), b"of a person")

    def test_only_what_the_agent_wrote_goes_from_its_directories(self):
        """Its own files go. Each one of root or of a person stays and is named."""
        self.install()
        number = self.accounts()[stand.AGENT_USER]["number"]
        shared = self.host.shared[0] / "agent"
        letters = []
        for place in (shared, self.host.root / "agent"):
            (place / "deep").mkdir(parents=True)
            self.host.owners[place] = number
            (place / "deep/own").write_bytes(b"x")
            for name, uid in (("root.txt", 0), ("deep/person.txt", OWNER)):
                letters.append(place / name)
                letters[-1].write_bytes(b"of a person")
                self.host.owners[letters[-1]] = uid
        modes = [path.parent.stat().st_mode for path in letters]
        problems = " ".join(self.remove())
        for letter, mode in zip(letters, modes):
            self.assertIn(f"{letter} belongs to another account, it stays", problems)
            self.assertEqual(letter.read_bytes(), b"of a person")
            self.assertEqual(letter.parent.stat().st_mode, mode)
        self.assertFalse((shared / "deep/own").exists())
        for letter in letters:
            letter.unlink()
        self.assertEqual(self.remove(), [])
        self.assert_clean()

    def test_without_a_journal_nothing_goes(self):
        """F-2. The names alone prove nothing, whoever made these objects."""
        for names in (("config.plist",), ("agent.plist", "journal.new"), ("bin/service",), ()):
            with self.subTest(names=names):
                self.setUp()
                for name in names:
                    path = self.host.root / name
                    path.parent.mkdir(parents=True, exist_ok=True)
                    path.write_bytes(b"of a person")
                self.host.root.mkdir(exist_ok=True)
                self.stand.daemon.write_bytes(b"of a person")
                self.host.records["Users"][stand.AGENT_USER] = {"GeneratedUID": "OTHER"}
                self.host.jobs.add("system/" + stand.SERVICE_LABEL)
                before = self.host.state()
                problems = " ".join(self.remove())
                self.assertEqual(self.host.state(), before)
                for path in (self.host.root, self.stand.daemon, f"Users/{stand.AGENT_USER}",
                             stand.SERVICE_LABEL,
                             *(self.host.root / name.split("/")[0] for name in names)):
                    self.assertIn(f"{path}: no journal proves", problems)

    def test_a_changed_file_of_the_stand_stays(self):
        """F-2. The digest counts for every file, the settings and the secrets included."""
        for name in ("config.plist", "bin/client", "service/secret.bin", "service/service.key",
                     "owner/note.bin"):
            with self.subTest(name=name):
                self.setUp()
                self.install()
                path = self.host.root / name
                path.write_bytes(b"edited by a person")
                self.assertIn(f"{path} was changed, it stays", " ".join(self.remove()))
                self.assertEqual(path.read_bytes(), b"edited by a person")
                self.assertTrue(self.stand.journal_path.exists())
                path.unlink()
                self.assertEqual(self.remove(), [])
                self.assert_clean()

    def test_files_with_the_names_of_the_agent_job_stay(self):
        """F-2. The stand wrote none of these, only the names are the same."""
        for name in ("agent.plist", "journal.new", "io/out", "io/notes.txt"):
            with self.subTest(name=name):
                self.setUp()
                self.install()
                path = self.host.root / name
                path.write_bytes(b"of a person")
                if name != "io/notes.txt":  # Nor does the next command overwrite it.
                    with self.assertRaisesRegex(stand.Failure, "it stays"):
                        self.stand.execute(["true"], "/", 0.1)
                self.assertRegex(" ".join(self.remove()), f"{path} .*it stays")
                self.assertEqual(path.read_bytes(), b"of a person")

    def test_neither_the_owner_nor_a_seal_alone_is_enough(self):
        """F-2. Another name in the output directory, and the draft of another stand."""
        self.install()
        notes, draft = self.host.root / "io/notes.txt", self.host.root / "journal.new"
        notes.write_bytes(b"of a person")
        self.host.owners[notes] = self.accounts()[stand.AGENT_USER]["number"]
        draft.write_bytes(stand.sealed({**self.stand.journal, "id": "OTHER"}))
        problems = " ".join(self.remove())
        for path in (notes, draft):
            self.assertRegex(problems, f"{path} .*it stays")
            self.assertTrue(path.exists())

    def test_a_killed_command_or_draft_can_be_removed(self):
        """The same names with proof: the digest, the owner and the seal."""
        self.install()
        with patch.object(self.host, "load", side_effect=KeyboardInterrupt), \
                patch.object(Path, "unlink"), self.assertRaises(KeyboardInterrupt):
            self.stand.execute(["true"], "/", 1)
        names = ["agent.plist", *stand.OUTPUT]
        self.assertTrue(all((self.host.root / name).exists() for name in names))
        shutil.copy(self.stand.journal_path, self.host.root / "journal.new")
        self.assertEqual(self.remove(), [])
        self.assert_clean()

    def test_a_changed_journal_proves_nothing(self):
        self.install()
        path = self.stand.journal_path
        for data in (path.read_bytes().replace(b"closed", b"opened"), path.read_bytes()[:-9],
                     b"[]", b"{}"):
            path.write_bytes(data)
            before = self.host.state()
            with self.assertRaisesRegex(stand.Failure, "proves nothing"):
                self.remove()
            self.assertEqual(self.host.state(), before)

    def test_nothing_installed(self):
        with self.assertRaisesRegex(stand.Failure, "not installed"):
            self.remove()


class AgentTests(StandCase):
    def run_agent(self, *command):
        """Play launchd: run the job at once and leave a process behind."""
        def load(plist):
            FakeHost.load(self.host, plist)
            self.job = plistlib.loads(plist.read_bytes())
            answer = subprocess.run(self.job["ProgramArguments"], capture_output=True)
            Path(self.job["StandardOutPath"]).write_bytes(answer.stdout)
            Path(self.job["StandardErrorPath"]).write_bytes(answer.stderr)
            self.host.running[901] = self.host.accounts("Users")[stand.AGENT_USER]
        with patch.object(self.host, "load", load):
            return self.stand.execute(command, "/", 5)

    def test_output_code_and_leftovers(self):
        self.install()
        installed = self.host.state()
        code, output, errors = self.run_agent("sh", "-c", 'echo "$1"; echo bad >&2; exit 7', "sh",
                                              "two words; $HOME")
        self.assertEqual((code, output, errors), (7, b"two words; $HOME\n", b"bad\n"))
        self.assertEqual(self.job["UserName"], stand.AGENT_USER)
        self.assertIs(self.job["SessionCreate"], True)
        self.assertEqual(self.host.killed, [901])
        self.assertEqual(self.host.state(), installed)

    def test_timeout_ends_the_job(self):
        self.install()
        with self.assertRaisesRegex(stand.Failure, "did not finish"):
            self.stand.execute(["true"], "/", 0.2)
        self.assertNotIn("system/" + stand.AGENT_LABEL, self.host.jobs)

    def test_a_job_that_never_ran_is_reported_at_once(self):
        self.install()
        self.host.exit_code = "78: EX_CONFIG"
        with self.assertRaisesRegex(stand.Failure, "EX_CONFIG"):
            self.stand.execute(["true"], "/", 60)

    def test_the_open_stand_has_no_agent(self):
        self.install("open")
        with self.assertRaisesRegex(stand.Failure, "no agent"):
            self.stand.execute(["true"], "/", 1)


class HostTests(unittest.TestCase):
    """An error of a tool is not the answer that something is missing."""

    def host(self, code, text, users=""):
        class Host(stand.Host):
            def run(self, *command, **options):
                if "-list" in command:
                    return subprocess.CompletedProcess(command, 0, users, "")
                return subprocess.CompletedProcess(command, code, text if not code else "",
                                                   text if code else "")
        return Host()

    def test_launchd(self):
        self.assertTrue(self.host(0, "state = running").loaded("system/x"))
        for code, text in ((113, ""), (3, 'Could not find service "x" in domain for system')):
            self.assertFalse(self.host(code, text).loaded("system/x"))
        with self.assertRaisesRegex(stand.Failure, "did not tell"):
            self.host(5, "Input/output error").loaded("system/x")

    def test_the_directory_service(self):
        self.assertEqual(self.host(0, "GeneratedUID: AB-1").guid("Users", "x"), "AB-1")
        for code, text, users in ((0, "No such key: GeneratedUID", "x 700"),
                                  (56, "DS Error: -14136 (eDSRecordNotFound)", "x 700"),
                                  (1, "other", "y 701")):
            self.assertIsNone(self.host(code, text, users).guid("Users", "x"))
        with self.assertRaisesRegex(stand.Failure, "cannot read Users/x"):
            self.host(1, "other", "x 700").guid("Users", "x")


class ProcedureTests(StandCase):
    """The documented procedure of the owner as a whole, on the imaginary Mac.

    F-3, F-4, F-5: the commands and names are those of the document.
    """
    TEXT = (Path(__file__).parents[1] / "docs/macos-owner-run.md").read_text(encoding="utf-8")

    def setUp(self):
        super().setUp()
        base = self.host.root.parent
        self.home, private = base / "home", self.host.folders / "td/person/T"
        self.work = private / "tmp.AbCdEf"
        self.home.mkdir()
        self.work.mkdir(parents=True)
        self.host.owners.update({self.home: OWNER, self.host.folders / "td/person": OWNER})
        self.before = self.host.state()
        load = FakeHost.load

        def launchd(plist):
            load(self.host, plist)
            job = plistlib.loads(plist.read_bytes())
            if job["Label"] == stand.AGENT_LABEL:
                self.assertEqual(job["WorkingDirectory"], "/")  # It may enter no other for sure.
                number = self.host.accounts("Users")[stand.AGENT_USER]
                with open(job["StandardOutPath"], "wb") as output:
                    subprocess.run(job["ProgramArguments"], stdout=output)
                self.host.running[901] = number
                trace = self.host.shared[0] / "trace"
                trace.write_bytes(b"x")
                self.host.owners[trace] = number
        for patched in (
                patch.object(self.host, "load", launchd),
                patch.object(stand, "Host", lambda: self.host),
                patch.object(snapshot, "VOLUME", str(base)),
                patch.object(snapshot, "PLACES", {str(self.host.daemons): 9}),
                patch.object(sys, "platform", "darwin"),
                patch.object(os, "geteuid", lambda: 0),
                patch.object(stand.signal, "signal"),
                patch.dict(os.environ, {"SUDO_UID": str(OWNER)})):
            patched.start()
            self.addCleanup(patched.stop)

    def blocks(self, title):
        section = self.TEXT.split(f"\n## {title}\n")[1].split("\n## ")[0]
        return [line for block in re.findall(r"```bash\n(.*?)```", section, re.S)
                for line in block.splitlines()]

    def python(self, module, *arguments):
        """`python3 -m MODULE` as root."""
        program = {"macos.stand": stand, "macos.snapshot": snapshot}[module]
        output, errors = (io.TextIOWrapper(io.BytesIO(), encoding="utf-8", write_through=True)
                          for _ in range(2))
        with patch.object(sys, "argv", [module, *map(str, arguments)]), \
                contextlib.redirect_stdout(output), contextlib.redirect_stderr(errors):
            code = program.main()
        return subprocess.CompletedProcess(arguments, code or 0, *(
            stream.buffer.getvalue().decode() for stream in (output, errors)))

    def by_hand(self, title):
        """Interpret the lines of a section. An unknown one fails, so none is left out."""
        values, answers = {}, {}
        for line in self.blocks(title):
            words = shlex.split(line)
            words = [re.sub(r"\$(\w+)", lambda match: values[match[1]], word) for word in words]
            if line == "work=$(mktemp -d)":
                values["work"] = str(self.work)
            elif words[:2] == ["bash", "macos/build"]:
                shutil.copytree(self.build, words[2])
            elif match := re.fullmatch(r"(\w+)=\$\(id -u (\w+)\)", line):
                values[match[1]] = str(self.host.accounts("Users")[match[2]])
            elif words[:4] == ["sudo", "python3", "-B", "-m"]:
                answers[" ".join(words[4:6])] = self.python(*words[4:])
            elif words[:2] == ["rm", "-rf"] and words[2:] == [str(self.work)]:
                shutil.rmtree(self.work)
            else:
                self.fail(f"unknown command in the document: {line}")
        return answers

    def test_by_hand(self):
        answers = self.by_hand("Install and remove by hand")
        self.assertEqual({name: answer.returncode for name, answer in answers.items()},
                         dict.fromkeys(("macos.snapshot take", "macos.stand install",
                                        "macos.stand exec", "macos.stand remove",
                                        "macos.snapshot compare"), 0))
        self.assertIn("uid=", answers["macos.stand exec"].stdout)
        self.assertIn("are the same", answers["macos.snapshot compare"].stdout)
        self.assertFalse(self.work.exists())
        self.work.mkdir()
        self.assert_clean()

    def test_after_an_interruption(self):
        self.install()
        self.assertEqual(self.by_hand("After an interrupted run")
                         ["macos.stand remove"].returncode, 0)
        self.assert_clean()

    def owner_run(self, during=lambda: None):
        """Play `macos/run` with the documented directory. Return its error, output and files."""
        line, = self.blocks("Run")
        command, script, target = line.split()
        self.assertEqual((command, script, target[:2]), ("bash", "macos/run", "~/"))
        output, case = self.home / target[2:], self
        self.assertFalse(any(fnmatch(output.name, name) for name in snapshot.NAMES))

        def run(*command, check=True, cwd=None, **options):
            command = [str(part) for part in command]
            if command[0] == "sudo":
                with patch.object(Path, "cwd", return_value=Path(cwd or os.getcwd())):
                    answer = self.python(*command[len(boundary.SUDO):])
            else:
                self.assertEqual(command[:2], ["/usr/bin/id", "-u"])
                answer = subprocess.CompletedProcess(
                    command, 0, str(self.host.accounts("Users")[command[2]]), "")
            if check and answer.returncode:
                raise SystemExit(f"{command[-1]} ended with {answer.returncode}")
            return answer

        def measure(self):
            with self.installed("closed"):
                case.assertIn("uid=", self.as_agent("closed", "/usr/bin/id"))
                during()
            self.records += [item for item in complete(False, False)
                             if item["test"] != "isolation/removal"]
        text, error = io.StringIO(), None
        with patch.object(boundary, "run", run), \
                patch.object(boundary.Measurement, "measure", measure), \
                patch.object(boundary.common, "runner", return_value=None), \
                patch.object(boundary.common, "elevated", return_value=False), \
                patch.object(boundary.native, "developer_mode", return_value=True, create=True), \
                patch.object(boundary.probes, "validate"), \
                patch.object(sys, "argv", ["boundary", "--build", str(self.build), "--tools",
                                           str(self.build), "--output", str(output)]), \
                contextlib.redirect_stdout(text):
            try:
                boundary.main()
            except SystemExit as stop:
                error = stop
        self.assertEqual(sorted(path.name for path in output.iterdir()),
                         ["runs.json", "table.md"])
        records = json.loads((output / "runs.json").read_text())
        shutil.rmtree(output)
        return error, text.getvalue(), {item["test"]: item for item in records}

    def test_a_clean_run_succeeds(self):
        """All 48 records of a personal Mac, and nothing left."""
        error, text, records = self.owner_run()
        self.assertIsNone(error, text)
        self.assertEqual(records["isolation/removal"]["decision"], "PASS")
        self.assertNotIn("differ from", text)
        self.assert_clean()

    def test_what_is_older_than_the_stand_is_no_leftover(self):
        """F-4, F-1: earlier results with a name like the stand, a file of a removed account."""
        (self.home / "pv-boundary-results").mkdir()
        old = self.home / "old.txt"
        old.write_bytes(b"of a person")
        self.host.owners[old] = stand.NUMBERS[stand.AGENT_USER][0]
        error, text, _ = self.owner_run()
        self.assertIsNone(error, text)
        self.assertIn(f"older than the stand: {self.home}/pv-boundary-results", text)
        self.assertEqual(old.read_bytes(), b"of a person")

    def test_a_leftover_ends_with_an_error(self):
        error, text, records = self.owner_run(
            lambda: (self.home / "pvboundary.log").write_text("x"))
        self.assertIn("not proven", str(error))
        self.assertIn(f"file: {self.home}/pvboundary.log", text)
        self.assertEqual(records["isolation/removal"]["decision"], "FAIL")

    def test_an_incomplete_search_ends_with_an_error(self):
        """F-5. Without Full Disk Access. A data vault alone is only noted."""
        closed = self.home / "closed"
        closed.mkdir()
        self.host.closed = {str(closed)}
        error, text, records = self.owner_run()
        self.assertIn("not proven", str(error))
        self.assertIn(f"Not searched: {closed}", text)
        self.assertEqual(records["isolation/removal"]["decision"], "BLOCKED")
        self.assertNotIn(str(closed), json.dumps(records))
        self.host.vaults = {str(closed)}
        error, text, records = self.owner_run()
        self.assertIsNone(error, text)
        self.assertIn(f"closed to the stand as well: {closed}", text)
        self.assertEqual(records["isolation/removal"]["decision"], "PASS")

    def test_the_snapshot_never_overwrites(self):
        target = self.home / "file"
        target.write_bytes(b"of a person")
        with self.assertRaises(SystemExit):
            self.python("macos.snapshot", "take", target)
        self.assertEqual(target.read_bytes(), b"of a person")


class ResultTests(unittest.TestCase):
    def test_only_the_exact_refusal_counts(self):
        for text, outcome in (("none", GRANTED), ("refused: user", DENIED),
                              ("closed", INCONCLUSIVE),
                              ("no answer", INCONCLUSIVE), ("refused: code -1", INCONCLUSIVE),
                              ("refused: verb", INCONCLUSIVE)):
            self.assertEqual(boundary.answer_outcome(text, ("none",), "refused: user"), outcome)

    def test_a_refusal_needs_a_working_target(self):
        answers = {"service-file-read": (DENIED, "x")}
        for confirmed, outcome in (({"service-file-read": True}, DENIED), ({}, INCONCLUSIVE),
                                   ({"service-file-read": False}, INCONCLUSIVE)):
            self.assertEqual(boundary.settle(answers, confirmed, None, False)
                             ["service-file-read"][0], outcome)

    def test_hosted_interface_answers_never_count(self):
        for name in boundary.INTERFACE:
            for outcome in (GRANTED, DENIED):
                settled = boundary.settle({name: (outcome, "x")}, {name: True}, "F19", True)
                self.assertEqual(settled[name][0], INCONCLUSIVE)

    def test_an_uncounted_key_proves_nothing(self):
        for keys, outcome in ((None, INCONCLUSIVE), ("F19", GRANTED)):
            settled = boundary.settle({"window-input": (GRANTED, "x")}, {}, keys, False)
            self.assertEqual(settled["window-input"][0], outcome)

    def test_held_needs_a_successful_control(self):
        for without, protected, verdict in (
                (GRANTED, DENIED, "held"), (DENIED, DENIED, "not shown"),
                (INCONCLUSIVE, DENIED, "not shown"), (GRANTED, INCONCLUSIVE, "not shown"),
                (GRANTED, GRANTED, "not held"), (INCONCLUSIVE, GRANTED, "not held")):
            self.assertEqual(boundary.verdict(without, protected), verdict)

    def test_unexpected_probe_output(self):
        self.assertEqual(boundary.parse_probe("a\tdenied\tx\ty\n"), {"a": (DENIED, "x\ty")})
        for text in ("a\tdenied\tx\na\tdenied\tx\n", "a\tmaybe\tx\n"):
            with self.assertRaises(SystemExit):
                boundary.parse_probe(text)

    def test_the_result_list_is_complete_and_exact(self):
        for hosted, sandbox, count in ((True, True, 54), (True, False, 48), (False, False, 48)):
            records = complete(hosted, sandbox)
            with self.subTest(hosted=hosted, sandbox=sandbox):
                self.assertEqual(len(records), count)
                self.assertEqual(boundary.check(records, hosted, sandbox), {})
                with self.assertRaises(SystemExit):  # Neither list passes for the other.
                    boundary.check(records, hosted, not sandbox)
                for index, item in enumerate(records):
                    before, after = records[:index], records[index + 1:]
                    with self.assertRaises(SystemExit):
                        boundary.check(before + after, hosted, sandbox)
                    other = {**item, "decision": "FAIL" if item["decision"] != "FAIL" else "PASS"}
                    self.assertTrue(boundary.check([*before, other, *after], hosted, sandbox))

    def test_the_lists_differ_by_the_sandbox_only(self):
        hosted, owner = (boundary.probes.REQUIRED[name]
                         for name in ("macos-boundary", "macos-boundary-owner"))
        self.assertEqual([name for name in hosted if not name.startswith("sandbox-")], owner)


class SnapshotTests(unittest.TestCase):
    def test_differences(self):
        before = {"users": {"a": 1}, "files": ["x", "y"]}
        self.assertEqual(snapshot.differences(before, before), [])
        found = snapshot.differences(before, {"users": {"a": 2}, "files": ["x", "z"]})
        self.assertEqual(len(found), 4)

    def test_depth(self):
        with TemporaryDirectory() as temporary:
            (Path(temporary) / "a/b/c").mkdir(parents=True)
            names = [Path(path).name for path in snapshot.listing(temporary, 2)[0]]
            self.assertEqual(sorted(names), ["a", "b"])


    @unittest.skipIf(sys.platform == "win32", "find")
    def test_every_level_is_searched_once(self):
        with TemporaryDirectory() as temporary:
            names = ["pvboundary_0", "a/pvboundary_1", "a/b/pvboundary_2", "a/b/c/d/PvBoundary_3"]
            for name in names:
                (Path(temporary) / name).mkdir(parents=True)

            class Host(stand.Host):
                def run(self, *command, **options):
                    # GNU find has -xdev in place of -x.
                    command = [command[0], *command[2:3], "-xdev", *command[3:]]
                    return subprocess.run(command, capture_output=True, text=True)

                def loaded(self, target):
                    return False
            found, lost = snapshot.traces(Host(), [], [temporary])
        self.assertEqual(sorted(found), sorted(f"file: {temporary}/{name}" for name in names))
        self.assertEqual(lost, set())

    def test_an_incomplete_search_is_noticed(self):
        """F-5. Only a file that is gone is no gap."""
        cases = (("find: /a/b: Permission denied\n", 1, {"/a/b"}),
                 ("find: /a: b: Operation not permitted\n", 1, {"/a: b"}),
                 ("find: /a/b: No such file or directory\n", 1, set()),
                 ("find: fts_read: Input/output error\n", 1, {"/a"}),
                 ("", 1, {"/a"}), ("", -9, {"/a"}), ("", 0, set()))
        for errors, code, wanted in cases:
            with self.subTest(errors=errors, code=code):
                answer = subprocess.CompletedProcess([], code, "", errors)
                self.assertEqual(snapshot.failures("/a", answer), wanted)

        class Slow(stand.Host):
            def run(self, *command, **options):
                raise subprocess.TimeoutExpired(command, 1)
        with TemporaryDirectory() as temporary:
            self.assertEqual(snapshot.search(Slow(), ["-print"], [temporary]), ([], {temporary}))

    @unittest.skipIf(sys.platform == "win32" or not hasattr(os, "geteuid") or not os.geteuid(),
                     "needs file modes that hold")
    def test_a_closed_directory_is_noticed(self):
        with TemporaryDirectory() as temporary:
            closed = Path(temporary) / "closed"
            closed.mkdir(mode=0)
            self.assertEqual(snapshot.listing(temporary, 9), ([str(closed)], [str(closed)]))
            self.assertEqual(snapshot.second_level(temporary), ([], [str(closed)]))
            closed.chmod(0o700)


class CommandTests(unittest.TestCase):
    def test_a_command_with_options_reaches_the_agent(self):
        seen = []
        with patch.object(sys, "platform", "darwin"), \
                patch.object(stand.os, "geteuid", return_value=0), \
                patch.object(stand.signal, "signal"), \
                patch.object(stand.Stand, "execute",
                             lambda self, command, *_: seen.extend(command) or (5, b"", b"")), \
                patch.object(sys, "argv", ["stand", "exec", "--", "tool", "-B", "--x", "y"]):
            self.assertEqual(stand.main(), 5)
        self.assertEqual(seen, ["tool", "-B", "--x", "y"])


if __name__ == "__main__":
    unittest.main()
