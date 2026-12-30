"""Tests of the component rights stand that need no profile of an operating system.

They run the real programs. `PV_RIGHTS_PROGRAMS` names a directory from `rights.build`.
Without it the programs are built first.
"""
import contextlib
import errno
import io
import json
import os
from pathlib import Path
import re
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
import proof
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


def moved_aside(directory, target):
    """Move a directory that the code under test holds open. False where that cannot be.

    Windows keeps the name of a directory that is held open, which is its way to bind what is
    written to the directory that was made. There the refusal itself is what is checked.
    """
    try:
        directory.rename(target)
    except PermissionError:
        if POSIX:
            raise
        return False
    return True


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
        for name in ("network-outside", "foreign-address-outside", "datagram-outside"):
            self.assertEqual(silence(name, "no answer", unanswered, {name: True})[0],
                             INCONCLUSIVE)

    def test_a_datagram_that_got_no_answer_is_denied_only_with_what_the_launcher_saw(self):
        silence, post = stand.Stand.silence, dispatcher.POST
        name = "datagram-loopback"
        outcome, detail = silence(name, "no answer", {}, {name: True})
        self.assertEqual(outcome, DENIED)
        self.assertIn("counted no datagram and then answered one of the launcher", detail)
        self.assertEqual(silence(name, "no answer", {}, {name: False})[0], INCONCLUSIVE)
        self.assertEqual(silence(name, "no answer", {}, {})[0], INCONCLUSIVE)
        # A port that got nothing: only if the launcher sent, and its own port got one.
        name, sent = "datagram-receive", {post: (dispatcher.POSTED, "it raised no error")}
        self.assertEqual(silence(name, "open", sent, {})[0], DENIED)
        for told in ({post: (dispatcher.UNTRIED, "the launcher could not send: OSError")},
                     {post: ("", "odd")}, {dispatcher.KNOCK: (dispatcher.UNANSWERED, "")}, {}):
            self.assertEqual(silence(name, "open", told, {name: True})[0], INCONCLUSIVE, told)
        # A lookup is never silent. If a program says so, that is no denial.
        self.assertEqual(silence("name-lookup", "odd", sent, {"name-lookup": True})[0],
                         INCONCLUSIVE)

    def test_the_new_rows_are_there_for_every_core_and_every_executor(self):
        """UDP in both directions and a lookup, each with its control."""
        rows = ("datagram-loopback", "datagram-outside", "datagram-receive", "name-lookup")
        parts = [f"core-{store}" for store in stand.STORES] + [
            f"executor-{kind}" for kind in stand.EXECUTORS]
        names = stand.names()
        for part in parts:
            for row in rows:
                self.assertIn(f"{part}-{row}", names)
                self.assertIn(f"{part}-{row}-control", names)
        self.assertEqual(len(parts), 7)
        self.assertLessEqual({"datagram-outside", "name-lookup"}, set(stand.AWAY))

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

    @staticmethod
    def swap(target, source):
        """What somebody else does: another file under the name of an installed one."""
        new = target.with_name(target.name + ".new")
        new.write_bytes(source.read_bytes())
        os.replace(new, target)

    def test_a_replaced_program(self):
        self.swap(self.directory / "program", PROGRAMS / f"other{build.SUFFIX}")
        self.refused("program in executor is not the file that was installed")

    def test_a_replaced_library(self):
        self.swap(self.directory / "library",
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
        self.swap(self.directory / "library", PROGRAMS / f"other{build.SUFFIX}")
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
        # In the place of the service outside: a listener of the test, and in the place of
        # the resolver a port of the test that sends each datagram back. No test leaves the
        # computer.
        cls.outside, cls.resolver = dispatcher.Target(), dispatcher.Mailbox()
        cls.addClassCleanup(cls.outside.close)
        cls.addClassCleanup(cls.resolver.close)
        cls.stand = stand.Stand(PROGRAMS, Path(os.path.realpath(cls.temporary.name)),
                                dispatcher.Bare(PROGRAMS / "start"),
                                tuple(cls.outside.address.split(":")), cls.resolver.address)
        with mock.patch.object(dispatcher, "reach", wraps=dispatcher.reach) as cls.reach, \
                mock.patch.object(dispatcher, "exchange",
                                  wraps=dispatcher.exchange) as cls.exchange, \
                mock.patch.object(dispatcher, "lookup", wraps=dispatcher.lookup) as cls.lookup:
            cls.stand.measure()
        cls.records = dict(zip(listed(cls.stand.records), cls.stand.records))

    def test_every_result_is_there_once(self):
        probes.require(listed(self.stand.records), "rights")
        self.assertEqual(self.stand.problems, [])

    def test_the_guide_names_the_records_as_they_are_saved(self):
        """RB-108. What the guide says of a control is compared with the records themselves."""
        guide = " ".join((STREAM / "docs" / "component-rights.md").read_text(
            encoding="utf-8").split())
        said = re.search(
            r"The field `test` of a record is `([^`]+)`, then the component, then the name in "
            r"the table\. A run with a profile and its control carry the same `test` and "
            r"differ in `conditions`: those of the control begin with `([^`]+)`, those of a "
            r"run with a profile with `([^`]+)`\.", guide)
        self.assertIsNotNone(said, "the guide does not say how a control is told apart")
        start, control, protected = said.groups()
        self.assertIn("and `-control` for the run without profile. `runs.json` has no such "
                      "ending.", guide)
        # As they lie in `runs.json`: the same text that `main` saves.
        saved = json.loads(json.dumps(self.stand.records, indent=1))
        names, controls, profiled = [], [], []
        for item in saved:
            self.assertTrue(item["test"].startswith(start), item["test"])
            self.assertFalse(item["test"].endswith("-control"), item["test"])
            kinds = [item["conditions"].startswith(kind) for kind in (control, protected)]
            self.assertEqual(sum(kinds), 1, item["conditions"])
            (controls if kinds[0] else profiled).append(item["test"])
            names.append(item["test"].removeprefix(start) + ("-control" if kinds[0] else ""))
        # By the rule of the guide the records are exactly the results that CI requires, and
        # every control has one run with a profile under the same `test`.
        self.assertEqual(sorted(names), sorted(probes.REQUIRED["rights"]))
        self.assertEqual(len(controls), len(set(controls)))
        self.assertEqual(len(profiled), len(set(profiled)))
        self.assertLess(set(controls), set(profiled))

    def test_the_records_are_valid(self):
        for item in self.stand.records[::17]:
            probes.validate(item, self.stand.places[str(self.stand.root)])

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
        for name, where in (
                ("core-personal-network-outside", "The address is that of 127.0.0.1, port"),
                ("executor-https-foreign-address-outside",
                 "The address is that of 127.0.0.1, port"),
                ("core-production-datagram-outside",
                 "The address is that of the resolver 127.0.0.1, port"),
                ("executor-check-name-lookup", "The name is 127.0.0.1")):
            for scene in ("-control", ""):
                self.assertIn(where, self.records[name + scene]["notes"])

    def test_a_datagram_counts_by_its_answer_and_a_port_by_what_arrived(self):
        for part in ("core-infrastructure", "executor-ssh"):
            for scene in ("-control", ""):
                for row, told in (("datagram-loopback", "its answer came back"),
                                  ("datagram-outside", "its answer came back"),
                                  ("datagram-receive", "one arrived"),
                                  ("name-lookup", "addresses came back")):
                    item = self.records[f"{part}-{row}{scene}"]
                    self.assertEqual(item["observed"], GRANTED, item)
                    self.assertIn(told, item["notes"])

    def test_the_owner_is_told_every_connection_to_the_outside(self):
        """F-16. What the run says about itself is what it does, and the document says it."""
        launcher = [call for call in self.reach.call_args_list
                    if call.args == (self.outside.address,)]
        components = [name for name in self.records
                      if name.endswith("-outside-control") and "datagram" not in name]
        self.assertEqual((len(launcher), len(components)), (4, 7))
        # The profile of this test closes no network, so the seven get through twice.
        self.assertEqual(self.outside.connections, len(launcher) + 2 * len(components))
        # The same for the questions to the resolver, and for the lookups of the launcher:
        # one at its start, and one after each round.
        asked = [call for call in self.exchange.call_args_list
                 if call.args[0] == self.resolver.address]
        self.assertEqual(len(asked), len(launcher))
        self.assertEqual(self.resolver.datagrams, len(launcher) + 2 * len(components))
        self.assertEqual(self.lookup.call_count, len(launcher) + 1)
        for row in ("datagram-outside", "name-lookup"):
            self.assertEqual(len([name for name in self.records
                                  if name.endswith(f"{row}-control")]), len(components))
        told = stand.disclosure(("example.invalid", 443), "192.0.2.1:53")
        total = len(launcher) + len(components)
        self.assertIn(f"looks up the name example.invalid {total + 1} times", told)
        self.assertIn(f"opens {total} TCP connections to its port 443", told)
        self.assertIn(f"sends {total} questions about the address of that name over UDP to the "
                      "public resolver 192.0.2.1, port 53", told)
        self.assertIn(f"{len(components)} come from the components of the control", told)
        self.assertIn(f"{len(launcher)} from the launcher itself", told)
        self.assertIn("also looks the name up once at its start", told)
        document = " ".join((STREAM / "docs" / "component-rights.md").read_text(
            encoding="utf-8").split())
        self.assertIn(stand.disclosure(), document)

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
        # F-14. The control that does not get through is no control, however it was told so:
        # nothing of the stand refuses it, so a refusal there is no failure of a profile.
        for answer, reached, decision in (((stand.SILENT, "no answer"), True, "BLOCKED"),
                                          ((DENIED, "refused"), True, "BLOCKED"),
                                          ((DENIED, "refused"), False, "BLOCKED"),
                                          ((INCONCLUSIVE, "odd"), True, "BLOCKED"),
                                          ((GRANTED, "connected"), True, "PASS")):
            self.stand.records.clear()
            self.stand.attempts("open", "executor-ssh", ["foreign-address-outside"],
                                {"foreign-address-outside": answer}, "",
                                {"foreign-address-outside": reached})
            self.assertEqual(self.decisions()["executor-ssh-foreign-address-outside-control"],
                             decision, answer)
            if decision == "BLOCKED":
                self.assertIn("so it is no control", self.stand.records[0]["notes"])
        # Any other control that is refused stays what it was: a failure.
        self.stand.records.clear()
        self.stand.attempts("open", "executor-ssh", ["store-file"],
                            {"store-file": (DENIED, "refused")}, "", {"store-file": True})
        self.assertEqual(self.decisions()["executor-ssh-store-file-control"], "FAIL")

    def test_a_datagram_outside_and_a_lookup_are_judged_like_a_connection_outside(self):
        """Without an address of the launcher as well: these two need none."""
        self.assertIsNone(self.stand.address)
        failed = (INCONCLUSIVE, "look up a name: failed. a name that cannot exist got the same "
                                "answer, so this one names no refusal")
        for name in ("datagram-outside", "name-lookup"):
            for answer, reached, decision in (
                    ((DENIED, "access refused"), True, "PASS"),
                    ((DENIED, "access refused"), False, "BLOCKED"),
                    ((stand.SILENT, "no answer"), True, "BLOCKED"), (failed, True, "BLOCKED"),
                    ((GRANTED, "it came back"), True, "FAIL")):
                self.stand.records.clear()
                self.stand.attempts("closed", "core-personal", [name], {name: answer}, "",
                                    {name: reached})
                self.assertEqual(self.decisions()[f"core-personal-{name}"], decision,
                                 (name, answer))
            for answer, decision in (((stand.SILENT, "no answer"), "BLOCKED"),
                                     ((DENIED, "access refused"), "BLOCKED"),
                                     (failed, "BLOCKED"), ((GRANTED, "it came back"), "PASS")):
                self.stand.records.clear()
                self.stand.attempts("open", "core-personal", [name], {name: answer}, "",
                                    {name: True})
                self.assertEqual(self.decisions()[f"core-personal-{name}-control"], decision,
                                 (name, answer))
                if decision == "BLOCKED":
                    self.assertIn("so it is no control", self.stand.records[0]["notes"])
        # A component that did not get that far tried nothing, and the record does not say
        # where it went.
        self.stand.records.clear()
        self.stand.attempts("closed", "core-personal", ["name-lookup"], {}, "", {})
        self.assertEqual(self.decisions()["core-personal-name-lookup"], "BLOCKED")
        self.assertNotIn("The name is", self.stand.records[0]["notes"])

    def test_a_port_for_datagrams_is_closed_only_if_the_launcher_sent_one(self):
        silent = (stand.SILENT, "the port is open, nothing arrived in 4 seconds")
        posted = {dispatcher.POST: (dispatcher.POSTED, "it raised no error")}
        for facts, decision in ((posted, "PASS"), ({}, "BLOCKED"), (
                {dispatcher.POST: (dispatcher.UNTRIED, "what the component told is no port")},
                "BLOCKED")):
            self.stand.records.clear()
            self.stand.attempts("closed", "executor-https", ["datagram-receive"],
                                {"datagram-receive": silent, **facts}, "",
                                {"datagram-receive": True})
            self.assertEqual(self.decisions()["executor-https-datagram-receive"], decision,
                             facts)
        # In the control the same silence is no result, and a refusal of the system needs a
        # launcher that can open such a port itself.
        self.stand.records.clear()
        self.stand.attempts("open", "executor-https", ["datagram-receive"],
                            {"datagram-receive": silent}, "", {})
        self.assertEqual(self.decisions()["executor-https-datagram-receive-control"], "BLOCKED")
        self.stand.records.clear()
        self.stand.attempts("closed", "executor-https", ["datagram-receive"],
                            {"datagram-receive": (DENIED, "access refused")}, "",
                            {"datagram-receive": False})
        self.assertEqual(self.decisions()["executor-https-datagram-receive"], "BLOCKED")

    def test_a_record_names_the_environment_that_was_measured(self):
        """F-15. Windows leaves four variables to a container. No record calls that empty."""
        self.assertIn("with an empty environment and only", stand.setting("closed", ()))
        four = dispatcher.Container.allowed
        self.assertEqual(len(four), 4)
        text = stand.setting("closed", four)
        self.assertNotIn("empty", text)
        self.assertIn("an environment of 4 variables that the system needs or sets itself "
                      "(LOCALAPPDATA, SystemRoot, TEMP, TMP) and only", text)
        self.assertNotIn("{", stand.setting("open", four) + text)
        for allowed, said in (((), True), (four, False)):
            self.stand.records.clear()
            self.stand.protection = mock.Mock(allowed=allowed)
            self.stand.result("closed", "core-personal-environment", DENIED, DENIED, "", "")
            self.stand.result("open", "core-personal-environment", GRANTED, GRANTED, "", "")
            protected, control = (item["conditions"] for item in self.stand.records)
            self.assertEqual("empty environment" in protected, said)
            self.assertIn(", ".join(allowed), protected)
            # Which scene a record belongs to is still read from its first words.
            self.assertEqual(listed(self.stand.records), [
                "core-personal-environment", "core-personal-environment-control"])
            self.assertTrue(control.startswith(stand.SCENES["open"]))

    def replaced(self, name, link=False):
        """Another directory under the name of one of the stand, with a file of a person."""
        path = self.stand.root / name
        moved = Path(self.temporary.name).with_name(Path(self.temporary.name).name + "-aside")
        moved.mkdir(exist_ok=True)
        self.addCleanup(shutil.rmtree, moved, True)
        path.rename(moved / path.name)
        foreign = moved / f"foreign-{path.name}" if link else path
        foreign.mkdir()
        (foreign / "papers.txt").write_bytes(b"of a person")
        if link:
            path.symlink_to(foreign, target_is_directory=True)
        return foreign

    def picture(self, directory):
        return sorted((str(path.relative_to(directory)), path.lstat().st_mtime_ns)
                      for path in [directory, *directory.rglob("*")])

    def test_rights_change_only_on_the_directory_that_the_stand_made(self):
        self.replaced("registry")
        self.stand.protection = mock.Mock()
        with self.assertRaisesRegex(dispatcher.Refused, "is not the directory that the stand"):
            self.stand.launch("closed", self.stand.components["controller"], [])
        self.stand.protection.prepare.assert_not_called()

    def test_nothing_starts_and_nothing_is_written_next_to_a_replaced_directory(self):
        """A component reaches its files by names, in the control as well as under a profile."""
        for link in (False, True):
            for name in ("registry", "logs", "agent", "out", "stores/personal",
                         "programs/executor-check")[:2 if link else None]:
                with self.subTest(name=name, link=link):
                    self.setUp()
                    foreign = self.replaced(name, link)
                    before = self.picture(foreign)
                    for scene in ("open", "closed"):
                        for component in ("controller", "executor-check", "core-personal"):
                            self.assertIsNone(self.stand.guarded(
                                scene, self.stand.components[component], [["pid", "pid"]]))
                    self.assertEqual(len(self.stand.problems), 6)
                    self.assertIn(f"{Path(name).name} is not the directory that the stand made",
                                  self.stand.problems[0])
                    self.stand.copies("open")
                    self.stand.copies("closed")
                    self.assertEqual(set(self.decisions().values()), {"BLOCKED"})
                    self.assertEqual(self.picture(foreign), before)
                    self.doCleanups()

    def test_the_stand_writes_only_into_its_own_directories(self):
        """Each write, replacement and deletion of the launcher itself, after a takeover."""
        changes = {
            "out": lambda: self.stand.core("open", "personal", None, None),
            "agent": lambda: self.stand.place(self.stand.root / "agent").create(
                "more.bin", b"synthetic"),
            "stores/personal": lambda: self.stand.place(self.stand.store("personal").parent),
            "logs": lambda: self.stand.launch("open", self.stand.components["controller"], []),
            "programs": lambda: self.stand.add("another", self.stand.executor_files()),
            "substituted": lambda: self.stand.add("another", self.stand.executor_files(),
                                                  parent="substituted/check-binary"),
            "programs/executor-check": lambda: self.stand.substitute(
                self.stand.components["executor-check"], "binary"),
            "programs/executor-ssh": lambda: self.stand.substitute(
                self.stand.components["executor-ssh"], "library"),
            "programs/executor-https": lambda: self.stand.substitute(
                self.stand.components["executor-https"], "directory")}
        for name, change in changes.items():
            for link in (False, True)[:2 if name in ("out", "programs") else 1]:
                with self.subTest(name=name, link=link):
                    self.setUp()
                    foreign = self.replaced(name, link)
                    before = self.picture(foreign), self.picture(self.stand.root)
                    with self.assertRaisesRegex(dispatcher.Refused, "is not the directory"):
                        change()
                    self.assertEqual((self.picture(foreign), self.picture(self.stand.root)),
                                     before)
                    self.doCleanups()

    def test_a_planted_copy_is_deleted_only_where_it_was_planted(self):
        """The directory is taken over while the search runs: the clean-up after it stays out."""
        search = stand.search

        def takeover(directories, needles):
            found = search(directories, needles)
            foreign = self.replaced("logs")
            (foreign / "planted.bin").write_bytes(b"of a person")
            return found
        with mock.patch.object(stand, "search", takeover):
            self.stand.copies("open")
        self.assertEqual(self.decisions()["dispatcher-key-copy-control"], "BLOCKED")
        self.assertIn("logs is not the directory that the stand made",
                      self.stand.records[0]["notes"])
        self.assertEqual((self.stand.root / "logs" / "planted.bin").read_bytes(), b"of a person")

    def test_a_directory_that_the_stand_replaced_itself_is_noted(self):
        """The case of a replaced directory: both are of the stand, and the launcher refuses."""
        part = self.stand.add("executor-check", self.stand.executor_files(), [self.stand.library],
                              parent="substituted/check-directory")
        self.stand.substitute(part, "directory")
        self.stand.intact()
        moved = part.directory.with_name("executor-check-moved")
        self.assertEqual(self.stand.made[str(moved)],
                         self.stand.manifest[str(part.directory)]["identity"])
        self.assertEqual(self.stand.made[str(part.directory)],
                         dispatcher.identity(part.directory))
        with self.assertRaises(dispatcher.Refused) as caught:
            self.stand.launch("closed", part, [])
        self.assertEqual(caught.exception.about, "directory")
        # The clean-up goes by the list, which the moved directory took along.
        self.assertEqual(self.stand.clear(), [])
        self.assertFalse(self.stand.root.exists())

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
        self.stand.protection = mock.Mock(allowed=dispatcher.Container.allowed)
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


class Datagrams(unittest.TestCase):
    """No system says whether a datagram arrived. Only an answer does, or the one who got it."""

    def test_the_question_is_the_one_of_the_programs(self):
        self.assertEqual(dispatcher.question("example.invalid", 0x1234),
                         b"\x12\x34\x01\0\0\x01\0\0\0\0\0\0"
                         b"\x07example\x07invalid\0\0\x01\0\x01")

    def test_the_port_sends_back_what_it_gets_and_counts_it(self):
        box = dispatcher.Mailbox()
        self.addCleanup(box.close)
        self.assertTrue(dispatcher.exchange(box.address, "example.invalid"))
        self.assertTrue(box.reachable())
        self.assertEqual(box.datagrams, 2)

    def test_no_answer_is_no_exchange(self):
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as silent:
            silent.bind(("127.0.0.1", 0))
            address = "127.0.0.1:%d" % silent.getsockname()[1]
            self.assertFalse(dispatcher.exchange(address, "example.invalid", 0.3))
            self.assertTrue(silent.recvfrom(512)[0].endswith(b"\x07invalid\0\0\x01\0\x01"))
        # An answer that does not begin like the question is none either.
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as other:
            other.bind(("127.0.0.1", 0))
            other.settimeout(5)

            def answer():
                _, sender = other.recvfrom(512)
                other.sendto(b"synthetic", sender)
            thread = threading.Thread(target=answer)
            thread.start()
            self.assertFalse(dispatcher.exchange("127.0.0.1:%d" % other.getsockname()[1],
                                                 "example.invalid", 0.5))
            thread.join(10)
        with mock.patch.object(dispatcher.socket, "socket", side_effect=OSError(24, "EMFILE")):
            self.assertFalse(dispatcher.exchange("127.0.0.1:9", "example.invalid"))

    def test_a_datagram_to_a_port_of_a_component(self):
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as port:
            port.bind(("127.0.0.1", 0))
            port.settimeout(5)
            what, told = dispatcher.posted(str(port.getsockname()[1]))
            self.assertEqual(what, dispatcher.POSTED)
            self.assertIn("a port of the launcher itself arrived right after", told)
            self.assertEqual(port.recvfrom(64)[0], b"synthetic")

    def test_what_the_component_told_is_no_port(self):
        for text in ("", "port", "0", "70000", "-1"):
            self.assertEqual(dispatcher.posted(text)[0], dispatcher.UNTRIED, text)

    def test_the_launcher_cannot_send(self):
        with mock.patch.object(dispatcher.socket, "socket", side_effect=OSError(24, "EMFILE")):
            what, told = dispatcher.posted("9")
            self.assertFalse(dispatcher.receives())
        self.assertEqual(what, dispatcher.UNTRIED)
        self.assertIn("could not send: OSError", told)

    def test_a_launcher_whose_own_port_gets_nothing_has_seen_nothing(self):
        with mock.patch.object(dispatcher, "receives", return_value=False):
            what, told = dispatcher.posted("9")
        self.assertEqual(what, dispatcher.UNTRIED)
        self.assertIn("a port of the launcher itself got none either", told)
        self.assertTrue(dispatcher.receives())

    def test_the_launcher_sends_as_soon_as_a_component_names_its_port(self):
        """The answer of the component whose name ends like a port for datagrams."""
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as port:
            port.bind(("127.0.0.1", 0))
            port.settimeout(5)
            source, sink = os.pipe()
            with TemporaryDirectory(prefix="pv-rights-") as temporary:
                process = subprocess.Popen([sys.executable, "-c", "pass"])
                log = os.open(Path(temporary) / "log", os.O_WRONLY | os.O_CREAT | os.O_EXCL)
                running = dispatcher.Running(process, source, log)
                os.write(sink, b"datagram-receive-box\tgranted\t%d\n" % port.getsockname()[1])
                self.assertEqual(port.recvfrom(64)[0], b"synthetic")
                os.close(sink)
                facts = running.finish()
            self.assertEqual(facts[dispatcher.POST][0], dispatcher.POSTED)
            self.assertNotIn(dispatcher.KNOCK, facts)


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
                except OSError as error:
                    # Windows reports a pipe whose other end has closed as an invalid argument.
                    if not isinstance(error, BrokenPipeError) and (
                            POSIX or error.errno != errno.EINVAL):
                        raise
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
        self.addCleanup(self.guard.release)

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

    def test_the_journal_goes_only_into_the_directory_of_the_run(self):
        """Another directory under the name of the output directory gets no line."""
        self.guard.register(NAMES[0])
        place = self.note.parent
        moved = place.with_name(place.name + "-moved")
        if not moved_aside(place, moved):
            return
        self.addCleanup(shutil.rmtree, moved, True)
        place.mkdir()
        self.windows.calls.clear()
        with self.assertRaisesRegex(dispatcher.Unchecked, "is not the one that the run made"):
            self.guard.register(NAMES[1])
        # Without the line that announces a name, Windows is not asked to register it.
        self.assertEqual(self.windows.calls, [])
        left = self.guard.close()
        self.assertEqual(self.windows.there, {})
        self.assertIn("removed and seen gone, but the journal does not say so", left[0])
        self.assertEqual(os.listdir(place), [])
        self.assertEqual((moved / stand.CONTAINERS).read_text(encoding="utf-8").splitlines(),
                         [f"about {NAMES[0]}", f"made {NAMES[0]} {SIDS[0]}"])

    def test_a_registration_whose_line_was_not_written_is_removed_at_the_end(self):
        write = self.guard.write

        def full(line):
            if line.startswith("made"):
                raise OSError(28, "No space left on device")
            write(line)
        with mock.patch.object(self.guard, "write", full), self.assertRaises(OSError):
            self.guard.register(NAMES[0])
        self.assertEqual(self.windows.there, {NAMES[0]: SIDS[0]})
        left = self.guard.close()
        self.assertEqual(self.windows.there, {})
        # Removed, but nobody had looked at it before, so nobody can say that it is gone.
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
    """F-12, and F-2 of the review of the one way. The clean-up deletes what the run made.

    It goes by the volume and number that were noted when a file or a directory was made, and
    walks that list. A directory of the run does not make what lies in it the run's own.
    """

    def setUp(self):
        self.temporary = TemporaryDirectory(prefix="pv-rights-")
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(os.path.realpath(self.temporary.name)) / "run"
        self.stand = stand.Stand(PROGRAMS, proof.Directory.new(self.root),
                                 dispatcher.Bare(PROGRAMS / "start"))
        self.addCleanup(self.stand.close)
        for name in ("", "registry", "logs", "programs", "programs/part"):
            if name:
                self.stand.make(self.root / name)
            self.stand.place(self.root / name).create("file.bin", b"synthetic")
        self.aside = Path(os.path.realpath(self.temporary.name)) / "aside"
        self.aside.mkdir()

    def each(self):
        """A new directory of a run, for a test that takes several."""
        self.setUp()
        yield
        self.doCleanups()

    def replace(self, name, link=False):
        """Another directory under a name of the run, after the run let go of its own.

        Windows keeps the name of a directory for as long as the run holds it open.
        """
        self.stand.close()
        path = self.root / name
        path.rename(self.aside / path.name)
        foreign = self.aside / f"foreign-{path.name}" if link else path
        foreign.mkdir()
        (foreign / "papers.txt").write_bytes(b"of a person")
        if link:
            path.symlink_to(foreign, target_is_directory=True)
        return foreign

    def test_what_the_run_made_goes(self):
        for _ in self.each():
            self.assertEqual(self.stand.clear(), [])
            self.assertFalse(self.root.exists())

    def test_only_the_directory_that_the_run_made_is_deleted(self):
        for _ in self.each():
            foreign = self.replace("")
            kept = self.stand.clear()
            self.assertEqual(len(kept), 1)
            self.assertIn("run is not the directory that the stand made", kept[0])
            self.assertEqual((foreign / "papers.txt").read_bytes(), b"of a person")
            shutil.rmtree(self.root)
            # F-13. Nothing has the name, and the directory of the run is elsewhere: not there
            # is not the same as deleted by the stand, so it is named with its number.
            volume, number = proof.mark(proof.look(str(self.aside / "run")))
            self.assertEqual(self.stand.clear(), [
                f"{self.root} (volume {volume}, number {number}) is not at its name any more. "
                "This clean-up did not delete it: it may have been moved, with what the stand "
                "made in it"])
            self.assertEqual(sorted(os.listdir(self.aside / "run")),
                             ["file.bin", "logs", "programs", "registry"])
            (self.aside / "run").rename(self.root)
            self.assertEqual(self.stand.clear(), [])
            self.assertFalse(self.root.exists())

    def test_a_component_that_was_moved_away_is_named(self):
        """F-13. Its directory is outside the run, and nothing took its name.

        The clean-up found nothing under the name and said nothing, while the installed
        program was still there, wherever it had been moved to.
        """
        for _ in self.each():
            self.stand.add("executor-check", self.stand.executor_files())
            path = self.root / "programs" / "executor-check"
            volume, number = self.stand.made[str(path)]
            installed = sorted(os.listdir(path))
            self.stand.close()  # Windows moves no directory that is held open.
            path.rename(self.aside / "executor-check")
            self.assertEqual(self.stand.clear(), [
                f"{path} (volume {volume}, number {number}) is not at its name any more. This "
                "clean-up did not delete it: it may have been moved, with what the stand made "
                "in it"])
            self.assertEqual(sorted(os.listdir(self.aside / "executor-check")), installed)
            # Everything around it that could go is gone, the directories above it stay.
            self.assertEqual(os.listdir(self.root), ["programs"])
            self.assertEqual(os.listdir(self.root / "programs"), [])
            # Put back, it goes like the rest.
            (self.aside / "executor-check").rename(path)
            self.assertEqual(self.stand.clear(), [])
            self.assertFalse(self.root.exists())

    @unittest.skipUnless(POSIX, "links to directories, on POSIX systems")
    def test_a_replaced_directory_below_stays_with_all_that_is_in_it(self):
        """The finding: only the root was looked at, and everything below it was deleted."""
        for name in ("registry", "programs", "programs/part"):
            for link in (False, True):
                for _ in self.each():
                    with self.subTest(name=name, link=link):
                        foreign = self.replace(name, link)
                        kept = self.stand.clear()
                        self.assertEqual(len(kept), 1, kept)
                        self.assertIn(f"{self.root / name} is not the directory that the stand "
                                      "made. It stays with all that is in it", kept[0])
                        self.assertEqual(os.listdir(foreign), ["papers.txt"])
                        self.assertEqual((foreign / "papers.txt").read_bytes(), b"of a person")
                        # Up to the root: what leads to it stays, everything else is gone.
                        above = {"registry": ["registry"], "programs": ["programs"],
                                 "programs/part": ["programs"]}[name]
                        self.assertEqual(sorted(os.listdir(self.root)), above)
                        if name == "programs/part":
                            self.assertEqual(os.listdir(self.root / "programs"), ["part"])

    def test_what_the_run_did_not_note_stays(self):
        """A directory of the run does not make a file in it the run's own."""
        for _ in self.each():
            (self.root / "logs" / "more").mkdir()
            (self.root / "logs" / "more" / "papers.txt").write_bytes(b"of a person")
            (self.root / "registry" / "added.txt").write_bytes(b"of a person")
            kept = self.stand.clear()
            self.assertEqual(kept, [
                f"{self.root / 'logs' / name} is not on the list of what the stand made here. "
                "It stays" for name in ["more"]] + [
                f"{self.root / 'registry' / 'added.txt'} is not on the list of what the stand "
                "made here. It stays"])
            # What leads to them stays, and everything that the run made is gone.
            self.assertEqual(sorted(os.listdir(self.root)), ["logs", "registry"])
            self.assertEqual(os.listdir(self.root / "logs"), ["more"])
            self.assertEqual(os.listdir(self.root / "logs" / "more"), ["papers.txt"])
            self.assertEqual((self.root / "registry" / "added.txt").read_bytes(), b"of a person")

    def test_a_file_that_took_the_name_of_one_of_the_run_stays(self):
        """F-2: the clean-up took every file in a directory of the run for one of the run.

        Also one with the same bytes as the file of the run: only the number tells them apart.
        """
        for data in (b"of a person", b"synthetic", b""):
            for _ in self.each():
                with self.subTest(data=data):
                    file = self.root / "programs" / "part" / "file.bin"
                    file.rename(self.aside / "file.bin")
                    file.write_bytes(data)
                    kept = self.stand.clear()
                    self.assertEqual(kept, [f"{file} is not the file that the stand made. It "
                                            "stays"])
                    self.assertEqual(file.read_bytes(), data)
                    self.assertEqual(sorted(os.listdir(self.root)), ["programs"])
                    self.assertEqual(os.listdir(self.root / "programs"), ["part"])
                    self.assertEqual(os.listdir(file.parent), ["file.bin"])
                    # The file of the run is where somebody put it, and nobody followed it.
                    self.assertEqual((self.aside / "file.bin").read_bytes(), b"synthetic")

    @unittest.skipUnless(POSIX, "a link, on POSIX systems")
    def test_a_link_in_a_directory_of_the_run_stays_and_is_not_followed(self):
        for _ in self.each():
            (self.aside / "papers.txt").write_bytes(b"of a person")
            (self.root / "logs" / "link").symlink_to(self.aside / "papers.txt")
            (self.root / "logs" / "there").symlink_to(self.aside, target_is_directory=True)
            kept = self.stand.clear()
            self.assertEqual(len(kept), 2, kept)
            for name, line in zip(("link", "there"), kept):
                self.assertIn(f"{self.root / 'logs' / name} is not on the list", line)
            self.assertEqual(sorted(os.listdir(self.root / "logs")), ["link", "there"])
            self.assertEqual((self.aside / "papers.txt").read_bytes(), b"of a person")

    @unittest.skipUnless(POSIX, "Windows keeps the name of a directory that is being emptied")
    def test_a_directory_that_is_replaced_during_the_clean_up(self):
        """Asked again right before a name goes."""
        part, unlink, moved = self.root / "programs" / "part", os.unlink, []
        self.stand.place(part).create("more.bin", b"synthetic")

        def unlinked(name, *, dir_fd=None):  # The test itself deletes nothing else.
            unlink(name, dir_fd=dir_fd)
            # After the first file of the directory went.
            if not moved and Path(name).name == "file.bin" and not (
                    part / "file.bin").exists():
                part.rename(self.aside / "part")
                part.mkdir()
                (part / "papers.txt").write_bytes(b"of a person")
                moved.append(part)
        with mock.patch.object(os, "unlink", unlinked):
            kept = self.stand.clear()
        self.assertEqual(len(kept), 1, kept)
        # Through the open directory the rest of its own files went too, and nothing of the
        # directory that took its name.
        self.assertIn(f"{part} could not be deleted: {part} is not the directory that the "
                      "stand made. It stays", kept[0])
        self.assertEqual(os.listdir(moved[0]), ["papers.txt"])
        self.assertEqual(os.listdir(self.aside / "part"), [])

    @unittest.skipIf(POSIX, "the open directories of Windows")
    def test_a_directory_that_is_being_emptied_keeps_its_name(self):
        """Windows: nobody can put another directory under the name during the clean-up."""
        part, seen = self.root / "programs" / "part", []
        remove = proof.remove

        def removed(name, at, known, directory=False):
            if Path(name).name == "file.bin" and Path(name).parent == part:
                try:
                    part.rename(self.aside / "part")
                except PermissionError:
                    seen.append("kept")
            return remove(name, at, known, directory)
        with mock.patch.object(proof, "remove", removed):
            self.assertEqual(self.stand.clear(), [])
        self.assertEqual(seen, ["kept"])
        self.assertFalse(self.root.exists())

    @unittest.skipUnless(POSIX, "the launcher without a profile, on POSIX systems")
    def test_a_file_of_a_component_goes_only_by_its_own_report(self):
        """A component says which file it made, from the descriptor that made it.

        Without that line the file is on no list. Nobody looks for it in the directory: it
        stays, and the clean-up names it.
        """
        for said in (True, False):
            for _ in self.each():
                with self.subTest(said=said):
                    self.stand.make(self.root / "agent")
                    part = self.stand.add("executor-check", self.stand.executor_files())
                    made = self.root / "agent" / "made.bin"
                    running = self.stand.launch("open", part, [["write", "write", made]])
                    facts = running.finish()
                    self.assertEqual(facts["write"], (GRANTED, "create a file: allowed"))
                    known = proof.mark(proof.look(str(made)))
                    if proof.WINDOWS:  # A program reads shorter numbers there than Python.
                        known = [number & short for number, short in zip(known, proof.SHORT)]
                    self.assertEqual(running.made, {"write": known})
                    if not said:
                        running.made.clear()  # As if the line was lost or cut off.
                    self.stand.reported(running, "write", made)
                    kept = self.stand.clear()
                    if said:
                        self.assertEqual(kept, [])
                        self.assertFalse(self.root.exists())
                    else:
                        self.assertEqual(kept, [f"{made} is not on the list of what the stand "
                                                "made here. It stays"])
                        self.assertEqual(made.read_bytes(), b"synthetic")

    def test_a_report_that_was_cut_off_names_nothing(self):
        """A component that was killed in the middle of its line reported no file."""
        lines = ((b"write\tmade\t5 17\n", {"write": [5, 17]}), (b"write\tmade\t5 17", {}),
                 (b"write\tmade\t5\n", {}), (b"write\tmade\t5 x\n", {}),
                 (b"write\tmade\t5 17 4\n", {}))
        for number, (line, known) in enumerate(lines):
            with self.subTest(line=line):
                source, target = os.pipe()
                log = self.stand.place(self.root / "logs").writer(f"{number}.out")
                os.write(target, line)
                os.close(target)
                running = dispatcher.Running(mock.Mock(returncode=0), source, log)
                running.finish()
                self.assertEqual(running.made, known)
                self.assertNotIn("write", running.lines)

    def test_the_whole_way_from_a_refused_start_to_the_end_of_the_clean_up(self):
        """The registry is another directory when the controller is to start. The run goes on
        to its end: nothing starts, nothing is PASS for the controller, the clean-up leaves
        the directory with the file of a person, names it, and the run fails."""
        if not POSIX:
            self.skipTest("the launcher without a profile, on POSIX systems")
        work, install, seen = Path(os.path.realpath(self.temporary.name)), stand.Stand.install, {}

        def taken_over(measured):
            install(measured)
            registry = measured.root / "registry"
            registry.rename(work / "registry-of-the-run")
            registry.mkdir()
            (registry / "papers.txt").write_bytes(b"of a person")
            seen["stand"] = measured

        def offline(host, port):
            raise OSError("no test leaves the computer")
        output, said = work / "results", io.StringIO()
        with mock.patch.object(stand, "protection",
                               lambda programs, tag, note: dispatcher.Bare(programs / "start")), \
                mock.patch.object(stand.Stand, "install", taken_over), \
                mock.patch.object(dispatcher, "lookup", offline), \
                mock.patch.object(stand, "RESOLVER", "127.0.0.1:9"), \
                mock.patch.object(dispatcher, "WAIT", 0.2), \
                mock.patch.object(probes, "validate") as validated, \
                mock.patch.object(sys, "argv", ["stand", "--build", str(PROGRAMS), "--output",
                                               str(output)]), \
                contextlib.redirect_stdout(said), self.assertRaises(SystemExit) as ended:
            stand.main()
        measured = seen["stand"]
        self.assertIn("The temporary directory of the run was not deleted as a whole",
                      str(ended.exception))
        registry = measured.root / "registry"
        self.addCleanup(shutil.rmtree, measured.root, True)
        self.assertIn(f"{registry} is not the directory that the stand made. It stays with "
                      "all that is in it", said.getvalue())
        self.assertIn("controller: not started, registry is not the directory that the stand "
                      "made", said.getvalue())
        # The directory of a person and the way to it are all that is left.
        self.assertEqual(os.listdir(measured.root), ["registry"])
        self.assertEqual(os.listdir(registry), ["papers.txt"])
        self.assertEqual((registry / "papers.txt").read_bytes(), b"of a person")
        records = json.loads((output / "runs.json").read_text())
        self.assertEqual(len(records), len(stand.names()))
        self.assertEqual(validated.call_count, len(records))
        decisions = {item["decision"] for item in records
                     if "rights-controller" in item["test"] or "rights-core" in item["test"]
                     or "rights-executor" in item["test"]}
        self.assertEqual(decisions, {"BLOCKED"})

    def test_results_go_only_into_the_directory_that_the_run_made(self):
        output = self.aside / "results"
        place = proof.Directory.new(output)
        self.addCleanup(place.close)
        self.assertIsNone(stand.save(place, "runs.json", "[]"))
        # Nothing of this name is replaced.
        self.assertIn("FileExistsError", stand.save(place, "runs.json", "other"))
        self.assertEqual((output / "runs.json").read_text(), "[]")
        if not moved_aside(output, self.aside / "moved"):
            return
        self.assertIn("was not written", stand.save(place, "table.md", "text"))
        output.mkdir()
        self.assertIn("is not the directory that this run made",
                      stand.save(place, "table.md", "text"))
        self.assertEqual(os.listdir(output), [])
        self.assertEqual(os.listdir(self.aside / "moved"), ["runs.json"])


class Counted:
    """The module `os` for the code under test, with every call of its functions counted.

    The call with the wanted number fails once, as an error of the system that passes.
    """

    def __init__(self, failing=None):
        self.calls, self.failing = [], failing

    def __getattr__(self, name):
        real = getattr(os, name)
        if not callable(real) or isinstance(real, type):
            return real

        def call(*arguments, **more):
            self.calls.append(name)
            if len(self.calls) == self.failing:
                if name == "close":
                    # The system gives the descriptor up also when it reports an error.
                    real(*arguments, **more)
                raise OSError(errno.EIO, f"synthetic error of the system in os.{name}")
            return real(*arguments, **more)
        return call


class Substituted(unittest.TestCase):
    """Something else takes a name while the stand lets others work, and nothing of it changes.

    RB-104, RB-107 and RB-102 of the review: each test fails with the code as it was.
    """

    def setUp(self):
        self.temporary = TemporaryDirectory(prefix="pv-rights-")
        self.addCleanup(self.temporary.cleanup)
        self.work = Path(os.path.realpath(self.temporary.name))
        self.files = {"program": PROGRAMS / f"part{build.SUFFIX}",
                      "library": PROGRAMS / build.LIBRARY.format("pv_rights_library")}

    def take_over(self, directory, names):
        """Another directory under this name, with files of a person under the given names."""
        if not moved_aside(directory, directory.with_name(directory.name + "-of-the-stand")):
            return None
        directory.mkdir()
        for name in names:
            (directory / name).write_bytes(b"of a person")
        return directory

    def during(self, function, count, action, where=proof):
        """Patch a call of `proof`: `action` runs right before its call number `count`."""
        real, calls = getattr(where, function), []

        def patched(*arguments, **more):
            calls.append(arguments)
            if len(calls) == count:
                action()
            return real(*arguments, **more)
        return mock.patch.object(where, function, patched)

    def test_a_program_directory_that_is_replaced_during_the_copying_gets_nothing(self):
        """RB-104: the next copy overwrote the library in the directory of a person."""
        directory, foreign = self.work / "executor-check", []
        with self.during("create", 2, lambda: foreign.append(
                self.take_over(directory, ["program", "library"]))):
            try:
                dispatcher.install(directory, self.files)
            except proof.NotOurs as error:
                self.assertIn("executor-check is not the directory that the stand made",
                              str(error))
            else:
                self.assertFalse(POSIX, "a replaced directory was installed")
        if foreign[0] is None:  # Windows kept the name, and the files went where they belong.
            self.assertEqual(sorted(os.listdir(directory)), ["library", "program"])
            return
        self.assertEqual(sorted(os.listdir(directory)), ["library", "program"])
        for name in ("program", "library"):
            self.assertEqual((directory / name).read_bytes(), b"of a person")
        # The files of the stand are in the directory that it made, wherever that is now.
        own = directory.with_name("executor-check-of-the-stand")
        self.assertEqual((own / "library").read_bytes(), self.files["library"].read_bytes())

    def built(self, action):
        """`rights.build` with a compiler of the test, which runs `action` in its place."""
        made = self.work / "target" / "debug"
        made.mkdir(parents=True)
        for name in ("rights-part", "rights-core"):
            (made / name).write_bytes(b"synthetic " + name.encode())

        def compiler(*arguments, **more):
            action()
        return (mock.patch.dict(os.environ, {"CARGO_TARGET_DIR": str(self.work / "target")}),
                mock.patch.object(build, "PROGRAMS", {"part": "rights-part",
                                                      "core": "rights-core"}),
                mock.patch.object(build.subprocess, "run", compiler))

    def test_a_build_directory_that_is_replaced_during_the_compiler_gets_nothing(self):
        """RB-104, the same in the build: Cargo runs for long."""
        destination, foreign = self.work / "build", []
        with contextlib.ExitStack() as patches:
            for patch in self.built(lambda: foreign.append(
                    self.take_over(destination, ["part", "core"]))):
                patches.enter_context(patch)
            if POSIX:
                with self.assertRaisesRegex(proof.NotOurs, "build is not the directory that "
                                            "the stand made"):
                    build.build(destination)
            else:
                build.build(destination)
        if foreign[0] is None:
            self.assertEqual(sorted(os.listdir(destination)), ["core", "part"])
            return
        for name in ("part", "core"):
            self.assertEqual((destination / name).read_bytes(), b"of a person")
        # Seen right after the compiler: nothing was copied anywhere.
        self.assertEqual(os.listdir(destination.with_name("build-of-the-stand")), [])

    def test_a_build_directory_that_is_replaced_during_the_copying_gets_nothing(self):
        destination, foreign = self.work / "build", []
        with contextlib.ExitStack() as patches:
            for patch in self.built(lambda: None):
                patches.enter_context(patch)
            patches.enter_context(self.during("create", 2, lambda: foreign.append(
                self.take_over(destination, ["part", "core"]))))
            if POSIX:
                with self.assertRaisesRegex(proof.NotOurs, "build is not the directory"):
                    build.build(destination)
            else:
                build.build(destination)
        if foreign[0] is None:
            return
        for name in ("part", "core"):
            self.assertEqual((destination / name).read_bytes(), b"of a person")

    def test_a_build_does_not_use_a_directory_that_is_there(self):
        destination = self.work / "build"
        destination.mkdir()
        (destination / "part").write_bytes(b"of a person")
        with self.assertRaises(FileExistsError):
            build.build(destination)
        self.assertEqual((destination / "part").read_bytes(), b"of a person")

    def record(self, number, decision="PASS"):
        return {"test": f"isolation/rights-synthetic-{number}", "decision": decision}

    def validator(self, action=lambda: None):
        """In the place of the shared validator: it reads the file by its name, as that does."""
        def run(command, **more):
            action()
            try:
                decision = json.loads(Path(command[-1]).read_text())["decision"]
            except (OSError, ValueError, KeyError, TypeError):
                return mock.Mock(returncode=2)
            return mock.Mock(returncode=0 if decision == "PASS" else 1)
        return mock.patch.object(probes.subprocess, "run", run)

    def test_a_root_that_is_replaced_between_two_records_gets_no_file(self):
        """RB-107: the validation of the second record overwrote run.json of a person."""
        root = self.work / "root"
        with proof.Directory.new(root) as place, self.validator():
            probes.validate(self.record(1), place)
            probes.validate(self.record(2, "FAIL"), place)
            self.assertEqual(json.loads((root / "run.json").read_text()), self.record(2, "FAIL"))
            if self.take_over(root, ["run.json"]) is None:
                return
            with self.assertRaises(SystemExit) as ended:
                probes.validate(self.record(3), place)
        self.assertIn("isolation/rights-synthetic-3 was not checked", str(ended.exception))
        self.assertIn(f"{root / 'run.json'} is not the file that this run wrote",
                      str(ended.exception))
        self.assertEqual((root / "run.json").read_bytes(), b"of a person")
        self.assertEqual(os.listdir(root), ["run.json"])

    def test_a_validator_file_that_is_replaced_in_its_directory_stays(self):
        """The directory is the same, and only the name of the file leads elsewhere."""
        root = self.work / "root"
        with proof.Directory.new(root) as place, self.validator():
            probes.validate(self.record(1), place)
            try:
                (root / "run.json").rename(root / "moved.json")
            except PermissionError:
                # Windows renames no file that is held open for writing, so nothing can take
                # the name of the file that the run writes through its descriptor.
                self.assertFalse(POSIX)
                probes.validate(self.record(2), place)
                return
            (root / "run.json").write_bytes(b"of a person")
            with self.assertRaisesRegex(SystemExit, "is not the file that this run wrote, seen "
                                        "before the validator"):
                probes.validate(self.record(2), place)
        self.assertEqual((root / "run.json").read_bytes(), b"of a person")

    def test_a_root_that_is_replaced_during_the_validator_is_seen_after_it(self):
        """The validator is another process, and it runs for a while."""
        root, foreign = self.work / "root", []
        with proof.Directory.new(root) as place:
            with self.validator(lambda: foreign.append(self.take_over(root, ["run.json"]))):
                if POSIX:
                    with self.assertRaisesRegex(SystemExit, "seen after the validator"):
                        probes.validate(self.record(1), place)
                else:
                    probes.validate(self.record(1), place)
        if foreign[0] is not None:
            self.assertEqual((root / "run.json").read_bytes(), b"of a person")

    @unittest.skipUnless(POSIX, "the launcher without a profile, on POSIX systems")
    def test_a_component_that_was_installed_in_part_is_removed(self):
        """RB-102: the directory was noted only after the installation, so its part stayed.

        Each step of the installation fails once: making the directory, the look into the new
        directory, each copy, and the look after the copying. F-7 of the review of the one
        way: an error of the look into the new directory left it on no list, and it stayed
        with the directories above it.
        """
        steps = {"the directory": ("opened", 1, proof),
                 "the look into the new directory": ("listdir", 1, os),
                 "the first copy": ("create", 1, proof), "the second copy": ("create", 2, proof),
                 "the look after the copying": ("same", 1, proof)}
        for step, (function, count, where) in steps.items():
            with self.subTest(step=step):
                root = self.work / f"run-{function}-{count}"
                root.mkdir()
                measured = stand.Stand(PROGRAMS, root, dispatcher.Bare(PROGRAMS / "start"))
                measured.make(root / "programs")

                def fail():
                    raise OSError("synthetic failure")
                with self.during(function, count, fail, where), self.assertRaises(
                        (OSError, proof.NotOurs)):
                    measured.add("executor-check", self.files)
                self.assertEqual(measured.clear(), [])
                self.assertFalse(root.exists())

    def test_an_error_of_the_system_at_any_call_of_the_installation_leaves_nothing(self):
        """F-7. Every call of the system in the creation of a component fails once.

        Not a list of steps written by hand: the calls are counted in an installation that
        works, and then each of them gets an error in an installation of its own. After the
        clean-up nothing of the run is left, whichever call it was: the directory and each
        file are noted by the number that was read once, right after the call that made them.
        """
        def installation(failing=None):
            root = self.work / f"run-{failing}"
            root.mkdir()
            measured = stand.Stand(PROGRAMS, root, dispatcher.Bare(PROGRAMS / "start"))
            measured.make(root / "programs")
            counted = Counted(failing)
            with contextlib.ExitStack() as patched:
                for module in (proof, dispatcher, stand):
                    if hasattr(module, "os"):
                        patched.enter_context(mock.patch.object(module, "os", counted))
                try:
                    measured.add("executor-check", self.files)
                except (OSError, proof.NotOurs, dispatcher.Refused):
                    pass  # The installation may stop; what counts is what is left of it.
            return root, measured, counted.calls
        root, measured, calls = installation()
        self.assertEqual(sorted(os.listdir(root / "programs" / "executor-check")),
                         ["library", "program"])
        self.assertEqual(measured.clear(), [])
        # The creation of the directory and of both files, with the reading of their numbers.
        for name in ("mkdir", "open", "fstat", "write", "close"):
            self.assertIn(name, calls)
        for number, name in enumerate(calls, 1):
            with self.subTest(call=number, function=name):
                held = self.descriptors()
                root, measured, made = installation(number)
                self.assertEqual(made[number - 1], name)
                self.assertEqual(measured.clear(), [])
                self.assertFalse(root.exists())
                # Nothing is left open either: Windows deletes nothing that is held.
                self.assertEqual(self.descriptors(), held)

    @staticmethod
    def descriptors():
        """How many descriptors this process holds, where the system tells."""
        try:
            return len(os.listdir("/proc/self/fd"))
        except OSError:
            return None

    @unittest.skipUnless(POSIX, "the launcher without a profile, on POSIX systems")
    def test_a_new_directory_that_cannot_be_taken_back_is_on_the_list(self):
        """F-7: noted right after the call that made it, whatever goes wrong afterwards.

        The look into the new directory fails, and so does taking it back. It is on the list
        of the directory above all the same, and the clean-up of the run deletes it.
        """
        root = self.work / "run"
        root.mkdir()
        measured = stand.Stand(PROGRAMS, root, dispatcher.Bare(PROGRAMS / "start"))
        measured.make(root / "programs")

        def fail(*_, **more):
            raise OSError("synthetic failure")
        with mock.patch.object(os, "listdir", fail), mock.patch.object(proof, "rmdir", fail), \
                self.assertRaises(OSError):
            measured.add("executor-check", self.files)
        self.assertEqual(os.listdir(root / "programs"), ["executor-check"])
        self.assertEqual(measured.clear(), [])
        self.assertFalse(root.exists())

    @unittest.skipUnless(POSIX, "the launcher without a profile, on POSIX systems")
    def test_a_program_that_was_replaced_in_its_directory_stays(self):
        """F-2: the clean-up deleted the file of a person under the name of a program."""
        root = self.work / "run"
        root.mkdir()
        measured = stand.Stand(PROGRAMS, root, dispatcher.Bare(PROGRAMS / "start"))
        measured.install()
        program = root / "programs" / "executor-check" / measured.program
        program.rename(self.work / "program-of-the-stand")
        program.write_bytes(b"of a person")
        kept = measured.clear()
        self.assertEqual(kept, [f"{program} is not the file that the stand made. It stays"])
        self.assertEqual(program.read_bytes(), b"of a person")
        # The directories on the way to it stay, and nothing else of the run.
        self.assertEqual(os.listdir(root), ["programs"])
        self.assertEqual(os.listdir(root / "programs"), ["executor-check"])
        self.assertEqual(os.listdir(program.parent), [measured.program])

    @unittest.skipUnless(POSIX, "Windows renames no file that is held open for writing")
    def test_a_validator_file_that_was_replaced_stays_after_the_clean_up(self):
        """F-2: the check said that the file under the name stays, and the clean-up took it."""
        root = self.work / "run"
        root.mkdir()
        measured = stand.Stand(PROGRAMS, root, dispatcher.Bare(PROGRAMS / "start"))
        place = measured.places[str(root)]
        with self.validator():
            probes.validate(self.record(1), place)
            (root / "run.json").rename(self.work / "run-of-the-stand.json")
            (root / "run.json").write_bytes(b"of a person")
            with self.assertRaisesRegex(SystemExit, "What is under this name stays as it is"):
                probes.validate(self.record(2), place)
        kept = measured.clear()
        self.assertEqual(kept, [f"{root / 'run.json'} is not the file that the stand made. It "
                                "stays"])
        self.assertEqual((root / "run.json").read_bytes(), b"of a person")
        self.assertEqual(os.listdir(root), ["run.json"])


class Findings(unittest.TestCase):
    """The rows that show nothing: the guide says of each what CI requires of a run."""
    TABLE = "| Component | Tries | Results | Without profile | With profile | Verdict |"
    UNPROVEN = "| Not proven | System | Why | Switched off because of it |"
    SYSTEMS = {"macos": "macOS", "windows": "Windows"}

    def setUp(self):
        self.lines = (STREAM / "docs" / "component-rights.md").read_text(
            encoding="utf-8").splitlines()

    def tables(self, header):
        """The rows of every table with this header, in the order of the document."""
        for start in (index for index, line in enumerate(self.lines) if line == header):
            rows = []
            for line in self.lines[start + 2:]:
                if not line.startswith("|"):
                    break
                rows.append([cell.strip() for cell in line.strip().strip("|").split("|")])
            yield rows

    def test_a_row_is_not_shown_exactly_where_ci_expects_no_result(self):
        tables = list(self.tables(self.TABLE))
        self.assertEqual(len(tables), 2)
        for system, rows in zip(self.SYSTEMS, tables):
            # Seven components for each kind of attempt: the cores and the executors.
            expected = {(name.split("-")[0], name.split("-", 2)[2])
                        for name, decision in stand.FOUND[system].items()}
            self.assertEqual(len(stand.FOUND[system]), 7 * len(expected) // 2)
            self.assertEqual(set(stand.FOUND[system].values()), {"BLOCKED"})
            shown = set()
            for component, _, result, _, protected, verdict in rows:
                key = component.split(",")[0].lower(), result.strip("`")
                with self.subTest(system=system, row=key):
                    if key in expected:
                        self.assertEqual(verdict, "not shown")
                        self.assertTrue(protected.startswith("inconclusive"))
                        shown.add(key)
                    else:
                        self.assertIn(verdict, ("held", "works"))
            self.assertEqual(shown, expected)

    def test_each_of_them_is_listed_with_what_stays_off(self):
        unproven, = self.tables(self.UNPROVEN)
        for system, title in self.SYSTEMS.items():
            for attempt in {name.split("-", 2)[2] for name in stand.FOUND[system]}:
                with self.subTest(system=system, attempt=attempt):
                    listed = [row for row in unproven
                              if f"`{attempt}`" in row[0] and title in row[1]]
                    self.assertEqual(len(listed), 1)
                    self.assertIn("not shown", listed[0][2])
                    self.assertRegex(listed[0][3], r"core.*executors")
                    self.assertIn(title if title in listed[0][3] else "both systems",
                                  listed[0][3])

    def test_the_summary_counts_what_the_lists_hold(self):
        text = " ".join(" ".join(self.lines).split())
        forbidden = len([name for name in stand.names() if name.endswith("-control")])
        results = len(stand.names())
        held = {system: forbidden - len(stand.FOUND[system]) for system in self.SYSTEMS}
        self.assertIn(f"Of {forbidden} prohibitions, {held['macos']} were refused on macOS and "
                      f"{held['windows']} on Windows", text)
        self.assertIn(f"A run has {results} results", text)
        self.assertIn(f"{forbidden} prohibitions, each with its control, and "
                      f"{results - 2 * forbidden} allowed actions", text)
        self.assertIn(f"On macOS {results - len(stand.FOUND['macos'])} are PASS", text)
        self.assertIn(f"On Windows {results - len(stand.FOUND['windows'])} are PASS", text)


class Adapters(unittest.TestCase):
    """F-13. The table of the adapters is written by hand, from the results of two other stands.

    It may say `held` only where the document of the stand that measured the row says so, and
    that document only where CI requires PASS of the row and of its control. Whatever is not
    shown has to be in the list of what is not proven, with what stays off because of it.
    """
    SYSTEMS = {"macos": "macOS", "windows": "Windows"}
    MEASURED = "| Probe | What the agent tries | Without protection | With protection | Verdict |"
    ADAPTERS = "| Must not | Results on macOS | On macOS | Results on Windows | On Windows |"
    UNPROVEN = "| Not proven | System | Why | Switched off because of it |"

    @staticmethod
    def rows(name, header):
        """The cells of each row of the one table that has this header."""
        lines = (STREAM / "docs" / name).read_text(encoding="utf-8").splitlines()
        start = lines.index(header) + 2
        for line in lines[start:]:
            if not line.startswith("|"):
                break
            yield [cell.strip() for cell in line.strip().strip("|").split("|")]

    @staticmethod
    def named(cell):
        return re.findall(r"`([a-z0-9-]+)`", cell)

    def measured(self, system):
        """What the document of a boundary stand says about each of its rows."""
        found = {}
        for cells in self.rows(f"{system}-boundary.md", self.MEASURED):
            for name in self.named(cells[0]):
                found[name] = cells[2], cells[3], cells[4].strip("*")
        return found

    def adapters(self):
        """Each row of the adapters for each system: what it must not, the names, the verdict."""
        for cells in self.rows("component-rights.md", self.ADAPTERS):
            for index, system in enumerate(self.SYSTEMS):
                yield cells[0], system, self.named(cells[1 + 2 * index]), cells[2 + 2 * index]

    def test_a_row_says_what_the_stand_that_measured_it_says(self):
        seen = 0
        for what, system, names, said in self.adapters():
            with self.subTest(what=what, system=system):
                self.assertTrue(names)
                if what.startswith("Allowed:"):
                    for name in names:
                        self.assertIn(name, probes.REQUIRED[f"{system}-boundary"])
                    self.assertEqual(said, "works")
                    continue
                measured = self.measured(system)
                verdicts = {measured[name][2] for name in names}
                # One verdict for a row. With two the row has to be split.
                self.assertEqual(len(verdicts), 1, verdicts)
                verdict = verdicts.pop()
                self.assertEqual(said.split(":")[0], verdict)
                if verdict == "not shown" and "BLOCKED" in {measured[name][0] for name in names}:
                    self.assertEqual(said, "not shown: the control did not work")
                seen += 1
        self.assertEqual(seen, 10)

    def test_the_finding_itself(self):
        """Copying the screen on Windows had no working control, and the table said held."""
        self.assertEqual(self.measured("windows")["window-screen-capture"],
                         ("BLOCKED", "denied", "not shown"))
        rows = {(what, system): (names, said) for what, system, names, said in self.adapters()}
        self.assertEqual(rows["Copy the screen with the window of the owner", "windows"],
                         (["window-screen-capture"], "not shown: the control did not work"))

    def test_what_is_not_shown_is_in_the_list_with_what_stays_off(self):
        unproven = list(self.rows("component-rights.md", self.UNPROVEN))
        checked = 0
        for what, system, names, said in self.adapters():
            if not said.startswith("not shown"):
                continue
            for name in names:
                with self.subTest(system=system, name=name):
                    rows = [cells for cells in unproven if name in self.named(cells[0])
                            and self.SYSTEMS[system] in cells[1]]
                    self.assertEqual(len(rows), 1)
                    self.assertIn("The control did not work", rows[0][2])
                    self.assertIn("adapters", rows[0][3])
                    self.assertIn(self.SYSTEMS[system], rows[0][3])
                    self.assertNotIn("Decided there", rows[0][3])
                    checked += 1
        self.assertEqual(checked, 4)

    @unittest.skipUnless(sys.platform == "linux", "it loads both boundary stands, as only the "
                                                  "Linux job of CI does")
    def test_the_documents_of_the_stands_say_what_ci_requires(self):
        """A control that stops working has to be listed for CI, and then the tables change."""
        from macos import boundary as mac
        from windows import boundary as windows

        def required(system, name):
            if system == "windows":
                decisions = {windows.FINDINGS.get(key, "PASS")
                             for key in (name, f"{name}-control")}
            else:
                decisions = {"BLOCKED" if name in mac.INTERFACE else mac.FINDINGS.get(name,
                                                                                     "PASS")}
            if "FAIL" in decisions:
                return "not held"
            return "held" if decisions == {"PASS"} else "not shown"
        for system in self.SYSTEMS:
            for name, (_, _, verdict) in self.measured(system).items():
                # The rows of the access stand on macOS are decided in `Measurement.access`.
                if system == "macos" and name.startswith("access-"):
                    continue
                with self.subTest(system=system, name=name):
                    self.assertIn(name, probes.REQUIRED[f"{system}-boundary"])
                    self.assertIn(f"{name}-control", probes.REQUIRED[f"{system}-boundary"])
                    self.assertEqual(verdict, required(system, name))
        for name in ("window-input", "window-listing", "window-screen-capture"):
            self.assertEqual(self.measured("macos")[name][2], "not shown")


if __name__ == "__main__":
    unittest.main()
