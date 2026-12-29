"""One Linux input trial per process group. Only a verdict and RSS leave it."""
from io import BytesIO
import json
import os
from pathlib import Path
import resource
import selectors
import signal
import subprocess
import sys
from time import monotonic

from adapter import Adapter
from policy import FILE_LIMIT
from reader import sized

COMPONENT_LIMIT = 1 << 20
ADDRESS_SPACE = 2 << 30
SECONDS = 90
REPLY_LIMIT = 4096
REFUSALS = frozenset("""
authentication codec compression dictionary digest doctype duplicate-entry duplicate-field file-limit header
inflated-limit inner-extension inner-header kdf-limit keyfile limit loss
lossless-refusal namespace open outer-extension panic profile public reader-disagreement
recycle-bin reused-randomness save signature truncated unsupported version
xml-extension
""".split()) | {"trailing data"}
FAILURES = frozenset(("invalid", "memory"))


def _exchange(child, frame, deadline):
    """Send frame and collect a bounded reply until the child itself exits.

    Watching the process instead of end-of-file keeps an orphan that inherited
    the pipe from delaying the verdict. Leaves the exited child unreaped.
    """
    reply = bytearray()
    remaining = memoryview(frame)
    with selectors.DefaultSelector() as selector, open(os.pidfd_open(child.pid), "rb") as exited:
        for pipe, event in ((child.stdin, selectors.EVENT_WRITE), (child.stdout, selectors.EVENT_READ)):
            os.set_blocking(pipe.fileno(), False)
            selector.register(pipe, event)
        selector.register(exited, selectors.EVENT_READ)
        while True:
            ready = {key.fileobj for key, _ in selector.select(max(0, deadline - monotonic()))}
            if not ready:
                raise TimeoutError
            if child.stdin in ready:
                try:
                    remaining = remaining[os.write(child.stdin.fileno(), remaining[:1 << 16]):]
                except BrokenPipeError:
                    remaining = remaining[:0]
                if not remaining:
                    selector.unregister(child.stdin)
                    child.stdin.close()
            if child.stdout in ready:
                chunk = os.read(child.stdout.fileno(), REPLY_LIMIT + 1 - len(reply))
                reply += chunk
                if len(reply) > REPLY_LIMIT:
                    raise ValueError("reply")
                if not chunk:
                    selector.unregister(child.stdout)
            elif exited in ready:
                return bytes(reply)


def _single(pairs):
    """json.loads keeps the last of several equal keys, so an earlier refusal
    would vanish behind a later permission."""
    result = dict(pairs)
    if len(result) != len(pairs):
        raise ValueError("reply")
    return result


def _verdict(reply):
    """Accept only the object that main prints."""
    result = json.loads(reply, object_pairs_hook=_single)
    if not isinstance(result, dict) or len(result) != 3:
        raise ValueError("reply")
    sizes = result.get("worker_kib"), result.get("codec_kib")
    if any(type(size) is not int or size < 0 for size in sizes):
        raise ValueError("reply")
    if "error" in result:
        known = result["error"] in REFUSALS | FAILURES
    else:
        known = result.get("read_only", "") in REFUSALS | {None}
    if not known:
        raise ValueError("reply")
    return result


def _run(command, frame, timeout):
    deadline = monotonic() + timeout
    with subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                          stderr=subprocess.DEVNULL, start_new_session=True, bufsize=0) as child:
        try:
            reply = _exchange(child, frame, deadline)
        except TimeoutError:
            return {"error": "timeout"}
        except ValueError:
            return {"error": "protocol"}
        finally:
            # On every path, before reaping. Until then the group ID stays ours.
            os.killpg(child.pid, signal.SIGKILL)
    if child.returncode:
        return {"error": "panic"}
    try:
        return _verdict(reply)
    except (TypeError, ValueError, RecursionError):
        return {"error": "protocol"}


def trial(data, password, keyfile=None):
    """Run open and verified trial serialization without releasing any data."""
    if memoryview(data).nbytes > FILE_LIMIT:
        return {"error": "file-limit"}
    parts = (password, keyfile or b"")
    if any(memoryview(part).nbytes > COMPONENT_LIMIT for part in parts):
        return {"error": "limit"}
    frame = b"".join(len(v).to_bytes(4, "little") + v for v in map(bytes, parts))
    return _run([sys.executable, "-B", str(Path(__file__).resolve())],
                frame + bytes(data), SECONDS)


def _evaluate():
    stream = BytesIO(sys.stdin.buffer.read(FILE_LIMIT + 2 * COMPONENT_LIMIT + 9))
    password, keyfile = sized(stream), sized(stream)
    db = Adapter("openvireo")
    try:
        db.open(stream.read(), password, keyfile or None)
        reason = db.read_only_reason
        if reason in ("codec", "panic"):
            return {"error": reason}
        if reason is not None and reason not in REFUSALS:
            return {"error": "invalid"}
        return {"read_only": reason}
    finally:
        db.close()


def main():
    resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
    resource.setrlimit(resource.RLIMIT_AS, (ADDRESS_SPACE, ADDRESS_SPACE))
    try:
        result = _evaluate()
    except MemoryError:
        result = {"error": "memory"}
    except Exception as error:
        code = str(error)
        result = {"error": code if code in REFUSALS else "invalid"}
    result["worker_kib"] = resource.getrusage(resource.RUSAGE_SELF).ru_maxrss
    result["codec_kib"] = resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss
    print(json.dumps(result))


if __name__ == "__main__":
    main()
