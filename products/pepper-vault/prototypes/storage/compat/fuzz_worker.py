"""Send damaged databases through worker.trial, exactly as Vault would call it.

Run from compat/ with KDBX_PROBE set:

    python3 -B fuzz_worker.py TARGET SEED SECONDS OUTPUT INPUTS...

TARGET is outer, inner or xml. INPUTS are directories of fuzz target inputs,
for outer the complete files that the outer target dumped with FUZZ_DUMP. The
seed fixes the choice of inputs and mutations. Synthetic data only.
"""
from base64 import b64decode, b64encode
from collections import Counter
from copy import deepcopy
import gzip
from hashlib import sha256, sha512
import json
from pathlib import Path
from random import Random
from struct import pack
import sys
from time import monotonic
from xml.etree import ElementTree as ET

import adapter
import container
import corpus
import dom_reader
from policy import live_entries
from primitives import cipher
import worker

PASSWORD = b"synthetic-trial"
STREAM = bytes([3]) * 64
RECORDS = [(1, pack("<I", 3)), (2, STREAM), (3, b"\1first"), (3, b"\0second"), (3, b"\1")]
MARK = b'Protected="True">'
VALUES = ("", " ", "\t\n", "0", "-1", "00", "4294967296", "18446744073709551616", "1e9", "true", "TRUE",
          "null", "a,b", "a;b", "a,b;c", ";", "e\u0301", "\u00e9", "\U0001fad1", "\ufeff", "\u2028", "\r\n",
          "\r", "<&>\"'", "]]>", "AAAAAAAAAIA=", "/////////38=", "AAAAAAAAAAA=", "AAAAAAAAAAAAAAAAAAAAAA==",
          "2026-12-29T01:02:03Z", "AAAA", "x" * 5000)


def protect(xml):
    """Encrypt values in place without parsing, as the xml target does."""
    head, *parts = xml.split(MARK)
    values = [part.partition(b"<") for part in parts]
    digest = sha512(STREAM).digest()
    joined = cipher(b"".join(v[0] for v in values), digest[:32], bytes(4) + digest[32:44], stream=True)
    for value, mark, tail in values:
        head += MARK + b64encode(joined[:len(value)]) + mark + tail
        joined = joined[len(value):]
    return head


def havoc(rng, data):
    """A few byte edits: flip, overwrite, remove, repeat or insert."""
    data = bytearray(data)
    for _ in range(rng.choice((1, 1, 2, 4, 8))):
        at = rng.randrange(len(data) + 1)
        size = rng.choice((1, 1, 2, 4, 16, 64))
        kind = rng.randrange(5)
        if kind == 0 and at < len(data):
            data[at] ^= 1 << rng.randrange(8)
        elif kind == 1:
            data[at:at + size] = rng.randbytes(size)
        elif kind == 2:
            del data[at:at + size]
        elif kind == 3:
            data[at:at] = data[at:at + size]
        else:
            data[at:at] = rng.choice(VALUES[:-1]).encode()
    return bytes(data)


def edit_tree(rng, xml):
    """Keep the document well formed and change its content."""
    try:
        tree = ET.fromstring(xml)
    except ET.ParseError:
        return havoc(rng, xml)
    for _ in range(rng.choice((1, 1, 1, 2, 4))):
        parents = [node for node in tree.iter() if len(node)]
        if not parents:
            break
        parent = rng.choice(parents)
        node = rng.choice(list(parent))
        kind = rng.randrange(7)
        if kind < 3:
            leaves = [leaf for leaf in tree.iter() if not len(leaf)]
            rng.choice(leaves).text = rng.choice(VALUES)
        elif kind == 3:
            parent.insert(rng.randrange(len(parent) + 1), deepcopy(node))
        elif kind == 4:
            parent.remove(node)
        elif kind == 5:
            parent.remove(node)
            parent.insert(rng.randrange(len(parent) + 1), node)
        else:
            values = list(tree.iter("Value"))
            if values:
                value = rng.choice(values)
                if "Ref" in value.attrib:
                    value.set("Ref", rng.choice(("0", "1", "2", "3", "-1", "\u0663", "")))
                elif value.attrib:
                    value.attrib.clear()
                else:
                    value.set("Protected", "True")
    return ET.tostring(tree, encoding="utf-8").replace(b"\r", b"&#13;")


def edit_records(rng, plain):
    """Change the inner header without breaking what follows it."""
    try:
        records, xml = container.split(plain)
    except (ValueError, IndexError):
        return havoc(rng, plain)
    if not records:
        return havoc(rng, plain)
    for _ in range(rng.choice((1, 1, 2))):
        at = rng.randrange(len(records))
        kind = rng.randrange(5)
        if kind == 0:
            records.insert(at, records[at])
        elif kind == 1 and len(records) > 1:
            del records[at]
        elif kind == 2:
            records[at] = (rng.choice((1, 2, 3, 4, 255)), records[at][1])
        elif kind == 3:
            records[at] = (records[at][0], havoc(rng, records[at][1]))
        else:
            rng.shuffle(records)
    return container.body(records, xml)


def edit_header(rng, header):
    """Reorder, repeat, drop or damage outer fields."""
    source = container.BytesIO(header[12:])
    fields = list(container.reader.fields(source))
    at = rng.randrange(len(fields))
    kind = rng.randrange(5)
    if kind == 0:
        fields.insert(at, fields[at])
    elif kind == 1:
        del fields[at]
    elif kind == 2:
        fields[at] = (rng.randrange(256), fields[at][1])
    elif kind == 3:
        fields[at] = (fields[at][0], havoc(rng, fields[at][1]))
    else:
        fields[:-1] = rng.sample(fields[:-1], len(fields) - 1)
    return header[:12] + b"".join(container.field(*item) for item in fields)


def convert(target, rng, data, header, plain):
    """Return the complete file for one input, mutated three times in four."""
    change = rng.random() < 0.75
    if target == "outer":
        if rng.random() < 0.3:
            return havoc(rng, data) if change else data
        payload = gzip.compress(plain, 1, mtime=0)
        sizes = [rng.choice((1, 15, 16, 100, 1 << 20)) for _ in range(rng.randrange(4))]
        if change:
            header = edit_header(rng, header)
        try:
            file = container.seal(header, payload, PASSWORD, blocks=sizes)
        except (ValueError, KeyError, IndexError, OverflowError):
            return header + bytes(64) + payload
        return havoc(rng, file) if rng.random() < 0.2 else file
    if target == "xml":
        if change:
            data = edit_tree(rng, data) if rng.random() < 0.85 else havoc(rng, data)
        return container.seal(header, gzip.compress(container.body(RECORDS, protect(data)), 1, mtime=0), PASSWORD)
    mode, plain = data[:1] or b"\1", data[1:]
    if mode[0] % 3 == 0:
        return container.seal(header, havoc(rng, plain) if change else plain, PASSWORD)
    if change:
        plain = edit_records(rng, plain) if rng.random() < 0.6 else havoc(rng, plain)
    return container.seal(header, gzip.compress(plain, 1, mtime=0), PASSWORD)


def leaves(plain):
    """Flatten a document without snapshot.py: every value under its owner.

    Applies only the two rewrites that adapter-report.txt documents, entry tag
    separators and the case of the two group switches.
    """
    records, xml = container.split(plain)
    pool = [value for tag, value in records if tag == 3]
    root = ET.fromstring(container.reveal(xml, dict(records)[2]))
    result = Counter()

    def visit(node, path):
        text = node.text or ""
        if node.tag == "Tags" and path[-1][0] == "Entry":
            text = text.replace(",", ";")
        if node.tag in ("EnableSearching", "EnableAutoType"):
            text = text.lower()
        if len(node):
            text = text.strip()
        content = pool[int(node.get("Ref"))] if node.get("Ref") else b""
        if text or node.attrib or node.tag in ("Key", "Value"):
            result[(*path, node.tag, text, node.get("Protected"), content)] += 1
        counts = Counter()
        for child in node:
            # Order matters for revisions, fields and associations.
            index = counts[child.tag] if child.tag in ("String", "Association") or node.tag == "History" else 0
            counts[child.tag] += 1
            # Attachments and custom data have no order. Their name is what
            # ties a value to its owner, so it belongs to the path of both.
            owner = node.findtext("Key") if node.tag in ("Binary", "Item") else (
                node.findtext("UUID") if index == 0 else None)
            visit(child, (*path, (node.tag, owner, index)))

    visit(root, (("", None, 0),))
    return result


def dense():
    """Payloads that stay writable: references the adapter has already saved.

    Their omitted defaults are filled in, so most edits reach the trial save.
    """
    for case in ("v41", "no-bin", "empty-values", "keepassxc"):
        data, password, keyfile = corpus.fixture(case)
        db = adapter.Adapter("openvireo")
        yield container.unseal(db.save(db.open(data, password, keyfile)), password)


def lost(data):
    """Save through the adapter and list source values missing afterwards."""
    db = adapter.Adapter("openvireo")
    saved = db.save(db.open(data, PASSWORD))
    before, after = (leaves(container.unseal(item, PASSWORD)) for item in (data, saved))
    return before - after


def misread(rng, data):
    """Read one field through the adapter and check it with the other reader.

    None means that the file has no field, so nothing was compared.
    """
    fields = [(b64decode(entry["UUID"]["text"]), item["Key"].get("text", ""), item["Value"].get("text", ""))
              for entry in live_entries(dom_reader.read(data, PASSWORD)["KeePassFile"])
              for name, item in entry.items() if name.startswith("String[")]
    if not fields:
        return None
    uuid, name, value = rng.choice(fields)
    db = adapter.Adapter("openvireo")
    db.open(data, PASSWORD)
    return db.read_entry(uuid, name) != value


def main(target, seed, seconds, output, *directories):
    rng = Random(f"{target}-{seed}")
    inputs = [path.read_bytes() for directory in directories for path in sorted(Path(directory).iterdir())]
    header = container.standard_header(rng.randbytes)
    bases = list(dense())
    if target == "inner":
        bases = [b"\1" + plain for plain in bases]
    elif target == "xml":
        split = [container.split(plain) for plain in bases]
        bases = [container.reveal(xml, dict(records)[2]) for records, xml in split]
    output = Path(output)
    output.mkdir(parents=True, exist_ok=True)
    outcomes, saves, reads = Counter(), 0, Counter()
    start = monotonic()
    while monotonic() - start < float(seconds):
        data = convert(target, rng, rng.choice(bases if target != "outer" and rng.random() < 0.5 else inputs),
                       header, bases[0])
        digest = sha256(data).digest()
        result = worker.trial(data, PASSWORD)
        code = "error " + result["error"] if "error" in result else f"read-only {result['read_only']}"
        if result.get("read_only", "") is None:
            code = "writable"
            saves += 1
            missing = lost(data)
            if missing:
                code = "LOSS"
        if "read_only" in result:
            wrong = misread(rng, data)
            # An opened file without a field proves nothing about reading.
            reads["skipped" if wrong is None else "compared"] += 1
            if wrong:
                code = "MISREAD"
        if sha256(data).digest() != digest:
            code = "SOURCE CHANGED"
        outcomes[code] += 1
        # Everything that is not a named refusal needs a human look.
        if code in ("LOSS", "MISREAD", "SOURCE CHANGED") or code.split(" ")[-1] in (
                "invalid", "panic", "codec", "memory", "timeout", "protocol", "reader-disagreement"):
            name = code.replace(" ", "-") + "-" + sha256(data).hexdigest()[:12]
            (output / (name + ".kdbx")).write_bytes(data)
        total = sum(outcomes.values())
        if total % 20 == 0 or monotonic() - start >= float(seconds):
            (output / "outcomes.json").write_text(json.dumps(
                dict(runs=total, saves=saves, reads_compared=reads["compared"], reads_skipped=reads["skipped"],
                     seconds=round(monotonic() - start), outcomes=dict(outcomes.most_common())),
                indent=1) + "\n")


if __name__ == "__main__":
    main(*sys.argv[1:])
