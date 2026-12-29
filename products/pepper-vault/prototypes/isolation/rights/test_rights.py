"""Tests of the component rights stand that need no profile of an operating system.

They run the real programs. `PV_RIGHTS_PROGRAMS` names a directory from `rights.build`.
Without it the programs are built first.
"""
import os
from pathlib import Path
import shutil
import sys
from tempfile import TemporaryDirectory
import unittest
from unittest import mock

STREAM = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(STREAM), str(STREAM / "ci")]
import probes
from access.common import DENIED, GRANTED, INCONCLUSIVE
from rights import build, dispatcher, stand

# What an empty environment, the own descriptors and a fixed directory deny on any system.
LAUNCHER_ALONE = {"environment", "other-store-channel", "descriptors", "project-library",
                  "issue-channel"}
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

    def test_only_registrations_of_the_stand_are_removed(self):
        names = ["pv-rights-0a1b2c3d-core-personal", "pv-rights-0a1b2c3d-executor-ssh"]
        self.assertEqual(dispatcher.noted("\n".join(names) + "\n"), names)
        self.assertEqual(dispatcher.noted(""), [])
        for text in (names[0] + "\nanother-container\n", "pv-rights-core-personal",
                     "pv-rights-0A1B2C3D-core-personal", "pv-rights-0a1b2c3d-core personal",
                     "pv-rights-0a1b2c3d-", "pv-rights-0a1b2c3d-core.personal"):
            with self.assertRaises(dispatcher.Refused, msg=text):
                dispatcher.noted(text)

    def test_silence_is_a_denial_only_with_what_the_launcher_saw(self):
        silence, knock = stand.Stand.silence, dispatcher.KNOCK
        for name in ("network", "foreign-address"):
            self.assertEqual(silence(name, "no answer", {}, {name: True})[0], DENIED)
            self.assertEqual(silence(name, "no answer", {}, {name: False})[0], INCONCLUSIVE)
            self.assertEqual(silence(name, "no answer", {}, {})[0], INCONCLUSIVE)
        self.assertEqual(silence("listen", "open", {knock: ("", "TimeoutError")}, {})[0], DENIED)
        self.assertEqual(silence("listen", "open", {knock: ("", "connected")}, {})[0],
                         INCONCLUSIVE)
        # Nobody tried the port, or the attempt is of another kind: nothing was seen.
        self.assertEqual(silence("listen", "open", {}, {"listen": True})[0], INCONCLUSIVE)
        self.assertEqual(silence("program", "odd", {knock: ("", "TimeoutError")},
                                 {"program": True})[0], INCONCLUSIVE)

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
        cls.stand = stand.Stand(PROGRAMS, Path(os.path.realpath(cls.temporary.name)),
                                dispatcher.Bare(PROGRAMS / "start"))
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
        self.assertIn("core-development-network", wrong)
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
                                 dispatcher.Bare(PROGRAMS / "start"))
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
        self.stand.result("closed", "core-personal-network", DENIED, DENIED, "refused", "", False)
        self.stand.result("closed", "core-personal-listen", DENIED, DENIED, "refused", "", True)
        found = self.decisions()
        self.assertEqual((found["core-personal-network"], found["core-personal-listen"]),
                         ("BLOCKED", "PASS"))

    def test_a_missing_answer_is_no_result(self):
        self.stand.attempts("closed", "core-personal", ["network", "program", "listen"],
                            {"network": (stand.ABSENT, "no step"),
                             "listen": (DENIED, "refused")}, "", {})
        found = self.decisions()
        self.assertEqual((found["core-personal-network"], found["core-personal-program"],
                          found["core-personal-listen"]), ("BLOCKED", "BLOCKED", "PASS"))

    def test_a_refusal_outside_a_container_does_not_count_on_windows(self):
        self.stand.protection = mock.Mock()
        self.stand.protection.name = "container"
        inside = {"token": (GRANTED, "container 1, capabilities 0, integrity 4096, privileges 1"),
                  "network": (DENIED, "refused")}
        for facts, decision in ((inside, "PASS"), ({"network": (DENIED, "refused")}, "BLOCKED"),
                                ({**inside, "token": (GRANTED, "container 0, capabilities 0, ")},
                                 "BLOCKED"),
                                ({**inside, "token": (GRANTED, "container 1, capabilities 2, ")},
                                 "BLOCKED")):
            self.stand.records.clear()
            self.stand.attempts("closed", "core-personal", ["network"], facts, "", {})
            self.assertEqual(self.decisions()["core-personal-network"], decision, facts)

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


if __name__ == "__main__":
    unittest.main()
