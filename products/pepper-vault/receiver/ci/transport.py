"""Exercise the installed command via pipes locally and real SSH on hosted Linux."""
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
import os
import subprocess
import sys
import tempfile
import threading
import time
import uuid

from ssh_client import Client, command, encode, registration

MARKER = "PV_SYNTHETIC_" + uuid.uuid4().hex


def clean(data):
    if MARKER.encode() in data:
        raise AssertionError("synthetic value escaped")


def preview():
    return dict(target_id="app", request_id=str(uuid.uuid4()), names=["TOKEN"])


def metadata(plan):
    return dict(plan["ticket"], expected_revision=plan["expected_revision"])


def wait_for(condition):
    limit = time.monotonic() + 12
    while not condition():
        if time.monotonic() >= limit:
            raise TimeoutError("fixture checkpoint not reached")
        time.sleep(0.04)


def disconnect(client, process):
    process.kill()
    client.outputs.extend(process.communicate(timeout=10))


def cuts(root, live, client, inspect):
    # An incomplete frame never becomes an intent.
    plan = client.call("plan", preview())
    before = live.read_bytes()
    proc = client.start("apply", "app")
    proc.stdin.write(b'{"version":"1",')
    proc.stdin.flush()
    disconnect(client, proc)
    assert client.call("receipt", plan["ticket"]) == {"error": "NotFound"}
    assert live.read_bytes() == before
    print("PASS partial frame")

    pause, paused = root / "pause", root / "state/paused"
    for step in ("prepared", "file-created", "file-written", "file-synced",
                 "stage-synced", "file-intent", "file-exchanged", "exchange-synced",
                 "previous-renamed", "previous-synced", "effect", "receipt"):
        value = MARKER + "_" + step
        after = f"TOKEN={value}\n".encode()
        plan = client.call("plan", preview())
        ticket = plan["ticket"]
        paused.unlink(missing_ok=True)
        pause.write_text(step)
        proc = client.start("apply", "app")
        try:
            proc.stdin.write(encode(dict(metadata(plan), version="1", values={"TOKEN": value})))
            proc.stdin.close()
            proc.stdin = None
            wait_for(lambda: paused.exists() and paused.read_text() == step)
            assert live.read_bytes() in (before, after)
            inspect(proc.pid)
            if isinstance(client, Pipes):
                # Here the child is the actual receiver. Drop the read end
                # without interrupting the ongoing file operation.
                proc.stdout.close()
            else:
                disconnect(client, proc)
        finally:
            pause.unlink()
            if isinstance(client, Pipes):
                proc.wait(timeout=10)
                client.outputs.append(proc.stderr.read())
                proc.stderr.close()
            elif proc.poll() is None:
                disconnect(client, proc)
        # New processes, with only the ticket available for recovery.
        receipt = {"outcome": "Applied", "revision": plan["expected_revision"] + 1}
        wait_for(lambda: client.call("receipt", ticket) == receipt)
        assert live.read_bytes() == after
        inode = live.stat().st_ino
        previous, = live.parent.glob(".pv-*-previous")
        assert previous.read_bytes() == before
        assert client.call("receipt", ticket) == receipt
        assert client.record_and_ack(ticket, receipt) == "acknowledged"
        assert client.call("ack", ticket) == "acknowledged"
        assert live.stat().st_ino == inode and live.read_bytes() == after
        before = after
        print("PASS disconnect at", step)


def competing(live, clients, restart):
    request = preview()
    plans = [client.call("plan", request) for client in clients]
    ready = threading.Barrier(2)

    def send(i):
        def supply():
            ready.wait(timeout=15)
            return {"TOKEN": MARKER + str(i)}
        return clients[i].call("apply", metadata(plans[i]), supply)

    with ThreadPoolExecutor(2) as pool:
        results = list(pool.map(send, range(2)))
    winner = next(i for i, result in enumerate(results) if result.get("outcome") == "Applied")
    assert results[1 - winner] == {"error": "Busy"}
    assert live.read_bytes() == f"TOKEN={MARKER}{winner}\n".encode()
    other, owner = clients[1 - winner], clients[winner]
    ticket = plans[winner]["ticket"]
    assert other.call("plan", preview()) == {"error": "Busy"}
    restart()
    assert other.call("receipt", ticket) == {"error": "NotFound"}
    assert other.call("ack", ticket) == {"error": "NotFound"}
    assert other.call("plan", preview()) == {"error": "Busy"}
    assert owner.call("receipt", ticket) == results[winner]
    assert owner.record_and_ack(ticket, results[winner]) == "acknowledged"
    assert "ticket" in other.call("plan", preview())
    print("PASS competing keys and ACK barrier after restart")


def registration_checks(client):
    plan = client.call("plan", preview())
    attempt = metadata(plan)

    def forbidden():
        raise AssertionError("value requested before registration check")

    try:
        client.call("apply", dict(attempt, target_id="absent"), forbidden)
    except ValueError:
        pass
    else:
        raise AssertionError("local registration bypassed")
    for field in ("target_id", "path", "service"):
        saved = client.target[field]
        client.target[field] = saved + "-absent"
        try:
            client.call("apply", dict(attempt, target_id=client.target["target_id"]), forbidden)
        except ConnectionError:
            pass
        else:
            raise AssertionError("remote registration bypassed")
        finally:
            client.target[field] = saved
    assert client.call("apply", attempt, lambda: {"TOKEN": MARKER + "?"}) == {
        "invalid_field": "TOKEN"}
    assert client.call("receipt", plan["ticket"]) == {"error": "NotFound"}
    print("PASS binding and invalid field checks")


def check_surfaces(root, clients):
    clean((root / "state/journal/journal").read_bytes())
    for client in clients:
        for output in client.outputs:
            clean(output)
        for path in client.directory.iterdir():
            clean(path.read_bytes())
    print("PASS journal, test client and output checks")


class Pipes(Client):
    """Local substitute only for spawning SSH. Same shell argv, stdin and stdout."""
    def launch(self, request):
        return subprocess.Popen(
            [self.directory.parent / "receiver-ssh", "-c", "deliver " + self.identity],
            env={"SSH_ORIGINAL_COMMAND": request}, stdin=subprocess.PIPE,
            stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        )


def pipe_binding_checks(root, client):
    # Bypass the client-side ID check while keeping a valid registration digest.
    with client.launch(command("plan", client.target)) as proc:
        out, err = proc.communicate(encode(dict(preview(), target_id="other")), timeout=15)
        assert proc.returncode == 0 and out == encode({"error": "NotFound"}) and not err

    # Both peers agree on the new config, but the journal still binds the old path.
    config = root / "target.json"
    original = config.read_bytes()
    changed = dict(client.target, path=client.target["path"] + ".new")
    try:
        config.write_bytes(encode(changed))
        with client.launch(command("apply", changed)) as proc:
            out, err = proc.communicate(timeout=15)
            assert proc.returncode != 0 and not out and not err
    finally:
        config.write_bytes(original)
    print("PASS server target ID and journal path binding")


def local(binary):
    with tempfile.TemporaryDirectory(dir=binary.parent) as temp:
        root = Path(temp).resolve()
        shell = root / "receiver-ssh"
        os.link(binary, shell)
        (root / "state/journal").mkdir(parents=True, mode=0o700)
        live = root / "files/service.env"
        live.parent.mkdir(mode=0o700)
        live.touch(mode=0o600)
        target = encode(registration("synthetic", "fixture", live, "app"))
        (root / "target.json").write_bytes(target)
        subprocess.run([shell, "register"], check=True, env={})
        clients = []
        for number in ("1", "2"):
            directory = root / number
            directory.mkdir()
            (directory / "target.json").write_bytes(target)
            (directory / "known_hosts").write_text("pv-test synthetic\n")
            clients.append(Pipes(directory, None, number))
        pipe_binding_checks(root, clients[0])
        registration_checks(clients[0])
        cuts(root, live, clients[0], lambda pid: None)
        competing(live, clients, lambda: None)
        check_surfaces(root, clients)


if __name__ == "__main__":
    local(Path(sys.argv[1]))
