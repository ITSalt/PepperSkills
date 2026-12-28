"""The parts of the boundary stand that do not need macOS, above all its removal."""
import json
import os
from pathlib import Path
import plistlib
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
        self.pause, self.exit_code, self.restarts, self.late = 0, None, [], []

    def step(self):
        """Every change of the system counts, so that a test can fail each one in turn."""
        self.calls += 1
        if self.calls == self.fail_at:
            raise stand.Failure("injected")

    def run(self, *command, **options):
        raise AssertionError(f"unexpected command {command}")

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


class ResultTests(unittest.TestCase):
    def test_only_the_exact_refusal_counts(self):
        for text, outcome in (("none", GRANTED), ("refused: user", DENIED), ("closed", INCONCLUSIVE),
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
        records = []
        for name in boundary.probes.REQUIRED["macos-boundary"]:
            control = name.endswith("-control")
            name = name.removesuffix("-control")
            decision = ("BLOCKED" if name in boundary.INTERFACE else
                        "PASS" if control else boundary.FINDINGS.get(name, "PASS"))
            records.append({"test": f"isolation/{name}", "decision": decision, "notes": "",
                            "expected": GRANTED if control else DENIED})
        self.assertEqual(boundary.check(records, True), {})
        for index, item in enumerate(records):
            with self.assertRaises(SystemExit):
                boundary.check(records[:index] + records[index + 1:], True)
            other = {**item, "decision": "FAIL" if item["decision"] != "FAIL" else "PASS"}
            self.assertTrue(boundary.check([*records[:index], other, *records[index + 1:]], True))


class SnapshotTests(unittest.TestCase):
    def test_differences(self):
        before = {"users": {"a": 1}, "files": ["x", "y"]}
        self.assertEqual(snapshot.differences(before, before), [])
        found = snapshot.differences(before, {"users": {"a": 2}, "files": ["x", "z"]})
        self.assertEqual(len(found), 4)

    def test_depth(self):
        with TemporaryDirectory() as temporary:
            (Path(temporary) / "a/b/c").mkdir(parents=True)
            names = [Path(path).name for path in snapshot.listing(temporary, 2)]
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
            found = snapshot.traces(Host(), [], [temporary])
        self.assertEqual(sorted(found), sorted(f"file: {temporary}/{name}" for name in names))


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
