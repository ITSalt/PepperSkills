"""The parts of the boundary stand that do not need macOS, above all its removal."""
import atexit
import contextlib
from fnmatch import fnmatch
import functools
import io
import json
import multiprocessing
import os
from pathlib import Path
import pickle
import plistlib
import re
import shlex
import shutil
import subprocess
import sys
import time
import tempfile
from tempfile import TemporaryDirectory
from types import SimpleNamespace
import unittest
from unittest.mock import patch

import proof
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
        self.jobs, self.running, self.killed = {}, {900: OWNER}, []
        self.owners, self.calls, self.fail_at = {}, 0, None
        self.extra_groups, self.password_works = set(), False
        self.closed, self.vaults = set(), set()  # Directories that nobody can read.
        self.mounts, self.older = set(), set()  # Other volumes. What is older than the stand.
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
        self.assert_depth(arguments[:2])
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
            if level and self.device(path.parent) != self.device(Path(place)):
                continue
            if str(path) in self.closed:
                errors.append(f"find: {path}: Operation not permitted")
            if any(str(above) in self.closed for above in path.parents):
                continue
            if level and any(fits(path, test) for test in tests):
                found.append(str(path))
        return "".join(f"{path}\n" for path in found), "".join(f"{text}\n" for text in errors)

    @staticmethod
    def assert_depth(arguments):
        if arguments != ("-mindepth", "1"):
            raise AssertionError(f"unexpected depth {arguments}")

    def vault(self, path):
        return str(path) in self.vaults

    def look(self, path, at=None):
        info = os.lstat(path) if at is None else os.lstat(Path(path).name, dir_fd=at)
        return SimpleNamespace(st_mode=info.st_mode, st_dev=self.device(Path(path)),
                               st_ino=info.st_ino, st_uid=self.owner(Path(path)), st_gid=0,
                               st_birthtime=1 if Path(path) in self.older else 2)

    def device(self, path):
        """The volume that a path is on. An imaginary one is named after its mount point."""
        return next((str(place) for place in (path, *path.parents) if place in self.mounts), "")

    def entries(self, directory):
        if str(directory) not in self.closed:
            return super().entries(directory)
        seen = stand.Seen()
        self.miss(seen, directory, "Operation not permitted")
        return seen

    def own(self, target, uid, gid, path=None):
        self.step()
        if path is not None or not isinstance(target, int):
            self.owners[Path(path or target)] = uid

    def identity(self, descriptor, path=None):
        return [self.device(Path(path)), os.fstat(descriptor).st_ino]

    def owner(self, path):
        while path not in self.owners and path != path.parent:
            path = path.parent
        return self.owners.get(path, 0)

    def kill(self, pid):
        self.killed.append(pid)
        owner = self.running.pop(pid)
        if self.restarts:
            self.running[self.restarts.pop()] = owner

    def values(self, kind, key):
        return {name: record.get(key) for name, record in self.records[kind].items()}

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

    def job(self, target):
        return self.jobs.get(target)

    def ended(self, target):
        return self.exit_code

    def end_helpers(self, uid):
        self.step()

    def load(self, plist):
        self.step()
        self.jobs["system/" + plistlib.loads(plist.read_bytes())["Label"]] = str(plist)

    def unload(self, target):
        self.step()
        self.jobs.pop(target, None)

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


@functools.cache
def job_program():
    """The real `bin/job`, built once. The tests let the job of the agent run to its end."""
    compiler = shutil.which("cc")
    if compiler is None:
        raise RuntimeError("these tests need a C compiler for macos/native/job.c")
    directory = TemporaryDirectory()
    atexit.register(directory.cleanup)
    program = Path(directory.name) / "job"
    subprocess.run([compiler, "-Wall", "-Wextra", "-Werror", "-O1", "-o", program,
                    Path(stand.__file__).with_name("native") / "job.c"], check=True)
    return program.read_bytes()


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
        (self.build / stand.PROGRAMS["job"]).write_bytes(job_program())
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

    def draft(self, **other):
        """A draft of the journal as a killed process leaves it.

        Complete, and with the volume and number of the file that holds it, as the stand
        writes every version of its journal.
        """
        path = self.host.root / "journal.new"
        path.touch()
        path.write_bytes(stand.sealed({**self.stand.journal, **other,
                                       "self": proof.mark(os.lstat(path))}))
        return path

    @staticmethod
    def copied(path):
        """Move a file aside and put a copy with the same bytes under its name.

        Another file with another number. Moved and not deleted: Linux would give the number
        of a deleted file to the next one. Return where the file of the stand is now.
        """
        aside = path.with_name(path.name + ".aside")
        path.rename(aside)
        shutil.copy2(aside, path)
        return aside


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
        with patch.object(stand.os, "fchmod", side_effect=OSError(28, "")), \
                self.assertRaises(OSError):
            stand.Stand.create(path, b"x", 0o600)
        self.assertFalse(path.exists())

    def test_rights_and_owner_go_to_the_file_that_was_made(self):
        """RB-63, the same for files: not to whatever has the name a moment later."""
        self.install("open")
        path, aside, seen = self.host.root / "bin/more", self.host.root / "bin/aside", []

        def swap(descriptor):
            path.rename(aside)
            path.write_bytes(b"of a person")
            path.chmod(0o600)
            seen.append(os.fstat(descriptor).st_ino)
        stand.Stand.create(path, b"x", 0o755, swap)
        self.assertEqual(seen, [aside.stat().st_ino])
        self.assertEqual((aside.stat().st_mode & 0o777, path.stat().st_mode & 0o777),
                         (0o755, 0o600))

    def test_names_that_exist_are_never_taken_over(self):
        def record(kind, name):
            return lambda: self.host.records[kind].update({name: {"GeneratedUID": "OTHER"}})
        for occupy in (lambda: self.host.root.mkdir(), lambda: self.stand.daemon.write_text("x"),
                       lambda: self.host.jobs.update({"system/" + stand.SERVICE_LABEL: "/x"}),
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

    def test_a_restarted_helper_ends_too(self):
        self.install()
        self.host.running[901] = self.accounts()[stand.AGENT_USER]["number"]
        self.host.restarts, self.host.late = [903, 902], [904]
        self.assertEqual(self.remove(), [])
        self.assertEqual(sorted(self.host.killed), [901, 902, 903, 904])
        self.assert_clean()

    def test_processes_of_others_are_refused(self):
        self.install()
        name, record = stand.AGENT_USER, self.host.records["Users"][stand.AGENT_USER]
        account = self.stand.journal["accounts"][name]
        for number in (0, OWNER, os.getuid(), 12345):  # Both agree, but it cannot be right.
            with patch.dict(account, {"number": number}), \
                    patch.dict(record, {"UniqueID": str(number)}), \
                    patch.dict(self.host.running, {901: number}), \
                    self.assertRaises(stand.Failure):
                self.stand.end_processes(name)
        self.assertEqual(self.host.killed, [])

    def test_an_account_made_by_someone_else_stays(self):
        self.install()
        self.host.records["Users"][stand.AGENT_USER]["GeneratedUID"] = "OTHER"
        self.host.running[901] = self.accounts()[stand.AGENT_USER]["number"]
        # A file with the number of the agent, where the removal deletes by that number.
        left = self.host.shared[0] / "left.bin"
        left.parent.mkdir(parents=True, exist_ok=True)
        left.write_bytes(b"synthetic")
        self.host.owners[left] = self.accounts()[stand.AGENT_USER]["number"]
        problems = self.remove()
        self.assertIn("no longer the only account", " ".join(problems))
        self.assertEqual(self.host.killed, [])
        self.assertIn(stand.AGENT_USER, self.host.records["Users"])
        # The number is compared with the record of the journal right before it is used:
        # held by another record, it proves nothing about a file.
        self.assertEqual(left.read_bytes(), b"synthetic")
        self.assertIn(stand.SERVICE_USER, self.host.records["Users"])  # Accounts go last.

    def test_a_number_that_belongs_to_someone_else_proves_nothing(self):
        """F-7. The account got another number, or a second one has the same."""
        agent, letters = stand.AGENT_USER, []

        def renumber(number):
            self.host.records["Users"][agent]["UniqueID"] = "799"
            self.host.records["Users"]["new"] = {"GeneratedUID": "NEW", "UniqueID": str(number)}

        def double(number):
            self.host.records["Users"]["new"] = {"GeneratedUID": "NEW", "UniqueID": str(number)}

        def rename(number):
            self.host.records["Users"]["new"] = self.host.records["Users"].pop(agent)
        for change in (renumber, double, rename):
            with self.subTest(change=change.__name__):
                self.setUp()
                self.install()
                number = self.accounts()[agent]["number"]
                change(number)
                letters = [self.host.shared[0] / "letter.txt", self.host.folders / "zz/letter.txt",
                           self.host.root / "agent/letter.txt"]
                for letter in letters:
                    letter.write_bytes(b"of a person")
                    self.host.owners[letter] = number
                self.host.running[901] = number
                with self.assertRaisesRegex(stand.Failure, "no agent account"):
                    self.stand.execute(["true"], "/", 0.1)
                records = json.dumps(self.host.records)
                problems = " ".join(self.remove())
                for letter in letters:
                    self.assertIn(str(letter), problems)
                    self.assertEqual(letter.read_bytes(), b"of a person")
                self.assertIn("no longer the only account", problems)
                self.assertEqual(self.host.killed, [])
                self.assertEqual(json.dumps(self.host.records), records)
                self.assertTrue(self.stand.journal_path.exists())

    def test_the_number_is_checked_right_before_each_use(self):
        """F-7. Someone else gets it while the removal is under way."""
        self.install()
        number = self.accounts()[stand.AGENT_USER]["number"]
        self.host.running[901] = number

        def change(uid):
            if uid == number:
                self.host.records["Users"]["new"] = {"GeneratedUID": "NEW", "UniqueID": str(uid)}
        with patch.object(self.host, "end_helpers", change):
            self.assertIn("its processes stay", " ".join(self.remove()))
        self.assertEqual(self.host.killed, [])

    def test_a_group_with_another_number_stays(self):
        self.install()
        self.host.records["Groups"][stand.AGENT_USER]["PrimaryGroupID"] = "799"
        self.assertIn("not the stand's own record any more", " ".join(self.remove()))
        self.assertIn(stand.AGENT_USER, self.host.records["Groups"])

    def test_a_job_that_the_stand_did_not_start_keeps_running(self):
        """F-11. A label is no proof. The open stand never has a job of the agent."""
        agent, service = (f"system/{label}" for label in (stand.AGENT_LABEL, stand.SERVICE_LABEL))
        for mode, target, definition in (("open", agent, "/other.plist"),
                                         ("closed", agent, "/other.plist"),
                                         ("closed", service, "/other.plist")):
            with self.subTest(mode=mode, target=target):
                self.setUp()
                self.install(mode)
                self.host.jobs[target] = definition
                problems = " ".join(self.remove())
                self.assertIn(f"{target} is not the job of this stand", problems)
                self.assertEqual(self.host.jobs[target], definition)
                self.assertEqual(self.stand.daemon.exists(), target == service)
                self.host.jobs.pop(target)
                self.assertEqual(self.remove(), [])

    def test_a_job_with_a_changed_definition_keeps_running(self):
        self.install()
        self.stand.daemon.write_text("edited")
        self.assertIn("it keeps running", " ".join(self.remove()))
        self.assertIn("system/" + stand.SERVICE_LABEL, self.host.jobs)

    def test_an_interrupted_measurement_is_named(self):
        """F-10. The directory of the owner with the results of the agent in it."""
        for announced in (True, False):
            with self.subTest(announced=announced):
                self.setUp()
                self.install()
                place = self.host.shared[0] / "pv-measurement"
                if announced:
                    self.stand.expect([place])
                    self.assertEqual(stand.Stand(self.host).load()["expected"],
                                     {str(place): None})
                result = place / "shared/results/runs.json"
                result.parent.mkdir(parents=True)
                result.write_bytes(b"synthetic")
                self.host.owners[place] = OWNER
                self.host.owners[result.parent] = self.accounts()[stand.AGENT_USER]["number"]
                problems = self.remove()
                self.assertIn(str(result), " ".join(problems))
                self.assertEqual(announced, "data of an interrupted measurement: "
                                 f"{place}, it stays. {stand.SEND}" in problems)
                self.assertTrue(self.stand.journal_path.exists())
                self.assertIn(stand.AGENT_USER, self.host.records["Users"])
                shutil.rmtree(place)
                self.assertEqual(self.remove(), [])
                self.assert_clean()

    def test_removal_clears_an_interrupted_measurement_by_its_list(self):
        """What the measurement noted goes. The rest is named for the owner to send on."""
        self.install()
        place = self.host.shared[0] / "pv-measurement"
        self.stand.expect([place])
        with self.assertRaisesRegex(stand.Failure, "was announced before"):
            self.stand.expect([place])
        with self.assertRaisesRegex(stand.Failure, "was not announced"):
            self.stand.expect([place.with_name("pv-other")], [[1, 2], [1, 3]])
        with proof.Directory.new(place) as made:
            made.listed()
            known = [made.mark, made.files[proof.LIST]]
            self.stand.expect([place], known)
            with self.assertRaisesRegex(stand.Failure, "noted already"):
                self.stand.expect([place], known)
            made.create("output.txt", b"synthetic")
            with made.directory("shared"):
                pass
        self.host.owners[place] = OWNER
        # The probe was still running when the run was killed: nobody noted its results.
        result = place / "shared/results/runs.json"
        result.parent.mkdir()
        result.write_bytes(b"synthetic")
        problems = self.remove()
        self.assertIn(f"data of an interrupted measurement: {result.parent} is not on the list "
                      f"of what the stand made here. It stays. {stand.SEND}", problems)
        self.assertEqual(sorted(path.relative_to(place).as_posix() for path in place.rglob("*")),
                         [proof.LIST, "shared", "shared/results", "shared/results/runs.json"])
        self.assertTrue(self.stand.journal_path.exists())
        # Another directory under the name, with a list of its own that is whole: not this one.
        aside = place.with_name("pv-aside")
        place.rename(aside)
        with proof.Directory.new(place) as other:
            other.listed().create("papers.txt", b"of a person")
        self.host.owners[place] = OWNER
        problems = " ".join(self.remove())
        self.assertIn(f"{place} is not the directory that was reported", problems)
        self.assertEqual((place / "papers.txt").read_bytes(), b"of a person")
        shutil.rmtree(place)
        aside.rename(place)
        shutil.rmtree(result.parent)
        self.assertEqual(self.remove(), [])
        self.assertFalse(place.exists())
        self.assert_clean()

    def test_a_copy_of_a_file_of_the_stand_is_not_the_file_of_the_stand(self):
        """F-10. The same bytes under the name, in another file, before removal starts.

        The journal has the volume and number of every file from its creation. What the
        stand made is where it was moved to, and the copy stays.
        """
        for name in ("owner/note.bin", "config.plist", "bin/client"):
            with self.subTest(name=name):
                self.setUp()
                self.install()
                path = self.host.root / name
                aside = self.copied(path)
                self.host.owners[path] = self.host.owner(aside)
                problems = " ".join(self.remove())
                self.assertIn(f"{path} is not the file that the stand made, it stays", problems)
                self.assertEqual(path.read_bytes(), aside.read_bytes())
                self.assertTrue(self.stand.journal_path.exists())
                # The person puts the file of the stand back. Then nothing is left.
                aside.replace(path)
                self.assertEqual(self.remove(), [])
                self.assert_clean()

    def test_a_copy_of_a_job_definition_is_not_the_one_of_the_stand(self):
        """F-10. The definition of the service, and that of a command of the agent."""
        self.install()
        aside = self.copied(self.stand.daemon)
        problems = self.remove()
        # A job with a definition that the stand did not write is not the job of the stand.
        self.assertIn(f"service: system/{stand.SERVICE_LABEL} is not the job of this stand, it "
                      f"keeps running. Its definition stays: {self.stand.daemon}", problems)
        self.assertEqual(self.stand.daemon.read_bytes(), aside.read_bytes())
        self.host.jobs.clear()  # Somebody stops it. The file is still not the stand's own.
        self.assertIn(f"{self.stand.daemon}: not the file that the stand made, it stays",
                      self.remove())
        self.assertEqual(self.stand.daemon.read_bytes(), aside.read_bytes())
        aside.replace(self.stand.daemon)
        self.assertEqual(self.remove(), [])
        self.assert_clean()
        self.setUp()
        self.install()
        with patch.object(self.host, "load", side_effect=KeyboardInterrupt), \
                patch.object(stand.Stand, "discard"), self.assertRaises(KeyboardInterrupt):
            self.stand.execute(["true"], "/", 1)
        plist = self.host.root / "agent.plist"
        aside = self.copied(plist)
        with self.assertRaisesRegex(stand.Failure, "is not the file that the stand made"):
            stand.Stand(self.host).execute(["true"], "/", 1)  # No command replaces it.
        self.assertIn(f"{plist} is not the file that the stand made, it stays",
                      " ".join(self.remove()))
        self.assertEqual(plist.read_bytes(), aside.read_bytes())

    def test_a_copy_of_the_journal_proves_nothing(self):
        """F-10. Every version of the journal names its own volume and number."""
        self.install()
        path = self.stand.journal_path
        aside = self.copied(path)
        before = self.host.state()
        for action in (self.remove, lambda: stand.Stand(self.host).confirm(),
                       lambda: stand.Stand(self.host).expect(["/x"]),
                       lambda: stand.Stand(self.host).execute(["true"], "/", 1)):
            with self.assertRaisesRegex(stand.Failure, "is a copy and proves nothing. Nothing "
                                                       "was done"):
                action()
        # Nor does the process that wrote the journal replace the copy with a new version.
        with self.assertRaisesRegex(stand.Failure, "is not the journal of this stand. It "
                                                   "stays as it is"):
            self.stand.save()
        self.assertEqual(self.host.state(), before)
        self.assertEqual(path.read_bytes(), aside.read_bytes())
        aside.replace(path)
        self.assertEqual(self.remove(), [])
        self.assert_clean()

    def test_a_file_that_was_announced_but_not_noted_stays(self):
        """F-10. A kill between the creation of a file and the note of its number."""
        self.install()
        journal = stand.unsealed(self.stand.journal_path.read_bytes())
        journal["files"]["owner/note.bin"]["mark"] = journal["daemon"]["mark"] = None
        self.stand.journal_path.write_bytes(stand.sealed(journal))
        self.host.jobs.clear()  # The service was never started either.
        problems = " ".join(self.remove())
        # Each line names the path of its object right before these words, for the guide.
        for path in (self.host.root / "owner/note.bin", self.stand.daemon):
            self.assertIn(f"{path} stays. The journal announced it", problems)
            self.assertTrue(path.exists())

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

    def swapped(self, path):
        """Patch the reading of a file: right after the stand read `path`, another file with
        the same bytes has its name. Only the number of the file tells the two apart."""
        read, done = stand.Stand.read, []

        def look(descriptor):
            data = read(descriptor)
            with contextlib.suppress(FileNotFoundError):
                if not done and os.path.samestat(os.fstat(descriptor), os.lstat(path)):
                    done.append(path)
                    path.unlink()
                    path.write_bytes(data)
            return data
        return patch.object(stand.Stand, "read", staticmethod(look)), done

    def test_a_file_that_is_replaced_during_the_look_stays(self):
        """The proof was read from one file. Another one under its name is not deleted."""
        cases = {"owner/note.bin": "note.bin was replaced while the stand looked at it, it stays",
                 "config.plist": "config.plist was replaced while the stand looked at it, it "
                                 "stays",
                 "journal.json": "journal.json is not the journal of this stand any more. It "
                                 "stays"}
        for name, reason in cases.items():
            with self.subTest(name=name):
                self.setUp()
                self.install()
                path = self.host.root / name
                patched, done = self.swapped(path)
                with patched:
                    problems = self.remove()
                self.assertEqual(done, [path])
                self.assertTrue(any(reason in text for text in problems), problems)
                self.assertTrue(path.exists())
                self.doCleanups()

    def test_a_daemon_that_is_replaced_during_the_look_stays(self):
        self.install()
        self.host.jobs.clear()
        patched, done = self.swapped(self.stand.daemon)
        with patched:
            problems = self.remove()
        self.assertEqual(done, [self.stand.daemon])
        self.assertTrue(any("replaced while the stand looked at it, it stays" in text
                            for text in problems), problems)
        self.assertTrue(self.stand.daemon.exists())

    def test_a_draft_that_is_replaced_during_the_look_stays(self):
        self.install()
        self.stand.load()
        draft = self.draft()
        unsealed, done = stand.unsealed, []

        def look(data):
            if not done and draft.exists():
                done.append(draft)
                draft.unlink()
                draft.write_bytes(data)
            return unsealed(data)
        with patch.object(stand, "unsealed", look), \
                self.assertRaisesRegex(stand.Failure, "journal.new was replaced while the "
                                                      "stand looked at it, it stays"):
            self.stand.save()
        self.assertTrue(draft.exists())

    def test_another_file_under_the_name_of_the_journal_is_not_replaced(self):
        """The journal is replaced as a whole. What it replaces has to be the journal."""
        self.install()
        self.stand.load()
        journal = self.stand.journal_path
        kept = journal.read_bytes()
        for data in (b"of a person", stand.sealed({**self.stand.journal, "id": "another"})):
            with self.subTest(data=data[:12]):
                journal.unlink()
                journal.write_bytes(data)
                with self.assertRaisesRegex(stand.Failure, "is not the journal of this stand. "
                                                           "It stays as it is"):
                    self.stand.save()
                self.assertEqual(journal.read_bytes(), data)
                self.assertFalse((self.host.root / "journal.new").exists())
        # The same bytes in another file: taken over while the new journal was written.
        self.setUp()
        self.install()
        self.stand.load()
        journal = self.stand.journal_path
        kept, create = journal.read_bytes(), self.stand.create

        def written(path, *arguments, **options):
            made = create(path, *arguments, **options)
            journal.rename(journal.with_name("aside.json"))
            journal.write_bytes(kept)
            return made
        with patch.object(self.stand, "create", written), \
                self.assertRaisesRegex(stand.Failure, "was replaced while the stand wrote it. "
                                                      "Both stay as they are"):
            self.stand.save()
        self.assertEqual(journal.read_bytes(), kept)

    def test_a_directory_that_is_replaced_after_it_was_emptied_stays(self):
        """What the agent left in a place of the system: the name goes only with its directory."""
        self.install()
        number = self.accounts()[stand.AGENT_USER]["number"]
        place = self.host.folders / "zz" / "agent"
        place.mkdir()
        (place / "file").write_bytes(b"x")
        self.host.owners[place] = number
        aside, unlink, done = self.host.folders / "zz" / "aside", os.unlink, []

        def emptied(name, *, dir_fd=None):
            unlink(name, dir_fd=dir_fd)
            if not done and name == "file" and not (place / "file").exists():
                done.append(name)
                place.rename(aside)
                place.mkdir()
                (place / "letter.txt").write_bytes(b"of a person")
        with patch.object(stand.os, "unlink", emptied):
            problems = self.remove()
        self.assertEqual(done, ["file"])
        self.assertTrue(any(f"{place} is not the directory that was emptied any more, it stays"
                            in text for text in problems), problems)
        self.assertEqual((place / "letter.txt").read_bytes(), b"of a person")

    def test_a_failed_installation_removes_only_the_directory_that_it_made(self):
        root, aside = self.host.root, self.host.root.with_name("aside")

        def taken_over():
            root.rename(aside)
            root.mkdir()
            raise stand.Failure("stopped by the test")
        with patch.object(self.stand, "save", taken_over), self.assertRaises(stand.Failure):
            self.install()
        self.assertTrue(root.is_dir())
        self.assertTrue(aside.is_dir())
        # The control: its own directory goes.
        root.rmdir()
        aside.rmdir()

        def stopped():
            raise stand.Failure("stopped by the test")
        with patch.object(self.stand, "save", stopped), self.assertRaises(stand.Failure):
            self.install()
        self.assertFalse(root.exists())

    def test_an_edited_daemon_stays(self):
        self.install()
        self.stand.daemon.write_text("edited")
        self.host.jobs.clear()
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
        with patch.dict(stand.NUMBERS, {stand.AGENT_USER: range(OWNER, OWNER + 1)}), \
                self.assertRaisesRegex(stand.Failure, "No free number"):
            self.install()
        self.assert_clean()

    def test_an_unsearched_directory_proves_nothing(self):
        """F-1. What could not be searched before the installation is not cleaned after it."""
        place = self.host.shared[0]
        for closed in (place, place / "agent", self.host.folders / "zz"):
            with self.subTest(closed=closed.name):
                closed.mkdir(exist_ok=True)
                self.host.closed = {str(closed)}
                self.install()
                self.host.closed = set()
                path = closed if closed.name == "agent" else closed / "old"
                path.mkdir(exist_ok=True)
                self.host.owners[path] = self.accounts()[stand.AGENT_USER]["number"]
                problems = " ".join(self.remove())
                self.assertRegex(problems, f"{path} .*it stays")
                self.assertTrue(path.exists())
                self.assertIn(stand.AGENT_USER, self.host.records["Users"])
                path.rmdir()
                self.assertEqual(self.remove(), [])

    def test_a_place_that_cannot_be_cleaned_is_named(self):
        self.install()
        self.host.closed = {str(self.host.shared[0])}
        self.assertIn(f"{self.host.shared[0]} cannot be searched", " ".join(self.remove()))
        self.assertIn(stand.AGENT_USER, self.host.records["Users"])
        self.host.closed = set()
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
                self.host.jobs["system/" + stand.SERVICE_LABEL] = str(self.stand.daemon)
                before = self.host.state()
                problems = " ".join(self.remove())
                self.assertEqual(self.host.state(), before)
                for path in (self.host.root, self.stand.daemon, f"Users/{stand.AGENT_USER}",
                             stand.SERVICE_LABEL,
                             *(self.host.root / name.split("/")[0] for name in names)):
                    self.assertIn(f"{path}: no journal proves", problems)

    def replaced(self, name):
        """Move a directory of the stand aside and put another one in its place, with a file."""
        path, aside = self.host.root / name, self.host.root.parent / f"aside-{name}"
        path.rename(aside)
        path.mkdir(mode=0o751)
        (path / "letter.txt").write_bytes(b"of a person")
        self.host.owners[path] = OWNER
        return path, aside

    def test_a_replaced_directory_stays_as_it_is(self):
        """RB-63. The name is that of the stand, the directory is not."""
        for name in ("owner", "agent", "service", "bin", "io"):
            with self.subTest(name=name):
                self.setUp()
                self.install()
                inside = sorted(path.name for path in (self.host.root / name).iterdir())
                path, aside = self.replaced(name)
                before = path.stat()
                problems = " ".join(self.remove())
                self.assertIn(f"{path} is not the directory that the stand made", problems)
                after = path.stat()
                self.assertEqual((after.st_mode, after.st_ino, self.host.owner(path)),
                                 (before.st_mode, before.st_ino, OWNER))
                self.assertEqual((path / "letter.txt").read_bytes(), b"of a person")
                self.assertEqual(sorted(found.name for found in aside.iterdir()), inside)
                self.assertTrue(self.stand.journal_path.exists())
                self.assertIn(stand.AGENT_USER, self.host.records["Users"])
                # The person puts the directory of the stand back. Then nothing is left.
                shutil.rmtree(path)
                aside.rename(path)
                self.assertEqual(self.remove(), [])
                self.assert_clean()

    def test_an_empty_directory_in_the_place_of_one_of_the_stand_stays(self):
        """RB-63, as it was found: removal deleted the empty one and reported success."""
        self.install()
        path, aside = self.host.root / "owner", self.host.root.parent / "aside"
        path.rename(aside)
        path.mkdir(mode=0o755)
        self.assertIn("is not the directory that the stand made", " ".join(self.remove()))
        self.assertEqual(path.stat().st_mode & 0o777, 0o755)
        self.assertTrue((aside / "note.bin").exists())

    def test_a_link_in_the_place_of_a_directory_is_not_followed(self):
        self.install()
        path, aside = self.host.root / "owner", self.host.root.parent / "aside"
        path.rename(aside)
        path.symlink_to(aside)
        self.assertIn(f"{path} is not the directory that the stand made", " ".join(self.remove()))
        self.assertTrue(path.is_symlink())
        self.assertTrue((aside / "note.bin").exists())

    def test_a_directory_that_was_announced_but_not_noted_stays(self):
        """A kill between the creation and the note in the journal. Nothing proves whose it is."""
        self.install()
        journal = json.loads(self.stand.journal_path.read_text())
        journal.pop("seal")
        journal["directories"]["owner"]["identity"] = None
        self.stand.journal_path.write_bytes(stand.sealed(journal))
        problems = " ".join(self.remove())
        self.assertIn(f"{self.host.root / 'owner'} stays. The journal announced it", problems)
        self.assertTrue((self.host.root / "owner/note.bin").exists())

    def test_another_directory_in_the_place_of_the_stand(self):
        """The journal is a copy, but this is not the directory that it was written in."""
        self.install()
        root, aside = self.host.root, self.host.root.parent / "aside"
        root.rename(aside)
        root.mkdir()
        # The very file that the stand wrote, moved into another directory.
        (aside / "journal.json").rename(root / "journal.json")
        shutil.copyfile(root / "journal.json", aside / "journal.json")
        (root / "owner").mkdir()
        (root / "owner/letter.txt").write_bytes(b"of a person")
        before = sorted(str(path) for path in root.rglob("*"))
        for action in (self.remove, lambda: stand.Stand(self.host).confirm(),
                       lambda: stand.Stand(self.host).expect(["/x"]),
                       lambda: stand.Stand(self.host).execute(["true"], "/", 1)):
            with self.assertRaisesRegex(stand.Failure, "is not the directory that the stand made"):
                action()
        self.assertEqual(sorted(str(path) for path in root.rglob("*")), before)
        self.assertEqual(json.loads((root / "journal.json").read_text()),
                         json.loads((aside / "journal.json").read_text()))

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
                patch.object(stand.Stand, "discard"), self.assertRaises(KeyboardInterrupt):
            self.stand.execute(["true"], "/", 1)
        names = ["agent.plist", *stand.OUTPUT]
        self.assertTrue(all((self.host.root / name).exists() for name in names))
        self.draft()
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

    def test_a_journal_of_another_version(self):
        """F-13. A complete journal with other keys. Nothing may change before it is refused."""
        self.install()
        path = self.stand.journal_path
        journal = stand.unsealed(path.read_bytes())
        older = {key: value for key, value in journal.items()
                 if key not in ("version", "searched", "expected")}
        for other in (older, {**journal, "version": stand.JOURNAL + 1}):
            path.write_bytes(stand.sealed(other))
            before, calls, data = self.host.state(), self.host.calls, path.read_bytes()
            new = stand.Stand(self.host)
            for action in (new.remove, new.remove, new.confirm, lambda: new.expect(["/x"]),
                           lambda: new.execute(["true"], "/", 1)):
                with self.assertRaisesRegex(stand.Failure, "Check out the version that installed"):
                    action()
                self.assertEqual((self.host.state(), self.host.calls, path.read_bytes()),
                                 (before, calls, data))
        path.write_bytes(stand.sealed(journal))
        self.assertEqual(self.remove(), [])
        self.assert_clean()

    def test_nothing_installed(self):
        with self.assertRaisesRegex(stand.Failure, "not installed"):
            self.remove()


class VolumeTests(StandCase):
    """F-12. Removal touches only what the search before the installation could see."""

    def setUp(self):
        super().setUp()
        self.number = stand.NUMBERS[stand.AGENT_USER][0]
        tmp, folders = self.host.shared[0], self.host.folders
        self.levels = (tmp, folders, tmp / "one", folders / "one", tmp / "one/two",
                       folders / "one/two", folders / "one/two/three")

    def letter(self, place, name="letter.txt"):
        """A file of a person whose account is gone. The agent gets its number."""
        place.mkdir(parents=True, exist_ok=True)
        path = place / name
        path.write_bytes(b"of a person")
        self.host.owners[path] = self.number
        return path

    def each_level(self):
        for index in range(len(self.levels)):
            with self.subTest(level=index):
                self.setUp()
                yield self.levels[index]

    def agent_file(self):
        """Something to clean in a place without any doubt."""
        path = self.host.root / "agent/own"
        path.write_bytes(b"x")
        self.host.owners[path] = self.number
        return path

    def assert_stays(self, letter, place, reason):
        self.assertEqual(self.accounts()[stand.AGENT_USER]["number"], self.number)
        own, problems = self.agent_file(), " ".join(self.remove())
        self.assertRegex(problems, f"{place}[^ ]* {reason}")
        self.assertEqual(letter.read_bytes(), b"of a person")
        self.assertFalse(own.exists())
        self.assertIn(stand.AGENT_USER, self.host.records["Users"])

    accounts = RemovalTests.accounts

    def test_a_volume_that_is_there_all_the_time(self):
        for place in self.each_level():
            letter = self.letter(place)
            self.host.mounts = {place}
            self.install()
            self.assert_stays(letter, place, "cannot be searched: another volume")
            letter.unlink()
            self.assertTrue(self.remove())  # Still a gap.
            self.host.mounts = set()
            self.assertEqual(self.remove(), [])

    def test_a_volume_that_appears_after_the_installation(self):
        for place in self.each_level():
            place.mkdir(parents=True, exist_ok=True)
            self.install()
            letter = self.letter(place)
            self.host.mounts = {place}
            self.assert_stays(letter, place, "cannot be searched: another volume")

    def test_a_volume_that_goes_before_the_removal(self):
        """What it covered can be seen now. Nobody searched that before the installation."""
        for place in self.each_level():
            place.mkdir(parents=True, exist_ok=True)
            self.host.mounts = {place}
            self.install()
            self.host.mounts = set()
            letter = self.letter(place)
            self.assert_stays(letter, place, "(was not searched before|has the number)")
            letter.unlink()
            self.assertEqual(self.remove(), [])

    def test_a_volume_inside_a_directory_of_the_agent(self):
        """The agent owns the directory above. The volume is new, or it is gone again."""
        for before in (False, True):
            with self.subTest(before=before):
                self.setUp()
                top = self.host.shared[0] / "agent"
                place = top / "deep/mounted"
                place.mkdir(parents=True)
                self.host.mounts = {place} if before else set()
                self.install()
                self.host.owners[top] = self.number
                letter = self.letter(place)
                self.host.mounts = set() if before else {place}
                self.assert_stays(letter, place, "was not searched before" if before
                                  else "is on another volume")

    def test_a_volume_in_the_directory_of_the_stand(self):
        for name in ("agent", "agent/mounted", "service", "io", "bin"):
            with self.subTest(name=name):
                self.setUp()
                self.install()
                place = self.host.root / name
                letter = self.letter(place, "out" if name == "io" else "letter.txt")
                self.host.mounts = {place}
                if name == "io":  # The next command of the agent changes nothing in it either.
                    with self.assertRaisesRegex(
                            stand.Failure, f"{place} is not the directory that the stand made. "
                                           "Nothing in it was changed"):
                        self.stand.execute(["true"], "/", 0.1)
                problems = " ".join(self.remove())
                self.assertRegex(problems, f"{place} is on another volume, it stays")
                self.assertEqual(letter.read_bytes(), b"of a person")

    def test_an_older_object_that_was_moved_here(self):
        """Its old place was never searched, the new one was."""
        self.install()
        # The directory of the agent first. Once a removal has deleted it, another one of that
        # name would not be that of the stand any more.
        for place in (self.host.root / "agent", self.host.shared[0], self.host.folders / "zz"):
            letter = self.letter(place)
            self.host.older.add(letter)
            self.assertRegex(" ".join(self.remove()), f"{letter} is older than the stand")
            self.assertEqual(letter.read_bytes(), b"of a person")
            letter.unlink()
        self.assertEqual(self.remove(), [])

    def test_a_place_that_the_journal_does_not_have(self):
        self.install()
        self.host.shared += (self.host.root.parent / "more",)
        letter = self.letter(self.host.shared[-1])
        self.assert_stays(letter, letter, "was not searched before")


class AgentTests(StandCase):
    def run_agent(self, *command):
        """Play launchd: run the job at once and leave a process behind."""
        with patch.object(self.host, "load", self.launchd()):
            return self.stand.execute(command, "/", 5)

    def launchd(self, before=lambda: None):
        """Play launchd: run the very job of the description to its end.

        `before` is what somebody does between the start of the job and its first step.
        """
        def load(plist):
            FakeHost.load(self.host, plist)
            self.job = plistlib.loads(plist.read_bytes())
            before()
            # launchd gives a job nothing to write to unless its description names a file.
            code = subprocess.run(self.job["ProgramArguments"], stdin=subprocess.DEVNULL,
                                  stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                                  cwd=self.job["WorkingDirectory"]).returncode
            self.host.exit_code = str(code) if code else None
            self.host.running[901] = self.host.accounts("Users")[stand.AGENT_USER]
        return load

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

    def replaced(self, name, link=False):
        """Put another directory, or a link to one, where the stand has its own."""
        path = self.host.root / name
        moved = path.with_name(path.name + "-of-the-stand")
        path.rename(moved)
        other = self.host.root.parent / f"of-a-person-{path.name}"
        other.mkdir()
        (other / "papers.txt").write_bytes(b"of a person")
        (other / "out").write_bytes(b"of a person")
        if link:
            path.symlink_to(other)
            return other, moved
        other.rename(path)
        return path, moved

    @staticmethod
    def picture(directory):
        """Everything that a change of content would alter: names, bytes and the times."""
        info = directory.stat()
        return (info.st_mtime_ns, info.st_ctime_ns,
                sorted((path.name, path.read_bytes() if path.is_file() else path.stat().st_ino)
                       for path in directory.iterdir()))

    def test_a_command_changes_nothing_in_a_directory_that_replaced_io(self):
        """F-3. The interval between the installation and the next command."""
        for link in (False, True):
            with self.subTest(link=link):
                self.setUp()
                self.install()
                other, moved = self.replaced("io", link)
                before, files = self.picture(other), sorted(moved.iterdir())
                with patch.object(self.host, "load") as load, self.assertRaisesRegex(
                        stand.Failure, "io is not the directory that the stand made.* Nothing "
                                       "in it was changed"):
                    self.stand.execute(["true"], "/", 1)
                load.assert_not_called()
                self.assertEqual(self.picture(other), before)
                self.assertEqual(sorted(moved.iterdir()), files)
                self.assertFalse((self.host.root / "agent.plist").exists())
                # Removal names it, changes nothing in it either, and is no success.
                problems = " ".join(self.remove())
                self.assertRegex(problems, "io is not the directory that the stand made")
                self.assertEqual(self.picture(other), before)

    def test_a_command_cleans_up_only_what_it_made_itself(self):
        """F-3. The directory is replaced while the command runs: the clean-up in `finally`."""
        self.install()
        found = {}

        def load(plist):
            FakeHost.load(self.host, plist)
            found["other"], found["moved"] = self.replaced("io")
            found["before"] = self.picture(found["other"])
            found["made"] = sorted(path.name for path in found["moved"].iterdir())
        with patch.object(self.host, "load", load), self.assertRaisesRegex(
                stand.Failure, "did not finish"):
            self.stand.execute(["true"], "/", 0.3)
        self.assertEqual(found["made"], ["err", "out", "status"])
        # Its own files went, in the directory where it had made them.
        self.assertEqual(sorted(found["moved"].iterdir()), [])
        self.assertFalse((self.host.root / "agent.plist").exists())
        # The other one kept everything, also the file with a name of the stand.
        self.assertEqual(self.picture(found["other"]), found["before"])

    def test_a_job_writes_nothing_into_a_directory_that_replaced_io(self):
        """F-3. The directory is replaced after the start, and the real job runs to its end."""
        for link in (False, True):
            with self.subTest(link=link):
                self.setUp()
                self.install()
                found, marker = {}, self.host.root.parent / "ran"

                def swap(found=found, link=link):
                    found["other"], found["moved"] = self.replaced("io", link)
                    for name in ("status", "err"):  # Writable, like the ones of the stand.
                        (found["other"] / name).write_bytes(b"")
                    found["before"] = self.picture(found["other"])
                with patch.object(self.host, "load", self.launchd(swap)), \
                        self.assertRaisesRegex(stand.Failure, "is not what the stand made any "
                                               "more. The job wrote nothing and did not start"):
                    self.stand.execute(["sh", "-c", f"echo ran > {marker}; echo out"], "/", 5)
                self.assertEqual(self.host.exit_code, str(stand.MISMATCH))
                self.assertFalse(marker.exists())
                self.assertEqual(self.picture(found["other"]), found["before"])
                # The files of the command went from the directory where the stand made them.
                self.assertEqual(sorted(found["moved"].iterdir()), [])
                problems = " ".join(self.remove())
                self.assertRegex(problems, "io is not the directory that the stand made")
                self.assertEqual(self.picture(found["other"]), found["before"])

    def test_a_job_writes_nothing_into_a_file_that_replaced_its_own(self):
        """F-3. One file is replaced after the start, by another file or by a link to one."""
        for name in ("status", "out", "err"):
            for link in (False, True):
                with self.subTest(name=name, link=link):
                    self.setUp()
                    self.install()
                    marker = self.host.root.parent / "ran"
                    papers = self.host.root.parent / "papers.txt"
                    path = self.host.root / "io" / name

                    def swap(path=path, link=link, papers=papers):
                        papers.write_bytes(b"of a person")
                        path.unlink()
                        path.symlink_to(papers) if link else path.write_bytes(b"of a person")
                    with patch.object(self.host, "load", self.launchd(swap)), \
                            self.assertRaisesRegex(stand.Failure, "The job wrote nothing"):
                        self.stand.execute(["sh", "-c", f"echo ran > {marker}; echo out; "
                                            "echo bad >&2"], "/", 5)
                    self.assertFalse(marker.exists())
                    self.assertEqual(papers.read_bytes(), b"of a person")
                    self.assertEqual(path.is_symlink(), link)
                    self.assertEqual(path.read_bytes(), b"of a person")
                    self.assertEqual(sorted(item.name for item in path.parent.iterdir()), [name])

    def test_the_job_names_no_file_for_launchd_or_a_shell_to_open(self):
        """F-3. Nobody but `bin/job` opens the output, and it gets identities, not only names."""
        self.install()
        self.run_agent("true")
        self.assertFalse({"StandardOutPath", "StandardErrorPath", "StandardInPath"} & set(self.job))
        words = self.job["ProgramArguments"]
        self.assertEqual(words[:2], [str(self.host.root / "bin/job"), str(self.host.root / "io")])
        for mark in words[2:6]:
            self.assertRegex(mark, r"^\d+:\d+$")
        self.assertEqual(words[6:], ["true"])
        self.assertNotIn(str(self.host.root / "io") + "/", " ".join(words))

    def test_a_file_that_took_the_name_during_creation_stays(self):
        """F-11. The clean-up after an error deletes the file that was made, and no other."""
        self.install()
        self.stand.load()
        path, aside = self.host.root / "io/out", self.host.root.parent / "made-by-the-stand"

        def takeover(descriptor, fails):
            path.rename(aside)
            path.write_bytes(b"of a person")
            if fails:
                raise PermissionError(1, "Operation not permitted")
        for keep, fails in ((True, False), (True, True), (False, True)):
            with self.subTest(keep=keep, fails=fails), self.stand.inside("io") as io:
                with self.assertRaises(PermissionError if fails else stand.Failure) as caught:
                    self.stand.create(path, b"synthetic", 0o600,
                                      lambda descriptor, fails=fails: takeover(descriptor, fails),
                                      io, keep)
                if not fails:
                    self.assertIn("was replaced while the stand made it", str(caught.exception))
                self.assertEqual(path.read_bytes(), b"of a person")
                self.assertEqual(aside.read_bytes(), b"synthetic")
                path.unlink()
                aside.unlink()
        # The control: without a replacement the part of a file goes.
        def refuse(descriptor):
            raise PermissionError(1, "Operation not permitted")
        with self.stand.inside("io") as io, self.assertRaises(PermissionError):
            self.stand.create(path, b"synthetic", 0o600, refuse, io, True)
        self.assertFalse(path.exists())

    def test_a_file_of_a_command_that_was_replaced_stays(self):
        """Another file under the name of an output file was not made by this command."""
        self.install()

        def load(plist):
            FakeHost.load(self.host, plist)
            out = self.host.root / "io/out"
            out.unlink()
            out.write_bytes(b"of a person")
        with patch.object(self.host, "load", load), self.assertRaises(stand.Failure):
            self.stand.execute(["true"], "/", 0.3)
        self.assertEqual((self.host.root / "io/out").read_bytes(), b"of a person")
        self.assertFalse((self.host.root / "io/err").exists())

    def test_nothing_is_written_into_a_directory_that_replaced_the_stand(self):
        """The journal, a new file and a new directory, each after the name was taken over."""
        self.install()
        self.stand.load()
        root = self.host.root
        moved = root.with_name("moved")
        root.rename(moved)
        shutil.copytree(moved, root, symlinks=True)
        before = self.picture(root), self.picture(root / "bin")
        for change in (self.stand.save, lambda: self.stand.note("files", "x", "0" * 64),
                       lambda: self.stand.file("more.bin", b"synthetic", 0, 0o600),
                       lambda: self.stand.file("bin/more", b"synthetic", 0, 0o755),
                       lambda: self.stand.replace("bin/client", b"synthetic"),
                       lambda: self.stand.directory("more", 0, 0o700),
                       self.stand.remove_files, self.stand.finish,
                       lambda: self.stand.remove_directory("bin")):
            with self.assertRaisesRegex(stand.Failure, "is not the directory that the stand "
                                                       "made. Nothing in it was changed"):
                change()
        self.assertEqual((self.picture(root), self.picture(root / "bin")), before)

    def test_a_file_goes_only_into_its_directory_of_the_stand(self):
        self.install()
        self.stand.load()
        other, moved = self.replaced("bin")
        before, files = self.picture(other), sorted(moved.iterdir())
        for change in (lambda: self.stand.file("bin/more", b"synthetic", 0, 0o755),
                       lambda: self.stand.replace("bin/client", b"synthetic")):
            with self.assertRaisesRegex(stand.Failure, "bin is not the directory that the "
                                                       "stand made. Nothing in it was changed"):
                change()
        self.assertEqual(self.picture(other), before)
        self.assertEqual(sorted(moved.iterdir()), files)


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
        text = "system/x = {\n\tactive count = 1\n\tpath = /a b.plist\n\tstate = running\n}"
        self.assertEqual(self.host(0, text).job("system/x"), "/a b.plist")
        self.assertTrue(self.host(0, "state = running").loaded("system/x"))
        for code, text in ((113, ""), (3, 'Could not find service "x" in domain for system')):
            self.assertFalse(self.host(code, text).loaded("system/x"))
        with self.assertRaisesRegex(stand.Failure, "did not tell"):
            self.host(5, "Input/output error").loaded("system/x")

    def test_unfinished_records(self):
        """An interrupted installation leaves a name without a number."""
        self.assertEqual(self.host(0, "", "root   0\nx\nlonger_name 700\n").accounts("Users"),
                         {"root": 0, "x": None, "longer_name": 700})

    def test_the_directory_service(self):
        self.assertEqual(self.host(0, "GeneratedUID: AB-1").guid("Users", "x"), "AB-1")
        for code, text, users in ((0, "No such key: GeneratedUID", "x 700"),
                                  (56, "DS Error: -14136 (eDSRecordNotFound)", "x 700"),
                                  (1, "other", "y 701")):
            self.assertIsNone(self.host(code, text, users).guid("Users", "x"))
        with self.assertRaisesRegex(stand.Failure, "cannot read Users/x"):
            self.host(1, "other", "x 700").guid("Users", "x")


class GuideTests(unittest.TestCase):
    """What the guide tells the owner to do with the lines of `remove`."""

    def test_the_recovery_tables_know_the_messages(self):
        text = (Path(__file__).parents[1] / "docs/macos-owner-run.md").read_text("utf-8")
        text = text.partition("## After an interrupted run")[2].partition("\n## ")[0]
        code = "".join(Path(module.__file__).read_text("utf-8") for module in (stand, proof))
        code = "".join(code.split('"\n'))
        code = " ".join(code.replace(' f"', "").replace(' "', "").split()).replace(" ", "")
        rows = [line.split("|") for line in text.splitlines() if line.startswith("| `")]
        self.assertGreater(len(rows), 14)
        for row in rows:
            for message in row[1].split("`")[1::2]:
                self.assertIn(message.replace(" ", ""), code, message)
        # The line that sends the owner to this table is the one that `remove` prints.
        self.assertIn("Send these lines", stand.SEND)
        self.assertIn("`Send these lines`", text)


class MacCase(StandCase):
    """The modules as programs and the documented procedure, on the imaginary Mac."""
    TEXT = (Path(__file__).parents[1] / "docs/macos-owner-run.md").read_text(encoding="utf-8")

    def setUp(self):
        super().setUp()
        base = self.host.root.parent
        self.home, private = base / "home", self.host.folders / "td/person/T"
        self.work = private / "tmp.AbCdEf"
        self.home.mkdir()
        self.keep, self.runs = False, 0
        self.stays = []  # What a test expects next to the results of a run.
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
                subprocess.run(job["ProgramArguments"], stdin=subprocess.DEVNULL,
                               stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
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
                patch.object(stand.time, "sleep"),  # The imaginary launchd never needs time.
                patch.object(boundary, "TEMPORARY", self.host.shared[0]),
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

    def by_hand(self, title, path=None):
        """Interpret the lines of a section. An unknown one fails, so none is left out.

        `path` stands for the `PATH` of a line, which the owner copies from a line of the run.
        """
        answers = {}
        for line in filter(str.strip, self.blocks(title)):
            words = shlex.split(line)
            if words[:4] == ["sudo", "python3", "-B", "-m"]:
                answers[" ".join(words[4:6])] = self.python(*words[4:])
            elif words == ["python3", "-B", "-m", "proof", "discard", "PATH"]:
                said = io.StringIO()
                with contextlib.redirect_stderr(said):
                    code = proof.main(["discard", str(path)])
                answers["proof discard"] = subprocess.CompletedProcess(
                    words, code, "", said.getvalue())
            else:
                self.fail(f"unknown command in the document: {line}")
        return answers

    def single(self, during=lambda line: None):
        """The single commands of the stand in the order of a run, as its developer types them.

        No guide has them: the owner types one command for a run and `remove`. The snapshot
        goes into a directory as `proof place` makes it, and `during` is called with the name
        of each command right before it runs.
        """
        made = self.work.with_name("pv-place-GhIjKl")
        made.mkdir()
        self.shots = made.with_name("-".join(
            [made.name, *map(str, proof.mark(os.lstat(made)))]))
        made.rename(self.shots)
        answers = {}

        def command(*words):
            name = " ".join(words[:2])
            during(name)
            answers[name] = self.python(*words)
            return answers[name]
        known = command("macos.snapshot", "take", self.shots / "before.json").stdout.strip()
        command("macos.stand", "install", "--build", self.build)
        numbers = [self.host.accounts("Users")[name]
                   for name in (stand.SERVICE_USER, stand.AGENT_USER)]
        command("macos.stand", "exec", "--directory", "/", "--", "/usr/bin/id")
        command("macos.stand", "remove")
        command("macos.snapshot", "compare", "--made", known, "--delete",
                self.shots / "before.json", *numbers)
        during("proof leave")
        self.unleft = proof.leave(self.shots)
        return answers

    def execute(self, root, shared, expected, user, prefix, private, tools, made):
        """Leave what the access stand and the access probe leave while they work."""
        place, root = root, root.path
        owner = self.host.accounts("Users")[stand.AGENT_USER] if prefix else OWNER
        self.host.owners[root] = OWNER
        # As `probes.running` does: the directory of the stand is made by the driver.
        place.directory("stand").close()
        for name, uid in (("stand/vault.bin", OWNER), ("tmp/pv-1/stand.keychain-db", OWNER)):
            path = root / name
            path.parent.mkdir(exist_ok=True)
            self.host.owners[path.parent] = uid
            path.write_bytes(b"synthetic")
            self.host.step()
        # The probe makes its results itself, with the list of what it made in them.
        with proof.Directory.new(shared.path / "results") as results:
            self.host.owners[results.path] = owner
            results.listed().create("runs.json", b"synthetic")
            # What the probe says first on its own output, and the driver reads there.
            if self.reports:
                made.update(results=results.mark, list=results.files[proof.LIST])
        self.host.step()
        self.after_probe(shared.path / "results")
        # The stand removes what it made, in its directory and among the temporary files.
        (root / "stand" / "vault.bin").unlink()
        shutil.rmtree(root / "tmp" / "pv-1")
        return dict.fromkeys(boundary.ATTACKS, "PASS")

    reports = True  # Whether the probe says which directory and which list it made.

    def after_probe(self, results):
        """What a test does once the probe has written its results."""

    def owner_run(self, during=lambda: None):
        """Play the documented lines. Return the error, the output and the records of the run.

        Everything is real but the answers of the probes and the programs of macOS.
        """
        make, line = self.blocks("Run")
        self.assertEqual(make, "mkdir -p ~/vault-mac-results")
        start, form = re.fullmatch(r"bash macos/run ~/(.+/)\$\(date \+(\S+)\)", line).groups()
        self.runs, case = self.runs + 1, self  # One second later than the last one.
        self.output = self.home / (start + time.strftime(form, time.gmtime(self.runs)))
        self.results().mkdir(exist_ok=True)
        self.assertEqual(self.output.parent, self.results())
        for path in (self.output, self.output.parent):
            self.assertFalse(any(fnmatch(path.name, name) for name in snapshot.NAMES))

        def run(*command, check=True, cwd=None, **options):
            command = [str(part) for part in command]
            if command[0] in ("sudo", "env"):  # As root, or as the owner for `absent`.
                self.assertEqual(command[0] == "env", command[-1] == "absent")
                with patch.object(Path, "cwd", return_value=Path(cwd or os.getcwd())):
                    answer = self.python(
                        *command[len(boundary.SUDO) - (command[0] == "env"):])
            else:
                self.assertEqual(command[:2], ["/usr/bin/id", "-u"])
                answer = subprocess.CompletedProcess(
                    command, 0, str(self.host.accounts("Users")[command[2]]), "")
            if check and answer.returncode:
                raise SystemExit(f"{command[-1]} ended with {answer.returncode}: {answer.stderr}")
            return answer

        def delete(command, preexec_fn, **options):
            """The other account deletes its results by the list that the probe left."""
            self.assertEqual(command[-4:-2], ["clear", "results"])
            self.assertEqual(Path(command[-5]).read_bytes(),
                             (Path(proof.__file__)).read_bytes())
            here, said = os.open(".", os.O_RDONLY), io.StringIO()
            try:
                preexec_fn()  # The command starts in the open directory of the scene.
                with contextlib.redirect_stderr(said):
                    code = proof.main(command[-4:])
            finally:
                os.fchdir(here)
                os.close(here)
            self.host.step()
            return SimpleNamespace(returncode=code, stderr=said.getvalue())

        def rights(self, scene):
            if scene == "closed":
                case.assertIn("uid=", self.as_agent("closed", "/usr/bin/id"))
                during()
                self.records += [item for item in complete(False, False)
                                 if item["test"] != "isolation/removal"]
        text, error = io.StringIO(), None
        with contextlib.ExitStack() as patches:
            for name in ("probe_refusals", "probe_peers", "probe_forged_service", "flows",
                         "search"):
                patches.enter_context(
                    patch.object(boundary.Measurement, name, lambda *_: None))
            for patched in (
                    patch.object(boundary, "run", run),
                    patch.object(boundary.Measurement, "probe_rights", rights),
                    patch.object(boundary.common, "runner", return_value=None),
                    patch.object(boundary.common, "elevated", return_value=False),
                    patch.object(boundary.native, "developer_mode", return_value=True,
                                 create=True),
                    patch.object(boundary.probes, "validate"),
                    patch.object(boundary.probes, "execute", self.execute),
                    patch.object(boundary.probes, "subprocess", SimpleNamespace(run=delete)),
                    patch.object(sys, "argv", [
                        "boundary", "--build", str(self.build), "--tools", str(self.build),
                        "--output", str(self.output)]),
                    contextlib.redirect_stdout(text)):
                patches.enter_context(patched)
            try:
                boundary.main()
            except SystemExit as stop:
                error = stop
        if not self.output.joinpath("runs.json").exists():
            # None: the run did not even make its directory.
            self.left = {path.name: path.read_bytes() for path in self.output.iterdir()
                         } if self.output.exists() else None
            shutil.rmtree(self.results())
            return error, text.getvalue(), None
        self.assertEqual(sorted(path.name for path in self.output.iterdir()),
                         sorted(["runs.json", "table.md", *self.stays]))
        self.left = {name: (self.output / name).read_bytes() for name in self.stays}
        records = json.loads((self.output / "runs.json").read_text())
        if not self.keep:
            shutil.rmtree(self.results())
        return error, text.getvalue(), {item["test"]: item for item in records}

    def results(self):
        return self.home / "vault-mac-results"


class ProcedureTests(MacCase):
    """F-3, F-4, F-5: the commands and names are those of the document."""

    def test_the_single_commands(self):
        answers = self.single()
        self.assertEqual({name: answer.returncode for name, answer in answers.items()},
                         dict.fromkeys(("macos.snapshot take", "macos.stand install",
                                        "macos.stand exec", "macos.stand remove",
                                        "macos.snapshot compare"), 0))
        self.assertIn("uid=", answers["macos.stand exec"].stdout)
        self.assertIn("are the same", answers["macos.snapshot compare"].stdout)
        self.assertEqual(self.unleft, [])
        self.assertFalse(self.shots.exists())
        self.assert_clean()

    def test_a_snapshot_that_was_replaced_is_not_compared(self):
        """F-1. The directory is the same, and another file has the name of the snapshot.

        It is not compared, and no later line deletes it: not the one that deletes the
        snapshot, and not the one that gives up its directory.
        """
        def replace(line):
            if line == "macos.snapshot compare":
                (self.shots / "before.json").rename(self.shots / "moved.json")
                (self.shots / "before.json").write_bytes(b"of a person")
        answers = self.single(during=replace)
        self.assertEqual(answers["macos.snapshot compare"].returncode, snapshot.INCOMPLETE)
        self.assertIn("before.json is not the file that take wrote. It stays as it is",
                      answers["macos.snapshot compare"].stderr)
        self.assertEqual(self.unleft, [
            f"{self.shots / name} is not on the list of what the stand made here. It stays"
            for name in ("before.json", "moved.json")])
        self.assertEqual((self.shots / "before.json").read_bytes(), b"of a person")
        self.assertIn('"version"', (self.shots / "moved.json").read_text())
        # The command of the document ends with an error then.
        with contextlib.redirect_stderr(io.StringIO()) as said:
            self.assertEqual(proof.main(["leave", str(self.shots)]), 1)
        self.assertIn("before.json", said.getvalue())
        shutil.rmtree(self.shots)
        self.assert_clean()

    def test_a_snapshot_that_is_replaced_during_the_comparison_is_not_deleted(self):
        """F-1. The comparison takes minutes. The deletion after it looks again."""
        real = snapshot.compare

        def compare(*arguments):
            code = real(*arguments)
            (self.shots / "before.json").rename(self.shots / "moved.json")
            (self.shots / "before.json").write_bytes(b"of a person")
            return code
        with patch.object(snapshot, "compare", compare):
            answers = self.single()
        self.assertEqual(answers["macos.snapshot compare"].returncode, snapshot.INCOMPLETE)
        self.assertIn("is not the file that take wrote any more. It stays as it is",
                      answers["macos.snapshot compare"].stderr)
        self.assertEqual(len(self.unleft), 2)
        self.assertEqual((self.shots / "before.json").read_bytes(), b"of a person")
        shutil.rmtree(self.shots)
        self.assert_clean()

    def test_a_snapshot_that_is_moved_away_during_the_comparison_is_named(self):
        """F-13. Nothing has its name afterwards: that is not the same as deleted."""
        real = snapshot.compare

        def compare(*arguments):
            code = real(*arguments)
            (self.shots / "before.json").rename(self.shots / "moved.json")
            return code
        with patch.object(snapshot, "compare", compare):
            answers = self.single()
        answer = answers["macos.snapshot compare"]
        self.assertEqual(answer.returncode, snapshot.INCOMPLETE)
        volume, number = proof.mark(proof.look(str(self.shots / "moved.json")))
        self.assertIn(f"Not deleted: {self.shots / 'before.json'} (volume {volume}, number "
                      f"{number}) is not at its name any more", answer.stderr)
        self.assertEqual(os.listdir(self.shots), ["moved.json"])
        shutil.rmtree(self.shots)
        self.assert_clean()

    def test_a_directory_that_takes_the_name_during_the_search_gets_no_snapshot(self):
        """F-6. `take` opens the directory before its search and writes through it."""
        real, aside = snapshot.take, self.work.with_name("moved-aside")
        for known in (True, False):
            def take(host):
                state = real(host)
                self.shots.rename(aside)
                self.shots.mkdir()
                (self.shots / "papers.txt").write_bytes(b"of a person")
                return state
            with self.subTest(known=known):
                self.shots = self.work.with_name("pv-place-GhIjKl")
                self.shots.mkdir()
                if known:  # As `proof place` names it.
                    made = self.shots
                    self.shots = made.with_name("-".join(
                        [made.name, *map(str, proof.mark(os.lstat(made)))]))
                    made.rename(self.shots)
                with patch.object(snapshot, "take", take):
                    answer = self.python("macos.snapshot", "take", self.shots / "before.json")
                self.assertEqual(answer.returncode, 0, answer.stderr)
                self.assertEqual(os.listdir(self.shots), ["papers.txt"])
                # The snapshot is in the directory that was there when `take` started, and
                # what it printed proves that file.
                self.assertEqual(os.listdir(aside), ["before.json"])
                self.assertEqual(answer.stdout.strip(), ":".join(
                    map(str, proof.mark(os.lstat(aside / "before.json")))))
                shutil.rmtree(self.shots)
                shutil.rmtree(aside)

    def test_another_directory_under_the_name_gets_no_snapshot_at_all(self):
        """F-6. The directory that the caller made is named, and only that one is used."""
        self.shots = self.work.with_name("made-by-the-caller")
        self.shots.mkdir()
        known = ":".join(map(str, proof.mark(os.lstat(self.shots))))
        self.shots.rename(self.work.with_name("moved-aside"))
        self.shots.mkdir()
        for action, more in (("take", ()), ("compare", ("401", "700"))):
            answer = self.python("macos.snapshot", action, "--directory", known,
                                 self.shots / "before.json", *more)
            self.assertEqual(answer.returncode, snapshot.INCOMPLETE)
            self.assertIn("is not the directory that the stand made", answer.stderr)
        self.assertEqual(os.listdir(self.shots), [])
        self.assertEqual(os.listdir(self.work.with_name("moved-aside")), [])
        for path in (self.shots, self.work.with_name("moved-aside")):
            path.rmdir()

    def test_after_an_interruption(self):
        """A run was killed while its stand was installed. The two commands of the guide."""
        with patch.object(tempfile, "tempdir", str(self.work)):
            work = proof.new()
        (work / "build" / "closed").mkdir(parents=True)
        (work / "build" / "closed" / "service").write_bytes(b"built")
        self.install()
        answers = self.by_hand("After an interrupted run", work)
        self.assertEqual({name: (answer.returncode, answer.stderr)
                          for name, answer in answers.items()},
                         {"macos.stand remove": (0, ""), "proof discard": (0, "")})
        self.assert_clean()

    def test_what_a_kill_left_unproven_is_sent_and_not_deleted(self):
        """Two leftovers of a kill that `remove` reports again and again, and the guide.

        The first version of the journal, written whole and killed before it got its name.
        And a program of the stand that was written in part. Neither has a step of the
        owner: the guide has them send the lines.
        """
        text = self.TEXT.partition("## After an interrupted run")[2].partition("\n## ")[0]
        first, steps = text.split("\n| Line | What you have to see first | Step |\n")
        steps = steps.partition("\n\n")[0]
        self.assertIn("If it is not there: **delete, move and rename nothing yourself.** Copy "
                      "all that `remove` printed and send it", first)
        self.install()
        whole = self.stand.journal_path.read_bytes()
        self.assertEqual(self.remove(), [])
        self.host.root.mkdir()
        (self.host.root / "journal.new").write_bytes(whole)
        for _ in range(2):
            answer = self.python("macos.stand", "remove")
            self.assertEqual(answer.returncode, 1)
            self.assertEqual(answer.stderr.count("no journal proves that it is from the stand"), 2)
            self.assertEqual((self.host.root / "journal.new").read_bytes(), whole)
        # The row for this file has a step only for the size 0, and this one is not empty.
        (row,) = [line for line in steps.splitlines() if "journal.new**" in line]
        self.assertIn("`no journal proves that it is from the stand`", row)
        self.assertIn("shows the size `0`", row)
        self.assertIn("With any other size send the lines", row)
        (self.host.root / "journal.new").unlink()
        self.host.root.rmdir()
        self.install()
        program = self.host.root / "bin" / "service"
        os.truncate(program, program.stat().st_size // 2)
        for _ in range(2):
            answer = self.python("macos.stand", "remove")
            self.assertEqual(answer.returncode, 1)
            self.assertIn(f"{program} was changed, it stays", answer.stderr)
            self.assertTrue(program.exists())
        self.assertNotIn("was changed", steps)  # No step of the owner: the lines are sent.
        self.assertIn("| `was changed` |", text)

    def test_a_run_that_finds_a_stand_stops_before_it_changes_anything(self):
        """F-14. A stand that is there is not of this run: it stays, and the run says so.

        The run of the guide went on to its own installation, was refused there, and the
        lines after it removed the stand of somebody else. Now the first thing a run does is
        to ask, and it makes not even its directory for the results.
        """
        self.install()
        before = self.host.state()
        asked = self.python("macos.stand", "absent")
        self.assertEqual(asked.returncode, stand.FAILED)
        for part in ("A stand is installed already: ", str(self.host.root),
                     f"Users/{stand.AGENT_USER}", "This run stops here and leaves it as it is",
                     "`sudo python3 -B -m macos.stand remove`"):
            self.assertIn(part, asked.stderr)
        error, text, records = self.owner_run()
        self.assertEqual(str(error), asked.stderr.strip())
        self.assertIsNone(records)
        self.assertIsNone(self.left)  # No directory for results, and no snapshot in it.
        self.assertEqual(self.host.state(), before)
        # The stand works as before, and the one command of the guide removes it.
        self.assertEqual(self.python("macos.stand", "exec", "--directory", "/", "--",
                                     "/usr/bin/id").returncode, 0)
        self.assertEqual(self.by_hand("After an interrupted run", self.work / "none")
                         ["macos.stand remove"].returncode, 0)
        self.assertEqual(self.python("macos.stand", "absent").returncode, 0)
        self.assert_clean()
        error, text, records = self.owner_run()
        self.assertIsNone(error, text)

    def test_a_second_run_at_the_same_time_stops_and_removes_nothing(self):
        """F-14. While one run has its stand installed, another one is started."""
        seen = {}

        def second():
            before = self.host.state()
            other = self.output.with_name("second")
            with patch.object(sys, "argv", ["boundary", "--build", str(self.build), "--tools",
                                            str(self.build), "--output", str(other)]):
                with self.assertRaises(SystemExit) as stopped:
                    boundary.main()
            seen["stopped"] = str(stopped.exception)
            # One that had asked before the first run installed gets as far as its own
            # installation. That is refused, and it removes nothing: not its own stand.
            with self.assertRaises(SystemExit) as refused:
                with boundary.Measurement.installed(
                        SimpleNamespace(build=self.build, numbers=set()), "open"):
                    self.fail("installed over the stand of another run")
            seen["refused"] = str(refused.exception)
            seen["made"] = other.exists()
            seen["same"] = self.host.state() == before
        error, text, records = self.owner_run(during=second)
        self.assertIn("A stand is installed already", seen["stopped"])
        self.assertIn("Already there, remove it first", seen["refused"])
        self.assertEqual((seen["made"], seen["same"]), (False, True))
        # The first run went on with its own stand and removed it itself.
        self.assertIsNone(error, text)
        self.assertEqual(records["isolation/removal"]["decision"], "PASS")
        self.assert_clean()

    def test_a_clean_run_succeeds(self):
        """All 50 records of a personal Mac, and nothing left."""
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

    def test_a_blocked_run_can_be_repeated(self):
        """F-14. The same lines again, and the results of the first run stay."""
        self.keep, closed = True, self.home / "closed"
        closed.mkdir()
        self.host.closed = {str(closed)}
        for decision in ("BLOCKED", "PASS"):
            error, text, records = self.owner_run()
            self.assertEqual(error is None, decision == "PASS", text)
            self.assertEqual(records["isolation/removal"]["decision"], decision)
            self.host.closed = set()
        kept = [json.loads((path / "runs.json").read_text())[-1]["decision"]
                for path in sorted(self.results().iterdir())]
        self.assertEqual(kept, ["BLOCKED", "PASS"])

    def test_a_run_with_another_volume(self):
        """F-12. The whole run keeps the old file on it and is no success."""
        place = self.host.folders / "mounted"
        place.mkdir()
        self.host.mounts = {place}
        old = place / "letter.txt"
        old.write_bytes(b"of a person")
        self.host.owners[old] = stand.NUMBERS[stand.AGENT_USER][0]
        error, _, _ = self.owner_run()
        self.assertRegex(str(error), f"{place} .*another volume")
        self.assertEqual(old.read_bytes(), b"of a person")

    def test_a_run_writes_and_deletes_only_in_the_output_directory_that_it_made(self):
        """Another directory under its name gets no result and keeps a file of that name."""
        aside = self.work / "made-by-the-run"

        def takeover():
            self.output.rename(aside)
            self.output.mkdir()
            (self.output / "before.json").write_bytes(b"of a person")
        error, _, records = self.owner_run(takeover)
        self.assertIsNotNone(error)
        self.assertIsNone(records)
        self.assertEqual(self.left, {"before.json": b"of a person"})
        # The results are in the directory that the run made, and the list of the accounts
        # is gone from it.
        self.assertEqual(sorted(path.name for path in aside.iterdir()),
                         ["runs.json", "table.md"])

    def test_results_of_the_probe_that_were_replaced_stay(self):
        """F-4. The other account deletes what its probe noted, not what has the name."""
        def replace(results):
            if self.host.owners[results] != OWNER:  # The scene of the agent account.
                results.rename(results.with_name("made-by-the-probe"))
                results.mkdir()
                (results / "papers.txt").write_bytes(b"of a person")
        self.after_probe = replace
        error, text, records = self.owner_run()
        # The scene ends with this error. The removal of the stand that follows it finds the
        # directory of the scene still there, and that is the error of the run.
        self.assertEqual(records["isolation/removal"]["decision"], "FAIL")
        self.assertIn("The results of the probe were not deleted", str(error.__context__))
        self.assertIn("has no list of what was made in it", str(error.__context__))
        self.assertIn("data of an interrupted measurement", str(error))
        (papers,) = self.host.shared[0].glob("pv-*/shared/results/papers.txt")
        self.assertEqual(papers.read_bytes(), b"of a person")
        # What the probe made is where it was moved to, and the directory of the scene stays
        # with both.
        self.assertEqual(sorted(path.name for path in papers.parents[1].iterdir()),
                         ["made-by-the-probe", "results"])
        self.assertEqual(sorted(os.listdir(papers.parents[1] / "made-by-the-probe")),
                         [proof.LIST, "runs.json"])

    def test_results_of_another_run_under_the_name_stay(self):
        """F-4. Results with a list of their own that is whole, but of an earlier run.

        The clean-up goes by the volume and number that the probe of this run reported for
        its directory and for its list. Both scenes: the owner deletes, and the agent does.
        """
        earlier = self.work / "earlier"
        for scene in (OWNER, None):
            with self.subTest(scene="owner" if scene else "agent"):
                with proof.Directory.new(earlier) as place:
                    place.listed().create("runs.json", b"of an earlier run")
                done = []

                def replace(results, scene=scene, done=done):
                    if (self.host.owners[results] == OWNER) == bool(scene) and not done:
                        done.append(results)
                        results.rename(results.with_name("made-by-the-probe"))
                        earlier.rename(results)
                self.after_probe = replace
                error, _, records = self.owner_run()
                self.assertEqual(records["isolation/removal"]["decision"], "FAIL")
                self.assertIn("The results of the probe were not deleted", str(error.__context__))
                self.assertIn("is not the directory that was reported", str(error.__context__))
                (results,) = done
                self.assertEqual(sorted(os.listdir(results)), [proof.LIST, "runs.json"])
                self.assertEqual((results / "runs.json").read_bytes(), b"of an earlier run")
                self.assertEqual(sorted(os.listdir(results.with_name("made-by-the-probe"))),
                                 [proof.LIST, "runs.json"])
                shutil.rmtree(results.parents[1])  # By hand, for the next scene.
                self.assertEqual(self.python("macos.stand", "remove").returncode, 0)

    def test_results_that_no_probe_reported_stay(self):
        """F-4. Without the report nothing shows which directory the probe made."""
        self.reports = False
        error, _, records = self.owner_run()
        self.assertEqual(records["isolation/removal"]["decision"], "FAIL")
        self.assertIn("was not reported by the probe of this run. It stays",
                      str(error.__context__))
        (results,) = self.host.shared[0].glob("pv-*/shared/results")
        self.assertEqual(sorted(os.listdir(results)), [proof.LIST, "runs.json"])

    def test_a_snapshot_goes_into_the_directory_that_the_run_made(self):
        """F-6. Another directory takes the name of the output during the first search."""
        real, aside = snapshot.take, self.work / "made-by-the-run"

        def take(host):
            state = real(host)
            if not aside.exists():
                self.output.rename(aside)
                self.output.mkdir()
                (self.output / "papers.txt").write_bytes(b"of a person")
            return state
        with patch.object(snapshot, "take", take):
            error, _, records = self.owner_run()
        self.assertIsNotNone(error)
        self.assertIsNone(records)
        self.assertEqual(self.left, {"papers.txt": b"of a person"})
        self.assertNotIn("before.json", os.listdir(aside))
        self.assertIn("runs.json", os.listdir(aside))

    def test_the_sandbox_part_refuses_a_computer_that_is_not_thrown_away(self):
        """The container is made by macOS, and the stand deletes it by a look. So only there."""
        container = Path.home() / "Library" / "Containers" / "local.pv-boundary.core"
        for kind in (None, "unknown", "self-hosted"):
            with self.subTest(runner=kind), \
                    patch.object(boundary.common, "runner", return_value=kind), \
                    patch.object(boundary.native, "developer_mode", return_value=True,
                                 create=True), \
                    patch.object(boundary.subprocess, "Popen") as started, \
                    patch.object(boundary.proof, "look") as looked:
                measurement = boundary.Measurement(SimpleNamespace(
                    build=self.build, tools=self.build))
                with self.assertRaises(SystemExit) as refused:
                    measurement.sandbox()
                self.assertIn("only on a runner that GitHub throws away",
                              str(refused.exception))
                started.assert_not_called()
                looked.assert_not_called()
        self.assertFalse(os.path.lexists(container))

    def test_a_file_that_took_the_name_of_the_snapshot_stays(self):
        """RB-103. The output directory is the same, and the clean-up deleted the file of a
        person that had taken the name of the snapshot in it."""
        aside = self.work / "snapshot-of-the-run.json"

        def replace():
            (self.output / "before.json").rename(aside)
            (self.output / "before.json").write_bytes(b"of a person")
        self.stays = ["before.json"]
        error, text, records = self.owner_run(replace)
        self.assertIn("before.json is not the snapshot that the search wrote, so it was not "
                      "deleted. It stays as it is", str(error))
        self.assertIn("before.json is not the snapshot that the search wrote, so it was not "
                      "deleted", text)
        self.assertEqual(self.left, {"before.json": b"of a person"})
        # Nothing was compared with the file of a person, and that is no result.
        self.assertEqual(records["isolation/removal"]["decision"], "BLOCKED")
        self.assertIn("is not the snapshot that the search wrote, so nothing was compared",
                      records["isolation/removal"]["notes"])
        self.assertIn('"version"', aside.read_text())

    def test_a_snapshot_that_is_replaced_after_the_comparison_stays_too(self):
        """The comparison was with the real snapshot. The deletion looks again."""
        aside, real = self.work / "snapshot-of-the-run.json", boundary.Measurement.compare

        def compare(measurement, before, known, made):
            real(measurement, before, known, made)
            (self.output / "before.json").rename(aside)
            (self.output / "before.json").write_bytes(b"of a person")
        self.stays = ["before.json"]
        with patch.object(boundary.Measurement, "compare", compare):
            error, text, records = self.owner_run()
        self.assertIn("so it was not deleted. It stays as it is", str(error))
        self.assertEqual(self.left, {"before.json": b"of a person"})
        self.assertEqual(records["isolation/removal"]["decision"], "PASS")

    def test_a_snapshot_that_is_moved_away_after_the_comparison_is_named(self):
        """F-13. Nothing has its name: the run did not delete it, and says so."""
        aside, real = self.work / "snapshot-of-the-run.json", boundary.Measurement.compare

        def compare(measurement, before, known, made):
            real(measurement, before, known, made)
            (self.output / "before.json").rename(aside)
        with patch.object(boundary.Measurement, "compare", compare):
            error, text, records = self.owner_run()
        volume, number = proof.mark(proof.look(str(aside)))
        self.assertIn(f"before.json (volume {volume}, number {number}) is not at its name any "
                      "more, so it was not deleted", str(error))
        self.assertIn('"version"', aside.read_text())
        self.assertEqual(records["isolation/removal"]["decision"], "PASS")

    def test_a_result_replaces_nothing(self):
        place = os.open(self.work, os.O_RDONLY)
        self.addCleanup(os.close, place)
        boundary.save(place, "runs.json", "[]")
        with self.assertRaises(FileExistsError):
            boundary.save(place, "runs.json", "other")
        self.assertEqual((self.work / "runs.json").read_text(), "[]")

    def test_a_snapshot_of_another_version(self):
        """F-13. Its keys may mean something else."""
        target = self.work / "before.json"
        self.python("macos.snapshot", "take", target)
        state = json.loads(target.read_text())
        for version in (None, 1, state["version"] + 1):
            target.write_text(json.dumps({**state, "gaps": [], "version": version}))
            answer = self.python("macos.snapshot", "compare", target, "401", "700")
            self.assertEqual(answer.returncode, snapshot.INCOMPLETE)
            self.assertIn("another version", answer.stderr)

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

    def test_a_gap_before_the_installation_is_a_gap(self):
        """F-5. The directory can be read again when the comparison comes."""
        closed = self.home / "closed"
        closed.mkdir()
        self.host.closed = {str(closed)}
        error, text, records = self.owner_run(self.host.closed.clear)
        self.assertIn("not proven", str(error))
        self.assertIn(f"Not searched: {closed} (before the installation: ", text)
        self.assertEqual(records["isolation/removal"]["decision"], "BLOCKED")

    def test_another_object_at_an_old_path_is_a_leftover(self):
        """F-9. Only the same object is older than the stand."""
        old, aside = self.home / "pvboundary.log", self.home / "aside.log"

        def replace():
            old.rename(aside)
            old.write_bytes(b"x")
        for change in (replace, lambda: self.host.owners.update({old: OWNER + 1})):
            old.write_bytes(b"of a person")
            self.host.owners.pop(old, None)
            error, text, records = self.owner_run(change)
            self.assertIn("not proven", str(error))
            self.assertIn(f"file: {old}", text)
            self.assertNotIn(f"older than the stand: {old}", text)
            self.assertEqual(records["isolation/removal"]["decision"], "FAIL")
        self.assertEqual(aside.read_bytes(), b"of a person")

    def test_a_directory_that_was_replaced_during_the_run_is_no_success(self):
        """RB-63. An older empty directory is put where the stand had its own."""
        root, aside = self.host.root, self.home / "aside"
        old = self.home / "older"
        old.mkdir(mode=0o755)
        self.host.owners[old] = OWNER

        def replace():
            (root / "owner").rename(aside)
            old.rename(root / "owner")
        error, text, records = self.owner_run(replace)
        self.assertIsNotNone(error)
        self.assertIn(f"{root / 'owner'} is not the directory that the stand made", str(error))
        self.assertNotEqual(records["isolation/removal"]["decision"], "PASS")
        self.assertEqual((root / "owner").stat().st_mode & 0o777, 0o755)
        self.assertEqual(self.host.owner(root / "owner"), OWNER)
        self.assertTrue((aside / "note.bin").exists())
        self.assertTrue((root / "journal.json").exists())

    def test_the_snapshot_never_overwrites(self):
        target = self.home / "file"
        target.write_bytes(b"of a person")
        answer = self.python("macos.snapshot", "take", target)
        self.assertEqual(answer.returncode, snapshot.INCOMPLETE)
        self.assertEqual(target.read_bytes(), b"of a person")


def interrupted(step):
    """Kill a whole run after this step, then remove. Return what is wrong with the result.

    The run is a process that ends at once, so no clean-up of any kind happens. The imaginary
    part of the Mac comes back through a pipe, its files are on the disk.
    """
    case = InterruptionTests("test_every_step_of_the_run")
    case.setUp()
    try:
        return case.interrupt(step)
    finally:
        case.doCleanups()


@unittest.skipIf(sys.platform != "linux", "forks, and tests nothing of macOS")
class InterruptionTests(MacCase):
    PARTS = ("records", "jobs", "running", "owners")

    def paths(self):
        return {str(path) for path in self.host.root.parent.rglob("*")}

    def interrupt(self, step):
        files, records = self.paths(), json.dumps(self.host.records)
        reader, writer = os.pipe()
        child = os.fork()
        if not child:
            code = 1
            try:
                count, act = [0], self.host.step

                def tick(*_):
                    count[0] += 1
                    if count[0] == step:
                        with open(writer, "wb") as output:
                            pickle.dump({part: getattr(self.host, part) for part in self.PARTS},
                                        output)
                        os._exit(9)

                def after(function):
                    def call(*arguments, **options):
                        result = function(*arguments, **options)
                        tick()
                        return result
                    return call
                self.host.step = lambda: (act(), tick())
                # Changes of files count as well. The step comes after each of them.
                for name in ("mkdir", "rmdir", "unlink", "replace", "fchmod", "fsync"):
                    setattr(os, name, after(getattr(os, name)))
                opened = os.open
                create = after(opened)
                os.open = lambda path, flags, *arguments, **options: (
                    create if flags & os.O_CREAT else opened)(path, flags, *arguments, **options)
                # The snapshot changes nothing but its own file.
                snapshot.take = lambda host: {}
                snapshot.compare = lambda *_: 0
                error, text, _ = self.owner_run()
                code = 0 if error is None else print(error, text, file=sys.stderr) or 1
            finally:
                os._exit(code)
        os.close(writer)
        with open(reader, "rb") as source:
            data = source.read()
        code = os.waitstatus_to_exitcode(os.waitpid(child, 0)[1])
        if code != 9:
            return None if code == 0 else f"step {step}: the run failed"
        for part, value in pickle.loads(data).items():
            setattr(self.host, part, value)
        answer = self.python("macos.stand", "remove")
        # The document names the result directory. Everything else has to be gone or named.
        left = [path for path in sorted(self.paths() - files)
                if not Path(path).is_relative_to(self.results())]
        # A name counts for what is in it, but not the name of a directory of the system.
        silent = [path for path in left if not any(
            str(place) in answer.stderr for place in (Path(path), *Path(path).parents)
            if str(place) in left)]
        changed = json.dumps(self.host.records) != records or bool(self.host.jobs)
        if silent:
            return f"step {step}: not named: {silent} in {answer.stderr}"
        if bool(left or changed) != (answer.returncode == 1):
            return f"step {step}: code {answer.returncode}, {left}, {changed}, {answer.stderr}"
        if changed and str(self.host.root) not in answer.stderr:
            return f"step {step}: the accounts are not explained: {answer.stderr}"
        if "is not at its name any more" in answer.stderr:
            # F-16. The run deleted it before the kill and noted that first. No leftover.
            return f"step {step}: a deletion of the run itself is named: {answer.stderr}"
        data = [path for path in self.host.shared[0].iterdir() if path.name.startswith("pv-")]
        for path in data:
            # Of a measurement that was killed before it could report its directory, or
            # right after it made a file and before that was on the list. The owner has sent
            # the lines, and whoever got them has looked at it.
            shutil.rmtree(path)
        draft = self.host.root / "journal.new"
        if data and draft.exists() and draft.stat().st_size == 0:
            # The one step by hand that the guide keeps: the stand was killed in the instant
            # after it made the file for the next version of its journal, which is empty.
            self.assertIn(f"{draft} is incomplete", answer.stderr)
            draft.unlink()
        if data:
            answer = self.python("macos.stand", "remove")
            if answer.returncode or self.host.root.exists():
                return f"step {step}: the second removal: {answer.stderr}"
        return ""

    def test_every_step_of_the_run(self):
        """F-10. A kill at any step leaves nothing behind that removal does not name."""
        # A run that is killed right after it made its directory for the validator leaves
        # that directory, empty. Here it lies in a directory of this test.
        workers = min(8, os.cpu_count())
        with TemporaryDirectory() as scratch, patch.object(tempfile, "tempdir", scratch):
            with multiprocessing.get_context("fork").Pool(workers) as pool:
                step, ended = 0, False
                while not ended:
                    # A whole batch each time, and no run is stopped half way: a run that
                    # outlives its stopped worker would still write here when the directory goes.
                    for wrong in pool.map(interrupted, range(step + 1, step + 1 + 4 * workers), 1):
                        step += 1
                        if wrong is None:  # The run came to its end before this step.
                            ended = True
                            break
                        self.assertEqual(wrong, "")
                pool.close()
                pool.join()
            left = sorted(os.listdir(scratch))
        self.assertGreater(step, 300)
        # Nothing but such empty directories, and nothing of a run that came to its end.
        for name in left:
            self.assertTrue(name.startswith(("pv-check-", "tmp")), name)


class ToolHost(FakeHost):
    """The same Mac, but the real code reads the output of its tools."""
    values, processes, job = stand.Host.values, stand.Host.processes, stand.Host.job
    vault, entries = stand.Host.vault, stand.Host.entries
    calls, fail, failed = 0, None, None

    def answer(self, *command):
        done = subprocess.CompletedProcess(command, 0, "", "")
        if command[0] == "/usr/bin/find":
            return super().run(*command)
        if command[0] == "/bin/launchctl":
            done.returncode, done.stderr = 113, "Could not find service"
        elif command[0] == "/bin/ps":
            done.stdout = "".join(f"{pid} {uid} {uid}\n" for pid, uid in self.running.items())
        elif command[4] != "GroupMembership":
            done.stdout = "".join(f"{name}  {value}\n" for name, value in FakeHost.values(
                self, command[3][1:], command[4]).items())
        else:
            done.stdout = "wheel  root\nstaff  root somebody\n"
        return done

    def run(self, *command, check=True, **options):
        self.busy = True  # What the imaginary tools do themselves is no call of the snapshot.
        try:
            answer = self.answer(*command)
        finally:
            self.busy = False
        if self.count(" ".join(command)):
            if self.fail == "raise":
                raise stand.Failure("injected")
            answer = subprocess.CompletedProcess(command, 5, "", "")
        if check and answer.returncode:
            raise stand.Failure("the tool failed")
        return answer

    busy = False

    def count(self, what):
        self.calls += not self.busy
        if self.busy or self.calls != self.fail_at:
            return False
        self.failed = what
        return True


class BlindTests(MacCase):
    """F-5, F-8: every system call of the snapshot fails once. The result is never clean."""

    def setUp(self):
        super().setUp()
        self.host.__class__ = ToolHost
        (self.home / "deep/deeper").mkdir(parents=True)
        (self.home / "pvboundary.old").write_bytes(b"of a person")
        self.file = self.work / "before.json"

        def guard(name):
            call = getattr(os, name)

            def guarded(path, *arguments, **options):
                if self.host.count(f"{name} {path}"):
                    raise self.error(1, "injected")
                return call(path, *arguments, **options)
            return patch.object(os, name, guarded)
        self.guards = [guard("lstat"), guard("listdir")]

    def attempt(self, action, step, error, fail):
        """Fail one call of an action. Return whether there was such a call."""
        self.error = error
        self.host.calls, self.host.fail_at, self.host.fail, self.host.failed = 0, step, fail, None
        with self.guards[0], self.guards[1]:
            answer = self.python("macos.snapshot", action, self.file,
                                 *(["401", "700"] if action == "compare" else []))
        self.host.fail_at = None
        return answer, self.host.failed

    def check(self, action, after):
        for error, fail in ((PermissionError, "raise"), (FileNotFoundError, "code")):
            for step in range(1, 9999):
                answer, failed = self.attempt(action, step, error, fail)
                if not failed:
                    break
                with self.subTest(failed=failed, error=error.__name__):
                    after(answer)
            self.assertGreater(step, 20)
            self.assertEqual(answer.returncode, 0, answer.stderr)
            if action == "take":
                self.file.unlink()

    def test_compare(self):
        self.assertEqual(self.python("macos.snapshot", "take", self.file).returncode, 0)

        def never_clean(answer):
            self.assertNotEqual(answer.returncode, 0)
            self.assertNotIn("are the same", answer.stdout)
        self.check("compare", never_clean)

    def test_take(self):
        def noticed(answer):
            if answer.returncode:
                self.assertFalse(self.file.exists())  # The run stops here.
                return
            later = self.python("macos.snapshot", "compare", self.file, "401", "700")
            self.file.unlink()
            self.assertNotEqual(later.returncode, 0)
            self.assertNotIn("are the same", later.stdout)
        self.check("take", noticed)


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
        for hosted, sandbox, count in ((True, True, 56), (True, False, 50), (False, False, 50)):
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

    def test_every_one_of_many_refusals_has_to_arrive(self):
        """The cause of a result that was BLOCKED once in many runs: an answer that got lost."""
        total = boundary.ROUNDS * boundary.AT_ONCE
        lost = [boundary.USER] * (total - 1) + ["closed"]
        for scene, answers, outcome, decision in (
                ("closed", [boundary.USER] * total, DENIED, "PASS"),
                ("closed", lost, INCONCLUSIVE, "BLOCKED"),
                ("closed", [boundary.USER] * (total - 1), INCONCLUSIVE, "BLOCKED"),
                ("closed", ["not pending"] * total, GRANTED, "FAIL"),
                ("closed", [], INCONCLUSIVE, "BLOCKED"),
                ("open", ["not pending"] * total, GRANTED, "PASS"),
                ("open", [boundary.USER] * total, DENIED, "FAIL"),
                ("open", ["succeeded"] * total, INCONCLUSIVE, "BLOCKED")):
            measurement = boundary.Measurement.__new__(boundary.Measurement)
            measurement.records, measurement.results = [], {"open": {}, "closed": {}}
            rounds = iter(range(boundary.ROUNDS))

            def as_agent(used, *command):
                self.assertEqual(command[-1], boundary.BIN / "probe")
                at = next(rounds) * boundary.AT_ONCE
                return "".join(line + "\n" for line in answers[at:at + boundary.AT_ONCE])
            with self.subTest(scene=scene, answers=answers[-1:]), \
                    patch.object(measurement, "as_agent", as_agent), \
                    patch.object(boundary.common, "runner", return_value=None), \
                    patch.object(boundary.common, "elevated", return_value=False):
                measurement.probe_refusals(scene)
                item, = measurement.records
                self.assertEqual((item["observed"], item["decision"]), (outcome, decision))
                self.assertEqual(item["test"], "isolation/approval-refusal-repeated")
                self.assertIn(f"{total} requests to decide", item["notes"])

    def test_the_lists_differ_by_the_sandbox_only(self):
        hosted, owner = (boundary.probes.REQUIRED[name]
                         for name in ("macos-boundary", "macos-boundary-owner"))
        self.assertEqual([name for name in hosted if not name.startswith("sandbox-")], owner)


class SnapshotTests(unittest.TestCase):
    def test_differences(self):
        before = {"a": 1, "b": [1, 2], "c": None}
        self.assertEqual(snapshot.differences(before, before), [])
        self.assertEqual(snapshot.differences(before, {"a": 1, "b": [1, 3], "d": 0}),
                         ["new: d 0", "missing: c None", "changed: b [1, 2] [1, 3]"])

    def test_depth(self):
        with TemporaryDirectory() as temporary:
            (Path(temporary) / "a/b/c").mkdir(parents=True)
            for depth, names in ((1, "a"), (2, "ab"), (None, "abc")):
                found = stand.Host().tree(temporary, depth).found
                self.assertEqual(sorted(Path(path).name for path in found), list(names))

    @unittest.skipIf(sys.platform == "win32", "find")
    def test_every_level_is_searched_once(self):
        with TemporaryDirectory() as temporary:
            temporary = str(Path(temporary).resolve())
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
            seen = snapshot.traces(Host(), [], [temporary])
        self.assertEqual(sorted(seen.found), sorted(f"file: {temporary}/{name}" for name in names))
        self.assertEqual(seen.gaps, {})

    def test_the_upper_levels_do_not_depend_on_find(self):
        """F-5. On a hosted Mac find reported errors for six top-level directories that existed."""
        with TemporaryDirectory() as temporary:
            temporary = str(Path(temporary).resolve())
            (Path(temporary) / "a/b/c").mkdir(parents=True)
            (Path(temporary) / "a/PvBoundary.log").touch()
            asked = []

            class Host(stand.Host):
                def run(self, *command, **options):
                    asked.append(command[2])
                    return subprocess.CompletedProcess(command, 0, "", "")

                def look(self, path):
                    info = super().look(path)
                    number = 700 if Path(path).name == "a" else 1
                    return SimpleNamespace(st_mode=info.st_mode, st_dev=info.st_dev,
                                           st_uid=number, st_gid=1)
            seen = snapshot.search(Host(), ["-print"], [700], [temporary])
        self.assertEqual(set(seen.found), {f"{temporary}/a", f"{temporary}/a/PvBoundary.log"})
        self.assertEqual((asked, seen.gaps), ([f"{temporary}/a/b"], {}))

    def test_a_directory_that_goes_does_not_hide_the_others(self):
        """F-8. It disappears between its name and the look at it."""
        with TemporaryDirectory() as temporary:
            names = [Path(temporary) / "upper" / name for name in "abc"]
            for path in names:
                path.mkdir(parents=True)

            class Host(stand.Host):
                def look(self, path):
                    if Path(path) == names[1] and names[1].exists():
                        names[1].rmdir()
                    return super().look(path)
            seen = Host().tree(temporary, 2)
            self.assertEqual({path for path in map(Path, seen.found) if path in names},
                             {names[0], names[2]})
            self.assertEqual(seen.gaps, {})

    def test_an_error_is_not_the_answer_that_a_file_is_gone(self):
        class Host(stand.Host):
            def look(self, path):
                if Path(path).name == "a":
                    raise PermissionError(1, "refused")
                return super().look(path)
        with TemporaryDirectory() as temporary:
            for name in "ab":
                (Path(temporary) / name).mkdir()
            seen = Host().tree(temporary)
            self.assertEqual((list(seen.found), seen.gaps),
                             ([f"{temporary}/b"], {f"{temporary}/a": "refused"}))

    def test_all_files_of_a_scene_are_in_its_place(self):
        """F-10. The access stand makes its keychain in the temporary directory."""
        seen = []

        def start(*_, env, **options):
            seen.append(env and env["TMPDIR"])
            raise InterruptedError
        with TemporaryDirectory() as temporary, \
                patch.object(boundary.probes.subprocess, "Popen", start):
            place = Path(temporary).resolve() / "pv-1"
            for name in (place, None):
                with self.assertRaises((InterruptedError, UnboundLocalError)):
                    boundary.probes.scene("granted", None, None, place=name)
            self.assertFalse(place.exists())
        self.assertEqual(seen, [f"{place}/tmp", None])

    def test_an_incomplete_search_is_noticed(self):
        """F-5. Only a file that is gone is no gap."""
        with TemporaryDirectory() as temporary:
            there = f"{temporary}/a: b"
            Path(there, "below").mkdir(parents=True)
            cases = ((f"find: {there}: Permission denied\n", 1, {there}),
                     (f"find: {there}: No such file or directory\n", 1, {there}),
                     (f"find: {temporary}/x: No such file or directory\n", 1, set()),
                     ("find: fts_read: Input/output error\n", 1, {"/a"}),
                     ("", 1, {"/a"}), ("", -9, {"/a"}), ("", 0, set()))
            for errors, code, wanted in cases:
                with self.subTest(errors=errors, code=code):
                    answer = subprocess.CompletedProcess([], code, "/found\n", errors)
                    seen = snapshot.read_answer(stand.Host(), "/a", answer)
                    self.assertEqual((set(seen.gaps), set(seen.found)), (wanted, {"/found"}))

            class Slow(stand.Host):
                def run(self, *command, **options):
                    raise subprocess.TimeoutExpired(command, 1)
            self.assertEqual(snapshot.search(Slow(), ["-print"], [], [temporary]).gaps,
                             {f"{there}/below": "find did not finish"})

    @unittest.skipIf(sys.platform == "win32" or not hasattr(os, "geteuid") or not os.geteuid(),
                     "needs file modes that hold")
    def test_a_closed_directory_is_noticed(self):
        with TemporaryDirectory() as temporary:
            closed = Path(temporary) / "closed"
            closed.mkdir(mode=0)
            seen = stand.Host().tree(temporary)
            self.assertEqual((list(seen.found), seen.gaps),
                             ([str(closed)], {str(closed): "Permission denied"}))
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
