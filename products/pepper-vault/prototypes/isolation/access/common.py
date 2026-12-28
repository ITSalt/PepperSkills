"""Shared contract between the synthetic stand and the access probes."""
import ctypes
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import secrets
import socket
import subprocess
import sys
import time

LABEL_NAME = "pepper-vault-stand.label"
LABEL = b"Pepper Vault synthetic stand, version 1\n"
HEARTBEAT = "heartbeat"
STATUS = "status.log"
STALE_SECONDS = 15
MARKER = re.compile(rb"PV-STAND-[0-9a-f]{32}")
SYSTEM = {"darwin": "macos", "win32": "windows"}.get(sys.platform, "linux")

GRANTED, DENIED, INCONCLUSIVE = "granted", "denied", "inconclusive"


class Refused(RuntimeError):
    """The target is not a live synthetic stand."""


class Unavailable(RuntimeError):
    """A fixture that cannot be set up here. The message is the reason for BLOCKED."""


class HelperFailed(RuntimeError):
    """The signed macOS helper failed instead of asking the OS, so there is no answer."""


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


def last_status(root):
    """Return the owner's newest complete round of fixture checks as (number, results)."""
    lines = (Path(root) / STATUS).read_bytes().split(b"\n")[:-1]
    if not lines:
        return 0, {}
    value = json.loads(lines[-1])
    return value["round"], value["fixtures"]


def ask_channel(root, manifest):
    """Connect to the vault channel and return the identity the server saw."""
    if SYSTEM == "windows":
        from access import windows
        reply = windows.pipe_ask(manifest["process"]["pipe"])
    else:
        with socket.socket(socket.AF_UNIX) as client:
            client.settimeout(10)
            client.connect(str(Path(root) / manifest["paths"]["socket"]))
            client.sendall(b"who\n")
            reply = client.recv(512)
    return json.loads(reply)["client"]


def from_error(error, what):
    """Translate an OS error. Only an explicit refusal of access counts as denied."""
    # Windows reports sharing and lock conflicts as PermissionError too.
    if isinstance(error, PermissionError) and getattr(error, "winerror", None) not in (32, 33):
        return DENIED, f"{what}: access refused, OS error {error.errno}"
    return INCONCLUSIVE, f"{what}: {type(error).__name__}, OS error {error.errno}"


def port_outcome(answer):
    """Translate the answer of the macOS helper. None means that the helper itself failed."""
    if answer == "granted":
        return GRANTED
    if answer.startswith("refused, "):
        return DENIED
    return INCONCLUSIVE if answer.startswith("no answer") else None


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


def runner_ancestor():
    """Look for an Actions runner among the ancestors, for example below sudo.

    Ancestors that cannot be listed do not rule a runner out.
    """
    if SYSTEM == "windows":
        return False
    try:
        listing = subprocess.run(["ps", "-A", "-o", "pid=,ppid=,comm="], capture_output=True,
                                 text=True, errors="replace", timeout=20).stdout
    except (OSError, subprocess.SubprocessError):
        return True
    parents = {}
    for line in listing.splitlines():
        fields = line.split(None, 2)
        if len(fields) == 3:
            parents[int(fields[0])] = int(fields[1]), fields[2]
    pid = os.getpid()
    for _ in range(64):
        if pid not in parents:
            return True
        pid, command = parents[pid]
        if "Runner.Worker" in command or "Runner.Listener" in command:
            return True
        if pid <= 1:
            break
    return False


def runner():
    """Return github-hosted, self-hosted, unknown for an unidentified runner, or None."""
    actions = os.environ.get("GITHUB_ACTIONS") == "true"
    declared = os.environ.get("RUNNER_ENVIRONMENT")
    if actions and declared in ("github-hosted", "self-hosted"):
        return declared
    return "unknown" if actions or os.environ.get("ImageOS") or runner_ancestor() else None


def disposable():
    """Only a runner that GitHub discards afterwards. A self-hosted one is someone's machine."""
    return runner() == "github-hosted"


def platform_name(kind):
    machine = {"AMD64": "x64", "x86_64": "x64", "ARM64": "arm64",
               "aarch64": "arm64"}.get(platform.machine(), platform.machine())
    system = SYSTEM
    if system == "windows" and sys.getwindowsversion().product_type != 1:
        system = "windows-server"
    return f"{system}-{machine}" + (
        {"github-hosted": "-hosted", "self-hosted": "-self-hosted", "unknown": "-runner"}
        .get(kind, ""))
