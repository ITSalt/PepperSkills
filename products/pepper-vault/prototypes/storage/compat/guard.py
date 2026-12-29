"""The guard as one process per request, for a caller that holds the file.

    python3 -B guard.py OPERATION

The request arrives on standard input and the reply leaves on standard output,
both as components of a four-byte length and that many bytes. Credentials and
content never appear in arguments or in the environment.

open     password, key file, file
read     password, key file, entry UUID, field name, file
edit     password, key file, script of policy.edit_script, file
compare  password, key file, file, password, key file, file

An empty key file means none. The reply has two components. The first is text
in lines, with identities, names and paths but never a value:

    error CODE                        a refusal, nothing else follows but
                                      the differences of a refused edit
    revision HEX                      SHA-256 of the file that was opened,
                                      for edit of the new file
    read-only CODE                    open only: edits will be refused
    group UUID PARENT
    entry UUID GROUP HISTORY-COUNT
    field UUID plain|protected NAME
    attachment UUID NAME
    difference CHANGE CLASS PATH

UUIDs are in base64 as in the file, names and paths are JSON strings. The
second component is the value for read and the new file for edit.

compare reads both files as a save would write them, so defaults that a save
only spells out are not differences. See adapter-report.txt.

Synthetic data only. chain-report.txt describes the caller.
"""
from hashlib import sha256
from io import BytesIO
import json
from struct import pack, unpack
import sys

from adapter import Adapter
import dom_reader
from policy import FILE_LIMIT, OPERATIONS, comparison_snapshot, expected_save, inspect_snapshot
from reader import sized
from snapshot import compare

ADDRESS_SPACE = 2 << 30
INPUT_LIMIT = 2 * FILE_LIMIT + (8 << 20)
OPERATION_NAMES = ("open", "read", "edit", "compare")


def components(stream, count):
    return [sized(stream) for _ in range(count)]


def parse_script(script):
    """Undo policy.edit_script. The adapter checks the result again."""
    stream = BytesIO(script)
    now, = unpack("<q", sized(stream))
    operations = []
    while stream.tell() < len(script):
        name = sized(stream).decode()
        kinds = OPERATIONS.get(name)
        if kinds is None:
            raise ValueError("edit")
        values = components(stream, len(kinds))
        operations.append((name, *(value == b"\1" if kind == "flag" else value.decode() if kind == "text"
                                   else value for kind, value in zip(kinds, values))))
    return operations, now


def quoted(text):
    return json.dumps(text)


def structure(snapshot):
    """Identities and names, never a value."""
    lines = []

    def walk(node, parent):
        for name, child in node.items():
            if not isinstance(child, dict):
                continue
            uuid = child.get("UUID", {}).get("text", "")
            if name.startswith("Group["):
                lines.append(f"group {uuid} {parent}")
                walk(child, uuid)
            elif name.startswith("Entry["):
                history = sum(key.startswith("Entry[") for key in child.get("History", {}))
                lines.append(f"entry {uuid} {parent} {history}")
                for key in child.get("field-order", []):
                    protected = child[f"String[{key}]"].get("Value", {}).get("@Protected") == "True"
                    lines.append(f"field {uuid} {'protected' if protected else 'plain'} {quoted(key)}")
                lines.extend(f"attachment {uuid} {quoted(key[7:-1])}"
                             for key in sorted(child) if key.startswith("Binary["))

    walk(snapshot["KeePassFile"].get("Root", {}), "-")
    return lines


def differences(items):
    return [f"difference {item['change']} {item['class']} {quoted(item['path'])}" for item in items]


def view(data, password, keyfile):
    """A snapshot that both parsers agree on, within the limits of the profile."""
    snapshot = inspect_snapshot(data, password, keyfile or None)[0]
    if dom_reader.read(data, password, keyfile or None) != snapshot:
        raise ValueError("reader-disagreement")
    return comparison_snapshot(snapshot)


def as_saved(snapshot):
    try:
        return expected_save(snapshot)
    except ValueError:
        return None


def serve(operation, stream):
    if operation == "compare":
        # Each file follows its own password and key file.
        before, after = (view(data, password, keyfile) for password, keyfile, data in
                         (components(stream, 3), components(stream, 3)))
        if stream.read():
            raise ValueError("trailing data")
        saved = as_saved(before), as_saved(after)
        # A file that a save would damage is compared as it is.
        pair = (before, after) if None in saved else saved
        return differences(compare(*pair, allowed=[])), b""
    password, keyfile = components(stream, 2)
    arguments = components(stream, {"open": 0, "read": 2, "edit": 1}[operation])
    data = stream.read()
    db = Adapter("openvireo")
    try:
        revision = db.open(data, password, keyfile or None)
        head = [f"revision {revision.hex()}"]
        if operation == "open":
            # The codec has confirmed the live fields. The names shown here
            # come from the two Python parsers, which must agree as well.
            if dom_reader.read(data, password, keyfile or None) != db._snapshot:
                raise ValueError("reader-disagreement")
            if db.read_only_reason:
                head.append(f"read-only {db.read_only_reason}")
            return head + structure(db._snapshot), b""
        if operation == "read":
            return head, db.read_entry(arguments[0], arguments[1].decode()).encode()
        try:
            new = db.edit(revision, *parse_script(arguments[0]))
        except ValueError as error:
            if str(error) == "edit-mismatch":
                return ["error edit-mismatch"] + differences(db.differences), b""
            raise
        return [f"revision {sha256(new).hexdigest()}"] + differences(db.differences), new
    finally:
        db.close()


def main():
    try:
        import resource
        resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
        # Linux enforces this. Other systems ignore or refuse it.
        resource.setrlimit(resource.RLIMIT_AS, (ADDRESS_SPACE, ADDRESS_SPACE))
    except (ImportError, OSError, ValueError):
        pass
    payload = b""
    try:
        operation, = sys.argv[1:]
        if operation not in OPERATION_NAMES:
            raise ValueError("operation")
        stream = BytesIO(sys.stdin.buffer.read(INPUT_LIMIT + 1))
        if len(stream.getbuffer()) > INPUT_LIMIT:
            raise ValueError("file-limit")
        lines, payload = serve(operation, stream)
    except MemoryError:
        lines = ["error memory"]
    except Exception as error:
        code = str(error)
        # Only short codes leave, never a message that could quote content.
        known = code.replace("-", "").replace(" ", "").isalpha() and code.islower() and len(code) < 32
        lines = ["error " + (code.replace(" ", "-") if known else "invalid")]
    head = "".join(line + "\n" for line in lines).encode()
    sys.stdout.buffer.write(pack("<I", len(head)) + head + pack("<I", len(payload)) + payload)
    sys.stdout.buffer.flush()


if __name__ == "__main__":
    main()
