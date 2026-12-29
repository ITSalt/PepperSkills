"""Narrow, synthetic KDBX 4.x profile for the codec experiment."""
from base64 import b64decode
from copy import deepcopy
from hashlib import sha256
from io import BytesIO
from struct import unpack_from

import reader


# Whitelist by parent, including inside historical entries. A flat list of
# element names would accept e.g. an unknown Times/Name extension.
CHILDREN = {
    "KeePassFile": "Meta Root",
    "Meta": ("Generator DatabaseName DatabaseNameChanged DatabaseDescription "
             "DatabaseDescriptionChanged DefaultUserName DefaultUserNameChanged "
             "MaintenanceHistoryDays Color MasterKeyChanged MasterKeyChangeRec "
             "MasterKeyChangeForce MasterKeyChangeForceOnce MemoryProtection "
             "CustomIcons RecycleBinEnabled RecycleBinUUID RecycleBinChanged "
             "EntryTemplatesGroup EntryTemplatesGroupChanged LastSelectedGroup "
             "LastTopVisibleGroup HistoryMaxItems HistoryMaxSize SettingsChanged CustomData"),
    "MemoryProtection": "ProtectTitle ProtectUserName ProtectPassword ProtectURL ProtectNotes",
    "CustomIcons": "Icon",
    "Icon": "UUID Name LastModificationTime Data",
    "CustomData": "Item",
    "Item": "Key Value LastModificationTime",
    "Root": "Group DeletedObjects",
    "DeletedObjects": "DeletedObject",
    "DeletedObject": "UUID DeletionTime",
    "Group": ("UUID Name Notes Tags IconID CustomIconUUID Times IsExpanded "
              "DefaultAutoTypeSequence EnableAutoType EnableSearching LastTopVisibleEntry "
              "CustomData PreviousParentGroup Entry Group"),
    "Entry": ("UUID IconID CustomIconUUID ForegroundColor BackgroundColor OverrideURL "
              "Tags Times QualityCheck PreviousParentGroup String Binary AutoType CustomData History"),
    "Times": "LastModificationTime CreationTime LastAccessTime ExpiryTime Expires UsageCount LocationChanged",
    "String": "Key Value",
    "Binary": "Key Value",
    "AutoType": "Enabled DataTransferObfuscation DefaultSequence Association",
    "Association": "Window KeystrokeSequence",
    "History": "Entry",
}


def known_xml(node, parent=None):
    if node.tag == "Value" and parent == "Binary":
        if set(node.attrib) != {"Ref"} or not node.get("Ref").isdecimal():
            return False
    elif node.tag == "Value" and parent == "String":
        if node.attrib not in ({}, {"Protected": "True"}):
            return False
    elif node.attrib:
        return False
    if node.tag in ("String", "Binary") and [c.tag for c in node] != ["Key", "Value"]:
        return False
    if node.tag in CHILDREN and (node.text or "").strip():
        return False
    children = CHILDREN.get(node.tag, "").split()
    return all(c.tag in children and not (c.tail or "").strip() and known_xml(c, node.tag)
               for c in node)


FILE_LIMIT = 64 << 20
INFLATED_LIMIT = 256 << 20


def outer(data, output):
    if len(data) > FILE_LIMIT:
        raise ValueError("file-limit")
    view = memoryview(data)
    if len(view) < 12:
        raise ValueError("truncated")
    if view[:8] != bytes.fromhex("03d9a29a67fb4bb5"):
        raise ValueError("signature")
    version = unpack_from("<I", view, 8)[0]
    if version not in ((0x40001,) if output else (0x40000, 0x40001)):
        raise ValueError("version")
    header = {}
    pos = 12
    while True:
        if len(view) - pos < 5:
            raise ValueError("truncated")
        tag, length = unpack_from("<BI", view, pos)
        pos += 5
        if tag in header:
            raise ValueError("header")
        if length > len(view) - pos:
            raise ValueError("truncated")
        header[tag] = view[pos:pos + length]
        pos += length
        if not tag:
            break
    if not {0, 2, 3, 4, 7, 11} <= header.keys():
        raise ValueError("header")
    if header[0] not in (b"", b"\r\n\r\n") or len(header[4]) != 32 or len(header[7]) != 16:
        raise ValueError("header")
    if header[3] not in (bytes(4), b"\1\0\0\0"):
        raise ValueError("compression")
    # This profile has a fixed set of fixed-width KDF parameters.
    if len(header[11]) > 256:
        raise ValueError("profile")
    params = BytesIO(header[11])
    if reader.take(params, 2) != b"\0\1":
        raise ValueError("dictionary")
    types = {b"$UUID": (66, 16), b"S": (66, 32), b"V": (4, 4),
             b"M": (5, 8), b"I": (5, 8), b"P": (4, 4)}
    values = {}
    while kind := reader.take(params, 1)[0]:
        name, value = reader.sized(params), reader.sized(params)
        if name in values or types.get(name) != (kind, len(value)):
            raise ValueError("profile")
        values[name] = value
    if params.read() or values.keys() != types.keys():
        raise ValueError("profile")
    if (header[2] != bytes.fromhex("31c1f2e6bf714350be5805216afc5aff")
            or values[b"$UUID"] != bytes.fromhex("9e298b1956db4773b23dfc3ec6f0a1e6")
            or values[b"V"] != b"\x13\0\0\0"):
        raise ValueError("profile")
    costs = tuple(int.from_bytes(values[k], "little") for k in (b"M", b"I", b"P"))
    memory, iterations, lanes = costs
    if not (1 <= lanes <= 8 and 1 <= iterations <= 10
            and 8192 * lanes <= memory <= 512 << 20):
        raise ValueError("kdf-limit")
    # Walk the block envelope without allocating or deriving a key.
    pos += 64
    while True:
        if len(view) - pos < 36:
            raise ValueError("truncated")
        length = unpack_from("<I", view, pos + 32)[0]
        pos += 36
        if length > len(view) - pos:
            raise ValueError("truncated")
        if not length:
            break
        pos += length
    if pos != len(view):
        raise ValueError("trailing data")
    reason = None
    if header.get(12) or (output and 12 in header):
        reason = "public"
    elif header.keys() - {0, 2, 3, 4, 7, 11, 12}:
        reason = "outer-extension"
    elif costs != (64 << 20, 3, 4) or header[3] != b"\1\0\0\0":
        reason = "profile"
    return reason, [sha256(v).digest() for v in (values[b"S"], header[4], header[7])]


def refuse_namespaces(root, declared):
    """KDBX has none. The codec drops prefixes, so x:Entry would pass for Entry.

    The prefix xml needs no declaration, hence the look at every name.
    """
    if declared or any("{" in name for node in root.iter() for name in (node.tag, *node.attrib)):
        raise ValueError("namespace")


def refuse_ambiguous(root):
    """Stop content that the native codec would misread or inflate again."""
    for node in root.iter():
        # Only KDBX 3.1 compresses single values. The codec expands them
        # without a limit, after the payload has passed the expanded limit.
        if "Compressed" in node.attrib:
            raise ValueError("compression")
        if node.tag == "Entry":
            # KeePassXC refuses repeated names. read_entry could release either.
            keys = [key.text or "" for item in node.findall("String") for key in item.findall("Key")]
            if len(keys) != len(set(keys)):
                raise ValueError("duplicate-field")


def inspect_snapshot(data, password, keyfile=None, *, output=False):
    reason, fingerprints = outer(data, output)

    def inspect(inner, root, builder):
        nonlocal reason
        refuse_namespaces(root, builder.namespace)
        refuse_ambiguous(root)
        tags = [tag for tag, _ in inner]
        fields = dict(inner)
        if tags.count(1) != 1 or tags.count(2) != 1:
            raise ValueError("inner-header")
        if (fields[1] != b"\3\0\0\0"
                or fields[2][0] not in (32, 64) or set(tags) - {0, 1, 2, 3}
                or any(value not in (b"\0", b"\1") for tag, value in inner if tag == 3)):
            reason = reason or "inner-extension"
        else:
            fingerprints.append(fields[2][1])
        if builder.markup or root.tag != "KeePassFile" or not known_xml(root):
            reason = reason or "xml-extension"

    snapshot = reader.read(data, password, keyfile, inspect=inspect, limit=INFLATED_LIMIT)
    if output and reason:
        raise ValueError(reason)
    return snapshot, reason, fingerprints


def live_entries(node):
    for name, child in node.items():
        if isinstance(child, dict) and name.partition("[")[0] != "History":
            if name.startswith("Entry["):
                yield child
            yield from live_entries(child)


def released(snapshot):
    """Digest everything read_entry could return, as the codec's open does.

    Takes entries from anywhere in the document, so one that the codec does
    not show counts as a disagreement too.
    """
    def record(*parts):
        framed = b"".join(len(part).to_bytes(8, "little") + part for part in parts)
        records.append(sha256(framed).digest())

    def text(node, name):
        # An absent element is not the same as an empty one.
        if name not in node:
            raise ValueError("reader-disagreement")
        return node[name].get("text", "")

    records, seen = [], set()
    for entry in live_entries(snapshot["KeePassFile"]):
        try:
            uuid = b64decode(text(entry, "UUID").strip(), validate=True)
        except ValueError:
            raise ValueError("reader-disagreement") from None
        if uuid in seen:
            # read_entry takes the first one.
            raise ValueError("duplicate-entry")
        seen.add(uuid)
        record(uuid)
        for item in _children(entry, "String"):
            protected = item.get("Value", {}).get("@Protected") == "True"
            record(uuid, text(item, "Key").encode(), text(item, "Value").encode(), bytes([protected]))
    return sha256(b"".join(sorted(records))).digest()


NIL_UUID = "AAAAAAAAAAAAAAAAAAAAAA=="


def comparison_snapshot(snapshot):
    """Ignore XML indentation only in empty, element-only containers.

    Both readers already omit indentation around child elements. Retain the
    original snapshots for raw diagnostics, including absent vs empty nodes.
    """
    def visit(node):
        for name, value in node.items():
            if not isinstance(value, dict):
                continue
            if (name in ("History", "DeletedObjects") and value.keys() == {"text"}
                    and not value["text"].strip(" \t\r\n")):
                value.clear()
            else:
                visit(value)

    result = deepcopy(snapshot)
    visit(result["KeePassFile"])
    return result


def _children(node, tag):
    for key, child in node.items():
        if key.startswith(tag + "["):
            yield child


def _groups(parent):
    for group in _children(parent, "Group"):
        yield group
        yield from _groups(group)


def _entry_tags(entry):
    # KeePassXC serializes entry lists with commas. Predict just the delimiter
    # substitution for plain tokens. Leave group tags and ambiguous text exact.
    tags = entry.get("Tags", {})
    raw = tags.get("text", "")
    if "," in raw and not any(c in raw for c in (';', '\t', '"', '\\')):
        parts = raw.split(",")
        if all(part and part == part.strip() for part in parts):
            tags["text"] = ";".join(parts)
    for old in _children(entry.get("History", {}), "Entry"):
        _entry_tags(old)


def expected_save(snapshot):
    """Predict serialization from the source alone, never from codec output."""
    expected = comparison_snapshot(snapshot)
    expected["header"]["version"] = 0x40001
    doc = expected["KeePassFile"]
    bin_id = doc.get("Meta", {}).get("RecycleBinUUID", {}).get("text")
    trash = None
    for group in _groups(doc.get("Root", {})):
        for key in ("EnableSearching", "EnableAutoType"):
            if key in group and group[key].get("text") in ("True", "False"):
                group[key]["text"] = group[key]["text"].lower()
        for entry in _children(group, "Entry"):
            _entry_tags(entry)
            entry.setdefault("History", {})
        if bin_id and bin_id != NIL_UUID and group.get("UUID", {}).get("text") == bin_id:
            if trash is not None:
                raise ValueError("recycle-bin")
            trash = group

    if not bin_id or bin_id == NIL_UUID:
        return expected
    if trash is None:
        raise ValueError("recycle-bin")

    # Only the identified recycle bin gets the sparse fixture defaults.
    times = {k: {"text": "APeRdw4AAAA="} for k in
             ("CreationTime", "LastAccessTime", "LastModificationTime", "ExpiryTime", "LocationChanged")}
    times.update(Expires={"text": "False"}, UsageCount={"text": "0"})
    for key, value in {
        "IconID": {"text": "48"}, "IsExpanded": {"text": "True"}, "Times": times,
        "Notes": {}, "DefaultAutoTypeSequence": {}, "EnableAutoType": {"text": "null"},
        "EnableSearching": {"text": "null"}, "LastTopVisibleEntry": {"text": NIL_UUID},
    }.items():
        trash.setdefault(key, value)
    for entry in _children(trash, "Entry"):
        for name in ("ForegroundColor", "BackgroundColor", "OverrideURL", "Tags"):
            entry.setdefault(name, {})
        entry.setdefault("Times", times)
        entry.setdefault("IconID", {"text": "0"})
    return expected
