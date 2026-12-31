"""Install an isolated fixture on a disposable GitHub Linux runner only."""
import os
from pathlib import Path
import pwd
import subprocess
import sys

from ssh_client import encode, registration

ROOT = Path("/var/lib/pv-receiver-test")
ACCOUNT = "pvtestsvc"
LIVE = ROOT / "volume" / "managed" / "service.env"
PRIVATE = ROOT / "private"
SHELL = ROOT / "receiver-ssh"
KEYS = ("first", "second")
SSHD_DIR = Path("/run/sshd")


def require_runner():
    if (os.geteuid() != 0 or os.environ.get("GITHUB_ACTIONS") != "true"
            or os.environ.get("RUNNER_ENVIRONMENT") != "github-hosted"):
        raise SystemExit("requires disposable hosted Linux runner")


def run(*args):
    subprocess.run(args, check=True, timeout=30, stdout=subprocess.DEVNULL)


def public(name):
    return " ".join((PRIVATE / (name + ".pub")).read_text().split()[:2])


def install(binary, port, writable=True):
    require_runner()
    try:
        pwd.getpwnam(ACCOUNT)
    except KeyError:
        pass
    else:
        raise FileExistsError("test account exists")
    ROOT.mkdir(mode=0o755)
    (ROOT / "fixture").touch()
    PRIVATE.mkdir(mode=0o700)
    if not SSHD_DIR.exists():
        SSHD_DIR.mkdir(mode=0o755)
        (ROOT / "created-sshd-dir").touch()
    run("install", "-m", "0755", binary, SHELL)
    # No password login, regular shell, home initialization or user group.
    run("useradd", "--system", "--no-create-home", "--no-log-init", "--no-user-group",
        "--gid", "nogroup", "--home-dir", ROOT, "--shell", SHELL, "--password", "*", ACCOUNT)
    (ROOT / "volume").mkdir()
    run("mount", "-t", "tmpfs", "-o", "size=1M,nodev,nosuid,noexec",
        "tmpfs", ROOT / "volume")
    for directory in (ROOT / "state", ROOT / "state/journal", LIVE.parent):
        mode = "0500" if directory == LIVE.parent and not writable else "0700"
        run("install", "-d", "-o", ACCOUNT, "-m", mode, directory)
    run("install", "-o", ACCOUNT, "-m", "0600", "/dev/null", LIVE)
    for name in ("host", "wrong", *KEYS):
        run("ssh-keygen", "-q", "-t", "ed25519", "-C", "fixture", "-N", "", "-f", PRIVATE / name)
    (ROOT / "authorized_keys").write_text("".join(
        f'restrict,command="deliver {i}" {public(key)}\n' for i, key in enumerate(KEYS, 1)))
    # Provision each side separately from the owner's public inputs.
    (ROOT / "target.json").write_bytes(encode(registration(public("host"), ACCOUNT, LIVE, "app")))
    for name in KEYS:
        directory = PRIVATE / (name + "-client")
        directory.mkdir(mode=0o700)
        (directory / "target.json").write_bytes(encode(
            registration(public("host"), ACCOUNT, LIVE, "app")))
        (directory / "known_hosts").write_text("pv-test " + public("host") + "\n")
    run("runuser", "-u", ACCOUNT, "--", SHELL, "register")
    (ROOT / "sshd_config").write_text(f"""ListenAddress 127.0.0.1
Port {port}
HostKey {PRIVATE}/host
PidFile {PRIVATE}/sshd.pid
AuthorizedKeysFile {ROOT}/authorized_keys
AllowUsers {ACCOUNT}
AuthenticationMethods publickey
PasswordAuthentication no
KbdInteractiveAuthentication no
UsePAM no
PermitUserEnvironment no
PermitUserRC no
DisableForwarding yes
PermitTTY no
LogLevel VERBOSE
""")
    run("/usr/sbin/sshd", "-t", "-f", ROOT / "sshd_config")


if __name__ == "__main__":
    install(Path(sys.argv[1]), int(sys.argv[2]))
