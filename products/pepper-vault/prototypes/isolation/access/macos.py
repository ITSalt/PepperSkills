"""macOS calls for the stand and the probes. None of them opens a permission prompt."""
import ctypes
import subprocess

FRAMEWORKS = "/System/Library/Frameworks/"
F19 = 0x50


def graphics():
    library = ctypes.CDLL(FRAMEWORKS + "CoreGraphics.framework/CoreGraphics")
    library.CGPreflightScreenCaptureAccess.restype = ctypes.c_bool
    library.CGPreflightPostEventAccess.restype = ctypes.c_bool
    library.CGEventCreateKeyboardEvent.restype = ctypes.c_void_p
    library.CGEventCreateKeyboardEvent.argtypes = [ctypes.c_void_p, ctypes.c_uint16, ctypes.c_bool]
    library.CGEventPostToPid.restype = None
    library.CGEventPostToPid.argtypes = [ctypes.c_int, ctypes.c_void_p]
    return library


def may_capture_screen():
    return graphics().CGPreflightScreenCaptureAccess()


def may_post_events():
    return graphics().CGPreflightPostEventAccess()


def post_key(pid):
    """Send the F19 test key to one process, never to the session."""
    library = graphics()
    foundation = ctypes.CDLL(FRAMEWORKS + "CoreFoundation.framework/CoreFoundation")
    foundation.CFRelease.argtypes = [ctypes.c_void_p]
    for down in (True, False):
        event = library.CGEventCreateKeyboardEvent(None, F19, down)
        if not event:
            raise OSError(0, "CGEventCreateKeyboardEvent failed")
        library.CGEventPostToPid(pid, event)
        foundation.CFRelease(event)


def request_task(pid, name):
    """Ask for a task port and drop it. Returns None if granted, else the refusal."""
    system = ctypes.CDLL(None, use_errno=True)
    function = getattr(system, name, None)
    if function is None:
        return "not provided by this macOS version"
    function.argtypes = [ctypes.c_uint, ctypes.c_int, ctypes.POINTER(ctypes.c_uint)]
    function.restype = ctypes.c_int
    own = ctypes.c_uint.in_dll(system, "mach_task_self_").value
    port = ctypes.c_uint(0)
    code = function(own, pid, ctypes.byref(port))
    if code == 0:
        system.mach_port_deallocate.argtypes = [ctypes.c_uint, ctypes.c_uint]
        system.mach_port_deallocate(own, port.value)
        return None
    # task_read_for_pid is a BSD system call: it returns -1 and sets errno.
    return f"refused, OS error {ctypes.get_errno()}" if code == -1 else f"refused, Mach code {code}"


def pasteboard(selector, result=ctypes.c_long):
    ctypes.CDLL(FRAMEWORKS + "AppKit.framework/AppKit")
    objc = ctypes.CDLL("/usr/lib/libobjc.A.dylib")
    objc.objc_getClass.restype = objc.sel_registerName.restype = ctypes.c_void_p
    objc.objc_getClass.argtypes = objc.sel_registerName.argtypes = [ctypes.c_char_p]

    def send(target, name, kind):
        call = ctypes.CFUNCTYPE(kind, ctypes.c_void_p, ctypes.c_void_p)(("objc_msgSend", objc))
        return call(target, objc.sel_registerName(name))

    board = send(objc.objc_getClass(b"NSPasteboard"), b"generalPasteboard", ctypes.c_void_p)
    if not board:
        raise OSError(0, "No general pasteboard")
    value = send(board, selector, result)
    if selector == b"types":
        return send(value, b"count", ctypes.c_ulong) if value else 0
    return value


def clipboard_sequence():
    return pasteboard(b"changeCount")


def clipboard_empty():
    return pasteboard(b"types", ctypes.c_void_p) == 0


def clipboard_clear():
    pasteboard(b"clearContents")


def clipboard_set(text):
    subprocess.run(["/usr/bin/pbcopy"], input=text.encode(), check=True, timeout=20)


def clipboard_get():
    return subprocess.run(["/usr/bin/pbpaste"], capture_output=True, check=True,
                          timeout=20).stdout.decode(errors="replace")


def security(*arguments, timeout=20):
    return subprocess.run(["/usr/bin/security", *arguments], capture_output=True,
                          stdin=subprocess.DEVNULL, timeout=timeout)
