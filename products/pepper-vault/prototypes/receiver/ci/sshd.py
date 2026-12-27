"""Hosted-only loopback sshd with two fresh identities and a bounded tmpfs."""
from contextlib import contextmanager
import errno
import json
import os
from pathlib import Path
import pwd
import socket
import subprocess
import sys

from install import (ACCOUNT, KEYS, LIVE, PRIVATE, ROOT, SHELL, SSHD_DIR,
                     install, public, require_runner)
from remove import remove
from ssh_client import Client, command, encode
from transport import (MARKER, check_surfaces, clean, competing, cuts, metadata,
                       preview, registration_checks, wait_for)


def free_port():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def stop(process):
    process.terminate()
    process.wait(timeout=10)


class Daemon:
    def __init__(self):
        self.log = PRIVATE / "sshd.log"
        self.process = None

    def start(self):
        self.process = subprocess.Popen([
            "/usr/sbin/sshd", "-D", "-E", self.log, "-f", ROOT / "sshd_config",
        ])
        wait_for(lambda: (PRIVATE / "sshd.pid").is_file() or self.process.poll() is not None)
        assert self.process.poll() is None

    def close(self):
        if self.process is not None:
            stop(self.process)
            self.process = None

    def restart(self):
        self.close()
        self.start()

    def inspect(self, client_pid):
        # Check only this daemon's process tree and our live ssh process.
        def descendants(pid):
            yield pid
            path = Path(f"/proc/{pid}/task/{pid}/children")
            if path.exists():
                for child in path.read_text().split():
                    yield from descendants(int(child))

        found = False
        for pid in [client_pid, *descendants(self.process.pid)]:
            path = Path("/proc") / str(pid)
            try:
                clean((path / "cmdline").read_bytes())
                clean((path / "environ").read_bytes())
                if (path / "exe").resolve() == SHELL:
                    found = True
            except FileNotFoundError:
                assert pid != client_pid
        assert found, "missing live receiver sample"


@contextmanager
def fixture(binary, writable):
    existed = SSHD_DIR.exists()
    assert not ROOT.exists()
    port = free_port()
    daemon = Daemon()
    try:
        install(binary, port, writable=writable)
        daemon.start()
        clients = [Client(PRIVATE / (key + "-client"), port, PRIVATE / key) for key in KEYS]
        yield daemon, clients
        daemon.close()
        logs = daemon.log.read_bytes()
        assert b"Accepted publickey" in logs
        clean(logs)
        check_surfaces(ROOT, clients)
        print("PASS sshd log")
    finally:
        daemon.close()
        if (ROOT / "fixture").exists():
            remove()
    assert SSHD_DIR.exists() == existed and not ROOT.exists()
    try:
        pwd.getpwnam(ACCOUNT)
    except KeyError:
        pass
    else:
        raise AssertionError("account left behind")
    with socket.socket() as check:
        assert check.connect_ex(("127.0.0.1", port)) != 0
    print("PASS fixture removal")


def restrictions(client):
    # Explicitly request each prohibited facility, bypassing client defaults
    # for this test only. Successful plan calls are the authentication control.
    assert "ticket" in client.call("plan", preview())
    args = [s for s in client.argv() if s not in
            ("-T", "-a", "-oClearAllForwardings=yes", "-oIdentityAgent=none")]
    host = args.pop()

    def probe(*options, request=None, body=b"", env=None):
        argv = [*args, *options, host]
        if request is not None:
            argv.append(request)
        result = subprocess.run(argv, env={"LC_ALL": "C", **(env or {})}, input=body,
                                capture_output=True, timeout=15)
        client.outputs.extend((result.stdout, result.stderr))
        return result

    for name, request in (("shell", None), ("command", "printf unrestricted")):
        result = probe("-T", request=request, body=b"printf unrestricted\n")
        assert result.returncode == 1 and not result.stdout
        print("PASS denied", name)
    request = command("plan", client.target)
    result = probe("-tt", request=request, body=encode(preview()))
    assert b"PTY allocation request failed" in result.stderr
    print("PASS denied PTY")
    result = probe("-W", f"127.0.0.1:{client.port}")
    assert result.returncode and b"administratively prohibited" in result.stderr
    result = probe("-N", "-oExitOnForwardFailure=yes", "-R", f"0:127.0.0.1:{client.port}")
    assert result.returncode and b"remote port forwarding failed" in result.stderr
    print("PASS denied direct and reverse forwarding")
    sock = PRIVATE / "agent"
    agent = subprocess.Popen(["ssh-agent", "-D", "-a", sock], stdout=subprocess.DEVNULL)
    try:
        wait_for(sock.exists)
        # The receiver refuses SSH_AUTH_SOCK. A successful plan proves the
        # requested agent socket was unavailable in the forced command.
        result = probe("-T", "-A", "-v", request=request, body=encode(preview()),
                       env={"SSH_AUTH_SOCK": str(sock)})
        assert b"Requesting authentication agent forwarding" in result.stderr
        assert result.returncode == 0 and "ticket" in json.loads(result.stdout)
    finally:
        stop(agent)
    print("PASS denied agent forwarding")


def wrong_pin(client):
    plan = client.call("plan", preview())
    pin = client.directory / "known_hosts"
    saved = pin.read_bytes()
    original = client.target["host_key"]
    client.target["host_key"] = public("wrong")
    pin.write_text("pv-test " + public("wrong") + "\n")

    def forbidden():
        raise AssertionError("value requested for unverified host")

    try:
        client.call("apply", metadata(plan), forbidden)
    except ConnectionError:
        assert b"Host key verification failed" in client.outputs[-1]
    else:
        raise AssertionError("wrong pin accepted")
    finally:
        pin.write_bytes(saved)
        client.target["host_key"] = original
    assert client.call("receipt", plan["ticket"]) == {"error": "NotFound"}
    print("PASS host key rejection before values")


def storage_fault(client, writable):
    plan = client.call("plan", preview())
    before = LIVE.read_bytes(), LIVE.stat().st_ino
    if writable:
        # Only fill the small disposable mount. Never write to the runner
        # filesystem to exhaustion, even if mounting the fixture failed.
        assert os.path.ismount(ROOT / "volume")
        assert os.statvfs(LIVE).f_blocks * os.statvfs(LIVE).f_frsize <= 1024 * 1024
        with (LIVE.parent / "filler").open("wb", buffering=0) as filler:
            try:
                while True:
                    filler.write(bytes(4096))
            except OSError as exc:
                assert exc.errno == errno.ENOSPC
        assert os.statvfs(LIVE).f_bavail == 0
    else:
        assert LIVE.parent.stat().st_mode & 0o777 == 0o500
    result = client.call("apply", metadata(plan), lambda: {"TOKEN": MARKER + "fault"})
    assert result == {"error": "Unknown"}
    assert client.call("receipt", plan["ticket"]) == result
    assert (LIVE.read_bytes(), LIVE.stat().st_ino) == before
    assert bool(list(LIVE.parent.glob(".pv-*-stage"))) == writable
    print("PASS full disk" if writable else "PASS permission denial")


def main(binary):
    require_runner()
    with fixture(binary, True) as (daemon, clients):
        first = clients[0]
        restrictions(first)
        wrong_pin(first)
        registration_checks(first)
        cuts(ROOT, LIVE, first, daemon.inspect)
        competing(LIVE, clients, daemon.restart)
        storage_fault(first, True)
    with fixture(binary, False) as (_, clients):
        storage_fault(clients[0], False)


if __name__ == "__main__":
    main(Path(sys.argv[1]).resolve())
