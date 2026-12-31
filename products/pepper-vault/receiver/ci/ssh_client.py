"""Single-target Linux test client. No ambient SSH settings or agent."""
import hashlib
import json
import os
import select
import subprocess
import time


def encode(data):
    return json.dumps(data, sort_keys=True, separators=(",", ":")).encode()


def registration(host_key, service, path, target_id):
    return dict(host_key=host_key, service=service, path=str(path), target_id=target_id)


def command(operation, target):
    if operation not in ("plan", "apply", "receipt", "ack"):
        raise ValueError("unsupported operation")
    return operation + " " + hashlib.sha256(encode(target)).hexdigest()


class Client:
    def __init__(self, directory, port, identity):
        self.directory = directory
        self.port = port
        self.identity = identity
        self.target = json.loads((directory / "target.json").read_bytes())
        self.outputs = []

    def argv(self):
        return [
            "/usr/bin/ssh", "-F", "/dev/null", "-T", "-a", "-x",
            "-oBatchMode=yes", "-oIdentitiesOnly=yes", "-oIdentityAgent=none",
            "-oPreferredAuthentications=publickey", "-oClearAllForwardings=yes",
            "-oStrictHostKeyChecking=yes", "-oHostKeyAlias=pv-test",
            "-oUpdateHostKeys=no", "-oGlobalKnownHostsFile=/dev/null",
            f"-oUserKnownHostsFile={self.directory / 'known_hosts'}",
            "-oHostKeyAlgorithms=ssh-ed25519", "-oConnectTimeout=10",
            "-i", str(self.identity), "-p", str(self.port),
            self.target["service"] + "@127.0.0.1",
        ]

    def launch(self, request):
        return subprocess.Popen(
            self.argv() + [request], env={"LC_ALL": "C"},
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        )

    def start(self, operation, target_id):
        if target_id != self.target["target_id"]:
            raise ValueError("unregistered local target")
        expected = "pv-test " + self.target["host_key"] + "\n"
        if (self.directory / "known_hosts").read_text() != expected:
            raise ValueError("inconsistent local pin")
        proc = self.launch(command(operation, self.target))
        # No frame bytes reach even the local ssh process until the pinned
        # peer accepts the registration. A lost response never triggers retry.
        if operation == "apply":
            if (not select.select([proc.stdout], [], [], 15)[0]
                    or os.read(proc.stdout.fileno(), 6) != b"ready\n"):
                proc.kill()
                self.outputs.extend(proc.communicate())
                raise ConnectionError("receiver unavailable before apply")
        return proc

    def call(self, operation, metadata, values=None):
        start = time.monotonic()
        with self.start(operation, metadata["target_id"]) as proc:
            try:
                data = metadata
                if operation == "apply":
                    data = dict(metadata, version="1", values=values())
                elif values is not None:
                    raise ValueError("unexpected values")
                out, err = proc.communicate(encode(data), timeout=60 - (time.monotonic() - start))
            except BaseException:
                proc.kill()
                self.outputs.extend(proc.communicate())
                raise
            self.outputs.extend((out, err))
            if proc.returncode:
                raise ConnectionError("SSH command failed")
            return json.loads(out)

    def record_and_ack(self, ticket, receipt):
        # Only the ticket and a validated terminal receipt may reach disk.
        if (set(receipt) != {"outcome", "revision"}
                or receipt["outcome"] not in ("Applied", "Rejected", "OwnerClosedUnknown")
                or type(receipt["revision"]) is not int):
            raise ValueError("terminal receipt required")
        path = self.directory / "receipt"
        temp = path.with_suffix(".tmp")
        with temp.open("wb") as file:
            file.write(encode({"ticket": ticket, "receipt": receipt}))
            file.flush()
            os.fsync(file.fileno())
        temp.replace(path)
        fd = os.open(path.parent, os.O_DIRECTORY)
        try:
            os.fsync(fd)
        finally:
            os.close(fd)
        return self.call("ack", ticket)
