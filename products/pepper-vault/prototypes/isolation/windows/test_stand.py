"""The parts of the boundary stand that do not need Windows, above all its removal."""
import contextlib
import ctypes
import importlib
import io
import itertools
import json
import ntpath
import os
from pathlib import Path
import struct
import sys
from tempfile import TemporaryDirectory
from types import SimpleNamespace
import unittest
from unittest.mock import MagicMock, patch
import uuid

import proof
import windows
from access import common
from access.common import DENIED, GRANTED, INCONCLUSIVE
from windows import boundary, stand
from windows.stand import ADMINISTRATORS, Failure, Info, Seen

ROOT, USERS = r"C:\Program Files\PvBoundaryStand", r"C:\Users"
SERVICES = r"C:\Windows\ServiceProfiles"
PICTURES = r"C:\ProgramData\Microsoft\User Account Pictures"
DEFAULT = rf"{USERS}\Default"
WINDOWS = r"AppData\Local\Microsoft\Windows"
PERSON, SYSTEM = "S-1-5-21-1-1-1-1001", "S-1-5-18"


def head(number, manager=None):
    """The first block of a registry file as Windows writes it, with the number of its logs."""
    data = bytearray(4096)
    data[:4] = b"regf"
    struct.pack_into("<4I", data, 20, 1, 5, 0, 1)
    data[112:128] = (manager or uuid.uuid4()).bytes_le
    data[128:144] = uuid.uuid4().bytes_le
    data[148:164] = number.bytes_le
    data[164:168] = b"rmtm"
    return bytes(sealed(data))


def sealed(data):
    """Put the checksum of the first 508 bytes behind them."""
    found = 0
    for (word,) in struct.iter_unpack("<I", bytes(data[:508])):
        found ^= word
    struct.pack_into("<I", data, 508, {0xFFFFFFFF: 0xFFFFFFFE, 0: 1}.get(found, found))
    return data


class Registry:
    """The module `winreg` with these keys, as {key: {value: (content, kind)}}."""
    REG_SZ, REG_EXPAND_SZ, REG_DWORD = 1, 2, 4
    HKEY_LOCAL_MACHINE = HKEY_USERS = None

    def __init__(self, keys):
        self.keys = keys

    def OpenKey(self, hive, name):
        if name not in self.keys():
            raise FileNotFoundError(2, "The system cannot find the file specified")
        return contextlib.nullcontext(name)

    def QueryValueEx(self, key, name):
        if name not in self.keys()[key]:
            raise FileNotFoundError(2, "The system cannot find the file specified")
        return self.keys()[key][name]


def system_with(registry):
    """The module `windows.system` of the stand, with this registry instead of that of Windows."""
    package, missing = sys.modules["windows"], object()
    before = getattr(package, "system", missing)
    with patch.dict(sys.modules, {"winreg": registry, "msvcrt": MagicMock()}), \
            patch.object(ctypes, "WinDLL", MagicMock(), create=True):
        sys.modules.pop("windows.system", None)
        try:
            return importlib.import_module("windows.system")
        finally:
            if before is missing:
                del package.system
            else:
                package.system = before


class Killed(BaseException):
    """The program of the stand ends here. Nothing after this call happens."""


class Object:
    numbers = itertools.count(100)

    def __init__(self, kind, owner, data=b"", volume=1):
        self.kind, self.owner, self.data, self.volume = kind, owner, data, volume
        # As Windows gives it: sixteen bytes, the low ones first.
        self.number = next(self.numbers).to_bytes(16, "little").hex()


class Handle:
    def __init__(self, host, path, item, removal=True):
        self.host, self.path, self.item, self.gone = host, path, item, False
        self.removal = removal  # Whether it holds the right to delete, as `take` asks for.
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
        if self.host.refuse_start:
            raise OSError(1053, "the program does not start")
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
        self.session_id = f"{next(host.pids):016x}"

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
        self.pictures, self.default_profile = PICTURES, DEFAULT
        self.objects, self.handles, self.stations = {}, [], []
        self.not_passed_on = set()  # Directories whose access list did not reach what is below.
        for path in ("C:", r"C:\Program Files", USERS, r"C:\Windows", SERVICES,
                     PICTURES):
            self.objects[path] = Object("directory", ADMINISTRATORS)
        for name in ("", r"\AppData", r"\AppData\Local", r"\AppData\Local\Microsoft",
                     "\\" + WINDOWS, r"\Desktop"):
            self.put(DEFAULT + name, "directory", SYSTEM)
        self.put(DEFAULT + r"\Desktop\Tool.lnk", owner=SYSTEM, data=b"a tool")
        self.put(DEFAULT + r"\NTUSER.DAT", owner=SYSTEM, data=b"of the default profile")
        self.put(DEFAULT + r"\Local Settings", "link", SYSTEM,
                 rf"{DEFAULT}\AppData\Local".encode())
        self.users_found = {"somebody": {"sid": PERSON, "comment": ""}}
        self.groups, self.services, self.running, self.registered = {}, {}, {4: PERSON}, {}
        self.hives, self.gaps, self.blind, self.names_seen = set(), {}, False, {}
        self.pids, self.sids = itertools.count(1000), itertools.count(2000)
        self.calls, self.at, self.how, self.dead, self.steps = 0, None, None, False, []
        self.access_lists, self.searches, self.refuse_start = {}, 0, False
        self.software = {PERSON: {}}  # {SID: {key: digest of its value}}, only loaded ones.
        self.sessions = {Person.session_id}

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

    def hold(self, path):
        path, item = self.get(path)
        return Handle(self, path, item, removal=False)

    def allow(self, path, sddl):
        self.step("set access list")
        key = self.key(path)
        self.access_lists[key] = sddl
        # Windows opens the directory again to pass the list on. A handle with the right to
        # delete is in the way, and Windows reports that only in a code that nobody reads.
        if any(handle.path == key and handle.removal for handle in self.handles):
            self.not_passed_on.add(key)
        else:
            self.not_passed_on.discard(key)
        self.after()

    def heirs(self, path):
        """What takes entries from above. Here `not_passed_on` says what a real look finds."""
        return []

    def unapplied(self, path, sddl, heirs):
        """What a look at the lists finds afterwards: the directory, and what is below it."""
        key = self.key(path)
        # All that is right below the root has a list of its own and takes nothing from above,
        # so nothing there waits for the list of the root.
        below = key in self.not_passed_on and key != self.key(ROOT)
        return ([path] if self.access_lists.get(key) != sddl else []) + (
            [path + "\\*"] if below else [])

    def search(self, program, name, sids):
        self.step("search")
        self.searches += 1
        if program.startswith(ROOT):
            self.get(program)
        elif not Path(program).is_file():
            raise FileNotFoundError(2, "missing", program)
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
        if name in self.users_found:
            raise OSError(2224, "exists", name)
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
        if name in self.services:
            raise OSError(1073, "exists", name)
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
            picture = PICTURES + ("\\NT SERVICE+" if path.startswith(SERVICES) else "\\") + name
            if path in self.objects:  # Windows never takes a directory that is there already.
                path += ".000"
            self.registered[sid] = path
            self.put(path, "directory", ADMINISTRATORS)
            for inner in [inner for inner in self.objects if inner.startswith(DEFAULT + "\\")
                          and not inner.endswith("NTUSER.DAT")]:
                item = self.objects[inner]
                self.put(path + inner[len(DEFAULT):], item.kind, SYSTEM, item.data.replace(
                    DEFAULT.encode(), path.encode()))
            for hive in stand.HIVES:
                number = uuid.uuid4()
                self.put(rf"{path}\{hive}", owner=SYSTEM, data=head(number) + b"the registry")
                for end in (".LOG1", ".LOG2", *(f"{{{number}}}.TM{rest}" for rest in (
                        ".blf", "Container00000000000000000001.regtrans-ms",
                        "Container00000000000000000002.regtrans-ms"))):
                    self.put(rf"{path}\{hive}{end}", owner=ADMINISTRATORS)
            picture = self.key(picture + ".dat")
            if picture not in [handle.path for handle in self.handles]:  # Else Windows goes on.
                self.objects.pop(picture, None)
                self.put(picture, owner=ADMINISTRATORS, data=b"drawn by Windows")
            self.put(rf"{path}\AppData\LocalLow", "directory", SYSTEM)
            self.put(rf"{path}\ntuser.ini", owner=ADMINISTRATORS, data=stand.INI_CONTENT)
            self.put(rf"{path}\AppData\Local\own.txt", owner=sid)

    def target(self, path):
        return self.get(path)[1].data.decode()

    def registry_file(self, name):
        sid, _, classes = name.partition("_")
        if sid not in self.registered or sid not in self.hives:
            return None
        return ntpath.join(self.registered[sid], [*stand.HIVES][bool(classes)])

    def in_use(self, path):
        return self.get(path)[0].removesuffix(".LOG1").removesuffix(".LOG2") in [
            self.registry_file(sid + suffix) for sid in self.hives
            for suffix in stand.HIVES.values()]

    def profile(self, sid):
        return self.registered.get(sid)

    def hive(self, sid):
        return sid in self.hives

    def unload(self, sid, force):
        self.step("unload")
        if not force:
            raise PermissionError(13, "in use")
        self.hives.discard(sid)
        self.after()

    def forget_profile(self, sid):
        self.step("forget profile")
        self.registered.pop(sid, None)
        self.after()

    def keys(self, sid, start):
        if sid not in self.software:
            raise FileNotFoundError(2, "not loaded", sid)
        return {name: value for name, value in self.software[sid].items()
                if name.startswith(start)}

    def signed_in(self, session):
        return session in self.sessions

    def close_stations(self):
        self.stations.clear()

    @staticmethod
    def has_class(name):
        return False

    def facts(self):
        """Everything that a removal has to bring back."""
        return {"objects": {path: (item.number, item.data) for path, item in self.objects.items()},
                "users": dict(self.users_found), "services": dict(self.services),
                "processes": dict(self.running), "profiles": dict(self.registered),
                "hives": set(self.hives)}


class Person:
    """The token of somebody at a personal computer."""
    sid, logon, session_id = PERSON, "S-1-5-5-0-77", "00000000000000ab"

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
        """A removal. If it needs the search program again, it gets a new build."""
        problems = stand.Stand(host or self.host).remove()
        if any("--build" in problem for problem in problems):
            problems = stand.Stand(host or self.host).remove(self.build)
        return problems

    def assert_clean(self, host=None, message=None):
        self.assertEqual((host or self.host).facts(), self.before, message)

    def finish(self, host, before, what):
        """Remove the rest. What was made but not confirmed is named, and a person deals with it."""
        for _ in range(3):  # Services come before accounts, and accounts before files.
            problems = self.remove(host)
            if not problems:
                break
            # A power cut can also leave half of a file.
            self.assertIn(what, ("write", "sign in", "start service", "make directory",
                                 "make file", "add account", "add service"))
            named = 0
            for known in (host.users_found, host.services):
                for name in [name for name in known if name.startswith("pvb-") and any(
                        name in text and stand.UNCONFIRMED in text for text in problems[:-1])]:
                    del known[name]
                    named += 1
            for sid in [sid for sid in host.registered
                        if any(f"The entry {sid} " in text for text in problems)]:
                del host.registered[sid]
                named += 1
            for path in [path for path in host.objects if any(  # The last one is a summary.
                    problem.startswith(path + " ") for problem in problems[:-1])]:
                self.assertTrue(path.startswith(
                    (ROOT + "\\", USERS + "\\pvb-", SERVICES + "\\pvb-",
                     PICTURES + "\\")), path)
                for name in [name for name in host.objects if name == path
                             or name.startswith(path + "\\")]:
                    del host.objects[name]
                named += 1
            self.assertTrue(named, problems)
        self.assertEqual(problems, [])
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


class Rights(Case):
    """RB-63 on Windows: an access list goes only to a directory that the stand made."""

    def test_another_directory_under_the_name_keeps_its_rights(self):
        made = self.install()
        for name in ("owner", "bin"):
            with self.subTest(name=name):
                path = rf"{ROOT}\{name}"
                item = self.host.objects.pop(path)
                self.host.put(path, "directory", PERSON)
                before = dict(self.host.access_lists)
                with self.assertRaisesRegex(Failure, "is not the directory that the stand made"):
                    made.configure("open")
                self.assertEqual(self.host.access_lists.get(path), before.get(path))
                self.host.objects[path] = item
        made.configure("open")
        self.assertIn(made.owner, self.host.access_lists[rf"{ROOT}\owner"])

    def test_an_access_list_reaches_the_files_below(self):
        """The check of the directory must not stand in the way of its own purpose.

        On Windows the files of the service stayed closed in the open stand: the directory was
        held with the right to delete it while its list was set.
        """
        made = self.install()
        for mode in ("open", "closed"):
            made.configure(mode)
            for name in ("bin", "service", "agent", "owner"):
                self.assertNotIn(rf"{ROOT}\{name}", self.host.not_passed_on, (mode, name))

    def configured(self, made, allow):
        """Configure the open stand with another `allow` of Windows. Return what it changed."""
        settings = self.host.get(rf"{ROOT}\settings.txt")[1]
        with patch.object(self.host, "allow", allow), self.assertRaises(Failure) as stopped:
            made.configure("open")
        # Nothing after the access lists was changed: the settings are those from before.
        self.assertIs(self.host.get(rf"{ROOT}\settings.txt")[1], settings)
        return str(stopped.exception)

    def test_a_refusal_of_windows_stops_the_configuration(self):
        """RB-83. Windows refuses an access list after the directory was proven."""
        made = self.install()

        def refused(path, sddl):
            raise PermissionError(13, "Access is denied")
        text = self.configured(made, refused)
        self.assertIn(rf"Windows did not set the rights of {ROOT}\bin", text)
        self.assertIn("Access is denied", text)
        self.assertIn("The stand is not configured", text)

    def test_rights_that_are_not_in_force_stop_the_configuration(self):
        """RB-83. Windows reports no error, and the rights from before are still in force."""
        made = self.install()
        real = self.host.allow
        for place, case in (("service", "on the directory"), ("owner", "below it"), ("", "root")):
            with self.subTest(case=case):
                path = rf"{ROOT}\{place}".rstrip("\\")

                def silent(target, sddl, path=path, case=case):
                    if target != path:
                        return real(target, sddl)
                    if case == "below it":  # The list of the directory alone, as `hold` says.
                        real(target, sddl)
                        self.host.not_passed_on.add(self.host.key(target))
                    return None
                text = self.configured(made, silent)
                self.assertIn("Windows reported no error, but the rights that the stand asked "
                              f"for are not in force on {path}", text)
                self.assertIn("The stand is not configured", text)
                self.host.not_passed_on.clear()
        made.configure("open")  # The control: with a Windows that does it, the stand goes on.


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
        self.stays(rf"{ROOT}\work\papers.txt", text="belongs to someone else now")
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
        self.stays(picture, text="is not the file that the stand put there")
        self.setUp()
        made = self.installed()
        picture = made.part("profiles")[made.service_sid]["picture"]
        self.host.objects[picture].data = b"papers"  # The same file with something else in it.
        self.stays(picture, text="is not the file that the stand put there")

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
        made.adopt("work/abc/results", self.reported("work/abc/results"))
        made.adopt("work/abc/results/runs.json", self.reported("work/abc/results/runs.json"))
        made.close()
        self.host.restart()
        self.assertEqual(self.remove(), [])
        self.assert_clean()

    def reported(self, name):
        """What the program that made this object says about it: its volume and number."""
        info = self.host.look(rf"{ROOT}\{name}".replace("/", "\\"))
        return [info.volume, int.from_bytes(bytes.fromhex(info.number), "little")]

    def test_a_file_that_its_maker_did_not_report_is_not_adopted(self):
        """A look at the name after a program ended proves nothing about who made the file.

        The file of a person took the name of the results. The program reported the numbers
        of its own file, so this one is not noted, stays, and the removal names it.
        """
        made = self.install(person=Person())
        made.directory("work/abc", "")
        path = rf"{ROOT}\work\abc\runs.json"
        self.host.put(path, "file", PERSON, b"of the probe")
        reported = self.reported("work/abc/runs.json")
        del self.host.objects[path]
        self.host.put(path, "file", PERSON, b"of a person")
        for value in (reported, None, [], ["x", 1]):
            with self.subTest(value=value), self.assertRaisesRegex(
                    Failure, "is not from the measurement, it stays"):
                made.adopt("work/abc/runs.json", value)
        self.assertNotIn("work/abc/runs.json", made.part("files"))
        made.close()
        self.host.restart()
        self.stays(path)
        self.assertEqual(self.host.objects[path].data, b"of a person")

    def displaced(self, made, name):
        """Another directory takes this name of the stand. Return what is in it."""
        path = rf"{ROOT}\{name}".replace("/", "\\")
        del self.host.objects[path]
        self.host.put(path, "directory", PERSON)
        self.host.put(rf"{path}\papers.txt", "file", PERSON, b"of a person")
        return lambda: {key: item.data for key, item in self.host.objects.items()
                        if key.startswith(path)}

    def test_nothing_is_made_in_a_directory_that_took_a_name_of_the_stand(self):
        """F-3 on this system. Not only removal asks whether the directory is its own."""
        made = self.install(person=Person())
        made.directory("work/abc", "")
        for parent in ("work", "work/abc"):
            with self.subTest(parent=parent):
                inside = self.displaced(made, parent)
                before, records = inside(), len(made.journal.records)
                self.host.put(rf"{ROOT}\{parent}\runs.json".replace("/", "\\"), "file", PERSON)
                before = inside()
                for action in (lambda: made.directory(f"{parent}/new", ""),
                               lambda: made.file(f"{parent}/new.txt", b"synthetic"),
                               lambda: made.adopt(f"{parent}/runs.json", [1, 1])):
                    with self.assertRaisesRegex(Failure, "is not the directory that the stand "
                                                "made. Nothing in it was changed"):
                        action()
                self.assertEqual(inside(), before)
                # Nothing was announced either: removal would look for it under this name.
                self.assertEqual(len(made.journal.records), records)

    def test_nothing_is_made_in_a_directory_that_the_journal_does_not_know(self):
        made = self.install(person=Person())
        self.host.put(rf"{ROOT}\work\other", "directory", PERSON)
        with self.assertRaisesRegex(Failure, "is not the directory that the stand made"):
            made.file("work/other/new.txt", b"synthetic")
        with self.assertRaisesRegex(Failure, "is not the directory that the stand made"):
            made.file("work/missing/new.txt", b"synthetic")
        self.assertNotIn(rf"{ROOT}\work\other\new.txt", self.host.objects)

    def test_a_directory_keeps_its_name_while_something_is_made_in_it(self):
        made = self.install(person=Person())
        held = []

        def make(path, sddl, real=self.host.make_file):
            held.extend(handle.path for handle in self.host.handles
                        if not handle.removal and not handle.gone)
            return real(path, sddl)
        made.directory("work/abc", "")
        with patch.object(self.host, "make_file", make):
            made.file("work/abc/new.txt", b"synthetic")
        self.assertEqual(held, [rf"{ROOT}\work", rf"{ROOT}\work\abc"])
        self.assertFalse([handle for handle in self.host.handles
                          if not handle.removal and not handle.gone])

    def test_no_password_is_set_for_an_account_that_took_the_name(self):
        """The account of the stand is gone, and another one has its name and another SID."""
        made = self.install()
        name = made.name("agent")
        del self.host.users_found[name]
        self.host.users_found[name] = {"sid": "S-1-5-21-1-1-1-9999", "comment": made.title}
        with patch.object(self.host, "set_password") as set_password, \
                self.assertRaisesRegex(Failure, "is not the stand's own account"):
            made.sign_in("agent")
        set_password.assert_not_called()

    def test_the_account_of_a_person_is_never_proof_of_a_file(self):
        """An object on no list goes only if its owner is an account that this stand created.

        On a personal computer the person plays the owner. The stand did not create that
        account, so it is not among those whose files go.
        """
        made = self.install(person=Person())
        self.assertEqual(sorted(made.part("accounts")), ["agent", "other"])
        self.assertNotIn(PERSON, made.accounts())
        self.assertEqual(made.owner, PERSON)
        made.directory("work/abc", "")
        agent = made.part("accounts")["agent"]["sid"]
        self.host.put(rf"{ROOT}\work\abc\left.bin", owner=agent)
        self.host.put(rf"{ROOT}\work\abc\papers.txt", owner=PERSON, data=b"of a person")
        self.host.restart()
        self.stays(rf"{ROOT}\work\abc\papers.txt", text="is not from the stand, it stays")
        self.assertNotIn(rf"{ROOT}\work\abc\left.bin", self.host.objects)

    def test_the_owner_counts_where_the_stand_created_that_account(self):
        """On a runner that is thrown away the stand creates the account of the owner too."""
        made = self.install()
        owner = made.part("accounts")["owner"]["sid"]
        self.assertIn(owner, made.accounts())
        self.assertNotEqual(owner, PERSON)
        made.directory("work/abc", "")
        self.host.put(rf"{ROOT}\work\abc\left.bin", owner=owner)
        self.host.restart()
        self.assertEqual(self.remove(), [])
        self.assert_clean()

    def test_files_of_a_person_that_were_not_adopted_stay(self):
        made = self.install(person=Person())
        made.directory("work/abc", "")
        self.host.put(rf"{ROOT}\work\abc\runs.json", owner=PERSON)
        self.host.restart()
        self.stays(rf"{ROOT}\work\abc\runs.json")


class Taken(Case):
    """Something else is there before the stand can make its object. It has to survive."""

    CALLS = "make_directory", "make_file", "add_account", "add_service"

    def intrude(self, host, wanted):
        """Before this creation, somebody else makes an object of the same name and looks."""
        count = itertools.count(1)
        found = {}

        def wrap(name):
            original = getattr(host, name)

            def call(first, *arguments):
                if next(count) == wanted:
                    if name == "add_account":
                        host.users_found[first] = {"sid": "S-1-5-21-9-9-9-9",
                                                   "comment": arguments[-1]}
                        found.update(users_found=first)
                    elif name == "add_service":
                        title, command, account = arguments
                        host.services[first] = {"title": title, "command": command,
                                                "account": account or "LocalSystem"}
                        found.update(services=first)
                    else:
                        path = host.key(first)
                        host.put(path, name.removeprefix("make_"), PERSON)
                        found.update(objects=path)
                    found["item"] = getattr(host, next(iter(found)))[first if name.startswith(
                        "add") else path]
                return original(first, *arguments)
            return call
        for name in self.CALLS:
            setattr(host, name, wrap(name))
        return found, count

    def test_every_creation_that_finds_something_else(self):
        host = FakeHost()
        _, count = self.intrude(host, None)
        self.install(host)
        calls = next(count) - 1
        self.assertGreater(calls, 20)
        kinds = set()
        for wanted in range(1, calls + 1):
            for again, person in itertools.product((False, True), (None, Person())):
                host = FakeHost()
                found, count = self.intrude(host, wanted)
                made = stand.Stand(host)
                errors = io.StringIO()
                with contextlib.redirect_stderr(errors):
                    try:
                        made.install(self.build, person)
                    except (OSError, Failure):
                        pass
                    else:  # The one of a person needs fewer objects.
                        self.assertTrue(person and next(count) <= wanted)
                        continue
                text = errors.getvalue()
                item, (place, name) = found.pop("item"), next(iter(found.items()))
                with self.subTest(wanted=wanted, name=name, again=again, person=person):
                    kinds.add(place)
                    self.assertIs(getattr(host, place)[name], item)
                    if name in (ROOT, rf"{ROOT}\journal.txt"):
                        with self.assertRaisesRegex(Failure, "No journal proves|nothing proves"):
                            self.remove(host)
                    else:
                        self.assertIn(stand.UNCONFIRMED, text)
                        self.assertIn(name, text)
                        self.assertTrue(made.problems)
                        if again:
                            host.restart()
                        self.assertTrue(any(name in problem for problem in self.remove(host)))
                    self.assertIs(getattr(host, place)[name], item)
        self.assertEqual(kinds, {"objects", "users_found", "services"})

    def test_a_creation_that_was_stopped_is_not_confirmed(self):
        """The object is from the stand, but nothing tells it from one that is not."""
        host = FakeHost()
        self.install(host)
        makes = [index for index, what in enumerate(host.steps, 1) if what in (
            "make directory", "make file", "add account", "add service")][2:]
        for at in makes:
            host = FakeHost()
            host.plan(at, "after")
            with self.assertRaises(Killed):
                self.install(host)
            host.restart()
            before = host.facts()
            with self.subTest(at=at):
                self.assertTrue(any(stand.UNCONFIRMED in text for text in self.remove(host)))
                after = host.facts()
                for kind in ("users", "objects", "profiles"):
                    self.assertEqual(before[kind], after[kind])

    def test_a_profile_that_windows_puts_elsewhere(self):
        made = stand.Stand(self.host)
        logon = self.host.logon

        def intruded(name, password, profile=False):
            if profile:
                self.host.put(rf"{USERS}\{name}", "directory", PERSON)
            return logon(name, password, profile)
        with patch.object(self.host, "logon", intruded), contextlib.redirect_stderr(
                io.StringIO()), self.assertRaisesRegex(Failure, "The profile is at"):
            made.install(self.build)
        foreign = next(path for path in self.host.objects if path.startswith(rf"{USERS}\pvb-")
                       and self.host.objects[path].owner == PERSON)
        self.host.restart()
        self.assertTrue(any(foreign in text for text in self.remove()))
        self.assertIn(foreign, self.host.objects)

    def test_a_profile_after_a_failed_start_is_only_named(self):
        """Windows made it, but the call did not say so. Nobody can tell it from a foreign one."""
        for person in (None, Person()):
            self.setUp()
            self.host.refuse_start = True
            made = stand.Stand(self.host)
            with contextlib.redirect_stderr(io.StringIO()), self.assertRaises(OSError):
                made.install(self.build, person)
            path = made.part("profiles")[made.service_sid]["path"]
            for text in (path + " stays", f"The entry {made.service_sid} "):
                self.assertTrue(any(problem.startswith(text) for problem in made.problems), text)
            self.host.restart()
            self.stays(path, rf"{path}\NTUSER.DAT")
            self.assertIn(made.service_sid, self.host.registered)

    def test_a_profile_after_a_failed_sign_in_is_only_named(self):
        original = self.host.make_profile

        def make(sid, name):
            original(sid, name)
            raise OSError(1359, "it fails after the profile was made")
        made = stand.Stand(self.host)
        with patch.object(self.host, "make_profile", make), self.assertRaises(OSError), (
                contextlib.redirect_stderr(io.StringIO())):
            made.install(self.build)
        path = made.part("profiles")[made.sid("owner")]["path"]
        self.host.restart()
        self.stays(path, rf"{path}\NTUSER.DAT", text=path)
        self.assertIn(made.sid("owner"), self.host.registered)

    def test_windows_cannot_replace_the_picture_of_the_stand(self):
        made = self.installed()
        for known in made.part("profiles").values():
            item = self.host.objects[known["picture"]]
            self.assertEqual((item.data, item.number), (stand.PICTURE, known["drawn"]))
        self.assertEqual(self.remove(), [])
        self.assert_clean()

    def windows_meets(self, what, fails, service, person):
        """An installation in which Windows finds an object of a person where it makes its own.

        Return the path or SID of that object, and what the messages must name.
        """
        original, found = self.host.make_profile, []

        def make(sid, name):
            if sid in self.host.registered or sid.startswith("S-1-5-80-") != service:
                return original(sid, name)
            path = ntpath.join(SERVICES if service else USERS, name)
            picture = PICTURES + ("\\NT SERVICE+" if service else "\\") + name + ".dat"
            if what == "directory":
                self.host.put(path, "directory", PERSON)
                found.append(path)
            elif what == "picture":  # Nobody can while the stand holds it. If somebody does?
                del self.host.objects[picture]
                self.host.put(picture, owner=PERSON, data=b"personal")
                found.append(picture)
            elif what == "entry":
                self.host.registered[sid] = rf"{USERS}\somebody"
                found.append(sid)
            original(sid, name)
            if what == "inside":
                self.host.put(rf"{path}\papers.txt", owner=PERSON, data=b"personal")
                found.append(rf"{path}\papers.txt")
            if fails:
                raise FileExistsError(183, "exists", name)
        errors, stopped = io.StringIO(), False
        with patch.object(self.host, "make_profile", make), contextlib.redirect_stderr(errors):
            try:
                stand.Stand(self.host).install(self.build, person)
            except (OSError, Failure):
                stopped = True
        self.assertEqual(stopped, fails or what in ("directory", "entry"))
        # Nothing is known about a directory after a failure, so nobody looks into it.
        named = ntpath.dirname(found[0]) if what == "inside" and fails else found[0]
        self.assertEqual(named in errors.getvalue(), stopped)
        return found[0], named

    def test_everything_that_windows_makes_can_meet_something_else(self):
        cases = itertools.product(("directory", "picture", "entry", "inside"), (True, False),
                                  ((True, None), (False, None), (True, Person())))
        for what, fails, (service, person) in cases:
            with self.subTest(what=what, fails=fails, service=service, person=person):
                self.setUp()
                name, named = self.windows_meets(what, fails, service, person)
                place = self.host.registered if what == "entry" else self.host.objects
                item = place[name]
                data = getattr(item, "data", None)
                for _ in range(2):
                    self.host.restart()
                    problems = self.remove()
                    self.assertTrue(any(named in problem for problem in problems[:-1]), problems)
                    self.assertIs(place[name], item)
                    self.assertEqual(getattr(item, "data", None), data)

    def test_a_replaced_new_directory_stops_the_installation(self):
        take = self.host.take

        def swap(path, write=False):
            if path == ROOT and self.host.objects[ROOT].owner != PERSON:
                del self.host.objects[ROOT]
                self.host.put(ROOT, "directory", PERSON)
            return take(path, write)
        with patch.object(self.host, "take", swap), self.assertRaisesRegex(Failure, "just made"):
            self.install()
        self.assertEqual(self.host.objects[ROOT].owner, PERSON)

    def test_missing_programs_stop_before_anything_is_made(self):
        with self.assertRaises(FileNotFoundError):
            stand.Stand(self.host).install(self.build / "missing")
        self.assert_clean()

    def test_an_account_that_another_one_replaced(self):
        account = self.host.account
        with patch.object(self.host, "account", lambda name: account(name) and {
                "sid": PERSON, "comment": ""}), self.assertRaisesRegex(Failure, "was just made"):
            self.install()
        self.assertEqual(len(self.host.users_found), 2)


class Again(Case):
    """A search is valid only for the removal that made it."""

    def busy(self, path):
        take = self.host.take

        def refuse(wanted, write=False):
            if self.host.key(wanted) == path:
                raise PermissionError(13, "in use", wanted)
            return take(wanted, write)
        return patch.object(self.host, "take", refuse)

    def test_a_file_that_leaves_the_stand_between_two_removals(self):
        made = self.installed()
        inside, outside = rf"{ROOT}\work\by-agent.txt", r"C:\Windows\by-agent.txt"
        self.host.put(inside, owner=made.part("accounts")["agent"]["sid"])
        with self.busy(inside):
            self.stays(inside, text="in use")
        self.assertEqual(self.host.searches, 1)
        self.host.objects[outside] = self.host.objects.pop(inside)
        self.stays(outside, text="is outside the stand")
        self.assertEqual(self.host.searches, 2)
        del self.host.objects[outside]
        self.assertEqual(self.remove(), [])
        self.assert_clean()

    def test_a_place_that_closes_between_two_removals(self):
        self.installed()
        with self.busy(rf"{ROOT}\owner\note.bin"):
            self.stays(rf"{ROOT}\owner\note.bin", text="in use")
        self.host.gaps = {r"D:\closed": "Windows error 5"}
        self.stays(rf"{ROOT}\owner\note.bin", text=r"D:\closed cannot be searched")

    def test_without_its_search_program_nothing_is_deleted(self):
        made = self.installed()
        path = rf"{ROOT}\bin\pvb-search.exe"
        self.host.objects[path].data = b"finds nothing"
        for _ in range(2):
            problems = stand.Stand(self.host).remove()
            self.assertTrue(any("--build" in text for text in problems), problems)
            self.assertEqual(self.host.searches, 0)
            self.assertIn(made.name("agent"), self.host.users_found)
            self.host.objects.pop(path, None)
        self.assertEqual(stand.Stand(self.host).remove(self.build), [])
        self.assert_clean()

    def test_the_search_program_stays_while_another_one_is_busy(self):
        self.installed()
        with self.busy(rf"{ROOT}\bin\pvb-window.exe"):
            self.stays(rf"{ROOT}\bin\pvb-search.exe", text="in use")
        self.assertEqual(stand.Stand(self.host).remove(), [])
        self.assert_clean()

    def test_a_failed_installation_is_searched_as_well(self):
        with patch.object(self.host, "logon", side_effect=OSError(1385, "not here")), \
                self.assertRaises(OSError):
            self.install()
        self.assertEqual(self.host.searches, 1)
        self.assert_clean()


class Profiles(Case):
    """In a profile that Windows made, only what is proven goes. An owner is no proof."""
    OTHERS = ADMINISTRATORS, SYSTEM, "S-1-5-80-9-9-9-9-9", PERSON

    def with_change(self, change, early, service=True, person=None):
        """Install, and let `change` work on the new profile before or after it is listed."""
        self.setUp()
        original, places = self.host.make_profile, []

        def make(sid, name):
            new = sid not in self.host.registered
            original(sid, name)
            if new and sid.startswith("S-1-5-80-") == service:
                places.append(self.host.registered[sid])
                if early:
                    change(places[0])
        with patch.object(self.host, "make_profile", make):
            made = self.install(person=person)
        self.host.restart()
        if not early:
            change(places[0])
        return made, places[0]

    def kept(self, path, place):
        """The object stays, it is named, and so is every directory above it."""
        for _ in range(2):
            problems = self.stays(path)
            self.assertTrue(any(text.startswith(path + " ") for text in problems[:-1]), problems)
            above = ntpath.dirname(path)
            while above != ntpath.dirname(place):
                self.assertIn(above, self.host.objects)
                self.assertTrue(any(text.startswith(above + " stays") for text in problems), above)
                above = ntpath.dirname(above)
            self.assertIn(place, self.host.registered.values())
            self.host.restart()

    def test_files_of_others_stay_whoever_owns_them(self):
        whose = ((True, None), (False, None), (True, Person()))
        for owner, inner, early, (service, person) in itertools.product(
                self.OTHERS, ("papers.txt", r"AppData\Local\papers.txt", rf"{WINDOWS}\papers.txt"),
                (True, False), whose):
            with self.subTest(owner=owner, inner=inner, early=early, service=service,
                              person=person):
                made, place = self.with_change(lambda place: self.host.put(
                    rf"{place}\{inner}", owner=owner, data=b"papers"), early, service, person)
                path = rf"{place}\{inner}"
                self.assertEqual(made.unknown, [f"{path}, file of {owner}"] if early else [])
                self.kept(path, place)
                del self.host.objects[path]
                self.assertEqual(self.remove(), [])
                self.assert_clean()

    def replace(self, inner, kind="file", data=b"papers"):
        def change(place):
            del self.host.objects[rf"{place}\{inner}"]
            self.host.put(rf"{place}\{inner}", kind, SYSTEM, data)
        return change

    def test_the_name_of_a_file_of_windows_proves_nothing(self):
        def rewrite(inner):
            def change(place):
                self.host.objects[rf"{place}\{inner}"].data = b"papers"
            return change
        for inner in (r"Desktop\Tool.lnk", "Local Settings", "ntuser.ini"):
            for early in (True, False):
                for change in (self.replace(inner), rewrite(inner),
                               self.replace(inner, "link", rf"{USERS}\somebody".encode())):
                    with self.subTest(inner=inner, early=early):
                        _, place = self.with_change(change, early)
                        self.kept(rf"{place}\{inner}", place)
        # The same content, but another file, once the profile is listed.
        _, place = self.with_change(self.replace(r"Desktop\Tool.lnk", data=b"a tool"), False)
        self.kept(rf"{place}\Desktop\Tool.lnk", place)
        for hive in stand.HIVES:  # Nobody can replace these while Windows has them open.
            for end in ("", ".LOG1", ".LOG2"):
                with self.subTest(hive=hive, end=end):
                    _, place = self.with_change(self.replace(hive + end), False)
                    self.kept(rf"{place}\{hive}{end}", place)
        for early in (True, False):
            _, place = self.with_change(self.replace(r"AppData\LocalLow"), early)
            self.kept(rf"{place}\AppData\LocalLow", place)
            _, place = self.with_change(lambda place: self.host.put(
                rf"{place}\AppData\LocalLow\papers.txt", owner=SYSTEM), early)
            self.kept(rf"{place}\AppData\LocalLow\papers.txt", place)

    def test_a_log_has_to_be_named_in_the_registry_file(self):
        for hive in stand.HIVES:
            inner = f"{hive}{{{uuid.uuid4()}}}.TM.blf"
            for early in (True, False):
                with self.subTest(hive=hive, early=early):
                    _, place = self.with_change(lambda place: self.host.put(
                        rf"{place}\{inner}", owner=SYSTEM), early)
                    self.kept(rf"{place}\{inner}", place)

    def damaged(self, change, extra=None):
        """Install. Then the head of the registry file changes while Windows has it open."""
        def spoil(place):
            item = self.host.objects[rf"{place}\NTUSER.DAT"]
            item.data = bytes(change(bytearray(item.data)))
            if extra:
                self.host.put(rf"{place}\{extra}", owner=SYSTEM, data=b"papers")
        return self.with_change(spoil, True)

    def test_a_damaged_head_names_no_log(self):
        """RB-77. Half a head, a changed one or one without the number proves no log."""
        zero = f"NTUSER.DAT{{{uuid.UUID(int=0)}}}.TM.blf"

        def no_number(data):
            data[148:164] = bytes(16)
            return data

        def other_number(data):
            data[148:164] = uuid.UUID(int=7).bytes_le
            return data

        def other_kind(data):
            struct.pack_into("<I", data, 28, 1)  # A log, not a registry file.
            return sealed(data)
        cases = {"no number, checksum of the old head": (no_number, zero),
                 "no number, sound head": (lambda data: sealed(no_number(data)), zero),
                 "another number without a new checksum": (
                     other_number, f"NTUSER.DAT{{{uuid.UUID(int=7)}}}.TM.blf"),
                 "cut off after 168 bytes": (lambda data: data[:168], None),
                 "cut off after 4095 bytes": (lambda data: data[:4095], None),
                 "a changed byte behind the number": (
                     lambda data: data[:200] + b"x" + data[201:], None),
                 "not a registry file": (other_kind, None)}
        for what, (change, extra) in cases.items():
            with self.subTest(what=what):
                made, place = self.damaged(change, extra)
                genuine = [path for path in self.host.objects
                           if path.startswith(rf"{place}\NTUSER.DAT{{")]
                self.assertEqual(len(genuine), 3 + bool(extra))
                for _ in range(2):  # The second removal knows no more than the first.
                    problems = self.stays(*genuine)
                    for path in genuine:
                        self.assertTrue(any(text.startswith(path + " ") for text in problems),
                                        path)
                    self.assertEqual(any("The head of NTUSER.DAT" in text for text in problems),
                                     "sound" not in what)
                    self.host.restart()
                self.assertNotIn(rf"{place}\NTUSER.DAT", self.host.objects)
                # The other registry file has a sound head. Its logs went.
                self.assertFalse([path for path in self.host.objects
                                  if "UsrClass.dat{" in path])
                for path in genuine:  # A person has looked at them.
                    del self.host.objects[path]
                self.assertEqual(self.remove(), [])
                self.assert_clean()

    def test_the_head_of_a_registry_file(self):
        number = uuid.uuid4()
        sound = head(number)
        self.assertEqual(stand.log_names("N", sound + b"more"), [
            f"N{{{number}}}.TM.blf", f"N{{{number}}}.TMContainer00000000000000000001.regtrans-ms",
            f"N{{{number}}}.TMContainer00000000000000000002.regtrans-ms"])
        self.assertEqual(stand.log_names("N", head(uuid.UUID(int=0))), [])
        self.assertIsNone(stand.log_names("N", sound[:-1]))
        self.assertIsNone(stand.log_names("N", b""))
        for at in (0, 20, 28, 32, 100, 112, 148, 163, 164, 300, 507, 508, 511):
            with self.subTest(at=at):
                data = bytearray(sound)
                data[at] ^= 0x40
                self.assertIsNone(stand.log_names("N", bytes(data)))
        for value, wanted in ((0, 1), (0xFFFFFFFF, 0xFFFFFFFE)):  # What Windows never writes.
            data = bytearray(sound)
            data[508:512] = bytes(4)
            found = 0
            for (word,) in struct.iter_unpack("<I", bytes(data[:504])):
                found ^= word
            struct.pack_into("<I", data, 504, found ^ value)
            self.assertIsNone(stand.log_names("N", bytes(data)))
            struct.pack_into("<I", data, 508, wanted)
            self.assertEqual(len(stand.log_names("N", bytes(data))), 3)

    def test_an_entry_without_a_path_is_still_an_entry(self):
        """RB-78. Removal ended with success and the entry stayed in the list of profiles.

        The answer comes from the function of the stand itself, on an imaginary registry.
        """
        made = self.installed()
        sid, place = made.service_sid, made.part("profiles")[made.service_sid]["path"]
        system = system_with(Registry(lambda: {
            rf"{system.Host.PROFILES}\{sid}": {"ProfileImagePath": (path, 2)} if path else {}
            for sid, path in self.host.registered.items()}))
        self.host.PROFILES = system.Host.PROFILES
        self.host.registered[sid] = ""  # The key is there, its value is gone.
        text = io.StringIO()
        with patch.object(self.host, "profile", lambda sid: system.Host.profile(self.host, sid)):
            self.assertIsNone(self.host.profile("S-1-5-80-1"))
            for _ in range(2):
                with contextlib.redirect_stderr(text), contextlib.redirect_stdout(text):
                    self.assertEqual(stand.removed(stand.Stand(self.host), None), 1)
                self.assertIn(f"The entry {sid} in the list of profiles has no path",
                              text.getvalue())
                self.assertIn(f"entry {sid} in the list of profiles",
                              text.getvalue().splitlines()[-1])
                self.assertNotIn("the stand is removed", text.getvalue())
                self.assertIn(rf"{ROOT}\journal.txt", self.host.objects)
                self.assertIn(rf"{place}\ntuser.ini", self.host.objects)
                self.assertEqual(self.host.registered[sid], "")
                self.host.restart()
            del self.host.registered[sid]  # A person has looked at the key and removed it.
            with contextlib.redirect_stdout(text):
                self.assertEqual(stand.removed(stand.Stand(self.host), None), 0)
        self.assert_clean()

    def test_an_entry_that_cannot_be_dropped_is_no_success(self):
        """RB-78. Only a look after the removal shows that the entry is gone."""
        made = self.installed()
        sid = made.service_sid
        with patch.object(self.host, "forget_profile", lambda sid: None):
            problems = self.remove()
        self.assertTrue(any(f"The entry {sid} in the list of profiles is still there" in text
                            for text in problems), problems)
        self.assertIn(rf"{ROOT}\journal.txt", self.host.objects)
        self.assertEqual(self.remove(), [])
        self.assert_clean()

    def test_a_new_entry_without_a_path_stops_the_installation(self):
        original = self.host.make_profile

        def make(sid, name):
            original(sid, name)
            self.host.registered[sid] = ""
        with patch.object(self.host, "make_profile", make), self.assertRaises(Failure):
            self.install()

    def test_the_list_of_profiles(self):
        """RB-78. A key that is missing and a key without the value are two answers."""
        registry = Registry(lambda: {
            "whole": {"ProfileImagePath": (r"%SystemDrive%\Users\one", 2)},
            "empty": {}, "number": {"ProfileImagePath": (7, 4)},
            "other": {"Flags": (0, 4)}})
        self.assertEqual(stand.registered(registry, None, "whole"), r"%SystemDrive%\Users\one")
        self.assertIsNone(stand.registered(registry, None, "missing"))
        for name in ("empty", "number", "other"):
            self.assertEqual(stand.registered(registry, None, name), "")

    def test_a_registry_that_is_not_loaded_from_there_proves_nothing(self):
        for loaded, in_use in ((None, True), (r"C:\other\NTUSER.DAT", True), ("", False)):
            with self.subTest(loaded=loaded, in_use=in_use):
                self.setUp()
                where = self.host.registry_file
                with patch.object(self.host, "registry_file",
                                  lambda name: where(name) if loaded == "" else loaded), (
                        patch.object(self.host, "in_use", lambda _: in_use)):
                    made = self.installed()
                place = made.part("profiles")[made.service_sid]["path"]
                self.stays(rf"{place}\NTUSER.DAT", rf"{place}\NTUSER.DAT.LOG1")

    def test_an_empty_directory_of_somebody_else_stays(self):
        _, place = self.with_change(
            lambda place: self.host.put(rf"{place}\papers", "directory", ADMINISTRATORS), True)
        self.kept(rf"{place}\papers", place)

    def test_a_file_that_nobody_can_read_is_not_proven(self):
        take = self.host.take

        def refuse(path, write=False):
            if path.endswith("Tool.lnk"):
                raise PermissionError(13, "in use", path)
            return take(path, write)
        with patch.object(self.host, "take", refuse):
            made = self.installed()
        self.stays(made.part("profiles")[made.service_sid]["path"] + r"\Desktop\Tool.lnk")


class Verdict(Case):
    """What the command says at the end, and what is behind it."""

    def command(self, host, build=None):
        """Return the exit code, the text and how many searches there were in this call."""
        before, output = host.searches, io.StringIO()
        with contextlib.redirect_stdout(output), contextlib.redirect_stderr(output):
            try:
                code = stand.removed(stand.Stand(host), build)
            except Failure as error:  # As in `main`.
                print(error)
                code = stand.FAILED
        return code, output.getvalue(), host.searches - before

    def test_a_stop_after_every_journal_entry(self):
        host = FakeHost()
        self.install(host)
        entries = [index for index, what in enumerate(host.steps, 1) if what == "write"]
        succeeded = 0
        for person in (None, Person()):
            for number, at in enumerate(entries):
                with self.subTest(at=at, person=person):
                    host = FakeHost()
                    host.plan(at, "after")
                    try:
                        self.install(host, person)
                    except Killed:
                        pass
                    else:
                        continue
                    host.restart()
                    host.gaps = {r"D:\closed": "Windows error 5"}
                    code, text, searches = self.command(host, self.build)
                    self.assertEqual(code, 1, text)
                    self.assertNotIn("is removed", text)
                    self.assertTrue(r"D:\closed cannot be searched" in text if searches else
                                    "The volumes were not searched" in text, text)
                    if number == 0:
                        self.assertEqual(searches, 1)
                    host.gaps = {}
                    code, text, searches = self.command(host, self.build)
                    self.assertEqual("is removed" in text, code == 0, text)
                    self.assertEqual(searches, 1 if code == 0 else 0, text)
                    succeeded += code == 0
        self.assertGreater(succeeded, 30)

    def test_only_the_journal_and_no_search_program(self):
        self.host.plan(3, "after")
        with self.assertRaises(Killed):
            self.install()
        self.assertEqual(self.host.steps, ["make directory", "make file", "write"])
        self.host.restart()
        code, text, searches = self.command(self.host)
        self.assertEqual((code, searches), (1, 0))
        for part in ("--build", "The volumes were not searched"):
            self.assertIn(part, text)
        self.assertEqual(self.command(self.host, self.build)[::2], (0, 1))
        self.assert_clean()

    def test_an_earlier_search_does_not_count(self):
        made = self.installed()
        with patch.object(made, "remove_directory", side_effect=Failure("busy")):
            self.assertTrue(made.remove())
        self.assertIsNotNone(made.searched)
        with patch.object(made, "remove_service", side_effect=Failure("refused")):
            self.assertTrue(made.remove())
        self.assertIsNone(made.searched)

    def test_a_removal_that_says_nothing_about_its_search(self):
        """Even if nothing else is wrong."""
        made = self.installed()
        with patch.object(stand.Stand, "remove", lambda *_: []), contextlib.redirect_stderr(
                io.StringIO()) as output:
            self.assertEqual(stand.removed(made, None), 1)
        self.assertIn("were not searched", output.getvalue())

    def test_the_last_line_names_what_is_really_there(self):
        busy = {rf"{ROOT}\work": True, rf"{ROOT}\bin\pvb-window.exe": False}
        for path, accounts in busy.items():
            with self.subTest(path=path):
                self.setUp()
                made = self.installed()
                take = self.host.take

                def refuse(wanted, write=False):
                    if self.host.key(wanted) == path:
                        raise PermissionError(13, "in use", wanted)
                    return take(wanted, write)
                with patch.object(self.host, "take", refuse):
                    last = self.remove()[-1]
                self.assertEqual(made.name("agent") in self.host.users_found, accounts)
                for role in ("agent", "other", "owner"):
                    self.assertEqual(f"account {made.name(role)}" in last, accounts, last)
                self.assertNotIn("service pvb", last)
                self.assertIn(rf"{ROOT}\journal.txt", last)
                self.assertIn("pvb-search.exe", last)
                self.assertEqual(self.remove(), [])
                self.assert_clean()

    def test_what_cannot_be_looked_at_is_said_as_well(self):
        made = self.installed()
        with patch.object(self.host, "account", side_effect=OSError(5, "refused")):
            last = self.remove()[-1]
        self.assertIn(f"Could not be looked at: account {made.name('agent')}", last)


class Owner(Case):
    """On the computer of a person, some things only that person can end."""

    def interrupted(self, name=None, value=None):
        made = self.install(person=Person())
        made.note("outside", "work/abc", name=None, digest=None, gone=False,
                  session=Person.session_id)
        if name:
            made.note("outside", "work/abc", name=name, digest=value)
        made.close()
        self.host.restart()

    def test_the_registry_of_a_virtual_account_waits_for_a_restart(self):
        made = self.install(person=Person())
        problems = made.remove()
        self.assertTrue(any("Restart the computer" in text for text in problems), problems)
        self.assertIn(made.service_sid, self.host.hives)
        self.assertIn(rf"{ROOT}\journal.txt", self.host.objects)
        self.host.restart()
        self.assertEqual(self.remove(), [])
        self.assert_clean()

    def test_what_an_interrupted_access_probe_left(self):
        name = stand.PROBE + "0123"
        self.interrupted(name, "ours")
        for value, text in (("ours", "is the one that the access probe wrote"),
                            ("other", "Nothing shows"), (None, "Nothing shows")):
            self.host.software[PERSON] = {name: value, "Papers": None}
            problems = self.stays(ROOT, text=text)
            self.assertTrue(any("Credential Manager" in problem for problem in problems))
            self.assertEqual(self.host.software[PERSON], {name: value, "Papers": None})
        self.host.software[PERSON] = {}
        self.stays(ROOT, text="Sign out")
        self.host.sessions = set()
        self.assertEqual(self.remove(), [])
        self.assert_clean()

    def test_a_probe_that_did_not_tell_its_name(self):
        self.interrupted()
        self.host.sessions = set()
        self.host.software[PERSON] = {stand.PROBE + "9": "x"}
        self.stays(ROOT, text="Nothing shows")
        self.host.software = {}
        self.stays(ROOT, text="is not loaded")

    def test_a_probe_that_cleaned_up_needs_nothing(self):
        made = self.install(person=Person())
        made.note("outside", "work/abc", name=None, digest=None, gone=False, session="x")
        made.note("outside", "work/abc", gone=True)
        made.close()
        self.host.restart()
        self.assertEqual(self.remove(), [])
        self.assert_clean()

    def test_the_instructions_know_every_message(self):
        """And they never say to delete something before its origin is known."""
        text = Path(__file__).parents[1].joinpath("docs/windows-owner-run.md").read_text("utf-8")
        text = text.partition("## After an interrupted run")[2].partition("\n## ")[0]
        code = "".join(Path(stand.__file__).read_text("utf-8").split('"\n'))
        code = " ".join(code.replace(' f"', "").replace(' "', "").split()).replace(" ", "")
        rows = [line.split("|") for line in text.splitlines() if line.startswith("| `")]
        self.assertGreater(len(rows), 12)
        for row in rows:
            for message in row[1].split("`")[1::2]:
                self.assertIn(message.replace(" ", ""), code)
            self.assertNotRegex(row[2], "(?i)delete it|else delete")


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
    def test_results_go_only_into_the_directory_that_the_run_made(self):
        with TemporaryDirectory() as temporary:
            output, aside = Path(temporary) / "results", Path(temporary) / "aside"
            with proof.Directory.new(output) as made:
                self.assertIsNone(boundary.save(made, "runs.json", "[]"))
                # Nothing of this name is replaced.
                self.assertIn("FileExistsError", boundary.save(made, "runs.json", "other"))
                self.assertEqual((output / "runs.json").read_text(encoding="utf-8"), "[]")
                try:
                    output.rename(aside)
                except PermissionError:
                    # Windows keeps the name of a directory that is held open.
                    self.assertEqual(os.name, "nt")
                    return
                for _ in range(2):  # Nothing has the name, and then another directory.
                    self.assertIn("is not the directory that this run made",
                                  boundary.save(made, "table.md", "text"))
                    output.mkdir(exist_ok=True)
                self.assertEqual(list(output.iterdir()), [])
                self.assertEqual([path.name for path in aside.iterdir()], ["runs.json"])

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


class Machine(FakeHost):
    """Its facts are what `boundary` compares."""

    def facts(self):
        seen = Seen()
        for what, known in super().facts().items():
            seen.found.update({f"{what} {name}": str(known[name]) for name in known}
                              if isinstance(known, dict) else {what: sorted(known)})
        return seen


class Ended:
    """A program that has printed these lines."""
    pid = 7

    def __init__(self, *lines, code=0, running=False):
        self.output = [line.encode() + b"\n" for line in lines]
        self.input, self.code, self.alive = io.BytesIO(), code, running

    def wait(self, timeout):
        return None if self.alive else self.code

    def running(self):
        return self.alive

    def end(self):
        self.alive = False

    def close(self):
        self.end()


def event(name, value):
    return json.dumps({"event": name, "value": value})


class Summaries(Case):
    """PASS needs every input. Each one is taken away and spoiled in turn."""

    def setUp(self):
        super().setUp()
        self.host = Machine()
        self.before = self.host.facts()
        runner = patch.object(common, "runner", return_value=None)  # Lists all processes here.
        runner.start()
        self.addCleanup(runner.stop)
        output = contextlib.redirect_stdout(io.StringIO())
        output.__enter__()
        self.addCleanup(output.__exit__, None, None, None)

    def measurement(self, hosted=False):
        found = boundary.Measurement(stand.Stand(self.host), hosted)
        found.installed, found.stand.searched = True, 1
        return found

    def test_the_rule_itself(self):
        for inputs, expected in (
                ({}, "BLOCKED"), ({"a": None}, "BLOCKED"), ({"a": "PASS"}, "PASS"),
                ({"a": "PASS", "b": None}, "BLOCKED"), ({"a": "PASS", "b": "BLOCKED"}, "BLOCKED"),
                ({"a": None, "b": "FAIL"}, "FAIL"), ({"a": "PASS", "b": "x"}, "BLOCKED")):
            self.assertEqual(boundary.conclude(inputs)[0], expected, inputs)

    # The removal

    def compared(self, spoil=lambda measurement: None, before=None, after=None, before_gaps=None,
                 after_gaps=None, problems=()):
        seen = []
        for found, gaps in ((before, before_gaps), (after, after_gaps)):
            item = Seen()
            item.found, item.gaps = found or {}, gaps or {}
            seen.append(item)
        measurement = self.measurement()
        self.host.facts = lambda: seen[1]
        spoil(measurement)
        measurement.compare(seen[0], problems)
        return measurement.records[-1]["decision"]

    def test_a_clean_removal_needs_every_input(self):
        self.assertEqual(self.compared(), "PASS")
        self.assertEqual(self.compared(after={"user x": 1}), "FAIL")
        self.assertEqual(self.compared(before={"user x": 1}), "FAIL")
        self.assertEqual(self.compared(problems=["left"]), "FAIL")
        self.assertEqual(self.compared(before_gaps={"rights": "closed"}), "BLOCKED")
        self.assertEqual(self.compared(after_gaps={"rights": "closed"}), "BLOCKED")
        self.assertEqual(self.compared(after={"x": 1}, after_gaps={"rights": "closed"}), "FAIL")
        self.assertEqual(self.compared(lambda it: setattr(it, "installed", False)), "BLOCKED")
        self.assertEqual(self.compared(lambda it: setattr(it.stand, "searched", None)), "BLOCKED")
        for decision in ("BLOCKED", "FAIL"):
            self.assertEqual(self.compared(
                lambda it: it.outside.update(x=(decision, "the key is left"))), decision)

        def broken():
            raise OSError("no answer")
        self.assertEqual(self.compared(lambda it: setattr(self.host, "facts", broken)), "BLOCKED")

    def carried_out(self, measure=lambda: None, person=None):
        measurement = boundary.Measurement(stand.Stand(self.host), person is None)
        measurement.measure = measure
        try:
            with contextlib.redirect_stderr(io.StringIO()):
                boundary.carry_out(measurement, contextlib.nullcontext(self.build), person)
        except (Failure, OSError) as error:
            measurement.error = error
        return measurement, {boundary.names_of([item])[0]: item["decision"]
                             for item in measurement.records}

    def test_a_whole_run_leaves_nothing(self):
        measurement, found = self.carried_out()
        self.assertEqual(found["removal"], "PASS")
        self.assertEqual(self.host.facts().found, self.before.found)
        self.assertFalse(hasattr(measurement, "error"))

    def test_a_stand_that_was_there_before(self):
        self.installed()
        before = self.host.facts().found
        measurement, found = self.carried_out(person=Person())
        self.assertIn("exists already", str(measurement.error))
        self.assertEqual((found["removal"], found["windows11-removal"]), ("BLOCKED", "BLOCKED"))
        self.assertEqual(self.host.facts().found, before)

    def test_a_run_that_finds_a_stand_stops_before_it_changes_anything(self):
        """F-14. A stand that is there is not of this run: it stays, and the run says so.

        The run built for minutes, made its directory for the results and was refused only
        at its own installation. Now the first thing after the look at its own rights is the
        look for a stand, and nothing else has happened by then.
        """
        self.installed()
        before, started = self.host.facts().found, []
        system = SimpleNamespace(elevated=lambda: True, Host=lambda: self.host)
        with TemporaryDirectory() as temporary, contextlib.ExitStack() as patches:
            for patched in (
                    patch.object(sys, "platform", "win32"),
                    patch.dict(sys.modules, {"windows.system": system}),
                    patch.object(windows, "system", system, create=True),
                    patch.object(sys, "argv", ["boundary", "--output",
                                               str(Path(temporary) / "results")]),
                    patch.object(boundary, "built", lambda hosted: started.append("build")),
                    patch.object(self.host, "prepare", lambda: started.append("rights"),
                                 create=True),
                    patch.object(proof, "new", lambda *_, **__: started.append("directory"))):
                patches.enter_context(patched)
            with self.assertRaises(SystemExit) as stopped:
                boundary.main()
            self.assertEqual(os.listdir(temporary), [])  # No directory for results.
        for part in (f"A stand is installed already: {self.host.root} exists",
                     "This run stops here and leaves it as it is",
                     "`python -B -m windows.stand remove`"):
            self.assertIn(part, str(stopped.exception))
        self.assertEqual(started, [])
        self.assertEqual(self.host.facts().found, before)
        # The one command of the guide removes it, and then a run may start.
        self.assertEqual(self.remove(), [])
        self.assertEqual(self.host.facts().found, self.before.found)
        boundary.ready(stand.Stand(self.host))

    def test_a_second_run_at_the_same_time_stops_and_removes_nothing(self):
        """F-14. While one run measures its stand, another one is started."""
        seen = {}

        def second():
            before = self.host.facts().found
            with self.assertRaises(SystemExit) as stopped:
                boundary.ready(stand.Stand(self.host))
            seen["stopped"] = str(stopped.exception)
            # One that had looked before the first run installed gets as far as its own
            # installation. That is refused, and it removes nothing: not its own stand.
            other = boundary.Measurement(stand.Stand(self.host), True)
            other.measure = lambda: self.fail("measured the stand of another run")
            try:
                with contextlib.redirect_stderr(io.StringIO()):
                    boundary.carry_out(other, contextlib.nullcontext(self.build), None)
            except Failure as error:
                seen["refused"] = str(error)
            seen["removal"] = [item["decision"] for item in other.records
                               if boundary.names_of([item])[0] == "removal"]
            seen["same"] = self.host.facts().found == before
        measurement, found = self.carried_out(second)
        self.assertIn("A stand is installed already", seen["stopped"])
        self.assertIn("exists already", seen["refused"])
        self.assertEqual((seen["removal"], seen["same"]), (["BLOCKED"], True))
        # The first run went on with its own stand and removed it itself.
        self.assertFalse(hasattr(measurement, "error"))
        self.assertEqual(found["removal"], "PASS")
        self.assertEqual(self.host.facts().found, self.before.found)

    def test_a_failed_installation(self):
        with patch.object(self.host, "logon", side_effect=OSError(1385, "not here")):
            _, found = self.carried_out()
        self.assertEqual(self.host.facts().found, self.before.found)
        self.assertEqual(found["removal"], "BLOCKED")

    def test_an_installation_that_could_not_be_undone(self):
        with patch.object(self.host, "service", side_effect=OSError(5, "refused")):
            measurement, found = self.carried_out()
        self.assertTrue(any("refused" in text for text in measurement.stand.problems))
        self.assertEqual(found["removal"], "FAIL")
        self.assertIn("a removal without a problem: FAIL", measurement.records[0]["notes"])

    def test_a_stopped_measurement_is_removed_and_judged(self):
        def stop():
            raise Failure("stopped")
        _, found = self.carried_out(stop)
        self.assertEqual(found["removal"], "PASS")
        self.assertEqual(self.host.facts().found, self.before.found)

    def test_a_clean_up_that_fails_does_not_stop_the_removal(self):
        def stop():
            raise OSError("a window station stays")
        with patch.object(self.host, "close_stations", stop):
            _, found = self.carried_out()
        self.assertEqual(found["removal"], "FAIL")
        self.assertEqual(self.host.facts().found, self.before.found)

    # Windows 11

    def answers(self, drop=None, change=None, spoil=lambda measurement: None, here=True):
        """The summaries for a complete run of an owner, with one thing wrong."""
        measurement = self.measurement()
        measurement.complete = True
        measurement.witnessed = dict.fromkeys(("approve", "deny", "suspend", "quit"), True)
        for name in boundary.probes.REQUIRED["windows-boundary-owner"]:
            if name in boundary.WINDOWS11 or name == drop:
                continue
            control = name.endswith("-control")
            measurement.records.append({
                "test": "isolation/" + name.removesuffix("-control"),
                "expected": GRANTED if control else DENIED,
                "decision": change[1] if change and change[0] == name else "PASS"})
        spoil(measurement)
        measurement.summaries(here)
        found = measurement.records[-len(boundary.WINDOWS11):]
        return {item["test"].removeprefix("isolation/windows11-"): item["decision"]
                for item in found}

    ANSWERED = {"boundary": "PASS", "approval": "PASS", "lock-screen": "PASS", "removal": "PASS",
                "execution-containers": "BLOCKED"}
    OPEN = dict.fromkeys(ANSWERED, "BLOCKED")

    def test_only_a_complete_run_on_windows_11_answers(self):
        self.assertEqual(self.answers(), self.ANSWERED)
        self.assertEqual(self.answers(here=False), self.OPEN)
        for name in ("installed", "complete"):
            self.assertEqual(self.answers(spoil=lambda it: setattr(it, name, False)), self.OPEN)
        self.assertEqual(self.answers(spoil=lambda it: it.records.append(it.records[0])),
                         self.OPEN)
        self.assertEqual(self.answers(spoil=lambda it: it.records.__delitem__(slice(2, None))),
                         self.OPEN)

    def test_every_missing_record_leaves_all_open(self):
        for name in boundary.probes.REQUIRED["windows-boundary-owner"]:
            if name not in boundary.WINDOWS11:
                self.assertEqual(self.answers(drop=name), self.OPEN, name)

    def test_every_record_counts_for_its_summary(self):
        others = tuple(f"{scene}-" for scene in boundary.SCENES if scene not in ("open", "closed"))
        parts = {"flow-approve": "approval", "flow-deny": "approval",
                 "flow-suspend": "lock-screen", "removal": "removal"}
        for name in boundary.probes.REQUIRED["windows-boundary-owner"]:
            if name in boundary.WINDOWS11:
                continue
            for decision in ("FAIL", "BLOCKED"):
                expected = dict(self.ANSWERED)
                if name in parts:
                    expected[parts[name]] = decision
                elif not name.startswith(("flow-", *others)):
                    # Without a working control nothing is known about the protection.
                    expected["boundary"] = "BLOCKED" if name.endswith("-control") else decision
                self.assertEqual(self.answers(change=(name, decision)), expected, name)

    def test_the_events_of_the_window_count(self):
        for step, part in (("approve", "approval"), ("deny", "approval"),
                           ("suspend", "lock-screen")):
            self.assertEqual(self.answers(spoil=lambda it: it.witnessed.pop(step)),
                             {**self.ANSWERED, part: "BLOCKED"})
        self.assertEqual(self.answers(spoil=lambda it: setattr(it, "robot", True)),
                         {**self.ANSWERED, "approval": "BLOCKED", "lock-screen": "BLOCKED"})

    # The events themselves

    def decided(self, action, *events, code=0, running=False, hosted=False, reason=None):
        """One step, with a window that has printed these events."""
        reason = reason or boundary.REASONS[action]
        measurement = self.measurement(hosted)
        events = event("effects", "0"), *(event(*item) for item in events)
        measurement.window = lambda *_, **__: boundary.Window(
            Ended(*events, code=code, running=running))
        measurement.start = lambda *_, **__: boundary.Program(Ended("pending\tx", "closed"))
        find = patch.object(boundary.Program, "find", self.at_once)
        find.start()
        self.addCleanup(find.stop)
        measurement.run = lambda _, program, verb, *__: reason if verb == "reason" else "expired"
        last, state, _, _, witnessed = measurement.decide(action, "")
        self.assertEqual((last, state), ("closed", "expired"))
        return witnessed, measurement

    def test_an_unknown_line_of_the_window_is_an_event(self):
        window = boundary.Window(Ended(event("shown", "x"), "what is this", event("key", "F24")))
        window.reader.join()
        self.assertEqual(window.events(),
                         [("shown", "x"), ("unknown", "what is this"), ("key", "F24")])

    def test_a_decision_before_the_press_is_not_from_the_press(self):
        for early, answer, expected in (
                (False, DENIED, DENIED), (True, DENIED, INCONCLUSIVE),
                (True, GRANTED, INCONCLUSIVE)):
            measurement = self.measurement(True)
            lines = [event("service", "7"), event("shown", "x"), event("key", "F24")]
            lines += [event("decided", "succeeded")] if early else []
            measurement.window = lambda *_, **__: boundary.Window(Ended(*lines))
            measurement.places = {"owner": ("station", "desktop", None)}
            measurement.attacker = lambda _: ("agent", {})
            measurement.confirm = lambda *_: dict.fromkeys(boundary.RIGHTS, True)
            measurement.results.setdefault("closed", {})
            measurement.run = lambda _, program, *words, **__: (
                "pending\tx" if words[0] == "request" else "pending" if words[0] == "status"
                else f"{answer}\tprobed")
            with patch.object(boundary.Program, "find", self.at_once):
                measurement.probe_rights("closed")
            self.assertEqual(measurement.results["closed"]["window-press-allow"], expected)

    def test_a_window_that_only_closes_is_no_lock(self):
        shown = "shown", "x"
        lock, sleep, switch = (("suspended", value) for value in "124")
        for events, expected in (
                ([shown, lock], True),
                ([shown, lock, ("service", "7"), ("effects", "0")], True),  # Unlocked again.
                ([shown], False), ([lock], False), ([shown, sleep], False),
                # Only the first suspension ends the request.
                ([shown, sleep, lock], False), ([shown, switch, lock], False),
                ([shown, lock, sleep], False), ([shown, lock, lock], False),
                ([lock, shown], False), ([lock, shown, lock], False),
                ([sleep, shown, lock], False),
                ([("shown", "y"), lock], False), ([shown, ("shown", "y"), lock], False),
                ([shown, lock, shown], False), ([shown, ("decided", "denied"), lock], False),
                ([shown, lock, ("decided", "not pending")], False),
                ([shown, ("key", "F24"), lock], False)):
            witnessed, measurement = self.decided("suspend", *events)
            self.assertEqual(witnessed, expected, events)
            measurement.flow("flow-suspend", "closed", "closed", (0, 0), "", witnessed)
            self.assertEqual(measurement.records[-1]["decision"],
                             "PASS" if expected else "BLOCKED", events)

    def test_the_service_says_what_ended_the_request(self):
        """The window looks the same if the time was over just before the step."""
        shown = "shown", "x"
        for action, events, options in (
                ("approve", [shown, ("decided", "succeeded")], {}),
                ("deny", [shown, ("decided", "denied")], {}),
                ("suspend", [shown, ("suspended", "1")], {}),
                ("quit", [shown], {"hosted": True})):
            for reason in (*boundary.REASONS.values(), "deadline", "pending", "unknown request",
                           "refused: verb", "no answer in 60 seconds"):
                witnessed, measurement = self.decided(action, *events, reason=reason, **options)
                self.assertEqual(witnessed, reason == boundary.REASONS[action], (action, reason))
                measurement.flow(f"flow-{action}", "closed", "closed", (0, 0), "", witnessed)
                self.assertEqual(measurement.records[-1]["decision"],
                                 "PASS" if witnessed else "BLOCKED")

    @staticmethod
    def at_once(program, wanted, _):
        """All lines are there already, nobody has to wait for more."""
        program.reader.join()
        return next((value for value in map(wanted, program.lines) if value is not None), None)

    def test_each_step_needs_its_own_event(self):
        shown = "shown", "x"
        cases = (("approve", [shown, ("decided", "succeeded")], {}, True),
                 ("approve", [shown], {}, False),
                 ("approve", [shown, ("decided", "not pending")], {}, False),
                 ("approve", [("decided", "succeeded"), shown], {}, False),
                 ("approve", [shown, ("suspended", "1"), ("decided", "succeeded")], {}, False),
                 ("approve", [shown, ("decided", "succeeded"), ("suspended", "1")], {}, False),
                 ("approve", [shown, ("decided", "denied"), ("decided", "succeeded")], {}, False),
                 ("deny", [("suspended", "2"), shown, ("decided", "denied")], {}, False),
                 ("deny", [shown, ("decided", "denied")], {}, True),
                 ("deny", [shown], {}, False),
                 ("quit", [shown], {"running": True}, True),
                 ("quit", [shown], {}, False),  # Somebody closed it before.
                 ("quit", [shown], {"hosted": True}, True),
                 ("quit", [shown], {"hosted": True, "code": 1}, False),
                 ("quit", [shown, ("suspended", "1")], {"running": True}, False))
        for action, events, options, expected in cases:
            self.assertEqual(self.decided(action, *events, **options)[0], expected,
                             (action, events, options))
        _, measurement = self.decided("approve", shown, ("robot-presses-by-itself", "approve"))
        self.assertTrue(measurement.robot)

    def test_the_right_end_without_its_event_is_open(self):
        for witnessed, observed, expected in (
                (True, "closed", "PASS"), (False, "closed", "BLOCKED"),
                (None, "closed", "BLOCKED"), (True, "x", "FAIL"), (False, "x", "BLOCKED")):
            measurement = self.measurement()
            measurement.flow("flow-suspend", "closed", observed, (0, 0), "", witnessed)
            self.assertEqual(measurement.records[-1]["decision"], expected)
            measurement.flow("flow-suspend", "closed", observed, (0, 1), "", witnessed)
            self.assertEqual(measurement.records[-1]["decision"], "FAIL")

    # The access probe

    def test_only_a_proven_clean_up_of_the_access_probe_counts(self):
        name = stand.PROBE + "1"
        for code, told, answer, expected in (
                (0, name, "nothing left", "PASS"), (0, name, "left: the credential", "FAIL"),
                (0, name, "Traceback", "BLOCKED"), (0, None, "nothing left", "BLOCKED"),
                (1, name, "nothing left", "FAIL"), (None, name, "nothing left", "BLOCKED")):
            with self.subTest(code=code, told=told, answer=answer):
                self.host = Machine()
                measurement = boundary.Measurement(stand.Stand(self.host), True)

                def measure():
                    measurement.stand.note("outside", "work/x", name=None, digest=None, gone=False,
                                           session="1")
                    measurement.outside["work/x"] = "BLOCKED", "not seen"
                    measurement.run = lambda *_, **__: answer
                    controller = boundary.Program(Ended("READY", code=code, running=code is None))
                    measurement.end_access(controller, "work/x", told, "")
                    gone = measurement.stand.part("outside")["work/x"]["gone"]
                    self.assertEqual(gone, expected == "PASS")
                measurement.measure = measure
                boundary.carry_out(measurement, contextlib.nullcontext(self.build), None)
                self.assertEqual(measurement.records[0]["decision"], expected)

    def test_an_access_probe_that_never_started(self):
        measurement = boundary.Measurement(stand.Stand(self.host), True)

        def stop(*_, **__):
            raise OSError("not started")
        measurement.start = stop
        measurement.measure = lambda: measurement.access("open")
        with contextlib.redirect_stderr(io.StringIO()), self.assertRaises(OSError):
            boundary.carry_out(measurement, contextlib.nullcontext(self.build), None)
        self.assertEqual(measurement.records[0]["decision"], "BLOCKED")


class Looks(unittest.TestCase):
    def test_only_the_exact_files_of_windows_may_be_closed(self):
        host, kept = FakeHost(), {r"c:\pagefile.sys"}
        for path in (r"C:\pagefile.sys", r"C:\Windows\pagefile.sys", r"C:\Windows\locked.txt",
                     r"C:\Windows\closed.txt", r"C:\Windows\open.txt"):
            host.put(path)
        look = host.look

        def refuse(path):
            if not path.endswith("open.txt") and path not in (r"C:\Windows", r"C:\Users"):
                error = OSError(13, "in use")
                error.winerror = 5 if "closed" in path else 32
                raise error
            return look(path)
        host.look = refuse
        seen = Seen()
        with patch.object(host, "names", lambda place: {
                "C:\\": ["pagefile.sys"], r"C:\Windows": [
                    "closed.txt", "locked.txt", "open.txt", "pagefile.sys"]}[place]):
            seen.list(host, ("C:\\", r"C:\Windows"), kept)
        self.assertEqual(seen.gaps.keys(), {r"C:\Windows\closed.txt", r"C:\Windows\locked.txt",
                                            r"C:\Windows\pagefile.sys"})
        self.assertEqual(seen.found.keys(), {r"file C:\pagefile.sys", r"file C:\Windows\open.txt"})


if __name__ == "__main__":
    unittest.main()
