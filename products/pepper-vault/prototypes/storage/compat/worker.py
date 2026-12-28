"""One Linux input trial per process group. Only a verdict and RSS leave it."""
from io import BytesIO
import json
import os
from pathlib import Path
import resource
import signal
import subprocess
import sys

from adapter import Adapter
from policy import FILE_LIMIT
from reader import sized

COMPONENT_LIMIT = 1 << 20
ADDRESS_SPACE = 2 << 30
SECONDS = 90
REFUSALS = frozenset("""
authentication codec compression dictionary digest doctype file-limit header
inflated-limit inner-extension inner-header kdf-limit keyfile limit loss
lossless-refusal open outer-extension panic profile public reader-disagreement
recycle-bin reused-randomness save signature truncated unsupported version
xml-extension
""".split()) | {"trailing data"}


def _run(command, frame, timeout):
    with subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                          stderr=subprocess.DEVNULL, start_new_session=True) as child:
        try:
            reply, _ = child.communicate(frame, timeout=timeout)
        except subprocess.TimeoutExpired:
            os.killpg(child.pid, signal.SIGKILL)
            child.communicate()
            return {"error": "timeout"}
        if child.returncode:
            return {"error": "panic"}
        return json.loads(reply)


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
