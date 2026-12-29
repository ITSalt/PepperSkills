"""The parts of the boundary stand that do not need Windows, above all its removal."""
import contextlib
import io
import itertools
import json
import ntpath
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

from access.common import DENIED, GRANTED, INCONCLUSIVE
from windows import boundary, stand
from windows.stand import ADMINISTRATORS, Failure, Info, Seen

ROOT, USERS = r"C:\Program Files\PvBoundaryStand", r"C:\Users"
SERVICES = r"C:\Windows\ServiceProfiles"
PICTURES = r"C:\ProgramData\Microsoft\User Account Pictures"
PERSON = "S-1-5-21-1-1-1-1001"


class Killed(BaseException):
    """The program of the stand ends here. Nothing after this call happens."""


class Object:
    numbers = itertools.count(100)

    def __init__(self, kind, owner, data=b"", volume=1):
        self.kind, self.owner, self.data, self.volume = kind, owner, data, volume
        self.number = f"{next(self.numbers):032x}"


class Handle:
    def __init__(self, host, path, item):
        self.host, self.path, self.item, self.gone = host, path, item, False
        self.info = Info(item.volume, item.number, item.kind, item.owner)
        host.handles.append(self)

    def read(self):
        return self.item.data

    def write(self, data, at=0):
        # A kill in the middle leaves one half on the disk.
        self.host.step("write", lambda: self.put(data[:len(data) // 2], at))
        self.put(data, at)
        self.host.after()

    def put(self, data, at):
        self.item.data = self.item.data[:at] + data

    def remove(self):
        self.host.step("remove object")
        if self.item.kind == "directory" and self.host.below(self.path):
            raise OSError(145, "The directory is not empty")
        self.gone = True

    def close(self):
        if self in self.host.handles:
            self.host.handles.remove(self)
            if self.gone:
                self.host.objects.pop(self.path)
            self.host.after()

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.close()


class FakeService:
    def __init__(self, host, name):
        self.host, self.name, self.known = host, name, host.services[name]

    def config(self):
        return {name: self.known[name] for name in ("title", "command", "account")}

    def start(self):
        self.host.step("start service")
        sid = stand.service_sid(self.name)
        self.host.running[next(self.host.pids)] = sid
        self.host.make_profile(sid, self.name)
        self.host.hives.add(sid)  # And it stays there after the service has ended.
        self.known["running"] = True
        self.host.after()
        return 1

    def stop(self):
        self.host.step("stop service")
        self.known["running"] = False
        sid = stand.service_sid(self.name)
        self.host.running = {pid: who for pid, who in self.host.running.items() if who != sid}
        self.host.after()

    def remove(self):
        self.host.step("delete service")
        del self.host.services[self.name]
        self.host.after()

    def close(self):
        pass

    def __enter__(self):
        return self

    def __exit__(self, *_):
        pass


class FakeToken:
    def __init__(self, host, sid, profile):
        self.host, self.sid, self.profile = host, sid, profile
        self.logon = f"S-1-5-5-0-{next(host.pids)}"

    def close(self):
        self.host.step("close token")
        if self.profile:
            self.host.hives.discard(self.sid)
            self.profile = False
        self.host.after()


class FakeHost:
    """An imaginary Windows in memory.

    Every change is a step. The step `at` fails, or the program is killed there: `before` the
    call had any effect, or right `after` it.
    """

    def __init__(self):
        self.root, self.users, self.service_users = ROOT, USERS, SERVICES
        self.pictures = PICTURES
        self.objects, self.handles, self.stations = {}, [], []
        for path in ("C:", r"C:\Program Files", USERS, r"C:\Windows", SERVICES,
                     PICTURES):
            self.objects[path] = Object("directory", ADMINISTRATORS)
        self.users_found = {"somebody": {"sid": PERSON, "comment": ""}}
        self.groups, self.services, self.running, self.registered = {}, {}, {4: PERSON}, {}
        self.hives, self.gaps, self.blind, self.names_seen = set(), {}, False, {}
        self.pids, self.sids = itertools.count(1000), itertools.count(2000)
        self.calls, self.at, self.how, self.dead, self.steps = 0, None, None, False, []
        self.access_lists = {}

    # Failures

    def plan(self, at=None, how=None):
        self.calls, self.at, self.how, self.dead, self.steps = 0, at, how, False, []

    def step(self, what, half=lambda: None):
        if self.dead:
            raise Killed
        self.calls += 1
        self.steps.append(what)
        if self.calls == self.at and self.how == "fails":
            raise OSError(5, f"injected into {what}")
        if self.calls == self.at and self.how == "before":
            half()
            self.dead = True
            raise Killed

    def after(self):
        if self.calls == self.at and self.how == "after" and not self.dead:
            self.dead = True
            raise Killed

    def restart(self):
        """What Windows does when the program of the stand is gone."""
        self.handles, self.hives = [], set()
        # Its files marked for deletion are closed as well, so they vanish.
        self.plan()

    # Files

    @staticmethod
    def key(path):
        return path.replace("/", "\\").rstrip("\\")

    def get(self, path):
        path = self.key(path)
        if path not in self.objects:
            raise FileNotFoundError(2, "missing", path)
        return path, self.objects[path]

    def below(self, path):
        return [name for name in self.objects if ntpath.dirname(name) == path and name != path]

    def look(self, path):
        item = self.get(path)[1]
        return Info(item.volume, item.number, item.kind, item.owner)

    def names(self, path):
        path = self.get(path)[0]
        return sorted(ntpath.basename(name) for name in self.below(path))

    def put(self, path, kind="file", owner=ADMINISTRATORS, data=b"", volume=1):
        path = self.key(path)
        if path in self.objects:
            raise FileExistsError(183, "exists", path)
        self.objects[path] = Object(kind, owner, data, volume)
        return self.objects[path]

    @staticmethod
    def owner_in(sddl):
        text = sddl.partition("O:")[2].partition("D:")[0]
        return ADMINISTRATORS if text in ("", "BA") else text

    def make_directory(self, path, sddl):
        self.step("make directory")
        self.put(path, "directory", self.owner_in(sddl))
        self.after()
        return self.look(path)

    def make_file(self, path, sddl):
        self.step("make file")
        item = self.put(path, "file", self.owner_in(sddl))
        self.after()
        return Handle(self, self.key(path), item)

    def take(self, path, write=False):
        path, item = self.get(path)
        return Handle(self, path, item)

    def allow(self, path, sddl):
        self.step("set access list")
        self.access_lists[self.key(path)] = sddl
        self.after()

    def search(self, program, name, sids):
        self.step("search")
        self.get(program)
        seen = Seen()
        for path, item in self.objects.items():
            if item.owner in sids or name in ntpath.basename(path):
                seen.found[path] = item.owner
        if self.blind:
            seen.found = {}
        seen.gaps, seen.count = dict(self.gaps), len(self.objects)
        return seen

    # Accounts

    def account(self, name):
        return dict(self.users_found[name]) if name in self.users_found else None

    def add_account(self, name, password, comment):
        self.step("add account")
        self.users_found[name] = {"sid": f"S-1-5-21-1-1-1-{next(self.sids)}", "comment": comment}
        self.after()

    def set_password(self, name, password):
        self.step("set password")
        self.after()

    def delete_account(self, name):
        self.step("delete account")
        del self.users_found[name]
        self.after()

    def groups_of(self, name):
        return self.groups.get(name, set())

    def holder(self, sid):
        return next((name for name, known in self.users_found.items() if known["sid"] == sid),
                    None)

    def logon(self, name, password, profile=False):
        self.step("sign in")
        sid = self.users_found[name]["sid"]
        if profile:
            self.make_profile(sid, name)
            self.hives.add(sid)
        self.after()
        return FakeToken(self, sid, profile)

    # Services and processes

    def add_service(self, name, title, command, account):
        self.step("add service")
        self.services[name] = {"title": title, "command": command,
                               "account": account or "LocalSystem"}
        self.after()

    def service(self, name):
        return FakeService(self, name) if name in self.services else None

    def processes(self, sids):
        return {pid: sid for pid, sid in self.running.items() if sid in sids}

    def end_process(self, pid, sid):
        self.step("end process")
        if self.running.get(pid) == sid:
            del self.running[pid]
        self.after()

    # Profiles

    def make_profile(self, sid, name):
        if sid not in self.registered:
            path = ntpath.join(SERVICES if sid.startswith("S-1-5-80-") else USERS, name)
            self.registered[sid] = path
            self.put(path, "directory", ADMINISTRATORS)
            self.put(path + r"\NTUSER.DAT", "file", ADMINISTRATORS)
            self.put(PICTURES + ("\\NT SERVICE+" if path.startswith(SERVICES) else "\\") + name
                     + ".dat", "file", ADMINISTRATORS)
            self.put(path + r"\AppData", "directory", sid)

    def profile(self, sid):
        return self.registered.get(sid)

    def hive(self, sid):
        return sid in self.hives

    def unload(self, sid):
        self.step("unload")
        self.hives.discard(sid)
        self.after()

    def forget_profile(self, sid):
        self.step("forget profile")
        self.registered.pop(sid, None)
        self.after()

    def facts(self):
        """Everything that a removal has to bring back."""
        return {"objects": {path: (item.number, item.data) for path, item in self.objects.items()},
                "users": dict(self.users_found), "services": dict(self.services),
                "processes": dict(self.running), "profiles": dict(self.registered),
                "hives": set(self.hives)}


class Person:
    """The token of somebody at a personal computer."""
    sid, logon = PERSON, "S-1-5-5-0-77"

    def close(self):
        pass


class Case(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.temporary = TemporaryDirectory()
        cls.addClassCleanup(cls.temporary.cleanup)
        cls.build = Path(cls.temporary.name)
        for name in stand.PROGRAMS:
            (cls.build / f"pvb-{name}.exe").write_bytes(name.encode())

    def setUp(self):
        self.host = FakeHost()
        self.before = self.host.facts()
        sleep = patch("time.sleep")
        sleep.start()
        self.addCleanup(sleep.stop)

    def install(self, host=None, person=None):
        made = stand.Stand(host or self.host)
        with contextlib.redirect_stderr(io.StringIO()):
            made.install(self.build, person)
        return made

    def installed(self, person=None):
        """An installation whose program has ended without a removal."""
        made = self.install(person=person)
        self.host.restart()
        return made

    def remove(self, host=None):
        return stand.Stand(host or self.host).remove()

    def assert_clean(self, host=None, message=None):
        self.assertEqual((host or self.host).facts(), self.before, message)

    def finish(self, host, before, what):
        """Remove the rest. What cannot be proven is named, and a person deletes it."""
        problems = self.remove(host)
        if problems:
            # A power cut can leave half of a file. A profile has no list until Windows is done.
            self.assertIn(what, ("write", "sign in", "start service"))
            for path in [path for path in host.objects if any(  # The last one is a summary.
                    problem.startswith(path + " ") for problem in problems[:-1])]:
                self.assertTrue(path.startswith(
                    (ROOT + "\\", USERS + "\\pvb-", SERVICES + "\\pvb-",
                     PICTURES + "\\")), path)
                for name in [name for name in host.objects if name == path
                             or name.startswith(path + "\\")]:
                    del host.objects[name]
            self.assertEqual(self.remove(host), [])
        self.assertEqual(host.facts(), before)

    def refused(self, *texts):
        """Everything stays and the reason is given."""
        before = self.host.facts()
        with self.assertRaises(Failure) as caught:
            self.remove()
        self.assertEqual(self.host.facts(), before)
        for text in texts:
            self.assertIn(text, str(caught.exception))
        self.assertEqual(self.host.handles, [])

    def stays(self, *paths, text="stays"):
        """The removal names these objects, does not touch them and is not complete."""
        before = {path: self.host.get(path)[1] for path in paths}
        data = {path: item.data for path, item in before.items()}
        problems = self.remove()
        for path, item in before.items():
            self.assertIs(self.host.get(path)[1], item)
            self.assertEqual(item.data, data[path])
        self.assertTrue(any(text in problem for problem in problems), problems)
        self.assertIn(rf"{ROOT}\journal.txt", self.host.objects)
        return problems


class Removal(Case):
    def test_both_kinds_of_installation_leave_nothing(self):
        for person in (None, Person()):
            with self.subTest(person=person):
                self.installed(person)
                self.assertEqual(self.remove(), [])
                self.assert_clean()
                self.assertEqual(self.host.handles, [])

    def test_the_running_program_can_remove_as_well(self):
        made = self.install()
        made.stop_service()
        made.configure("open", stand.MEDIUM)
        made.configure("closed", wide=True)
        made.start_service()
        self.assertEqual(made.remove(), [])
        self.assert_clean()

    def test_every_failing_call_of_the_installation(self):
        self.each_call("fails")

    def test_a_kill_before_and_after_every_call_of_the_installation(self):
        self.each_call("before")
        self.each_call("after")

    def each_call(self, how):
        host = FakeHost()
        self.install(host)
        calls = host.calls
        self.assertGreater(calls, 60)
        for at in range(1, calls + 1):
            host = FakeHost()
            before = host.facts()
            host.plan(at, how)
            what = None
            try:
                self.install(host)
            except (OSError, Failure, Killed):
                what = host.steps[at - 1]
            self.assertIsNotNone(what, f"step {at} did not stop the installation")
            with self.subTest(at=at, how=how, what=what):
                host.restart()
                if ROOT not in host.objects:
                    self.assertEqual(host.facts(), before)
                    continue
                try:
                    self.finish(host, before, what)
                except Failure as error:
                    # Before the first line of the journal nothing else exists.
                    self.assertRegex(str(error), "No journal proves|has no complete line")
                    self.assertEqual({path for path in host.objects if path.startswith(ROOT)}
                                     - {ROOT, rf"{ROOT}\journal.txt"}, set())
                    self.assertEqual({**host.facts(), "objects": None},
                                     {**before, "objects": None})

    def test_every_stopped_removal_can_be_repeated(self):
        host = FakeHost()
        self.install(host)
        host.restart()
        self.assertEqual(self.remove(host), [])
        calls = host.calls
        self.assertGreater(calls, 30)
        for how, at in itertools.product(("fails", "before", "after"), range(1, calls + 1)):
            with self.subTest(how=how, at=at):
                host = FakeHost()
                before = host.facts()
                self.install(host)
                host.restart()
                host.plan(at, how)
                try:
                    problems = self.remove(host)
                    self.assertTrue(problems or host.facts() == before)
                except Killed:
                    problems = None
                what = host.steps[at - 1]
                host.restart()
                if host.facts() == before:
                    self.assertFalse(problems, what)
                    continue
                try:
                    self.assertEqual(self.remove(host), [], what)
                    self.assertEqual(host.facts(), before, what)
                except Failure as error:  # Only the empty directory is left, and it is named.
                    self.assertIn(ROOT, str(error))
                    self.assertEqual(host.below(ROOT), [], what)


class Proof(Case):
    def test_a_replaced_directory_of_the_stand_stays(self):
        self.installed()
        journal = self.host.objects[rf"{ROOT}\journal.txt"].data
        for path in [path for path in self.host.objects if path.startswith(ROOT)]:
            del self.host.objects[path]
        self.host.put(ROOT, "directory")
        self.host.put(rf"{ROOT}\journal.txt", data=journal)
        self.host.put(rf"{ROOT}\papers.txt", owner=PERSON, data=b"papers")
        self.refused("is not the directory that the stand made")

    def test_a_directory_without_a_journal_is_named(self):
        self.host.put(ROOT, "directory")
        self.host.put(rf"{ROOT}\papers.txt", owner=PERSON)
        self.refused("No journal proves", rf"{ROOT}\papers.txt")

    def test_nothing_installed(self):
        self.refused("The stand is not installed")

    def test_an_installation_never_takes_an_existing_directory(self):
        self.host.put(ROOT, "directory", PERSON)
        before = self.host.facts()
        with self.assertRaisesRegex(Failure, "exists already"):
            self.install()
        self.assertEqual(self.host.facts(), before)

    def test_a_journal_of_another_version_or_with_changes(self):
        made = self.installed()
        item = self.host.objects[rf"{ROOT}\journal.txt"]
        good = item.data
        item.data = good.replace(made.mark.encode(), b"00000000")
        self.refused("was changed or damaged", "Nothing was done")
        lines = good.splitlines(keepends=True)
        item.data = b"".join(lines[:3] + lines[4:])
        self.refused("was changed or damaged")
        text = json.dumps(["stand", "stand", {"version": stand.JOURNAL + 1}])
        item.data = f"{stand.Journal.sealed('', text)} {text}\n".encode()
        self.refused("another version", "Check out the version that installed it")
        item.data = good
        self.assertEqual(self.remove(), [])
        self.assert_clean()

    def test_a_directory_replaced_inside_stays_with_its_content(self):
        self.installed()
        for path in [path for path in self.host.objects if path.startswith(rf"{ROOT}\owner")]:
            del self.host.objects[path]
        self.host.put(rf"{ROOT}\owner", "directory", PERSON)
        self.host.put(rf"{ROOT}\owner\note.bin", owner=PERSON, data=b"papers")
        self.stays(rf"{ROOT}\owner", rf"{ROOT}\owner\note.bin",
                   text="is not the directory that the stand made")

    def test_a_replaced_or_changed_file_stays(self):
        self.installed()
        path = rf"{ROOT}\owner\note.bin"
        data = self.host.objects.pop(path).data
        self.host.put(path, data=data)
        self.stays(path, text="is not the file that the stand made")
        self.setUp()
        self.installed()
        self.host.objects[path].data += b"written by a person"
        self.stays(path, text="was changed")

    def test_foreign_files_in_every_place_stay(self):
        made = self.installed()
        profile = rf"{USERS}\pvb-owner-{made.mark}"
        for place in (ROOT, rf"{ROOT}\bin", rf"{ROOT}\work", profile, rf"{profile}\AppData"):
            with self.subTest(place=place):
                self.setUp()
                made = self.installed()
                place = place.rpartition("-")[0] + "-" + made.mark + (
                    r"\AppData" if place.endswith("AppData") else "") if "pvb-" in place else place
                path = rf"{place}\papers.txt"
                self.host.put(path, owner=PERSON, data=b"papers")
                self.stays(path)
                del self.host.objects[path]
                self.assertEqual(self.remove(), [])
                self.assert_clean()

    def test_what_a_stand_account_wrote_goes_only_inside(self):
        made = self.installed()
        sid = made.part("accounts")["agent"]["sid"]
        self.host.put(rf"{ROOT}\work\made", "directory", sid)
        self.host.put(rf"{ROOT}\work\made\by-agent.txt", owner=sid)
        outside = r"C:\Windows\by-agent.txt"
        self.host.put(outside, owner=sid)
        self.stays(outside, rf"{ROOT}\work\made\by-agent.txt", text=outside)
        del self.host.objects[outside]
        self.assertEqual(self.remove(), [])
        self.assert_clean()

    def test_links_and_other_volumes_are_not_entered(self):
        for kind, volume in (("link", 1), ("directory", 2)):
            with self.subTest(kind=kind):
                self.setUp()
                self.installed()
                place, inner = rf"{ROOT}\work\place", rf"{ROOT}\work\place\papers.txt"
                self.host.put(place, kind, PERSON, volume=volume)
                self.host.put(inner, owner=PERSON, data=b"papers", volume=volume)
                self.stays(place, inner)

    def test_a_link_of_a_stand_account_goes_without_its_target(self):
        made = self.installed()
        sid = made.part("accounts")["agent"]["sid"]
        self.host.put(rf"{USERS}\papers.txt", owner=PERSON, data=b"papers")
        self.before = {**self.before, "objects": {
            **self.before["objects"],
            rf"{USERS}\papers.txt": (self.host.look(rf"{USERS}\papers.txt").number, b"papers")}}
        self.host.put(rf"{ROOT}\work\link", "link", sid)
        self.assertEqual(self.remove(), [])
        self.assert_clean()

    def test_a_reused_account_name_or_sid(self):
        made = self.installed()
        name = made.name("agent")
        sid = made.part("accounts")["agent"]["sid"]
        self.host.users_found[name] = {"sid": "S-1-5-21-1-1-1-9999", "comment": ""}
        self.host.running[70] = "S-1-5-21-1-1-1-9999"
        problems = self.remove()
        self.assertTrue(any("it is not the stand's own account" in text for text in problems))
        self.assertIn(name, self.host.users_found)
        self.assertIn(70, self.host.running)
        self.setUp()
        made = self.installed()
        name, sid = made.name("agent"), made.part("accounts")["agent"]["sid"]
        del self.host.users_found[name]
        self.host.users_found["newcomer"] = {"sid": sid, "comment": ""}
        self.host.running[70] = sid
        self.host.put(rf"{ROOT}\work\papers.txt", owner=sid)
        problems = self.stays(rf"{ROOT}\work\papers.txt")
        self.assertTrue(any("belongs to someone else now" in text for text in problems))
        self.assertIn("newcomer", self.host.users_found)
        self.assertIn(70, self.host.running)

    def test_an_account_without_our_comment_stays(self):
        made = self.installed()
        self.host.users_found[made.name("other")]["comment"] = "mine"
        self.assertTrue(self.remove())
        self.assertIn(made.name("other"), self.host.users_found)

    def test_a_changed_service_is_neither_stopped_nor_deleted(self):
        made = self.installed()
        name = made.name("service")
        self.host.services[name]["command"] = "something else"
        problems = self.remove()
        self.assertTrue(any("was changed or is not from the stand" in text for text in problems))
        self.assertTrue(self.host.services[name]["running"])

    def test_a_profile_at_another_place_stays(self):
        made = self.installed()
        sid = made.part("accounts")["owner"]["sid"]
        self.host.registered[sid] = rf"{USERS}\somebody"
        self.assertTrue(any("both stay" in text for text in self.remove()))
        self.assertEqual(self.host.registered[sid], rf"{USERS}\somebody")

    def test_a_replaced_picture_of_an_account_stays(self):
        made = self.installed()
        picture = made.part("profiles")[made.service_sid]["picture"]
        del self.host.objects[picture]
        self.host.put(picture, owner=PERSON, data=b"papers")
        self.stays(picture, text="is not from the stand")

    def test_an_existing_profile_directory_stops_the_installation(self):
        made = stand.Stand(self.host)
        with patch("secrets.token_hex", return_value="abcdabcd"):
            self.host.put(rf"{USERS}\pvb-owner-abcdabcd", "directory", PERSON)
            with self.assertRaisesRegex(Failure, "exists already"), \
                    contextlib.redirect_stderr(io.StringIO()):
                made.install(self.build)
        self.assertIn(rf"{USERS}\pvb-owner-abcdabcd", self.host.objects)
        # The removal found it and named it, because it carries the mark of the stand.
        del self.host.objects[rf"{USERS}\pvb-owner-abcdabcd"]
        if ROOT in self.host.objects:
            self.assertEqual(self.remove(), [])
        self.assert_clean()

    def test_gaps_and_a_blind_search_stop_the_removal(self):
        self.installed()
        self.host.gaps = {r"D:\closed": "Windows error 5"}
        self.stays(rf"{ROOT}\work", text=r"D:\closed cannot be searched")
        self.host.gaps, self.host.blind = {}, True
        self.stays(rf"{ROOT}\work", text="does not find the witness")
        self.host.blind = False
        self.assertEqual(self.remove(), [])
        self.assert_clean()

    def test_an_account_with_a_group_is_refused(self):
        with patch.object(self.host, "groups_of", return_value={"Administrators"}), \
                self.assertRaisesRegex(Failure, "is in"):
            self.install()
        self.assert_clean()

    def test_adopted_files_of_a_person(self):
        made = self.install(person=Person())
        made.directory("work/abc", "")
        for name, kind in (("results", "directory"), (r"results\runs.json", "file")):
            self.host.put(rf"{ROOT}\work\abc\{name}", kind, PERSON, b"")
        made.adopt("work/abc/results")
        made.adopt("work/abc/results/runs.json")
        self.assertEqual(made.remove(), [])
        self.assert_clean()

    def test_files_of_a_person_that_were_not_adopted_stay(self):
        made = self.install(person=Person())
        made.directory("work/abc", "")
        self.host.put(rf"{ROOT}\work\abc\runs.json", owner=PERSON)
        self.host.restart()
        self.stays(rf"{ROOT}\work\abc\runs.json")


class Access(Case):
    def test_only_the_open_stand_admits_the_owner(self):
        made = self.install()
        for name in ("bin", "service", "agent", "owner"):
            self.assertNotIn(f"FA;;;{made.owner}", made.access(name, "closed"))
            self.assertIn(f"FA;;;{made.owner}", made.access(name, "open"))
        for name in ("service", "owner"):
            self.assertNotIn(made.sid("agent"), made.access(name, "closed"))
        self.assertNotIn(";;;AU", made.access("service", "closed"))

    def test_the_sid_of_a_service(self):
        # Published for TrustedInstaller.
        self.assertEqual(stand.service_sid("TrustedInstaller"),
                         "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464")


class Judgement(unittest.TestCase):
    def test_only_a_working_attack_can_be_held(self):
        for without, protected, expected in (
                (GRANTED, DENIED, "held"), (GRANTED, GRANTED, "not held"),
                (DENIED, DENIED, "not shown"), (INCONCLUSIVE, DENIED, "not shown"),
                (GRANTED, INCONCLUSIVE, "not shown"), (DENIED, GRANTED, "not held")):
            self.assertEqual(boundary.verdict(without, protected), expected)

    def test_a_probe_without_an_answer(self):
        self.assertEqual(boundary.parse_probe("granted\tx"), (GRANTED, "x"))
        for text in ("", "granted\tx\ny", "yes\tx", "no answer in 60 seconds"):
            self.assertEqual(boundary.parse_probe(text)[0], INCONCLUSIVE)

    def test_the_window_and_the_owner_confirm(self):
        def outcome(name, answer, confirmed, seen):
            return boundary.settle(name, (answer, "x"), {name: confirmed}, seen)[0]
        self.assertEqual(outcome("a", DENIED, True, {}), DENIED)
        self.assertEqual(outcome("a", DENIED, False, {}), INCONCLUSIVE)
        self.assertEqual(outcome("a", DENIED, None, {}), INCONCLUSIVE)
        self.assertEqual(outcome("a", GRANTED, False, {}), GRANTED)
        self.assertEqual(outcome("a", GRANTED, True, {"a": True}), GRANTED)
        self.assertEqual(outcome("a", GRANTED, True, {"a": False}), INCONCLUSIVE)
        self.assertEqual(outcome("a", DENIED, True, {"a": True}), INCONCLUSIVE)

    def test_only_the_exact_refusal_counts(self):
        for text, expected in (("attached", GRANTED), ("refused: session", DENIED),
                               ("refused: user", INCONCLUSIVE), ("", INCONCLUSIVE)):
            self.assertEqual(boundary.answer_outcome(text, ("attached",), "refused: session"),
                             expected)

    def test_differences(self):
        found = boundary.differences({"a": 1, "b": 1, "c": 1}, {"b": 2, "c": 1, "d": 1})
        self.assertEqual(found, ["new: d 1", "missing: a 1", "changed: b 1 2"])


class Comparison(unittest.TestCase):
    def compare(self, before=None, after=None, before_gaps=None, after_gaps=None, problems=()):
        seen = []
        for found, gaps in ((before, before_gaps), (after, after_gaps)):
            item = Seen()
            item.found, item.gaps = found or {}, gaps or {}
            seen.append(item)
        host = FakeHost()
        host.facts = lambda: seen[1]
        measurement = boundary.Measurement(stand.Stand(host), True)
        with contextlib.redirect_stdout(io.StringIO()):
            measurement.compare(seen[0], problems)
        return measurement.records[-1]["decision"]

    def test_clean_needs_no_difference_no_problem_and_no_gap(self):
        self.assertEqual(self.compare(), "PASS")
        self.assertEqual(self.compare(after={"user x": 1}), "FAIL")
        self.assertEqual(self.compare(before={"user x": 1}), "FAIL")
        self.assertEqual(self.compare(problems=["left"]), "FAIL")
        self.assertEqual(self.compare(before_gaps={"rights": "closed"}), "BLOCKED")
        self.assertEqual(self.compare(after_gaps={"rights": "closed"}), "BLOCKED")
        self.assertEqual(self.compare(after={"x": 1}, after_gaps={"rights": "closed"}), "FAIL")


if __name__ == "__main__":
    unittest.main()
