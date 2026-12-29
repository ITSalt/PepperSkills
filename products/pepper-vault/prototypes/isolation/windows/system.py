"""The Windows calls of the boundary stand. Every one gives an answer or raises OSError.

Nothing here decides what may be deleted, see `windows.stand`. Objects are changed and deleted
through the handle that was checked, never through a name that was looked at earlier.
"""
import contextlib
import ctypes
from ctypes import wintypes as w
import hashlib
import msvcrt
import ntpath
import os
import subprocess
import sys
import threading
import time
import winreg

from windows.stand import PROBE, Info, Seen, registered

P, D, B, S = ctypes.c_void_p, w.DWORD, w.BOOL, w.LPCWSTR
INVALID = P(-1).value
QUERY_LIMITED, INHERIT = 0x1000, 1
LOGON_GROUP = 0xC0000000


class Library:
    """Functions with declared types. Unless told otherwise, zero is a failure and raises."""

    def __init__(self, name, **functions):
        library = ctypes.WinDLL(name, use_last_error=True)
        for function, (result, *arguments) in functions.items():
            call = getattr(library, function)
            call.argtypes = arguments
            call.restype = {"ok": B, "code": ctypes.c_long, "handle": P}.get(result, result)
            if result in ("ok", "handle", "code"):
                call.errcheck = getattr(self, result)
            setattr(self, function, call)

    @staticmethod
    def ok(result, *_):
        if not result:
            raise ctypes.WinError(ctypes.get_last_error())
        return result

    @staticmethod
    def handle(result, *_):
        if result in (None, INVALID):
            raise ctypes.WinError(ctypes.get_last_error())
        return result

    @staticmethod
    def code(result, *_):
        if result:
            raise ctypes.WinError(result)


class ServiceConfig(ctypes.Structure):
    _fields_ = [("kind", D), ("start", D), ("errors", D), ("command", w.LPWSTR),
                ("group", w.LPWSTR), ("tag", D), ("dependencies", P), ("account", w.LPWSTR),
                ("title", w.LPWSTR)]


class ServiceStatus(ctypes.Structure):
    _fields_ = [(name, D) for name in ("kind", "state", "accepted", "code", "own_code", "point",
                                       "wait", "pid", "flags")]


class StartupInfo(ctypes.Structure):
    _fields_ = [("cb", D), ("reserved", w.LPWSTR), ("desktop", w.LPWSTR), ("title", w.LPWSTR),
                *((name, D) for name in ("x", "y", "width", "height", "columns", "rows", "fill",
                                         "flags")),
                ("show", w.WORD), ("size2", w.WORD), ("reserved2", P), ("input", P),
                ("output", P), ("errors", P)]


class ProcessInformation(ctypes.Structure):
    _fields_ = [("process", P), ("thread", P), ("pid", D), ("tid", D)]


class SecurityAttributes(ctypes.Structure):
    _fields_ = [("length", D), ("descriptor", P), ("inherit", B)]


class SidAndAttributes(ctypes.Structure):
    _fields_ = [("sid", P), ("attributes", D)]


class UserInfo(ctypes.Structure):  # USER_INFO_1
    _fields_ = [("name", w.LPWSTR), ("password", w.LPWSTR), ("age", D), ("privilege", D),
                ("home", w.LPWSTR), ("comment", w.LPWSTR), ("flags", D), ("script", w.LPWSTR)]


class ProfileInfo(ctypes.Structure):
    _fields_ = [("size", D), ("flags", D), ("user", w.LPWSTR), ("path", w.LPWSTR),
                ("default", w.LPWSTR), ("server", w.LPWSTR), ("policy", w.LPWSTR), ("hive", P)]


class ProcessEntry(ctypes.Structure):  # WTS_PROCESS_INFOW
    _fields_ = [("session", D), ("pid", D), ("name", w.LPWSTR), ("sid", P)]


class LsaString(ctypes.Structure):
    _fields_ = [("length", w.USHORT), ("room", w.USHORT), ("buffer", P)]


class ObjectAttributes(ctypes.Structure):
    _fields_ = [("size", w.ULONG), ("root", P), ("name", P), ("flags", w.ULONG),
                ("descriptor", P), ("quality", P)]


class JobLimits(ctypes.Structure):  # JOBOBJECT_EXTENDED_LIMIT_INFORMATION, 64 bit
    _fields_ = [("times", ctypes.c_int64 * 2), ("flags", D), ("rest", ctypes.c_uint64 * 15)]


kernel32 = Library(
    "kernel32",
    CreateFileW=("handle", S, D, D, P, D, D, P), CreateDirectoryW=("ok", S, P),
    CloseHandle=("ok", P), SetFileInformationByHandle=("ok", P, ctypes.c_int, P, D),
    GetFileInformationByHandleEx=("ok", P, ctypes.c_int, P, D), LocalFree=(P, P),
    OpenProcess=("handle", D, B, D), TerminateProcess=("ok", P, w.UINT),
    WaitForSingleObject=(D, P, D), GetExitCodeProcess=("ok", P, P), GetCurrentProcess=(P,),
    ResumeThread=(D, P), CreateJobObjectW=("handle", P, S),
    SetInformationJobObject=("ok", P, ctypes.c_int, P, D), AssignProcessToJobObject=("ok", P, P),
    GetDriveTypeW=(w.UINT, S), QueryDosDeviceW=("ok", S, P, D),
    FindFirstVolumeW=("handle", w.LPWSTR, D),
    FindNextVolumeW=(B, P, w.LPWSTR, D), FindVolumeClose=("ok", P),
    GetVolumePathNamesForVolumeNameW=("ok", S, P, D, P),
    DuplicateHandle=("ok", P, P, P, P, D, B, D))
advapi32 = Library(
    "advapi32",
    ConvertSidToStringSidW=("ok", P, P), ConvertStringSidToSidW=("ok", S, P),
    ConvertStringSecurityDescriptorToSecurityDescriptorW=("ok", S, D, P, P),
    GetSecurityDescriptorDacl=("ok", P, P, P, P), GetLengthSid=(D, P),
    GetSecurityDescriptorControl=("ok", P, P, P),
    GetSecurityInfo=("code", P, ctypes.c_int, D, P, P, P, P, P),
    SetNamedSecurityInfoW=("code", S, ctypes.c_int, D, P, P, P, P),
    OpenProcessToken=("ok", P, D, P), GetTokenInformation=(B, P, ctypes.c_int, P, D, P),
    SetTokenInformation=("ok", P, ctypes.c_int, P, D),
    DuplicateTokenEx=("ok", P, D, P, ctypes.c_int, ctypes.c_int, P),
    CreateRestrictedToken=("ok", P, D, D, P, D, P, D, P, P),
    AdjustTokenPrivileges=("ok", P, B, P, D, P, P), LookupPrivilegeValueW=("ok", S, S, P),
    LookupAccountSidW=(B, S, P, w.LPWSTR, P, w.LPWSTR, P, P),
    LogonUserW=("ok", S, S, S, D, D, P),
    CreateProcessWithTokenW=("ok", P, D, S, w.LPWSTR, D, P, S, P, P),
    OpenSCManagerW=("handle", S, S, D), OpenServiceW=(P, P, S, D),
    CreateServiceW=("handle", P, S, S, D, D, D, D, S, S, P, S, S, S),
    QueryServiceConfigW=(B, P, P, D, P), QueryServiceStatusEx=("ok", P, ctypes.c_int, P, D, P),
    StartServiceW=("ok", P, D, P), ControlService=("ok", P, D, P), DeleteService=("ok", P),
    CloseServiceHandle=("ok", P), RegUnLoadKeyW=("code", P, S),
    LsaOpenPolicy=(ctypes.c_long, P, P, D, P),
    LsaEnumerateAccountsWithUserRight=(ctypes.c_long, P, P, P, P),
    LsaEnumerateAccountRights=(ctypes.c_long, P, P, P, P), LsaFreeMemory=(ctypes.c_long, P),
    LsaClose=(ctypes.c_long, P), LsaNtStatusToWinError=(D, ctypes.c_long))
ntdll = Library("ntdll", NtUnloadKey2=(ctypes.c_long, P, w.ULONG),
                RtlNtStatusToDosError=(D, ctypes.c_long))
netapi32 = Library(
    "netapi32",
    NetUserAdd=("code", S, D, P, P), NetUserDel=("code", S, S),
    NetUserGetInfo=(D, S, S, D, P), NetUserSetInfo=("code", S, S, D, P, P),
    NetUserGetLocalGroups=("code", S, S, D, D, P, D, P, P),
    NetUserEnum=("code", S, D, D, P, D, P, P, P), NetLocalGroupEnum=("code", S, D, P, D, P, P, P),
    NetLocalGroupGetMembers=("code", S, S, D, P, D, P, P, P), NetApiBufferFree=(D, P))
userenv = Library(
    "userenv",
    LoadUserProfileW=("ok", P, P), UnloadUserProfile=("ok", P, P),
    CreateEnvironmentBlock=("ok", P, P, B),
    DestroyEnvironmentBlock=("ok", P))
user32 = Library(
    "user32",
    GetProcessWindowStation=("handle",), SetProcessWindowStation=("ok", P),
    CreateWindowStationW=("handle", S, D, D, P), CloseWindowStation=("ok", P),
    CreateDesktopW=("handle", S, P, P, D, D, P), CloseDesktop=("ok", P),
    GetShellWindow=(P,), GetWindowThreadProcessId=(D, P, P))
secur32 = Library(
    "secur32",
    LsaEnumerateLogonSessions=(ctypes.c_long, P, P), LsaFreeReturnBuffer=(ctypes.c_long, P))
wtsapi32 = Library(
    "wtsapi32",
    WTSEnumerateProcessesW=("ok", P, D, D, P, P), WTSFreeMemory=(None, P))


# Security identifiers and descriptors

def sid_text(sid):
    text = w.LPWSTR()
    advapi32.ConvertSidToStringSidW(sid, ctypes.byref(text))
    try:
        return text.value
    finally:
        kernel32.LocalFree(ctypes.cast(text, P))


@contextlib.contextmanager
def sid_of(text):
    sid = P()
    advapi32.ConvertStringSidToSidW(text, ctypes.byref(sid))
    try:
        yield sid
    finally:
        kernel32.LocalFree(sid)


@contextlib.contextmanager
def descriptor(sddl):
    found = P()
    advapi32.ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl, 1, ctypes.byref(found),
                                                                  None)
    try:
        yield found
    finally:
        kernel32.LocalFree(found)


@contextlib.contextmanager
def attributes(sddl):
    with descriptor(sddl) as found:
        yield ctypes.byref(SecurityAttributes(ctypes.sizeof(SecurityAttributes), found, False))


def token_information(token, kind):
    size = D()
    advapi32.GetTokenInformation(token, kind, None, 0, ctypes.byref(size))
    data = ctypes.create_string_buffer(size.value)
    if not advapi32.GetTokenInformation(token, kind, data, size, ctypes.byref(size)):
        raise ctypes.WinError(ctypes.get_last_error())
    return data


def token_user(token):
    return sid_text(P.from_buffer(token_information(token, 1)))


def enable(*names):
    """Enable privileges that an administrator holds but that are off."""
    token = P()
    advapi32.OpenProcessToken(kernel32.GetCurrentProcess(), 0x28, ctypes.byref(token))
    try:
        for name in names:
            wanted = (D * 4)(1, 0, 0, 2)  # One privilege: LUID, SE_PRIVILEGE_ENABLED.
            advapi32.LookupPrivilegeValueW(None, name, ctypes.byref(wanted, 4))
            ctypes.set_last_error(0)
            advapi32.AdjustTokenPrivileges(token, False, wanted, 0, None, None)
            if ctypes.get_last_error():  # Success may still mean that the token lacks it.
                raise ctypes.WinError(ctypes.get_last_error())
    finally:
        kernel32.CloseHandle(token)


def entries(acl):
    """The entries of an access list: kind, flags, rights and the bytes of the SID of each."""
    if not acl:
        return []
    data = ctypes.string_at(acl, int.from_bytes(ctypes.string_at(acl + 2, 2), "little"))
    found, at = [], 8
    for _ in range(int.from_bytes(data[4:6], "little")):
        size = int.from_bytes(data[at + 2:at + 4], "little")
        found.append((data[at], data[at + 1], int.from_bytes(data[at + 4:at + 8], "little"),
                      data[at + 8:at + size]))
        at += size
    return found


def access_list(raw):
    """The access list of an open object, and whether it takes entries from above."""
    dacl, found, control, revision = P(), P(), w.WORD(), D()
    advapi32.GetSecurityInfo(raw, 1, 4, None, None, ctypes.byref(dacl), None,
                             ctypes.byref(found))
    try:
        advapi32.GetSecurityDescriptorControl(found, ctypes.byref(control),
                                              ctypes.byref(revision))
        return entries(dacl.value), not control.value & 0x1000  # SE_DACL_PROTECTED
    finally:
        kernel32.LocalFree(found)


# Files

class File:
    """An open file or directory. While it is open, nobody can delete, move or replace it."""

    def __init__(self, path, access, share, disposition, security=None):
        for attempt in range(50):
            try:
                self.raw = kernel32.CreateFileW(path, access, share, security, disposition,
                                                0x02200000, None)  # The object, not a target.
                break
            except OSError as error:
                # Another program, for example a scanner, lets go of it soon.
                if error.winerror not in (32, 33) or attempt == 49:
                    raise
                time.sleep(0.1)
        try:
            self.info = self.look()
        except BaseException:
            self.close()
            raise

    def look(self):
        number, basic = ctypes.create_string_buffer(24), (D * 2)()
        kernel32.GetFileInformationByHandleEx(self.raw, 18, number, 24)  # FileIdInfo
        kernel32.GetFileInformationByHandleEx(self.raw, 9, basic, 8)     # FileAttributeTagInfo
        owner, found = P(), P()
        advapi32.GetSecurityInfo(self.raw, 1, 1, ctypes.byref(owner), None, None, None,
                                 ctypes.byref(found))
        try:
            sid = sid_text(owner)
        finally:
            kernel32.LocalFree(found)
        kind = "link" if basic[0] & 0x400 else "directory" if basic[0] & 0x10 else "file"
        return Info(int.from_bytes(number[:8], "little"), number[8:24].hex(), kind, sid)

    def stream(self, mode):
        """A second view of the same open file. It must not outlive this object."""
        flags = os.O_BINARY | (os.O_RDONLY if mode == "rb" else os.O_RDWR)
        copy = P()
        own = kernel32.GetCurrentProcess()
        kernel32.DuplicateHandle(own, self.raw, own, ctypes.byref(copy), 0, False, 2)
        number = msvcrt.open_osfhandle(copy.value, flags)
        try:
            return open(number, mode, buffering=0)
        except BaseException:  # A directory. Python leaves it open, and nobody could delete it.
            os.close(number)
            raise

    def read(self):
        with self.stream("rb") as source:
            source.seek(0)
            parts = []
            while part := source.read(1 << 20):
                parts.append(part)
            return b"".join(parts)

    def write(self, data, at=0):
        """Write from this position on and cut off whatever was behind it."""
        with self.stream("r+b") as target:
            target.seek(at)
            rest = memoryview(data)
            while rest:
                rest = rest[target.write(rest):]
            target.truncate()
            os.fsync(target.fileno())

    def remove(self):
        """Delete this very object, whatever its name is now. A directory must be empty.

        Windows makes some directories of a profile read-only, which would keep them.
        """
        flags = D(0x1 | 0x10)  # FileDispositionInfoEx: delete, ignore the attribute read-only.
        kernel32.SetFileInformationByHandle(self.raw, 21, ctypes.byref(flags), 4)

    def close(self):
        raw, self.raw = self.raw, None
        if raw is not None:
            kernel32.CloseHandle(raw)

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.close()


# Services

class Service:
    """An open service. Its configuration and its end concern the same object."""

    def __init__(self, raw):
        self.raw = raw

    def config(self):
        size = D()
        advapi32.QueryServiceConfigW(self.raw, None, 0, ctypes.byref(size))
        data = ctypes.create_string_buffer(size.value)
        if not advapi32.QueryServiceConfigW(self.raw, data, size, ctypes.byref(size)):
            raise ctypes.WinError(ctypes.get_last_error())
        found = ServiceConfig.from_buffer(data)
        return {"title": found.title, "command": found.command, "account": found.account}

    def status(self):
        found, size = ServiceStatus(), D()
        advapi32.QueryServiceStatusEx(self.raw, 0, ctypes.byref(found), ctypes.sizeof(found),
                                      ctypes.byref(size))
        return found

    def wait(self, *states, timeout=60):
        deadline = time.monotonic() + timeout
        while (found := self.status()).state not in states:
            if time.monotonic() > deadline:
                raise OSError(f"the service stays in state {found.state}")
            time.sleep(0.05)
        return found

    def start(self, *arguments):
        """Return the PID, or 0 if the program has already ended without an error."""
        words = (S * len(arguments))(*arguments)
        advapi32.StartServiceW(self.raw, len(arguments), words)
        found = self.wait(1, 4)
        if found.state == 1 and found.code:
            raise ctypes.WinError(found.code)
        return found.pid

    def stop(self):
        found = self.status()
        if found.state == 1:
            return
        process = None
        if found.pid:
            with contextlib.suppress(OSError):  # It may just have ended.
                process = kernel32.OpenProcess(0x100000, False, found.pid)
        try:
            try:
                advapi32.ControlService(self.raw, 1, ctypes.byref(ServiceStatus()))
            except OSError as error:
                if error.winerror != 1062:  # Not running any more.
                    raise
            self.wait(1)
            if process and kernel32.WaitForSingleObject(process, 30000):
                raise OSError("the program of the service does not end")
        finally:
            if process:
                kernel32.CloseHandle(process)

    def remove(self):
        advapi32.DeleteService(self.raw)

    def close(self):
        advapi32.CloseServiceHandle(self.raw)

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.close()


# Programs of other accounts

class Token:
    """The sign-in of an account. Programs started with it share one logon session."""

    def __init__(self, raw, profile=None):
        self.raw, self.profile = raw, profile
        self.sid, self.logon = token_user(raw), self.session()
        self.session_id = token_information(raw, 10).raw[8:16].hex()  # TokenStatistics

    def session(self):
        data = token_information(self.raw, 2)
        count = D.from_buffer(data).value
        groups = (SidAndAttributes * count).from_buffer(data, 8)
        found = [sid_text(group.sid) for group in groups
                 if group.attributes & LOGON_GROUP == LOGON_GROUP]
        if len(found) != 1:
            raise OSError("the token has no logon session")
        return found[0]

    def copy(self):
        found = P()
        advapi32.DuplicateTokenEx(self.raw, 0x02000000, None, 2, 1, ctypes.byref(found))
        return Token(found.value)

    def restricted(self, kind):
        """The same account with fewer rights.

        `write-restricted` limits only writing. `restricted` limits reading as well and lowers
        the integrity level. `marked` keeps what the account itself may do, so that no access list
        refuses it and only a look at the token tells the difference.
        """
        flags = {"write-restricted": 0x1 | 0x8, "restricted": 0x1, "marked": 0x1 | 0x8}[kind]
        names = ["S-1-1-0", self.logon] + {  # Users and signed-in accounts, to start at all.
            "restricted": ["S-1-5-32-545", "S-1-5-11"], "marked": [self.sid, "S-1-5-11"]}.get(
                kind, [])
        found = P()
        with contextlib.ExitStack() as stack:
            sids = (SidAndAttributes * len(names))(
                *((stack.enter_context(sid_of(name)), 0) for name in names))
            advapi32.CreateRestrictedToken(self.raw, flags, 0, None, 0, None, len(names), sids,
                                           ctypes.byref(found))
            if kind == "restricted":
                low = SidAndAttributes(stack.enter_context(sid_of("S-1-16-4096")), 0x20)
                advapi32.SetTokenInformation(found, 25, ctypes.byref(low), ctypes.sizeof(low)
                                             + advapi32.GetLengthSid(low.sid))
        return Token(found.value)

    def close(self):
        if self.profile:
            profile, self.profile = self.profile, None
            userenv.UnloadUserProfile(self.raw, profile)
        raw, self.raw = self.raw, None
        if raw is not None:
            kernel32.CloseHandle(raw)


class Process:
    """A program of another account. It ends with this object and with the stand."""

    def __init__(self, raw, pid, input_end, output_end):
        self.raw, self.pid, self.job = raw, pid, None
        self.input = os.fdopen(input_end, "wb", buffering=0)
        self.output = os.fdopen(output_end, "rb")

    def wait(self, timeout):
        """Return the exit code, or None if the program is still running."""
        if kernel32.WaitForSingleObject(self.raw, int(timeout * 1000)):
            return None
        code = D()
        kernel32.GetExitCodeProcess(self.raw, ctypes.byref(code))
        return code.value

    def running(self):
        return self.wait(0) is None

    def end(self):
        """Close its input, which ends every program of the stand, and insist after a while.

        What it has started itself ends with it.
        """
        with contextlib.suppress(OSError):
            self.input.close()
        if self.wait(10) is None:
            with contextlib.suppress(OSError):  # It may end by itself at this moment.
                kernel32.TerminateProcess(self.raw, 1)
            if self.wait(10) is None:
                raise OSError(f"the program with the PID {self.pid} does not end")
        job, self.job = self.job, None
        if job is not None:
            kernel32.CloseHandle(job)

    def adopt(self):
        """Put it in a job of its own, which ends when this program does.

        Windows starts it in another job already. One for all would not fit into each of those.
        """
        self.job = kernel32.CreateJobObjectW(None, None)
        limits = JobLimits(flags=0x2000)  # Close the job, end everything in it.
        kernel32.SetInformationJobObject(self.job, 9, ctypes.byref(limits), ctypes.sizeof(limits))
        kernel32.AssignProcessToJobObject(self.job, self.raw)

    def close(self):
        try:
            self.end()
        finally:
            self.output.close()
            kernel32.CloseHandle(self.raw)


class Host:
    """What the stand needs from Windows. Tests replace this class as a whole."""

    def __init__(self):
        folder = os.environ["ProgramFiles"]
        self.root = ntpath.join(folder, "PvBoundaryStand")
        self.users = ntpath.join(os.environ["SystemDrive"] + "\\", "Users")
        self.service_users = ntpath.join(os.environ["SystemRoot"], "ServiceProfiles")
        self.pictures = ntpath.join(os.environ["ProgramData"], "Microsoft",
                                    "User Account Pictures")
        # Windows opens these for itself and shows nobody more than their names.
        self.kept = {ntpath.join(os.environ["SystemDrive"] + "\\", name).casefold() for name in (
            "pagefile.sys", "swapfile.sys", "hiberfil.sys", "DumpStack.log.tmp")}
        self.manager = None
        self.stations = []
        with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, self.PROFILES) as key:
            self.default_profile = os.path.expandvars(winreg.QueryValueEx(key, "Default")[0])

    def prepare(self):
        """Rights that an administrator has to switch on: any file, any process."""
        enable("SeBackupPrivilege", "SeRestorePrivilege", "SeDebugPrivilege")
        self.manager = advapi32.OpenSCManagerW(None, None, 0x3)  # Connect, create.

    # Files

    def look(self, path):
        with File(path, 0x20080, 7, 3) as found:  # Attributes and owner only.
            return found.info

    def names(self, path):
        return sorted(os.listdir(path))

    @staticmethod
    def target(path):
        """Where a link leads to."""
        return os.readlink(path).removeprefix("\\\\?\\")

    @staticmethod
    def in_use(path):
        """Whether somebody has this file open and lets nobody read it, as the registry does."""
        try:
            raw = kernel32.CreateFileW(path, 0x80000000, 7, None, 3, 0x02200000, None)
        except OSError as error:
            if error.winerror == 32:  # ERROR_SHARING_VIOLATION
                return True
            raise
        kernel32.CloseHandle(raw)
        return False

    def make_directory(self, path, sddl):
        with attributes(sddl) as security:
            kernel32.CreateDirectoryW(path, security)
        return self.look(path)

    def make_file(self, path, sddl):
        with attributes(sddl) as security:
            return File(path, 0xC0010000, 1, 1, security)  # New, others may only read.

    def take(self, path, write=False):
        """Open an object for its removal. Nobody else can have it open for writing.

        A directory stays usable for others, but keeps its name.
        """
        info = self.look(path)
        access = 0x80010000 | (0x40000000 if write else 0)
        return File(path, access, 3 if info.kind == "directory" else 1 if write else 0, 3)

    def hold(self, path):
        """Open a directory so that it keeps its name.

        It asks for the right to list the directory and shares reading and writing, but not
        deletion. The right to list is what makes Windows apply the sharing rules to this
        handle: one that only reads attributes takes no part in them, and the directory could
        be renamed under it. Unlike `take` it asks for no right to delete. To pass an access
        list on to what is below, Windows opens the directory again, and that fails while
        somebody holds the right to delete: `allow` would set the list of the directory alone.
        """
        return File(path, 0x00020081, 3, 3)  # List it, read its access list and its attributes.

    def allow(self, path, sddl):
        """Set the access list. Windows passes it on to what is below.

        An error of Windows raises. Its success says less than it seems to, see `unapplied`.
        """
        dacl, present, default = P(), B(), B()
        with descriptor(sddl) as found:
            advapi32.GetSecurityDescriptorDacl(found, ctypes.byref(present), ctypes.byref(dacl),
                                               ctypes.byref(default))
            if not present.value or not dacl.value:
                # Without a list Windows would let everybody do everything.
                raise OSError(f"the access list for {path} holds no entries, nothing was set")
            advapi32.SetNamedSecurityInfoW(path, 1, 0x80000004, None, None, dacl, None)

    def heirs(self, path):
        """The files and directories right below a directory that take entries from above."""
        found = []
        for name in self.names(path):
            below = ntpath.join(path, name)
            with File(below, 0x00020080, 7, 3) as held:  # Its access list and its attributes.
                if access_list(held.raw)[1]:
                    found.append(below)
        return found

    def unapplied(self, path, sddl, heirs):
        """Where the access list that `allow` was asked for is not in force. Empty: nowhere.

        Windows answers with success also when it set the list of the directory alone and
        passed nothing on, see `hold`. So the lists are read back. The one of the directory has
        to be the one that was asked for, entry by entry. Every file and directory right below
        it that takes entries from above has to hold each entry that the list passes on to it.

        `heirs` is what `heirs` returned before `allow`. A real Windows that passed nothing on
        left the file below with a list of its own, made of the entries it had: one look
        afterwards cannot tell it from a file that the stand gave its own list. So whatever
        took entries from above before has to take them still.
        """
        dacl, present, default = P(), B(), B()
        with descriptor(sddl) as found:
            advapi32.GetSecurityDescriptorDacl(found, ctypes.byref(present), ctypes.byref(dacl),
                                               ctypes.byref(default))
            wanted = entries(dacl.value)
        missing = []
        with File(path, 0x00020080, 7, 3) as held:  # Its access list and its attributes.
            if access_list(held.raw)[0] != wanted:
                missing.append(path)
        for name in self.names(path):
            below = ntpath.join(path, name)
            with File(below, 0x00020080, 7, 3) as held:
                have, inherits = access_list(held.raw)
                # An entry goes on to directories, to files, or to both.
                passed = 0x2 if held.info.kind == "directory" else 0x1
                got = {(kind, rights, sid) for kind, flags, rights, sid in have if flags & 0x10}
                if not inherits and below in heirs or inherits and any(
                        flags & passed and (kind, rights, sid) not in got
                        for kind, flags, rights, sid in wanted):
                    missing.append(below)
        return missing

    def volumes(self):
        """The first path of every fixed volume that has a letter or a folder."""
        name, found = ctypes.create_unicode_buffer(64), []
        search = kernel32.FindFirstVolumeW(name, 64)
        try:
            while True:
                size, paths = D(), ctypes.create_unicode_buffer(4096)
                if kernel32.GetDriveTypeW(name.value) == 3:  # Not removable, network or optical.
                    kernel32.GetVolumePathNamesForVolumeNameW(name.value, paths, 4096,
                                                              ctypes.byref(size))
                    if paths.value:
                        found.append(paths.value)
                if not kernel32.FindNextVolumeW(search, name, 64):
                    if ctypes.get_last_error() != 18:  # No more.
                        raise ctypes.WinError(ctypes.get_last_error())
                    return found
        finally:
            kernel32.FindVolumeClose(search)

    def search(self, program, name, sids):
        """Look at every name on these volumes. Return {path: owner} and the gaps.

        Owners are read only from objects that changed since the day before the installation, see
        the program. So the search of owners is not complete.
        """
        seen = Seen()
        answer = subprocess.run([program, self.root, name, ",".join(sids), *self.volumes()],
                                stdout=subprocess.PIPE, stdin=subprocess.DEVNULL, timeout=3600)
        lines = answer.stdout.decode("utf-8", "replace").splitlines()
        if answer.returncode or not lines or not lines[-1].startswith("searched\t"):
            raise OSError(f"the search ended with {answer.returncode}")
        for line in lines[:-1]:
            kind, value, path = line.split("\t", 2)
            path = path.removeprefix("\\\\?\\")
            if kind == "found":
                seen.found[path] = value
            else:
                seen.gaps[path] = f"Windows error {value}"
        seen.count = int(lines[-1].split("\t")[1])
        return seen

    # Accounts

    def account(self, name):
        """Return the SID and the comment of a local account, or None if there is none."""
        data = P()
        code = netapi32.NetUserGetInfo(None, name, 4, ctypes.byref(data))
        if code == 2221:  # NERR_UserNotFound
            return None
        if code:
            raise ctypes.WinError(code)
        try:  # USER_INFO_4 starts like USER_INFO_1. The SID follows at a fixed place.
            comment = ctypes.cast(data, ctypes.POINTER(UserInfo)).contents.comment
            sid = P.from_address(data.value + 152)
            return {"sid": sid_text(sid), "comment": comment}
        finally:
            netapi32.NetApiBufferFree(data)

    def add_account(self, name, password, comment):
        # An ordinary user whose password does not expire.
        info = UserInfo(name, password, 0, 1, None, comment, 0x10001, None)
        netapi32.NetUserAdd(None, 1, ctypes.byref(info), None)

    def set_password(self, name, password):
        text = w.LPWSTR(password)
        netapi32.NetUserSetInfo(None, name, 1003, ctypes.byref(text), None)

    def delete_account(self, name):
        netapi32.NetUserDel(None, name)

    def groups_of(self, name):
        data, count, total = P(), D(), D()
        netapi32.NetUserGetLocalGroups(None, name, 0, 1, ctypes.byref(data), D(-1).value,
                                       ctypes.byref(count), ctypes.byref(total))
        try:
            return set((w.LPWSTR * count.value).from_address(data.value)) if count.value else set()
        finally:
            netapi32.NetApiBufferFree(data)

    def holder(self, sid):
        """The name that Windows has for this SID now, or None."""
        name, domain = (ctypes.create_unicode_buffer(256) for _ in range(2))
        sizes, use = (D(256), D(256)), D()
        with sid_of(sid) as raw:
            if advapi32.LookupAccountSidW(None, raw, name, ctypes.byref(sizes[0]), domain,
                                          ctypes.byref(sizes[1]), ctypes.byref(use)):
                return name.value
        if ctypes.get_last_error() != 1332:  # ERROR_NONE_MAPPED
            raise ctypes.WinError(ctypes.get_last_error())
        return None

    # Services

    def add_service(self, name, title, command, account):
        """A program of its own that starts only on demand."""
        advapi32.CloseServiceHandle(advapi32.CreateServiceW(
            self.manager, name, title, 0xF01FF, 0x10, 3, 1, command, None, None, None, account,
            None))

    def service(self, name):
        """Open a service, or return None if there is none."""
        raw = advapi32.OpenServiceW(self.manager, name, 0x10035)  # Query, start, stop, delete.
        if raw:
            return Service(raw)
        if ctypes.get_last_error() != 1060:  # ERROR_SERVICE_DOES_NOT_EXIST
            raise ctypes.WinError(ctypes.get_last_error())
        return None

    # Processes

    def processes(self, sids):
        """Return {pid: SID} for every program of these accounts."""
        data, count = P(), D()
        wtsapi32.WTSEnumerateProcessesW(None, 0, 1, ctypes.byref(data), ctypes.byref(count))
        try:
            entries = (ProcessEntry * count.value).from_address(data.value)
            owners = {entry.pid: sid_text(entry.sid) if entry.sid else None for entry in entries}
        finally:
            wtsapi32.WTSFreeMemory(data)
        for pid in [pid for pid, sid in owners.items() if sid is None and pid > 4]:
            owners[pid] = self.owner_of(pid)
        return {pid: sid for pid, sid in owners.items() if sid in sids}

    @staticmethod
    def owner_of(pid):
        """Ask the process itself. One that has ended is no gap, one that refuses is."""
        try:
            process = kernel32.OpenProcess(QUERY_LIMITED, False, pid)
        except OSError as error:
            if error.winerror == 87:  # No such process.
                return None
            raise OSError(f"the account of process {pid} is unknown") from error
        try:
            return Host.process_user(process)
        finally:
            kernel32.CloseHandle(process)

    @staticmethod
    def process_user(process):
        token = P()
        advapi32.OpenProcessToken(process, 0x8, ctypes.byref(token))
        try:
            return token_user(token)
        finally:
            kernel32.CloseHandle(token)

    def end_process(self, pid, sid):
        """End a program, but only if this very process belongs to this account."""
        try:
            process = kernel32.OpenProcess(QUERY_LIMITED | 0x100001, False, pid)
        except OSError as error:
            if error.winerror == 87:
                return
            raise
        try:
            if self.process_user(process) == sid:
                with contextlib.suppress(OSError):  # What counts is whether it ends.
                    kernel32.TerminateProcess(process, 1)
                if kernel32.WaitForSingleObject(process, 10000):
                    raise OSError(f"process {pid} does not end")
        finally:
            kernel32.CloseHandle(process)

    # Profiles. Windows makes one for the account of a service and at some sign-ins.

    PROFILES = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList"

    def profile(self, sid):
        """The directory that Windows has registered for this account.

        None without an entry. An entry without a path is no missing entry: the empty text.
        """
        path = registered(winreg, winreg.HKEY_LOCAL_MACHINE, f"{self.PROFILES}\\{sid}")
        return os.path.expandvars(path) if path else path

    @staticmethod
    def registry_file(name):
        """The file that Windows has loaded as this part of `HKEY_USERS`, or None."""
        with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE,
                            r"SYSTEM\CurrentControlSet\Control\hivelist") as key:
            try:
                path = winreg.QueryValueEx(key, "\\REGISTRY\\USER\\" + name)[0]
            except FileNotFoundError:
                return None
        drive, device = os.environ["SystemDrive"], ctypes.create_unicode_buffer(1024)
        kernel32.QueryDosDeviceW(drive, device, 1024)
        start = device.value + "\\"
        same = path.casefold().startswith(start.casefold())
        return f"{drive}\\{path[len(start):]}" if same else None

    def hive(self, sid):
        """Whether the registry of this account is loaded."""
        try:
            winreg.OpenKey(winreg.HKEY_USERS, sid).Close()
        except FileNotFoundError:
            return False
        return True

    @staticmethod
    def keys(sid, start):
        """The keys right below `Software` of this account whose names start like this.

        Each comes with the digest of its content if that is a single text named `value`, else with
        None. Raise FileNotFoundError if the registry of the account is not loaded.
        """
        found = {}
        with winreg.OpenKey(winreg.HKEY_USERS, f"{sid}\\Software") as software:
            for name in [winreg.EnumKey(software, index)
                         for index in range(winreg.QueryInfoKey(software)[0])]:
                if not name.casefold().startswith(start.casefold()):
                    continue
                found[name] = None
                with winreg.OpenKey(software, name) as key:
                    if winreg.QueryInfoKey(key)[:2] == (0, 1):
                        what, value, kind = winreg.EnumValue(key, 0)
                        if (what, kind) == ("value", winreg.REG_SZ):
                            found[name] = hashlib.sha256(value.encode()).hexdigest()
        return found

    @staticmethod
    def signed_in(session):
        """Whether a sign-in with this number, see `Token`, still exists."""
        count, data = w.ULONG(), P()
        status = secur32.LsaEnumerateLogonSessions(ctypes.byref(count), ctypes.byref(data))
        if status:
            raise ctypes.WinError(advapi32.LsaNtStatusToWinError(status))
        try:
            return bytes.fromhex(session) in [
                ctypes.string_at(data.value + index * 8, 8) for index in range(count.value)]
        finally:
            secur32.LsaFreeReturnBuffer(data)

    @staticmethod
    def unload(sid, force):
        """Take the registry of an account without programs out of memory.

        Services of Windows can keep it open for the account of a service until the next restart.
        With `force` it goes all the same, as when Windows itself signs an account off.
        """
        for name in (f"{sid}_Classes", sid):
            try:
                advapi32.RegUnLoadKeyW(winreg.HKEY_USERS, name)
            except FileNotFoundError:
                pass
            except PermissionError:
                if not force:
                    raise
                text = ctypes.create_unicode_buffer("\\Registry\\User\\" + name)
                size = ctypes.sizeof(text)
                path = LsaString(size - 2, size, ctypes.addressof(text))
                target = ObjectAttributes(ctypes.sizeof(ObjectAttributes), None,
                                          ctypes.addressof(path), 0x40, None, None)
                status = ntdll.NtUnloadKey2(ctypes.byref(target), 1)  # REG_FORCE_UNLOAD
                if status:
                    raise ctypes.WinError(ntdll.RtlNtStatusToDosError(status))

    def forget_profile(self, sid):
        """Drop the registration and nothing else.

        `DeleteProfileW` would also delete the directory with whatever is in it by then.
        """
        with contextlib.suppress(FileNotFoundError):
            winreg.DeleteKey(winreg.HKEY_LOCAL_MACHINE, f"{self.PROFILES}\\{sid}")

    # Signing in and starting programs

    def logon(self, name, password, profile=False):
        raw = P()
        advapi32.LogonUserW(name, ".", password, 2, 0, ctypes.byref(raw))  # Interactive.
        hive = None
        if profile:
            info = ProfileInfo(size=ctypes.sizeof(ProfileInfo), flags=1, user=name)
            try:
                userenv.LoadUserProfileW(raw, ctypes.byref(info))
            except OSError:
                kernel32.CloseHandle(raw)
                raise
            hive = info.hive
        return Token(raw.value, hive)

    def person(self):
        """The ordinary token of whoever sits at this desktop, taken from the shell."""
        shell, pid = user32.GetShellWindow(), D()
        if not shell:
            raise OSError("no desktop of a person in this session")
        user32.GetWindowThreadProcessId(shell, ctypes.byref(pid))
        process, token, copy = kernel32.OpenProcess(QUERY_LIMITED, False, pid.value), P(), P()
        try:
            advapi32.OpenProcessToken(process, 0xA, ctypes.byref(token))
            advapi32.DuplicateTokenEx(token, 0x02000000, None, 2, 1, ctypes.byref(copy))
        finally:
            kernel32.CloseHandle(process)
        return Token(copy.value)

    def station(self, name, logon, desktops):
        """Make a window station for one logon session. Everything in it ends with this program.

        The label admits programs of low integrity, as on the desktop of a person.
        """
        rights = f"D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;{logon})S:(ML;;NW;;;LW)"
        own = user32.GetProcessWindowStation()
        with attributes(rights) as security:
            made = user32.CreateWindowStationW(name, 0, 0x02000000, security)
            self.stations.append((user32.CloseWindowStation, made))
            user32.SetProcessWindowStation(made)
            try:
                for desktop in desktops:
                    self.desktop(desktop, security)
            finally:
                user32.SetProcessWindowStation(own)

    def desktop(self, name, security=None):
        self.stations.append((user32.CloseDesktop, user32.CreateDesktopW(
            name, None, None, 0, 0x02000000, security)))

    def person_desktop(self, name, logon):
        """A second desktop next to that of the person."""
        with attributes(f"D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;{logon})S:(ML;;NW;;;LW)") as found:
            self.desktop(name, found)

    def close_stations(self):
        while self.stations:
            close, raw = self.stations.pop()
            close(raw)

    def pipes(self):
        """Two pipes: (input of the program, our end), (output of the program, our end)."""
        source, sink = os.pipe()
        reader, writer = os.pipe()
        for end in (source, writer):
            os.set_inheritable(end, True)
        return (source, sink), (writer, reader)

    def launch(self, token, command, desktop, folder, environment=None):
        (source, sink), (writer, reader) = self.pipes()
        started = ProcessInformation()
        startup = StartupInfo(cb=ctypes.sizeof(StartupInfo), desktop=desktop, flags=0x101,
                              input=msvcrt.get_osfhandle(source),
                              output=msvcrt.get_osfhandle(writer),
                              errors=msvcrt.get_osfhandle(writer))
        block = "".join(f"{key}={value}\0" for key, value in sorted(
            self.environment(folder, environment).items(), key=lambda item: item[0].upper()))
        try:
            # Suspended, Unicode environment. Windows always adds a console here, the flags above
            # hide it. Only Python has one, the programs of the stand do without.
            advapi32.CreateProcessWithTokenW(
                token.raw, 0, None, ctypes.create_unicode_buffer(subprocess.list2cmdline(command)),
                0x404, ctypes.create_unicode_buffer(block), folder, ctypes.byref(startup),
                ctypes.byref(started))
        except BaseException:
            os.close(sink)
            os.close(reader)
            raise
        finally:
            os.close(source)
            os.close(writer)
        process = Process(started.process, started.pid, sink, reader)
        try:
            process.adopt()
            if kernel32.ResumeThread(started.thread) == D(-1).value:
                raise ctypes.WinError(ctypes.get_last_error())
        except BaseException:
            kernel32.TerminateProcess(started.process, 1)
            process.close()
            raise
        finally:
            kernel32.CloseHandle(started.thread)
        return process

    @staticmethod
    def environment(folder, more):
        """Only what a program needs. Nothing of the administrator who runs the stand."""
        kept = ("SystemRoot", "SystemDrive", "ComSpec", "PATHEXT", "NUMBER_OF_PROCESSORS",
                "PROCESSOR_ARCHITECTURE", "ProgramFiles", "ProgramData", "OS")
        system = os.environ["SystemRoot"]
        return {**{name: os.environ[name] for name in kept if name in os.environ},
                "PATH": f"{system}\\System32;{system}", "TEMP": folder, "TMP": folder,
                "PYTHONUTF8": "1", **(more or {})}

    def raised(self, helper, token):
        """The same sign-in at a high integrity level, which only the helper can give."""
        copy = token.copy()
        try:
            helper.start(str(os.getpid()), str(copy.raw))
        except BaseException:
            copy.close()
            raise
        return copy

    # The state of the computer

    @staticmethod
    def has_class(name):
        """Whether Windows has a runtime class of this name."""
        path = "SOFTWARE\\Microsoft\\WindowsRuntime\\ActivatableClassId\\" + name
        try:
            winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, path).Close()
        except FileNotFoundError:
            return False
        return True

    def facts(self):
        """Where an installation would show, as {what: value}, and what could not be read."""
        seen = Seen()
        for what, read in (("accounts", self.all_accounts), ("rights", self.all_rights)):
            try:
                seen.found.update(read())
            except OSError as error:
                seen.gaps[what] = str(error)
        machine = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\"
        self.services(seen)
        for hive, path, depth in (
                ("HKLM", self.PROFILES, 1),
                ("HKLM", r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall", 1),
                ("HKLM", r"SOFTWARE\Microsoft\Windows\CurrentVersion\Run", 0),
                ("HKLM", machine + r"Schedule\TaskCache\Tree", float("inf")),
                ("HKLM", machine + r"Winlogon\SpecialAccounts\UserList", 0),
                ("HKLM", r"SYSTEM\CurrentControlSet\Services\SharedAccess\Parameters"
                         r"\FirewallPolicy\FirewallRules", 0),
                ("HKU", "", 1)):
            self.registry(seen, hive, path, depth)
        people = "HKU\\S-1-5-21-", "HKU\\S-1-12-1-"  # Local, of a domain, of the cloud.
        for key in [key for key in seen.found
                    if key.startswith(people) and not key.endswith("_Classes")]:
            sid = key.removeprefix("HKU\\")  # What the access probe leaves if it is interrupted.
            try:
                seen.found.update({f"{key}\\Software\\{name}": value
                                   for name, value in self.keys(sid, PROBE).items()})
            except FileNotFoundError:
                pass  # That person has just signed out, or has no settings of programs.
            except OSError as error:
                seen.gaps[f"{key}\\Software"] = str(error)
        seen.list(self, (os.environ["SystemDrive"] + "\\", self.users, self.service_users,
                         self.pictures, os.environ["ProgramFiles"], os.environ["ProgramData"],
                         os.environ["ProgramFiles(x86)"], os.environ["SystemRoot"]), self.kept)
        return seen

    @staticmethod
    def services(seen):
        """Every service, but no driver. Windows installs those by itself at any time."""
        path = r"SYSTEM\CurrentControlSet\Services"
        with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, path) as key:
            for name in [winreg.EnumKey(key, index)
                         for index in range(winreg.QueryInfoKey(key)[0])]:
                try:
                    with winreg.OpenKey(key, name) as service:
                        kind = winreg.QueryValueEx(service, "Type")[0]
                except FileNotFoundError:
                    kind = None  # Settings of a program, or gone again.
                except OSError as error:
                    seen.gaps[f"service {name}"] = str(error)
                    continue
                if kind is None or kind & 0xF == 0:
                    seen.found[f"service {name}"] = kind

    @staticmethod
    def registry(seen, hive, path, depth):
        """The names of the keys down to this depth, or with 0 the values of one key."""
        base = {"HKLM": winreg.HKEY_LOCAL_MACHINE, "HKU": winreg.HKEY_USERS}[hive]
        waiting = [(path, 0)]
        while waiting:
            name, level = waiting.pop()
            try:
                with winreg.OpenKey(base, name) as key:
                    keys, values, _ = winreg.QueryInfoKey(key)
                    if depth == 0:
                        for index in range(values):
                            what, value, _ = winreg.EnumValue(key, index)
                            seen.found[f"{hive}\\{name}: {what}"] = str(value)
                    else:
                        for index in range(keys):
                            below = f"{name}\\{winreg.EnumKey(key, index)}".lstrip("\\")
                            seen.found[f"{hive}\\{below}"] = None
                            if level + 1 < depth:
                                waiting.append((below, level + 1))
            except FileNotFoundError:
                pass  # A key that is not there holds nothing.
            except OSError as error:
                seen.gaps[f"{hive}\\{name}"] = str(error)

    @staticmethod
    def names_of(call, *arguments):
        """All names from one of the listing functions, which start each entry with a name."""
        data, count, total = P(), D(), D()
        call(*arguments, ctypes.byref(data), D(-1).value, ctypes.byref(count),
             ctypes.byref(total), None)
        try:
            return list((w.LPWSTR * count.value).from_address(data.value)) if count.value else []
        finally:
            netapi32.NetApiBufferFree(data)

    def all_accounts(self):
        found = {}
        for name in self.names_of(netapi32.NetUserEnum, None, 0, 0):
            found[f"user {name}"] = (self.account(name) or {}).get("sid")
        for group in self.names_of(netapi32.NetLocalGroupEnum, None, 0):
            data, count, total = P(), D(), D()
            netapi32.NetLocalGroupGetMembers(None, group, 0, ctypes.byref(data), D(-1).value,
                                             ctypes.byref(count), ctypes.byref(total), None)
            try:
                members = (P * count.value).from_address(data.value) if count.value else ()
                found[f"members of {group}"] = sorted(sid_text(sid) for sid in members)
            finally:
                netapi32.NetApiBufferFree(data)
        return found

    @staticmethod
    def all_rights():
        """The rights that the security policy gives to accounts."""
        def check(status):
            if status:
                raise ctypes.WinError(advapi32.LsaNtStatusToWinError(status))
        policy, options = P(), (ctypes.c_uint64 * 6)(48)
        check(advapi32.LsaOpenPolicy(None, options, 0x801, ctypes.byref(policy)))
        try:
            data, count, found = P(), w.ULONG(), {}
            check(advapi32.LsaEnumerateAccountsWithUserRight(policy, None, ctypes.byref(data),
                                                             ctypes.byref(count)))
            try:
                for sid in (P * count.value).from_address(data.value):
                    rights, number = P(), w.ULONG()
                    check(advapi32.LsaEnumerateAccountRights(policy, sid, ctypes.byref(rights),
                                                             ctypes.byref(number)))
                    try:
                        found[f"rights of {sid_text(sid)}"] = sorted(
                            ctypes.wstring_at(right.buffer, right.length // 2) for right in
                            (LsaString * number.value).from_address(rights.value))
                    finally:
                        advapi32.LsaFreeMemory(rights)
            finally:
                advapi32.LsaFreeMemory(data)
            return found
        finally:
            advapi32.LsaClose(policy)


def elevated():
    token = P()
    advapi32.OpenProcessToken(kernel32.GetCurrentProcess(), 0x8, ctypes.byref(token))
    try:
        return bool(token_information(token, 20).raw[0])
    finally:
        kernel32.CloseHandle(token)
