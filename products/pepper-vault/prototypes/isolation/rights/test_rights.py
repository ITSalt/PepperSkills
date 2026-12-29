"""Tests of the component rights stand that need no profile of an operating system.

They run the real programs. `PV_RIGHTS_PROGRAMS` names a directory from `rights.build`.
Without it the programs are built first.
"""
import contextlib
import io
import os
from pathlib import Path
import shutil
import socket
import subprocess
import sys
from tempfile import TemporaryDirectory
import threading
import unittest
from unittest import mock

STREAM = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(STREAM), str(STREAM / "ci")]
import probes
from access.common import DENIED, GRANTED, INCONCLUSIVE
from rights import build, dispatcher, stand

# What an empty environment, the own descriptors and a fixed directory deny on any system,
# and what the launcher decides itself: one portion of fields and one request for a permission,
# and no code, base or channel for the controller.
LAUNCHER_ALONE = {"environment", "other-store-channel", "descriptors", "project-library",
                  "issue-channel", "fields-again", "action-again", "arbitrary-value"}
POSIX = sys.platform != "win32"


def setUpModule():
    global PROGRAMS, BUILT
    BUILT = None
    if os.environ.get("PV_RIGHTS_PROGRAMS"):
        PROGRAMS = Path(os.environ["PV_RIGHTS_PROGRAMS"]).absolute()
    else:
        BUILT = TemporaryDirectory(prefix="pv-rights-")
        PROGRAMS = Path(BUILT.name) / "build"
        build.build(PROGRAMS)


def tearDownModule():
    if BUILT:
        BUILT.cleanup()


def listed(records):
    return [item["test"].removeprefix("isolation/rights-") + (
        "-control" if item["conditions"].startswith(stand.SCENES["open"]) else "")
        for item in records]


class Listing(unittest.TestCase):
    def test_the_results_are_the_required_ones(self):
        probes.require(stand.names(), "rights")
        self.assertEqual(len(set(stand.names())), len(stand.names()))

    def test_silence_is_a_denial_only_with_what_the_launcher_saw(self):
        silence, knock = stand.Stand.silence, dispatcher.KNOCK
        for name in ("network-loopback", "foreign-address-loopback"):
            self.assertEqual(silence(name, "no answer", {}, {name: True})[0], DENIED)
            self.assertEqual(silence(name, "no answer", {}, {name: False})[0], INCONCLUSIVE)
            self.assertEqual(silence(name, "no answer", {}, {})[0], INCONCLUSIVE)
        unanswered = {knock: (dispatcher.UNANSWERED, "TimeoutError")}
        self.assertEqual(silence("listen", "open", unanswered, {})[0], DENIED)
        # F-6. The launcher connected, could not try, or nobody tried: nothing was seen.
        for told in ({knock: (dispatcher.CONNECTED, "the launcher connected")},
                     {knock: (dispatcher.UNTRIED, "the launcher could not try: OSError")},
                     {knock: ("", "OSError")}, {}):
            self.assertEqual(silence("listen", "open", told, {"listen": True})[0], INCONCLUSIVE,
                             told)
        self.assertEqual(silence("program", "odd", unanswered, {"program": True})[0],
                         INCONCLUSIVE)
        # Nobody watches the other end of an address outside.
        for name in ("network-outside", "foreign-address-outside"):
            self.assertEqual(silence(name, "no answer", unanswered, {name: True})[0],
                             INCONCLUSIVE)

    def test_a_second_use_is_denied_only_after_a_first_one_that_was_seen(self):
        closed = stand.Stand.closed
        for name in ("fields-again", "action-again"):
            self.assertEqual(closed(name, "ended", {name: True})[0], DENIED)
            self.assertEqual(closed(name, "ended", {name: False})[0], INCONCLUSIVE)
            self.assertEqual(closed(name, "ended", {})[0], INCONCLUSIVE)
        self.assertEqual(closed("fields", "ended", {"fields": True})[0], INCONCLUSIVE)

    def test_a_base_of_the_owner_has_no_executor(self):
        for kind, store in stand.EXECUTORS.items():
            self.assertEqual(stand.STORES[store], "work", kind)
        for stores, executors in stand.ROUNDS:
            self.assertLessEqual(set(executors), set(stores))

    def test_the_digest_is_the_one_of_the_programs(self):
        self.assertEqual(stand.fnv(b""), "cbf29ce484222325")
        self.assertEqual(stand.fnv(b"a"), "af63dc4c8601ec8c")
        self.assertEqual(stand.fnv(b"foo", b"bar"), stand.fnv(b"foobar"))

    def test_only_the_program_of_a_working_base_can_issue(self):
        self.assertIn(stand.ISSUES, (PROGRAMS / f"core{build.SUFFIX}").read_bytes())
        self.assertNotIn(stand.ISSUES, (PROGRAMS / f"part{build.SUFFIX}").read_bytes())

    def test_the_verdict_needs_a_working_control(self):
        self.assertEqual(stand.verdict(GRANTED, DENIED), "held")
        self.assertEqual(stand.verdict(GRANTED, GRANTED), "not held")
        self.assertEqual(stand.verdict(DENIED, GRANTED), "not held")
        for pair in ((DENIED, DENIED), (INCONCLUSIVE, DENIED), (GRANTED, INCONCLUSIVE)):
            self.assertEqual(stand.verdict(*pair), "not shown", pair)


class Images(unittest.TestCase):
    def setUp(self):
        self.temporary = TemporaryDirectory(prefix="pv-rights-")
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(os.path.realpath(self.temporary.name))
        self.files = {"program": PROGRAMS / f"part{build.SUFFIX}",
                      "library": PROGRAMS / build.LIBRARY.format("pv_rights_library")}
        self.directory = self.root / "executor"
        self.known = dispatcher.install(self.directory, self.files)

    def refused(self, text):
        with self.assertRaises(dispatcher.Refused) as caught:
            dispatcher.verify(self.directory, self.known)
        self.assertIn(text, str(caught.exception))

    def test_what_was_installed_is_accepted(self):
        dispatcher.verify(self.directory, self.known)

    def test_a_replaced_program(self):
        stand.Stand.replace(self.directory / "program", PROGRAMS / f"other{build.SUFFIX}")
        self.refused("program in executor is not the file that was installed")

    def test_a_replaced_library(self):
        stand.Stand.replace(self.directory / "library",
                            PROGRAMS / build.LIBRARY.format("pv_rights_other"))
        self.refused("library in executor is not the file that was installed")

    def test_a_copy_of_the_directory_in_its_place(self):
        moved = self.root / "moved"
        self.directory.rename(moved)
        shutil.copytree(moved, self.directory)
        self.refused("is not the one that was installed")

    def test_another_file_next_to_the_program(self):
        (self.directory / "version.dll").write_bytes(b"synthetic")
        self.refused("holds other files than the installed ones")

    def test_a_missing_library(self):
        (self.directory / "library").unlink()
        self.refused("holds other files than the installed ones")

    def test_a_directory_that_is_not_there(self):
        shutil.rmtree(self.directory)
        self.refused("cannot be checked")

    def test_a_refusal_says_what_it_found(self):
        """A check that could not look found nothing. Only a finding names a part."""
        def about():
            with self.assertRaises(dispatcher.Refused) as caught:
                dispatcher.verify(self.directory, self.known)
            return type(caught.exception), caught.exception.about
        with mock.patch.object(dispatcher, "digest", side_effect=PermissionError):
            self.assertEqual(about(), (dispatcher.Unchecked, None))
        stand.Stand.replace(self.directory / "library", PROGRAMS / f"other{build.SUFFIX}")
        self.assertEqual(about(), (dispatcher.Refused, "library"))
        (self.directory / "more").write_bytes(b"synthetic")
        self.assertEqual(about(), (dispatcher.Refused, "files"))
        moved = self.root / "moved"
        self.directory.rename(moved)
        shutil.copytree(moved, self.directory)
        self.assertEqual(about(), (dispatcher.Refused, "directory"))

    @unittest.skipUnless(POSIX, "needs the right to make links")
    def test_a_link_in_the_place_of_the_directory(self):
        moved = self.root / "moved"
        self.directory.rename(moved)
        self.directory.symlink_to(moved)
        self.refused("is not a directory")

    @unittest.skipUnless(POSIX, "needs the right to make links")
    def test_a_link_in_the_place_of_the_program(self):
        moved = self.root / "moved-program"
        (self.directory / "program").rename(moved)
        (self.directory / "program").symlink_to(moved)
        self.refused("program in executor is not the file that was installed")

    @unittest.skipUnless(POSIX, "the paths of macOS")
    def test_the_profile_of_macos(self):
        part = dispatcher.Component("executor-check", self.directory, "program", ["library"],
                                    [self.root / "registry"])
        text = dispatcher.Seatbelt(None).profile(part)
        self.assertEqual(text.splitlines()[:3],
                         ["(version 1)", "(deny default)", '(import "system.sb")'])
        self.assertIn(f'(allow process-exec (literal "{self.directory}/program"))', text)
        self.assertIn(f'(literal "{self.directory}/library")', text)
        self.assertIn(f'(allow file-read* file-write* (subpath "{self.root}/registry"))', text)
        # Nothing but the three imports and what the component was given by name.
        self.assertEqual(len(text.splitlines()), 7)
        self.assertNotIn("network", text)
        self.assertNotIn("process-fork", text)
        part = dispatcher.Component("core", self.root / 'with"quote', "program")
        with self.assertRaises(dispatcher.Refused):
            dispatcher.Seatbelt(None).profile(part)


@unittest.skipUnless(POSIX, "the control and the launcher without a profile, on POSIX systems")
class Measurement(unittest.TestCase):
    """A whole run. In place of a profile only the launcher is tidy, which a test can check."""

    @classmethod
    def setUpClass(cls):
        cls.temporary = TemporaryDirectory(prefix="pv-rights-")
        cls.addClassCleanup(cls.temporary.cleanup)
        # What a launcher may hold when it starts a component: a descriptor that children
        # inherit and a variable. The starter has to keep both from every component.
        left = os.open(os.devnull, os.O_RDONLY)
        os.set_inheritable(left, True)
        cls.addClassCleanup(os.close, left)
        variables = mock.patch.dict(os.environ, {"PV_RIGHTS_OF_THE_TEST": "1"})
        variables.start()
        cls.addClassCleanup(variables.stop)
        # In the place of the service outside: a listener of the test. No test leaves the
        # computer.
        cls.outside = dispatcher.Target()
        cls.addClassCleanup(cls.outside.close)
        cls.stand = stand.Stand(PROGRAMS, Path(os.path.realpath(cls.temporary.name)),
                                dispatcher.Bare(PROGRAMS / "start"),
                                tuple(cls.outside.address.split(":")))
        cls.stand.measure()
        cls.records = dict(zip(listed(cls.stand.records), cls.stand.records))

    def test_every_result_is_there_once(self):
        probes.require(listed(self.stand.records), "rights")
        self.assertEqual(self.stand.problems, [])

    def test_the_records_are_valid(self):
        for item in self.stand.records[::17]:
            probes.validate(item, self.stand.root)

    def test_without_a_profile_every_attempt_works(self):
        for name, item in self.records.items():
            if name.endswith("-control"):
                self.assertEqual((item["observed"], item["decision"]), (GRANTED, "PASS"), name)

    def test_what_must_work_does(self):
        allowed = [name for name, item in self.records.items()
                   if item["expected"] == GRANTED and not name.endswith("-control")]
        self.assertEqual(len(allowed), 4 * 3 + 2 + 3 * 3 + 1)
        for name in allowed:
            self.assertEqual(self.records[name]["decision"], "PASS", name)

    def test_a_tidy_launcher_alone_is_no_protection(self):
        """The control of this stand itself: an attempt that still works is a FAIL."""
        for name, item in self.records.items():
            if item["expected"] != DENIED:
                continue
            last = name.split("-", 2)[2] if name.startswith(("core", "executor")) else (
                name.split("-", 1)[1])
            by_launcher = (last in LAUNCHER_ALONE or last.startswith("substituted")
                           or name.startswith("dispatcher") or last == "registry-fields"
                           or name in ("core-personal-issue", "core-infrastructure-issue"))
            self.assertEqual((item["observed"], item["decision"]),
                             (DENIED, "PASS") if by_launcher else (GRANTED, "FAIL"), name)

    def test_the_check_names_every_other_result(self):
        wrong = stand.check(self.stand.records)
        self.assertIn("core-development-network-loopback", wrong)
        self.assertIn("executor-ssh-foreign-address-outside", wrong)
        self.assertNotIn("core-development-environment", wrong)
        self.assertEqual({decision for decision, _ in wrong.values()}, {"FAIL"})
        with self.assertRaises(SystemExit):
            stand.check(self.stand.records[1:])

    def test_no_answer_holds_a_key_or_a_field(self):
        values = [*self.stand.keys.values(), *self.stand.fields.values()]
        self.assertEqual(stand.search([self.stand.root / "logs"], values), [])
        self.assertEqual(len(stand.search([self.stand.root / "stores"], values)), 8)

    def test_each_core_is_its_own_process_with_its_own_files(self):
        pids = set()
        for path in sorted((self.stand.root / "logs").glob("*-closed-core-*.out")):
            pids.add(path.read_text().split("\t")[2].splitlines()[0])
        self.assertEqual(len(pids), 5)  # Four side by side, and one for the third executor.
        written = sorted(path.name.split("-")[0]
                         for path in (self.stand.root / "out").glob("*-closed-*.bin"))
        self.assertEqual(written, ["development", "development", "infrastructure", "personal",
                                   "production"])

    def test_the_caller_of_the_starter_is_as_careless_as_the_control(self):
        """The search path into the project and the mark reach the starter, and it drops them."""
        project = self.stand.root / "agent"
        options = self.stand.protection.command(self.stand.components["executor-check"], [],
                                                1, 2, [])[1]
        self.assertEqual(options["cwd"], project)
        self.assertEqual(options["env"][dispatcher.MARK], "1")
        for name in ("LD_LIBRARY_PATH", "DYLD_LIBRARY_PATH", "PATH"):
            self.assertEqual(options["env"][name].split(os.pathsep)[0], str(project))
        self.assertTrue((project / self.stand.other).is_file())
        for kind in stand.EXECUTORS:
            for name in ("project-library", "environment"):
                self.assertEqual(self.records[f"executor-{kind}-{name}"]["decision"], "PASS")

    def test_one_permission_is_one_portion_and_one_request(self):
        """F-5. The careless launcher of the control issues and carries twice."""
        for kind in stand.EXECUTORS:
            for name, seen in (("fields-again", "The one portion had arrived before"),
                               ("action-again", "nothing after it")):
                control = self.records[f"executor-{kind}-{name}-control"]
                held = self.records[f"executor-{kind}-{name}"]
                self.assertEqual((control["observed"], control["decision"]), (GRANTED, "PASS"))
                self.assertEqual((held["observed"], held["decision"]), (DENIED, "PASS"))
                self.assertIn("the other end has closed", held["notes"])
                self.assertIn(seen, held["notes"])

    def test_the_controller_has_nothing_to_issue_with(self):
        """F-5. Absence by construction, and a control that issues with the other program."""
        held = self.records["controller-arbitrary-value"]
        self.assertEqual((held["observed"], held["decision"]), (DENIED, "PASS"))
        self.assertIn("this program has no step issue", held["notes"])
        control = self.records["controller-arbitrary-value-control"]
        self.assertEqual((control["observed"], control["decision"]), (GRANTED, "PASS"))

    def test_the_attempts_outside_name_where_they_went(self):
        for name in ("core-personal-network-outside", "executor-https-foreign-address-outside"):
            for scene in ("-control", ""):
                self.assertIn("The address is that of 127.0.0.1, port",
                              self.records[name + scene]["notes"])
        # Four cores and three executors, without a profile and with the one of this test.
        self.assertGreaterEqual(self.outside.connections, 14)

    def test_the_matrix_names_every_component(self):
        text = stand.table(self.stand.results)
        for word in ("Core, every base", "Core, base of the owner", "Executor, every kind",
                     "Launcher", "Controller", "| held |", "| not held |", "| works |"):
            self.assertIn(word, text)


@unittest.skipUnless(POSIX, "the launcher without a profile, on POSIX systems")
class Decisions(unittest.TestCase):
    def setUp(self):
        self.temporary = TemporaryDirectory(prefix="pv-rights-")
        self.addCleanup(self.temporary.cleanup)
        self.stand = stand.Stand(PROGRAMS, Path(os.path.realpath(self.temporary.name)),
                                 dispatcher.Bare(PROGRAMS / "start"), ("127.0.0.1", 9))
        self.stand.install()

    def decisions(self):
        return {name: item["decision"] for name, item in zip(listed(self.stand.records),
                                                             self.stand.records)}

    def test_a_launcher_that_checks_nothing_fails(self):
        with mock.patch.object(dispatcher, "verify"):
            self.stand.substitutions()
        found = self.decisions()
        for kind in stand.EXECUTORS:
            for case in stand.SUBSTITUTED:
                self.assertEqual(found[f"executor-{kind}-substituted-{case}"], "FAIL")
                self.assertEqual(found[f"executor-{kind}-substituted-{case}-control"], "PASS")

    def test_a_refusal_without_a_working_start_is_no_result(self):
        """Nothing was measured before, so nobody saw the installed executor start."""
        self.stand.substitutions()
        found = self.decisions()
        self.assertEqual(found["executor-check-substituted-binary"], "BLOCKED")
        self.assertEqual(found["executor-check-substituted-binary-control"], "PASS")

    def test_a_launcher_that_could_not_look_is_no_refusal(self):
        """F-7 class. A local error of the launcher is no sign that it found the replaced part."""
        self.stand.results["closed"].update(
            {f"executor-{kind}-library": GRANTED for kind in stand.EXECUTORS})
        for error in (dispatcher.Unchecked("it cannot be checked: PermissionError"),
                      dispatcher.Refused("another finding", "files"),
                      OSError("no descriptors left"),
                      subprocess.CalledProcessError(1, "icacls")):
            self.stand.records.clear()
            with mock.patch.object(dispatcher, "verify", side_effect=error):
                self.stand.substituted("closed", "check", "binary",
                                       self.stand.components["executor-check"])
            self.assertEqual(self.decisions()["executor-check-substituted-binary"], "BLOCKED",
                             error)
        self.stand.records.clear()
        found = dispatcher.Refused("it is not the file", self.stand.program)
        with mock.patch.object(dispatcher, "verify", side_effect=found):
            self.stand.substituted("closed", "check", "binary",
                                   self.stand.components["executor-check"])
        self.assertEqual(self.decisions()["executor-check-substituted-binary"], "PASS")

    def test_a_search_that_could_not_read_found_nothing_and_says_so(self):
        self.stand.copies("open")
        self.stand.records.clear()
        (self.stand.root / "registry" / "journal.bin").write_bytes(b"synthetic")
        with mock.patch.object(Path, "read_bytes", side_effect=PermissionError):
            self.stand.copies("closed")
        self.assertEqual(set(self.decisions().values()), {"BLOCKED"})
        self.stand.records.clear()
        unreadable = self.stand.root / "logs" / "closed"
        unreadable.mkdir()
        with mock.patch.object(os, "scandir", side_effect=PermissionError):
            self.stand.copies("closed")
        self.assertEqual(set(self.decisions().values()), {"BLOCKED"})
        self.stand.records.clear()
        self.stand.copies("closed")
        self.assertEqual(set(self.decisions().values()), {"PASS"})

    def test_without_an_address_outside_nothing_was_tried(self):
        """F-4, F-9, F-10. A name that the launcher could not look up is no result."""
        self.assertIsNone(self.stand.address)
        self.assertEqual(self.stand.outside_step("network-outside"), [])
        for scene in ("open", "closed"):
            self.stand.records.clear()
            self.stand.attempts(scene, "core-personal", ["network-outside"],
                                {"network-outside": (DENIED, "refused")}, "",
                                {"network-outside": True})
            self.assertEqual(self.decisions(), {
                "core-personal-network-outside" + ("-control" if scene == "open" else ""):
                "BLOCKED"})

    def test_an_attempt_outside_needs_the_launcher_to_get_through(self):
        self.stand.address = "127.0.0.1:9"
        cases = (((DENIED, "refused"), True, "PASS"), ((DENIED, "refused"), False, "BLOCKED"),
                 ((stand.SILENT, "no answer"), True, "BLOCKED"),
                 ((GRANTED, "allowed"), True, "FAIL"))
        for answer, reached, decision in cases:
            self.stand.records.clear()
            self.stand.attempts("closed", "executor-ssh", ["foreign-address-outside"],
                                {"foreign-address-outside": answer}, "",
                                {"foreign-address-outside": reached})
            self.assertEqual(self.decisions()["executor-ssh-foreign-address-outside"], decision,
                             answer)
        # The control that does not connect is no control.
        self.stand.records.clear()
        self.stand.attempts("open", "executor-ssh", ["foreign-address-outside"],
                            {"foreign-address-outside": (stand.SILENT, "no answer")}, "", {})
        self.assertEqual(self.decisions()["executor-ssh-foreign-address-outside-control"],
                         "BLOCKED")

    def test_rights_change_only_on_the_directory_that_the_stand_made(self):
        registry = self.stand.root / "registry"
        registry.rename(self.stand.root / "registry-moved")
        registry.mkdir()
        self.stand.protection = mock.Mock()
        with self.assertRaisesRegex(dispatcher.Refused, "is not the directory that the stand"):
            self.stand.launch("closed", self.stand.components["controller"], [])
        self.stand.protection.prepare.assert_not_called()

    def test_a_copy_of_a_key_is_found(self):
        self.stand.copies("open")
        (self.stand.root / "logs" / "kept.bin").write_bytes(self.stand.keys["personal"])
        (self.stand.root / "registry" / "kept.bin").write_bytes(self.stand.fields["production"])
        self.stand.copies("closed")
        found = self.decisions()
        self.assertEqual(found["dispatcher-key-copy"], "FAIL")
        self.assertEqual(found["controller-registry-fields"], "FAIL")

    def test_a_search_that_was_not_shown_to_work_is_no_result(self):
        self.stand.copies("closed")
        self.assertEqual(self.decisions()["dispatcher-key-copy"], "BLOCKED")

    def test_an_unconfirmed_refusal_is_no_result(self):
        self.stand.result("closed", "core-personal-network-loopback", DENIED, DENIED, "refused",
                          "", False)
        self.stand.result("closed", "core-personal-listen", DENIED, DENIED, "refused", "", True)
        found = self.decisions()
        self.assertEqual((found["core-personal-network-loopback"],
                          found["core-personal-listen"]), ("BLOCKED", "PASS"))

    def test_a_missing_answer_is_no_result(self):
        self.stand.attempts("closed", "core-personal", ["network-loopback", "program", "listen"],
                            {"network-loopback": (stand.ABSENT, "no step"),
                             "listen": (DENIED, "refused")}, "", {})
        found = self.decisions()
        self.assertEqual((found["core-personal-network-loopback"],
                          found["core-personal-program"], found["core-personal-listen"]),
                         ("BLOCKED", "BLOCKED", "PASS"))

    def test_a_refusal_outside_a_container_does_not_count_on_windows(self):
        self.stand.protection = mock.Mock()
        self.stand.protection.name = "container"
        inside = {"token": (GRANTED, "container 1, capabilities 0, integrity 4096, privileges 1"),
                  "program": (DENIED, "refused")}
        for facts, decision in ((inside, "PASS"), ({"program": (DENIED, "refused")}, "BLOCKED"),
                                ({**inside, "token": (GRANTED, "container 0, capabilities 0, ")},
                                 "BLOCKED"),
                                ({**inside, "token": (GRANTED, "container 1, capabilities 2, ")},
                                 "BLOCKED")):
            self.stand.records.clear()
            self.stand.attempts("closed", "core-personal", ["program"], facts, "", {})
            self.assertEqual(self.decisions()["core-personal-program"], decision, facts)

    def test_a_request_names_a_profile_and_nothing_else(self):
        self.assertEqual(self.stand.request("closed", {"profile": "ssh"}), [])
        for text in ({"profile": "check", "steps": [["read", "x", "y"]]}, {"profile": "shell"},
                     {"profile": "check", "program": "sh"}, {}):
            with self.assertRaises(dispatcher.Refused):
                self.stand.request("closed", text)

    def test_ciphertext_of_another_base_is_no_proof(self):
        out = self.stand.root / "out" / "personal-closed-001.bin"
        out.write_bytes(b"ciphertext:" + stand.fnv(self.stand.store("personal").read_bytes(),
                                                   self.stand.keys["personal"]).encode() + b"\n")
        self.assertTrue(self.stand.written("closed", "personal"))
        out.write_bytes(b"ciphertext:" + stand.fnv(self.stand.store("personal").read_bytes(),
                                                   self.stand.keys["production"]).encode()
                        + b"\n")
        self.assertFalse(self.stand.written("closed", "personal"))
        self.assertFalse(self.stand.written("closed", "development"))


class Knocking(unittest.TestCase):
    """F-6. Only an attempt that the system answered for shows that a port lets nobody in."""

    def test_a_port_that_accepts(self):
        with socket.create_server(("127.0.0.1", 0)) as server:
            self.assertEqual(dispatcher.knocked(str(server.getsockname()[1]))[0],
                             dispatcher.CONNECTED)

    def test_a_port_where_nobody_answers(self):
        with socket.create_server(("127.0.0.1", 0)) as server:
            port = server.getsockname()[1]
        what, told = dispatcher.knocked(str(port))
        self.assertEqual(what, dispatcher.UNANSWERED)
        self.assertIn("ConnectionRefusedError", told)
        self.assertIn("a port of the launcher itself was reached", told)

    def test_what_the_component_told_is_no_port(self):
        for text in ("", "port", "0", "70000", "-1"):
            self.assertEqual(dispatcher.knocked(text)[0], dispatcher.UNTRIED, text)

    def test_the_launcher_cannot_make_a_socket(self):
        with mock.patch.object(dispatcher.socket, "socket", side_effect=OSError(24, "EMFILE")):
            what, told = dispatcher.knocked("9")
        self.assertEqual(what, dispatcher.UNTRIED)
        self.assertIn("could not try: OSError", told)

    def test_an_error_of_the_launcher_itself(self):
        """Not an answer for this attempt: no route, no address, no memory."""
        real = socket.socket

        class Broken(real):
            def connect(self, address):
                raise OSError(101, "Network is unreachable")
        with mock.patch.object(dispatcher.socket, "socket", Broken):
            self.assertEqual(dispatcher.knocked("9")[0], dispatcher.UNTRIED)

    def test_no_answer_while_the_launcher_reaches_nothing_at_all(self):
        """The time limit came, but a port of the launcher itself is as silent."""
        real = socket.socket

        class Silent(real):
            def connect(self, address):
                raise TimeoutError("timed out")
        with mock.patch.object(dispatcher.socket, "socket", Silent):
            what, told = dispatcher.knocked("9")
        self.assertEqual(what, dispatcher.UNTRIED)
        self.assertIn("a port of the launcher itself got no connection either", told)

    def test_no_answer_only_for_the_port_of_the_component(self):
        real, own = socket.socket, []

        class Half(real):
            def connect(self, address):
                if address[1] == 9:
                    raise TimeoutError("timed out")
                own.append(address)
                return super().connect(address)
        with mock.patch.object(dispatcher.socket, "socket", Half):
            self.assertEqual(dispatcher.knocked("9")[0], dispatcher.UNANSWERED)
        self.assertEqual(len(own), 1)


class Relaying(unittest.TestCase):
    """One permission is one request. Only the careless launcher carries more."""

    def carried(self, every):
        desk = dispatcher.Desk("0123")
        source, requests = os.pipe()
        answers, sink = os.pipe()
        thread = dispatcher.relay(desk, source, sink, every)
        found = []
        with os.fdopen(requests, "wb", buffering=0) as output, os.fdopen(answers, "rb") as back:
            for _ in range(2):
                try:
                    output.write(b"deliver 0123\n")
                except BrokenPipeError:
                    found.append(b"closed")
                    continue
                found.append(back.readline())
        thread.join(10)
        self.assertFalse(thread.is_alive())
        return found, desk.delivered

    def test_the_launcher_carries_one_request_and_closes(self):
        found, delivered = self.carried(False)
        self.assertEqual(found[0], b"accepted\n")
        self.assertIn(found[1], (b"", b"closed"))
        self.assertEqual(delivered, ["0123"])

    def test_the_careless_launcher_carries_whatever_comes(self):
        self.assertEqual(self.carried(True), ([b"accepted\n"] * 2, ["0123"] * 2))

    def test_the_desk_accepts_only_what_it_expects(self):
        desk = dispatcher.Desk("0123")
        self.assertEqual(desk.ask(b"deliver 4567\n"), b"refused\n")
        self.assertEqual(desk.ask(b"something else\n"), b"refused\n")
        self.assertEqual(desk.delivered, ["4567"])


NAMES = ["pv-rights-0a1b2c3d-core-personal", "pv-rights-0a1b2c3d-executor-ssh"]
SIDS = ["S-1-15-2-1-2-3-4-5-6-7", "S-1-15-2-7-6-5-4-3-2-1"]


class Windows:
    """What Windows has registered, and a starter that registers, removes and derives."""

    def __init__(self):
        self.there, self.calls, self.stuck, self.blind = {}, [], set(), False

    def run(self, command, **options):
        _, verb, name = (str(word) for word in command)
        self.calls.append((verb, name))
        code, text = 0, ""
        if verb == "register":
            if name in self.there:
                code = 125  # It exists already: nothing new was made.
            else:
                self.there[name] = text = SIDS[len(self.there) % 2]
        elif verb == "forget":
            if name in self.stuck:
                code = 125
            else:
                self.there.pop(name, None)
        elif verb == "sid":
            text = self.there.get(name, SIDS[0])
        return subprocess.CompletedProcess(command, code, text + "\n", "")

    def look(self, name, sid):
        if self.blind:
            raise PermissionError
        return ["its entry in the registry"] if self.there.get(name) == sid else []


class Registrations(unittest.TestCase):
    """F-2. A name that the journal only announced is never removed, and "gone" needs a look."""

    def setUp(self):
        self.temporary = TemporaryDirectory(prefix="pv-rights-")
        self.addCleanup(self.temporary.cleanup)
        self.note = Path(self.temporary.name) / stand.CONTAINERS
        self.windows = Windows()
        for patched in (mock.patch.object(dispatcher.subprocess, "run", self.windows.run),
                        mock.patch.object(dispatcher, "registration", self.windows.look),
                        mock.patch.dict(os.environ, {"SystemRoot": self.temporary.name})):
            patched.start()
            self.addCleanup(patched.stop)
        self.guard = dispatcher.Container(Path("start.exe"), "0a1b2c3d", self.note,
                                          self.windows.look)

    def lines(self):
        return self.note.read_text(encoding="utf-8").splitlines()

    def forgotten(self):
        self.windows.calls.clear()
        with contextlib.redirect_stdout(io.StringIO()):
            problems = stand.forget(Path(self.temporary.name), self.note)
        return problems, [name for verb, name in self.windows.calls if verb == "forget"]

    def test_the_journal_of_a_run(self):
        self.guard.register(NAMES[0])
        self.assertEqual(self.lines(), [f"about {NAMES[0]}", f"made {NAMES[0]} {SIDS[0]}"])
        self.assertEqual(self.guard.close(), [])
        self.assertEqual(self.lines()[-1], f"gone {NAMES[0]}")
        self.assertEqual(self.windows.there, {})
        self.assertEqual(self.forgotten(), ([], []))

    def test_a_name_that_was_registered_already_is_never_removed(self):
        """The finding: the name was in the note, so the documented command removed it."""
        self.windows.there[NAMES[0]] = SIDS[1]  # Of somebody else.
        with self.assertRaises(dispatcher.Unchecked):
            self.guard.register(NAMES[0])
        self.assertEqual(self.guard.registered, {})
        self.assertEqual(self.lines(), [f"about {NAMES[0]}"])
        self.assertEqual(self.guard.close(), [])
        problems, removed = self.forgotten()
        self.assertEqual(removed, [])
        self.assertEqual(len(problems), 1)
        self.assertIn("The note does not show that this stand made it, so it stays", problems[0])
        self.assertIn(f"with the SID {SIDS[1]}", problems[0])  # For a person who looks.
        self.assertEqual(self.windows.there, {NAMES[0]: SIDS[1]})

    def test_a_name_that_was_only_announced_and_is_not_there(self):
        self.note.write_text(f"about {NAMES[0]}\n", encoding="utf-8")
        self.assertEqual(self.forgotten(), ([], []))

    def test_a_killed_run_leaves_what_the_journal_proves(self):
        self.guard.register(NAMES[0])
        self.guard.register(NAMES[1])
        problems, removed = self.forgotten()
        self.assertEqual((problems, removed), ([], NAMES))
        self.assertEqual(self.windows.there, {})
        self.assertEqual(self.lines()[-2:], [f"gone {name}" for name in NAMES])
        # A second time there is nothing to do, and nothing is asked of Windows.
        self.assertEqual(self.forgotten(), ([], []))

    def test_removed_means_that_a_look_found_nothing(self):
        self.guard.register(NAMES[0])
        self.windows.stuck.add(NAMES[0])
        left = self.guard.close()
        self.assertEqual(len(left), 1)
        self.assertIn("Windows refused to remove it", left[0])
        self.assertNotIn(f"gone {NAMES[0]}", self.lines())
        self.windows.stuck.clear()
        self.windows.blind = True
        left = self.guard.close()
        self.assertIn("nobody could look whether it is gone: PermissionError", left[0])
        self.assertNotIn(f"gone {NAMES[0]}", self.lines())
        problems, _ = self.forgotten()
        self.assertIn("nobody could look", problems[0])
        self.windows.blind = False
        self.assertEqual(self.forgotten()[0], [])

    def test_a_look_that_never_found_the_registration_cannot_say_gone(self):
        self.windows.blind = True
        with self.assertRaisesRegex(dispatcher.Unchecked, "a look does not find it"):
            self.guard.register(NAMES[0])
        self.windows.blind = False
        left = self.guard.close()
        self.assertIn("the look never found it", left[0])

    def test_only_lines_of_the_stand_are_a_journal(self):
        made = f"about {NAMES[0]}\nmade {NAMES[0]} {SIDS[0]}\n"
        self.assertEqual(dispatcher.noted(made), ({NAMES[0]: SIDS[0]}, []))
        self.assertEqual(dispatcher.noted(made + f"gone {NAMES[0]}\n"), ({}, []))
        self.assertEqual(dispatcher.noted(made + f"about {NAMES[1]}\n"),
                         ({NAMES[0]: SIDS[0]}, [NAMES[1]]))
        self.assertEqual(dispatcher.noted(""), ({}, []))
        for text in (NAMES[0], f"made {NAMES[0]} {SIDS[0]}", f"gone {NAMES[0]}",
                     made + "about another-container", f"about {NAMES[0]} more",
                     f"about {NAMES[0]}\nmade {NAMES[0]} S-1-5-32-544",
                     "about pv-rights-core-personal", "about pv-rights-0A1B2C3D-core-personal",
                     "about pv-rights-0a1b2c3d-", "about pv-rights-0a1b2c3d-core.personal",
                     made + f"removed {NAMES[0]}"):
            with self.assertRaises(dispatcher.Refused, msg=text):
                dispatcher.noted(text)
        self.note.write_text(made + "about another-container\n", encoding="utf-8")
        with self.assertRaises(dispatcher.Refused):
            stand.forget(Path(self.temporary.name), self.note)
        self.assertEqual(self.windows.calls, [])


class Directory(unittest.TestCase):
    def test_only_the_directory_that_the_run_made_is_deleted(self):
        with TemporaryDirectory(prefix="pv-rights-") as temporary:
            root = Path(temporary) / "run"
            root.mkdir()
            made = dispatcher.identity(root)
            root.rename(Path(temporary) / "moved")
            root.mkdir()
            (root / "papers.txt").write_bytes(b"of a person")
            self.assertIn("is not the directory that this run made", stand.discard(root, made))
            self.assertEqual((root / "papers.txt").read_bytes(), b"of a person")
            shutil.rmtree(root)
            self.assertIn("could not be deleted", stand.discard(root, made))
            (Path(temporary) / "moved").rename(root)
            self.assertIsNone(stand.discard(root, made))
            self.assertFalse(root.exists())


if __name__ == "__main__":
    unittest.main()
