"""macOS calls for the stand and the probes. They avoid calls that ask a person."""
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


def developer_mode():
    """With developer mode off, a task port request would ask a person for a password."""
    answer = subprocess.run(["/usr/sbin/DevToolsSecurity", "-status"], capture_output=True,
                            stdin=subprocess.DEVNULL, timeout=20)
    return b"enabled" in answer.stdout + answer.stderr


def request_task(helper, pid, kind):
    """Ask for a task port through the signed helper, which drops it at once."""
    try:
        answer = subprocess.run([str(helper), kind, str(pid)], capture_output=True, text=True,
                                stdin=subprocess.DEVNULL, timeout=20)
    except subprocess.TimeoutExpired:  # The helper has been stopped.
        return "no answer in 20 seconds, macOS may be waiting for a person"
    return answer.stdout.strip() if answer.returncode == 0 else f"failed: {answer.stderr.strip()}"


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


def clipboard_clear(sequence):
    if clipboard_sequence() == sequence:
        pasteboard(b"clearContents")


def clipboard_set(text, replace):
    """Store the text. Unless told to replace, leave an occupied clipboard alone."""
    if not replace and not clipboard_empty():
        return False
    subprocess.run(["/usr/bin/pbcopy"], input=text.encode(), check=True, timeout=20)
    return True


def clipboard_get():
    return subprocess.run(["/usr/bin/pbpaste"], capture_output=True, check=True,
                          timeout=20).stdout.decode(errors="replace")


def security(*arguments, timeout=20):
    return subprocess.run(["/usr/bin/security", *arguments], capture_output=True,
                          stdin=subprocess.DEVNULL, timeout=timeout)
