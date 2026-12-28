"""Linux-only synthetic remnant trial. No external inputs or memory dumps."""
import gc
import os
from pathlib import Path
from secrets import token_bytes, token_hex
import select
import subprocess
from unittest.mock import patch

import adapter
import generate
import worker


def fixture():
    fields = {name: token_hex(16) for name in ("password", "notes", "history_title")}
    master = token_hex(16).encode()
    component = token_bytes(32)
    keyfile = generate.key_file(component)
    needles = {name: value.encode() for name, value in fields.items()}
    derive = generate.derive

    def record(*args):
        needles["derived"] = derive(*args)
        return needles["derived"]

    with patch.object(generate, "derive", record):
        data = generate.create("keyfile", master, key_component=component, markers=fields)
    needles.update(master=master, keyfile=keyfile, component=component,
                   control=token_hex(16).encode())
    frame = b"".join(len(v).to_bytes(4, "little") + v for v in (master, keyfile))
    return frame + data, needles


def count_region(memory, start, end, needles, counts):
    overlap = max(map(len, needles.values())) - 1
    tail = b""
    while start < end:
        block = memory.read(min(end - start, 1 << 20))
        if not block:
            raise RuntimeError("incomplete memory read")
        window = tail + block
        for name, value in needles.items():
            counts[name] += window.count(value) - tail.count(value)
        tail = window[-overlap:]
        start += len(block)


def snapshot(child, needles):
    # Only called at a checkpoint of our own synthetic child. Include stacks,
    # native heaps and freed blocks still mapped into the process.
    proc = Path("/proc") / str(child.pid)
    with (proc / "mem").open("rb", buffering=0) as memory:
        return count_mappings(memory, (proc / "maps").read_text().splitlines(), needles)


def count_mappings(memory, mappings, needles):
    counts = dict.fromkeys(needles, 0)
    for line in mappings:
        region, flags, *rest = line.split()
        if not flags.startswith("r") or rest[-1].startswith("[vvar"):
            continue
        start, end = (int(v, 16) for v in region.split("-"))
        memory.seek(start)
        count_region(memory, start, end, needles, counts)
    if not counts["control"]:
        raise RuntimeError("missing positive control")
    return counts


def adapter_child():
    fd = int(os.environ.pop("MEMORY_TRIAL_FD"))

    def checkpoint(stage):
        print(stage, flush=True)
        if not os.read(fd, 1):
            raise RuntimeError("observer disconnected")

    class Observed(adapter.Adapter):
        def open(self, *args):
            revision = super().open(*args)
            checkpoint("open")
            return revision

    worker.Adapter = Observed
    if worker._evaluate() != {"read_only": None}:
        raise RuntimeError("fixture refused")
    gc.collect()
    checkpoint("closed")


def measure(command, frame, needles):
    read_fd, write_fd = os.pipe()
    env = dict(os.environ, MEMORY_TRIAL_FD=str(read_fd),
               MEMORY_CONTROL=needles["control"].decode())
    results = {}
    with os.fdopen(read_fd, "rb"), os.fdopen(write_fd, "wb", buffering=0) as ack:
        with subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                              env=env, pass_fds=(read_fd,)) as child:
            try:
                child.stdin.write(frame)
                child.stdin.close()
                for stage in ("open", "closed"):
                    if not select.select([child.stdout], [], [], 30)[0]:
                        raise TimeoutError(stage)
                    if child.stdout.readline() != stage.encode() + b"\n":
                        raise RuntimeError(f"missing {stage} checkpoint")
                    results[stage] = snapshot(child, needles)
                    ack.write(b"+")
                if child.wait(timeout=10):
                    raise RuntimeError("trial failed")
            finally:
                if child.poll() is None:
                    child.kill()
    return results


if __name__ == "__main__":
    adapter_child()
