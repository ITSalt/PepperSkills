"""In-memory adapter for synthetic KDBX trials only. Never writes a source file."""
from hashlib import sha256
from os import environ
from pathlib import Path
from struct import pack
import subprocess

import dom_reader
from policy import FILE_LIMIT, comparison_snapshot, expected_save, inspect_snapshot, released
from snapshot import compare

CANDIDATES = ("keepass", "neotales", "openvireo")
PROBE = environ.get("KDBX_PROBE", Path(__file__).resolve().parents[1] / "target/debug/pepper-vault-storage")


def _codec(candidate, operation, data, password, keyfile, *args):
    # Frame only the small components. No credentials in arguments or logs.
    prefix = b"".join(pack("<I", len(v)) + v for v in (password, keyfile or b"", *args))
    result = subprocess.run([PROBE, candidate, operation], input=prefix + data, capture_output=True)
    if result.returncode:
        reason = result.stderr.strip()
        if reason not in (b"entry", b"field", b"open", b"save", b"lossless-refusal",
                          b"unsupported", b"limit", b"panic"):
            reason = b"codec"
        raise ValueError(reason.decode())
    return result.stdout


class Adapter:
    def __init__(self, candidate):
        if candidate not in CANDIDATES:
            raise ValueError("candidate")
        self._candidate = candidate
        self.close()

    def open(self, data, password, keyfile=None):
        self.close()
        if memoryview(data).nbytes > FILE_LIMIT:
            raise ValueError("file-limit")
        # Freeze all inputs. Reopening a failed snapshot must revoke the old one.
        source = bytes(data), bytes(password), None if keyfile is None else bytes(keyfile)
        snapshot, reason, randoms = inspect_snapshot(*source)
        # A read-only reason below stops writing, not reading. So whatever the
        # codec could release must match the independent reading first.
        if _codec(self._candidate, "open", *source) != released(snapshot):
            raise ValueError("reader-disagreement")
        self._source = source
        self._snapshot = snapshot
        self._reason = reason
        self._randoms = randoms
        self._revision = sha256(source[0]).digest()
        if not reason:
            # Trial serialization catches codec-specific normalization and
            # omissions before the caller starts editing. Discard the output.
            try:
                self.save(self._revision)
            except ValueError as error:
                self._reason = str(error)
            except Exception:
                self.close()
                raise
            finally:
                self.differences = []
        return self._revision

    @property
    def read_only_reason(self):
        return self._reason

    def _check(self, expected):
        if self._source is None:
            raise ValueError("closed")
        if expected != self._revision:
            raise ValueError("revision")
        if self._reason:
            raise ValueError(self._reason)

    def read_entry(self, uuid, field):
        if self._source is None:
            raise ValueError("closed")
        return _codec(self._candidate, "read", *self._source, uuid, field.encode()).decode()

    def copy(self, expected):
        self._check(expected)
        return self._source[0]

    def save(self, expected):
        self._check(expected)
        self.differences = []
        data = _codec(self._candidate, "save", *self._source)
        _, password, keyfile = self._source
        actual, _, randoms = inspect_snapshot(data, password, keyfile, output=True)
        if actual != dom_reader.read(data, password, keyfile):
            raise ValueError("reader-disagreement")
        if any(a == b for a, b in zip(self._randoms, randoms, strict=True)):
            raise ValueError("reused-randomness")
        self.differences = compare(self._snapshot, actual, allowed=[])
        predicted = expected_save(self._snapshot)
        if self.differences and comparison_snapshot(actual) != predicted:
            raise ValueError("loss")
        return data

    def close(self):
        self._source = self._snapshot = self._revision = self._reason = self._randoms = None
        self.differences = []
