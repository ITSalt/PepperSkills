"""macOS calls for the stand and the probes. They avoid calls that ask a person."""
import ctypes
import subprocess

from access import common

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
    text = answer.stdout + answer.stderr
    if b"enabled" not in text and b"disabled" not in text:
        raise common.Unavailable("macOS did not tell whether developer mode is on")
    return b"enabled" in text


def request_task(helper, pid, kind):
    """Ask for a task port through the signed helper, which drops it at once.

    The answer starts with granted, refused, no answer or failed.
    """
    try:
        answer = subprocess.run([str(helper), kind, str(pid)], capture_output=True, text=True,
                                stdin=subprocess.DEVNULL, timeout=20)
    except subprocess.TimeoutExpired:  # The helper has been stopped.
        return "no answer in 20 seconds, macOS may be waiting for a person"
    except OSError as error:
        return f"failed: the helper did not start, OS error {error.errno}"
    return answer.stdout.strip() if answer.returncode == 0 else f"failed: {answer.stderr.strip()}"


class Pasteboard:
    """The general pasteboard, through the Objective-C runtime."""

    def __init__(self):
        ctypes.CDLL(FRAMEWORKS + "AppKit.framework/AppKit")
        self.objc = ctypes.CDLL("/usr/lib/libobjc.A.dylib")
        self.objc.objc_getClass.restype = self.objc.sel_registerName.restype = ctypes.c_void_p
        self.objc.objc_getClass.argtypes = [ctypes.c_char_p]
        self.objc.sel_registerName.argtypes = [ctypes.c_char_p]
        self.board = self.send(self.objc.objc_getClass(b"NSPasteboard"), b"generalPasteboard",
                               ctypes.c_void_p)
        if not self.board:
            raise OSError(0, "No general pasteboard")

    def send(self, target, selector, result, *arguments):
        """Call a method. Each argument is a pair of its C type and value."""
        kinds = [kind for kind, _ in arguments]
        call = ctypes.CFUNCTYPE(result, ctypes.c_void_p, ctypes.c_void_p, *kinds)(
            ("objc_msgSend", self.objc))
        return call(target, self.objc.sel_registerName(selector),
                    *(value for _, value in arguments))

    def string(self, text):
        return self.send(self.objc.objc_getClass(b"NSString"), b"stringWithUTF8String:",
                         ctypes.c_void_p, (ctypes.c_char_p, text.encode()))

    def sequence(self):
        return self.send(self.board, b"changeCount", ctypes.c_long)

    def take(self):
        """Empty the pasteboard and return the change count of this very step."""
        return self.send(self.board, b"clearContents", ctypes.c_long)

    def store(self, text):
        """Return whether the text was stored. It is not once another program took over."""
        return self.send(self.board, b"setString:forType:", ctypes.c_bool,
                         (ctypes.c_void_p, self.string(text)),
                         (ctypes.c_void_p, self.string("public.utf8-plain-text")))


def clipboard_sequence():
    return Pasteboard().sequence()


def clipboard_put(text, token, replace):
    """Store the text and return its change count. Only for a machine that is discarded.

    macOS cannot hold the pasteboard, so a copy made between a look and a write would be
    lost. For the same reason nothing here ever clears it afterwards.
    """
    if not replace:
        raise common.Unavailable("macOS cannot check and write the clipboard in one step, so the "
                                 "stand leaves the clipboard of a personal Mac alone")
    board = Pasteboard()
    sequence = board.take()
    if not board.store(text) or board.sequence() != sequence:
        raise common.Unavailable("the clipboard changed right after the stand wrote to it")
    return sequence


def clipboard_clear(token):
    """Leave the content. macOS cannot prove that it is still the stand's when clearing."""


def clipboard_read(sequence):
    """Return the text, or None when the content is no longer the stand's."""
    if clipboard_sequence() != sequence:
        return None
    text = subprocess.run(["/usr/bin/pbpaste"], capture_output=True, check=True,
                          timeout=20).stdout.decode(errors="replace")
    return text if clipboard_sequence() == sequence else None


def security(*arguments, timeout=20):
    return subprocess.run(["/usr/bin/security", *arguments], capture_output=True,
                          stdin=subprocess.DEVNULL, timeout=timeout)
