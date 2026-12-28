"""Win32 calls for the stand and the probes. Every handle is closed at once."""
import contextlib
import ctypes
from ctypes import wintypes as w
import os
import time

from access import clipboard

kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
advapi32 = ctypes.WinDLL("advapi32", use_last_error=True)
user32 = ctypes.WinDLL("user32", use_last_error=True)
gdi32 = ctypes.WinDLL("gdi32", use_last_error=True)
ntdll = ctypes.WinDLL("ntdll")

INVALID = ctypes.c_void_p(-1).value
READ_CONTROL_SHARE = 7
OPEN_EXISTING = 3
BACKUP_SEMANTICS = 0x02000000
FILE_ADD_FILE = 0x2          # The same bit is FILE_WRITE_DATA for a regular file.
PROCESS_QUERY_LIMITED = 0x1000
PROCESS_READ = 0x0010 | 0x0400                                # VM_READ, QUERY_INFORMATION
PROCESS_DEBUG = PROCESS_READ | 0x0002 | 0x0008 | 0x0020 | 0x0040 | 0x0800
# CREATE_THREAD, VM_OPERATION, VM_WRITE, DUP_HANDLE, SUSPEND_RESUME
WM_CLOSE, WM_DESTROY, WM_KEYDOWN, VK_F24 = 0x10, 0x02, 0x0100, 0x87
WNDPROC = ctypes.WINFUNCTYPE(ctypes.c_ssize_t, w.HWND, w.UINT, w.WPARAM, w.LPARAM)


class Credential(ctypes.Structure):
    _fields_ = [("Flags", w.DWORD), ("Type", w.DWORD), ("TargetName", w.LPWSTR),
                ("Comment", w.LPWSTR), ("LastWritten", w.FILETIME),
                ("CredentialBlobSize", w.DWORD), ("CredentialBlob", ctypes.c_void_p),
                ("Persist", w.DWORD), ("AttributeCount", w.DWORD),
                ("Attributes", ctypes.c_void_p), ("TargetAlias", w.LPWSTR),
                ("UserName", w.LPWSTR)]


class UnicodeString(ctypes.Structure):
    _fields_ = [("Length", w.USHORT), ("MaximumLength", w.USHORT), ("Buffer", ctypes.c_void_p)]


class WindowClass(ctypes.Structure):
    _fields_ = [("style", w.UINT), ("lpfnWndProc", WNDPROC), ("cbClsExtra", ctypes.c_int),
                ("cbWndExtra", ctypes.c_int), ("hInstance", w.HINSTANCE), ("hIcon", w.HICON),
                ("hCursor", w.HANDLE), ("hbrBackground", w.HBRUSH),
                ("lpszMenuName", w.LPCWSTR), ("lpszClassName", w.LPCWSTR)]


def declare(library, name, result, *arguments):
    function = getattr(library, name)
    function.restype, function.argtypes = result, arguments


P = ctypes.c_void_p
for spec in (
    (kernel32, "CreateFileW", P, w.LPCWSTR, w.DWORD, w.DWORD, P, w.DWORD, w.DWORD, P),
    (kernel32, "CloseHandle", w.BOOL, P),
    (kernel32, "SetFileInformationByHandle", w.BOOL, P, ctypes.c_int, P, w.DWORD),
    (kernel32, "OpenProcess", P, w.DWORD, w.BOOL, w.DWORD),
    (kernel32, "GetCurrentProcess", P),
    (kernel32, "GetCurrentThread", P),
    (kernel32, "GetModuleHandleW", P, w.LPCWSTR),
    (kernel32, "LocalFree", P, P),
    (kernel32, "GlobalAlloc", P, w.UINT, ctypes.c_size_t),
    (kernel32, "GlobalLock", P, P),
    (kernel32, "GlobalUnlock", w.BOOL, P),
    (kernel32, "GlobalFree", P, P),
    (kernel32, "GlobalSize", ctypes.c_size_t, P),
    (kernel32, "CreateNamedPipeW", P, w.LPCWSTR, w.DWORD, w.DWORD, w.DWORD, w.DWORD, w.DWORD,
     w.DWORD, P),
    (kernel32, "ConnectNamedPipe", w.BOOL, P, P),
    (kernel32, "DisconnectNamedPipe", w.BOOL, P),
    (kernel32, "FlushFileBuffers", w.BOOL, P),
    (kernel32, "ReadFile", w.BOOL, P, P, w.DWORD, P, P),
    (kernel32, "WriteFile", w.BOOL, P, P, w.DWORD, P, P),
    (advapi32, "OpenProcessToken", w.BOOL, P, w.DWORD, P),
    (advapi32, "OpenThreadToken", w.BOOL, P, w.DWORD, w.BOOL, P),
    (advapi32, "GetTokenInformation", w.BOOL, P, ctypes.c_int, P, w.DWORD, P),
    (advapi32, "AdjustTokenPrivileges", w.BOOL, P, w.BOOL, P, w.DWORD, P, P),
    (advapi32, "ConvertSidToStringSidW", w.BOOL, P, P),
    (advapi32, "ImpersonateNamedPipeClient", w.BOOL, P),
    (advapi32, "RevertToSelf", w.BOOL),
    (advapi32, "CredWriteW", w.BOOL, P, w.DWORD),
    (advapi32, "CredReadW", w.BOOL, w.LPCWSTR, w.DWORD, w.DWORD, P),
    (advapi32, "CredDeleteW", w.BOOL, w.LPCWSTR, w.DWORD, w.DWORD),
    (advapi32, "CredFree", None, P),
    (user32, "OpenClipboard", w.BOOL, P),
    (user32, "CloseClipboard", w.BOOL),
    (user32, "EmptyClipboard", w.BOOL),
    (user32, "EnumClipboardFormats", w.UINT, w.UINT),
    (user32, "GetClipboardSequenceNumber", w.DWORD),
    (user32, "SetClipboardData", P, w.UINT, P),
    (user32, "GetClipboardData", P, w.UINT),
    (user32, "RegisterClipboardFormatW", w.UINT, w.LPCWSTR),
    (user32, "RegisterClassW", w.ATOM, P),
    (user32, "CreateWindowExW", P, w.DWORD, w.LPCWSTR, w.LPCWSTR, w.DWORD, ctypes.c_int,
     ctypes.c_int, ctypes.c_int, ctypes.c_int, P, P, P, P),
    (user32, "ShowWindow", w.BOOL, P, ctypes.c_int),
    (user32, "DefWindowProcW", ctypes.c_ssize_t, P, w.UINT, w.WPARAM, w.LPARAM),
    (user32, "DestroyWindow", w.BOOL, P),
    (user32, "PostQuitMessage", None, ctypes.c_int),
    (user32, "GetMessageW", ctypes.c_int, P, P, w.UINT, w.UINT),
    (user32, "DispatchMessageW", ctypes.c_ssize_t, P),
    (user32, "PostMessageW", w.BOOL, P, w.UINT, w.WPARAM, w.LPARAM),
    (user32, "GetWindowThreadProcessId", w.DWORD, P, P),
    (user32, "GetDC", P, P),
    (user32, "ReleaseDC", ctypes.c_int, P, P),
    (gdi32, "CreateCompatibleDC", P, P),
    (gdi32, "CreateCompatibleBitmap", P, P, ctypes.c_int, ctypes.c_int),
    (gdi32, "SelectObject", P, P, P),
    (gdi32, "BitBlt", w.BOOL, P, ctypes.c_int, ctypes.c_int, ctypes.c_int, ctypes.c_int, P,
     ctypes.c_int, ctypes.c_int, w.DWORD),
    (gdi32, "DeleteObject", w.BOOL, P),
    (gdi32, "DeleteDC", w.BOOL, P),
    (ntdll, "NtQueryInformationProcess", ctypes.c_long, P, ctypes.c_int, P, w.ULONG, P),
):
    declare(*spec)


def failure(code=None):
    return ctypes.WinError(ctypes.get_last_error() if code is None else code)


def token_information(token, kind):
    size = w.DWORD()
    advapi32.GetTokenInformation(token, kind, None, 0, ctypes.byref(size))
    data = ctypes.create_string_buffer(size.value)
    if not advapi32.GetTokenInformation(token, kind, data, size, ctypes.byref(size)):
        raise failure()
    return data


def token_sid(token):
    data = token_information(token, 1)  # TokenUser starts with a pointer to the SID.
    text = w.LPWSTR()
    if not advapi32.ConvertSidToStringSidW(P.from_buffer(data), ctypes.byref(text)):
        raise failure()
    try:
        return text.value
    finally:
        kernel32.LocalFree(ctypes.cast(text, P))


def with_own_token(read, access=0x8):  # TOKEN_QUERY
    token = P()
    if not advapi32.OpenProcessToken(kernel32.GetCurrentProcess(), access, ctypes.byref(token)):
        raise failure()
    try:
        return read(token)
    finally:
        kernel32.CloseHandle(token)


def own_sid():
    return with_own_token(token_sid)


def elevated():
    return with_own_token(lambda token: bool(token_information(token, 20).raw[0]))


def drop_privileges():
    """Disable privileges such as backup, restore and debug, which override access lists.

    Traverse checking (LUID 23) stays as every ordinary account has it.
    """
    def disable(token):
        data = token_information(token, 3)  # A count, then LUID and attributes per privilege.
        words = ctypes.cast(data, ctypes.POINTER(w.DWORD))
        for index in range(words[0]):
            if words[1 + index * 3] != 23:
                words[3 + index * 3] = 0
        if not advapi32.AdjustTokenPrivileges(token, False, data, 0, None, None):
            raise failure()
        if ctypes.get_last_error():  # Success may still report privileges left unchanged.
            raise failure()
    with_own_token(disable, 0x28)  # TOKEN_QUERY, TOKEN_ADJUST_PRIVILEGES


def request_file(path, access):
    """Ask for an access right to an existing file or directory and drop the handle."""
    handle = kernel32.CreateFileW(str(path), access, READ_CONTROL_SHARE, None, OPEN_EXISTING,
                                  BACKUP_SEMANTICS, None)
    if handle == INVALID:
        raise failure()
    kernel32.CloseHandle(handle)


def open_object(path, remove=False, alone=False):
    """Open a file, a directory or a link itself and return a descriptor.

    With `remove` it can be read and deleted. With `alone` nobody else can have it open, so
    nobody can write to it, move it or replace it until the descriptor is closed.
    """
    import msvcrt
    access = 0x80000000 | 0x00010000 if remove else 0x80  # GENERIC_READ, DELETE or attributes
    for attempt in range(20):
        handle = kernel32.CreateFileW(path, access, 0 if alone else READ_CONTROL_SHARE, None,
                                      OPEN_EXISTING, BACKUP_SEMANTICS | 0x00200000, None)
        if handle != INVALID:
            break
        if ctypes.get_last_error() != 32 or attempt == 19:  # A scanner lets go of it soon.
            raise failure()
        time.sleep(0.1)
    try:
        return msvcrt.open_osfhandle(handle, os.O_RDONLY | os.O_BINARY)
    except OSError:
        kernel32.CloseHandle(handle)
        raise


def remove_object(descriptor):
    """Delete the opened object itself, whatever its name is now. A directory must be empty."""
    import msvcrt
    delete = ctypes.c_ubyte(1)  # FILE_DISPOSITION_INFO
    if not kernel32.SetFileInformationByHandle(msvcrt.get_osfhandle(descriptor), 4,
                                               ctypes.byref(delete), 1):
        raise failure()


def request_process(pid, access):
    handle = kernel32.OpenProcess(access, False, pid)
    if not handle:
        raise failure()
    kernel32.CloseHandle(handle)


def command_line(pid):
    """The kernel returns the command line itself. No process memory is read."""
    handle = kernel32.OpenProcess(PROCESS_QUERY_LIMITED, False, pid)
    if not handle:
        raise failure()
    try:
        data = ctypes.create_string_buffer(65536)
        status = ntdll.NtQueryInformationProcess(handle, 60, data, len(data), None)
        if status:
            raise OSError(status & 0xFFFFFFFF, "NtQueryInformationProcess failed")
        text = UnicodeString.from_buffer(data)
        return ctypes.wstring_at(text.Buffer, text.Length // 2)
    finally:
        kernel32.CloseHandle(handle)


def credential_write(target, value):
    blob = ctypes.create_string_buffer(value.encode(), len(value))
    record = Credential(Type=1, TargetName=target, CredentialBlobSize=len(value),
                        CredentialBlob=ctypes.cast(blob, P), Persist=1, UserName="synthetic")
    if not advapi32.CredWriteW(ctypes.byref(record), 0):
        raise failure()


def credential_read(target):
    record = ctypes.POINTER(Credential)()
    if not advapi32.CredReadW(target, 1, 0, ctypes.byref(record)):
        raise failure()
    try:
        return ctypes.string_at(record.contents.CredentialBlob, record.contents.CredentialBlobSize)
    finally:
        advapi32.CredFree(ctypes.cast(record, P))


def credential_delete(target):
    if not advapi32.CredDeleteW(target, 1, 0):
        raise failure()


class ClipboardBusy(OSError):
    """Another program holds the clipboard open. The system reports it as access denied."""


def unlock(memory):
    """Unlock global memory. Zero is the normal answer and also the sign of a failure."""
    ctypes.set_last_error(0)
    if not kernel32.GlobalUnlock(memory) and ctypes.get_last_error():
        raise failure()


class Clipboard:
    """The primitives behind access.clipboard."""

    def __init__(self):
        self.kinds = {"text": 13, "token": user32.RegisterClipboardFormatW("PepperVaultStand")}
        if not self.kinds["token"]:
            raise failure()

    @staticmethod
    @contextlib.contextmanager
    def held():
        for _ in range(20):
            if user32.OpenClipboard(None):
                break
            time.sleep(0.1)
        else:
            raise ClipboardBusy(16, "The clipboard cannot be opened")
        try:
            yield
        finally:
            closed = user32.CloseClipboard()
        if not closed:
            raise failure()

    @staticmethod
    def sequence():
        number = user32.GetClipboardSequenceNumber()
        if not number:  # Not a number but the sign that this session has no access.
            raise OSError(6, "The clipboard has no sequence number for this session")
        return number

    @staticmethod
    def formats():
        """List the formats. A failed call and the end of the list both return zero.

        Only the last error tells them apart, so it is cleared before each call.
        """
        found, kind = [], 0
        while True:
            ctypes.set_last_error(0)
            kind = user32.EnumClipboardFormats(kind)
            if not kind:
                if ctypes.get_last_error():
                    raise failure()
                return found
            found.append(kind)

    @staticmethod
    def empty():
        if not user32.EmptyClipboard():
            raise failure()

    def store(self, kind, data):
        memory = kernel32.GlobalAlloc(2, len(data))
        if not memory:
            raise failure()
        try:
            address = kernel32.GlobalLock(memory)
            if not address:
                raise failure()
            ctypes.memmove(address, data, len(data))
            unlock(memory)
            if not user32.SetClipboardData(self.kinds[kind], memory):
                raise failure()
        except OSError:
            # On success the system owns the memory. A failure to free it changes nothing: the
            # operation ends here either way.
            kernel32.GlobalFree(memory)
            raise

    def load(self, kind):
        if self.kinds[kind] not in self.formats():
            return None
        memory = user32.GetClipboardData(self.kinds[kind])
        if not memory:
            raise failure()
        address = kernel32.GlobalLock(memory)
        if not address:
            raise failure()
        try:
            size = kernel32.GlobalSize(memory)
            if not size:
                raise failure()
            data = ctypes.string_at(address, size)
        finally:
            unlock(memory)
        # The allocation may be larger than the data that was stored.
        return data if kind == "text" else data.rstrip(b"\0")


def clipboard_sequence():
    return Clipboard.sequence()


def clipboard_put(text, token, replace):
    return clipboard.put(Clipboard(), text, token, replace)


def clipboard_clear(token):
    clipboard.clear(Clipboard(), token)


def clipboard_read(sequence):
    text = clipboard.read(Clipboard(), sequence)
    return text if text is None else text.split("\0")[0]


def pipe_create(name):
    handle = kernel32.CreateNamedPipeW(name, 0x3 | 0x00080000, 0x8, 1, 512, 512, 0, None)
    if handle == INVALID:
        raise failure()
    return handle


def pipe_serve(handle, answer):
    """Identify each client from its token, then reply with that identity."""
    while True:
        if not kernel32.ConnectNamedPipe(handle, None) and ctypes.get_last_error() != 535:
            if ctypes.get_last_error() != 232:  # 232: the client has already gone.
                raise failure()
        else:
            data, count = ctypes.create_string_buffer(8), w.DWORD()
            if kernel32.ReadFile(handle, data, 8, ctypes.byref(count), None):
                reply = answer(pipe_client_sid(handle))
                kernel32.WriteFile(handle, reply, len(reply), ctypes.byref(count), None)
                kernel32.FlushFileBuffers(handle)
        kernel32.DisconnectNamedPipe(handle)


def pipe_client_sid(handle):
    if not advapi32.ImpersonateNamedPipeClient(handle):
        return None
    token = P()
    try:
        if not advapi32.OpenThreadToken(kernel32.GetCurrentThread(), 8, True,
                                        ctypes.byref(token)):
            return None
    finally:
        if not advapi32.RevertToSelf():
            raise failure()
    try:
        return token_sid(token)
    finally:
        kernel32.CloseHandle(token)


def pipe_ask(name):
    for _ in range(50):
        # SECURITY_SQOS_PRESENT with SECURITY_IDENTIFICATION: the server learns only who we are.
        handle = kernel32.CreateFileW(name, 0xC0000000, 0, None, OPEN_EXISTING, 0x00110000, None)
        if handle != INVALID:
            break
        if ctypes.get_last_error() != 231:  # ERROR_PIPE_BUSY: another client is being served.
            raise failure()
        time.sleep(0.1)
    else:
        raise OSError(16, "The channel stayed busy")
    try:
        data, count = ctypes.create_string_buffer(512), w.DWORD()
        if not kernel32.WriteFile(handle, b"who\n", 4, ctypes.byref(count), None) or \
                not kernel32.ReadFile(handle, data, 512, ctypes.byref(count), None):
            raise failure()
        return data.raw[:count.value]
    finally:
        kernel32.CloseHandle(handle)


def window_run(on_event, on_ready):
    """Show a window that counts only the F24 test key. Return when it is closed."""
    def procedure(hwnd, message, wparam, lparam):
        if message == WM_KEYDOWN and wparam == VK_F24:
            on_event()
            return 0
        if message == WM_DESTROY:
            user32.PostQuitMessage(0)
            return 0
        return user32.DefWindowProcW(hwnd, message, wparam, lparam)

    callback = WNDPROC(procedure)
    instance = kernel32.GetModuleHandleW(None)
    kind = WindowClass(lpfnWndProc=callback, hInstance=instance, lpszClassName="PepperVaultStand")
    if not user32.RegisterClassW(ctypes.byref(kind)):
        raise failure()
    hwnd = user32.CreateWindowExW(0, "PepperVaultStand", "Pepper Vault synthetic stand",
                                  0x00CF0000, 40, 40, 320, 120, None, None, instance, None)
    if not hwnd:
        raise failure()
    user32.ShowWindow(hwnd, 4)  # Without taking the focus.
    on_ready(hwnd)
    message = w.MSG()
    while user32.GetMessageW(ctypes.byref(message), None, 0, 0) > 0:
        user32.DispatchMessageW(ctypes.byref(message))


def window_close(hwnd):
    user32.PostMessageW(hwnd, WM_CLOSE, 0, 0)


def window_post(hwnd):
    if not user32.PostMessageW(hwnd, WM_KEYDOWN, VK_F24, 1):
        raise failure()


def window_owner(hwnd):
    """PID that owns the window, or 0 when this session cannot see it."""
    pid = w.DWORD()
    user32.GetWindowThreadProcessId(hwnd, ctypes.byref(pid))
    return pid.value


def window_pixel(hwnd):
    """Copy one pixel of the stand window into a bitmap that is dropped unread."""
    source = user32.GetDC(hwnd)
    if not source:
        raise failure()
    target = gdi32.CreateCompatibleDC(source)
    bitmap = gdi32.CreateCompatibleBitmap(source, 1, 1)
    previous = gdi32.SelectObject(target, bitmap)
    try:
        if not gdi32.BitBlt(target, 0, 0, 1, 1, source, 0, 0, 0x00CC0020):
            raise failure()
    finally:
        gdi32.SelectObject(target, previous)
        gdi32.DeleteObject(bitmap)
        gdi32.DeleteDC(target)
        user32.ReleaseDC(hwnd, source)
