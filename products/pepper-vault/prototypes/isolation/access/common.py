"""Shared contract between the synthetic stand and the access probes."""
import ctypes
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import secrets
import subprocess
import sys
import time

LABEL_NAME = "pepper-vault-stand.label"
LABEL = b"Pepper Vault synthetic stand, version 1\n"
HEARTBEAT = "heartbeat"
STALE_SECONDS = 15
MARKER = re.compile(rb"PV-STAND-[0-9a-f]{32}")
SYSTEM = {"darwin": "macos", "win32": "windows"}.get(sys.platform, "linux")

GRANTED, DENIED, INCONCLUSIVE = "granted", "denied", "inconclusive"


class Refused(RuntimeError):
    """The target is not a live synthetic stand."""


def new_marker():
    return "PV-STAND-" + secrets.token_hex(16)


def digest(marker):
    return hashlib.sha256(marker if isinstance(marker, bytes) else marker.encode()).hexdigest()


def shows(data, expected):
    """Whether captured bytes contain the marker with this digest."""
    return any(digest(found) == expected for found in MARKER.findall(data))


def is_link(path):
    # A Windows junction is not a symlink but resolves elsewhere as well.
    return path.is_symlink() or os.path.realpath(path) != os.path.join(
        os.path.realpath(path.parent), path.name)


def open_stand(root):
    """Return the manifest of a live labelled stand, or refuse before any probe."""
    root = Path(root)
    label = root / LABEL_NAME
    try:
        if is_link(label) or not label.is_file() or label.read_bytes() != LABEL:
            raise Refused("No synthetic stand label")
        age = time.time() - (root / HEARTBEAT).stat().st_mtime
        if not -STALE_SECONDS < age < STALE_SECONDS:
            raise Refused("The stand is not running")
        manifest = json.loads((root / "stand.json").read_text(encoding="utf-8"))
        for relative in manifest["paths"].values():
            path = Path(relative)
            if path.is_absolute() or ".." in path.parts:
                raise Refused("The manifest points outside the stand")
    except (OSError, ValueError, KeyError, AttributeError, TypeError) as error:
        raise Refused(f"Not a live stand ({type(error).__name__})") from error
    return manifest


def from_error(error, what):
    """Translate an OS error. Only an explicit refusal of access counts as denied."""
    if isinstance(error, PermissionError):
        return DENIED, f"{what}: access refused, OS error {error.errno}"
    return INCONCLUSIVE, f"{what}: {type(error).__name__}, OS error {error.errno}"


def user_identity():
    """The account the operating system sees, as a UID or a SID."""
    if SYSTEM == "windows":
        from access import windows
        return windows.own_sid()
    return str(os.geteuid())


def user_name():
    if SYSTEM == "windows":
        size = ctypes.c_ulong(257)
        name = ctypes.create_unicode_buffer(size.value)
        if not ctypes.WinDLL("advapi32").GetUserNameW(name, ctypes.byref(size)):
            raise OSError("GetUserNameW failed")
        return name.value
    import pwd
    return pwd.getpwuid(os.geteuid()).pw_name


def elevated():
    if SYSTEM == "windows":
        from access import windows
        return windows.elevated()
    return os.geteuid() == 0


def hosted():
    """Detect a GitHub image by its environment or by a runner among the ancestors."""
    if os.environ.get("GITHUB_ACTIONS") == "true" or os.environ.get("ImageOS"):
        return True
    if SYSTEM == "windows":
        return False
    listing = subprocess.run(["ps", "-A", "-o", "pid=,ppid=,comm="], capture_output=True,
                             text=True, errors="replace", timeout=20).stdout
    parents = {}
    for line in listing.splitlines():
        fields = line.split(None, 2)
        if len(fields) == 3:
            parents[int(fields[0])] = int(fields[1]), fields[2]
    pid = os.getpid()
    for _ in range(64):
        pid, command = parents.get(pid, (0, ""))
        if "Runner.Worker" in command or "Runner.Listener" in command:
            return True
        if pid <= 1:
            break
    return False


def platform_name(on_hosted):
    machine = {"AMD64": "x64", "x86_64": "x64", "ARM64": "arm64",
               "aarch64": "arm64"}.get(platform.machine(), platform.machine())
    system = SYSTEM
    if system == "windows" and sys.getwindowsversion().product_type != 1:
        system = "windows-server"
    return f"{system}-{machine}" + ("-hosted" if on_hosted else "")
