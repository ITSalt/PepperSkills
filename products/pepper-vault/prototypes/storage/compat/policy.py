"""Narrow, synthetic KDBX 4.x profile for the codec experiment."""
from base64 import b64decode, b64encode
from copy import deepcopy
from hashlib import sha256
from io import BytesIO
import json
import re
from struct import pack, unpack_from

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


# Edits. The codec applies an operation, and expected_edit predicts the saved
# snapshot from the snapshot before it. The adapter accepts no other result.
OPERATIONS = {
    "set-field": ("uuid", "text", "text", "flag"),
    "remove-field": ("uuid", "text"),
    "add-entry": ("uuid", "text", "text", "text", "text", "text"),
    "remove-entry": ("uuid",),
    "set-attachment": ("uuid", "text", "bytes"),
    "remove-attachment": ("uuid", "text"),
}
STANDARD = ("Title", "UserName", "Password", "URL", "Notes")
EPOCH = 62135596800  # seconds from year 1 to 1970
# What an XML 1.0 document cannot carry. The codec drops such characters.
UNWRITABLE = re.compile("[^\t\n\r\x20-\ud7ff\ue000-\ufffd\U00010000-\U0010ffff]")


def edit_script(operations, now):
    """Check the operations and frame them for the codec."""
    if type(now) is not int or not 0 <= now < 1 << 40 or not operations:
        raise ValueError("edit")
    parts = [pack("<q", now)]
    for name, *arguments in operations:
        kinds = OPERATIONS.get(name)
        if kinds is None or len(kinds) != len(arguments):
            raise ValueError("edit")
        parts.append(name.encode())
        for kind, value in zip(kinds, arguments):
            if kind == "flag":
                if type(value) is not bool:
                    raise ValueError("edit")
                value = bytes([value])
            elif kind == "text":
                if type(value) is not str or UNWRITABLE.search(value):
                    raise ValueError("invalid-value")
                value = value.encode()
            elif type(value) is not bytes or (kind == "uuid" and len(value) != 16):
                raise ValueError("edit")
            parts.append(value)
    return b"".join(pack("<I", len(part)) + part for part in parts)


def kdbx_time(now):
    return b64encode(pack("<q", now + EPOCH)).decode()


def _leaf(text, protected=False):
    # An empty element has no text member. See README.txt.
    return ({"@Protected": "True"} if protected else {}) | ({"text": text} if text else {})


def _find(node, label, path=()):
    """Yield (parent, groups on the way) for every live object with this label."""
    for name, child in node.items():
        if name == label:
            yield node, path
        if isinstance(child, dict) and name.startswith("Group["):
            yield from _find(child, label, (*path, child))


def _one(root, label, code):
    found = list(_find(root, label))
    if len(found) != 1 or label + "#1" in found[0][0]:
        raise ValueError(code)
    return found[0]


def _labels(node):
    """Every identity in the document, history and deleted objects included."""
    for name, child in node.items():
        if isinstance(child, dict):
            if "[" in name:
                yield name.partition("[")[2].partition("]")[0]
            if "UUID" in child:
                yield child["UUID"].get("text")
            yield from _labels(child)


def _archive(doc, entry, now):
    """What every edit of an entry does: keep the old state and set two times."""
    old = deepcopy(entry)
    old.pop("History", None)
    history = entry.setdefault("History", {})
    items = [history[f"Entry[{index}]"] for index in range(len(history))] + [old]
    try:
        limit = int(doc["Meta"]["HistoryMaxItems"]["text"])
    except (KeyError, ValueError):
        raise ValueError("history-limit") from None
    # A negative limit keeps everything. The size limit is not predicted: if
    # the codec applies it, the result differs and the edit is refused.
    if limit >= 0:
        items = items[max(0, len(items) - limit):]
    history.clear()
    history.update((f"Entry[{index}]", item) for index, item in enumerate(items))
    for name in ("LastModificationTime", "LastAccessTime"):
        entry["Times"][name] = {"text": kdbx_time(now)}


def expected_edit(baseline, operations, now, actual):
    """Predict the snapshot after the operations.

    baseline is the snapshot that a plain save of the source gives. Only the
    identity of a new entry is taken from actual, the independent reading of
    the result, and it must be new to the whole document.
    """
    # No shared members: expected_save gives several entries the same Times.
    expected = json.loads(json.dumps(baseline))
    doc = expected["KeePassFile"]
    root = doc["Root"]
    for name, *arguments in operations:
        label = "Entry[%s]" % b64encode(arguments[0]).decode()
        if name == "add-entry":
            label = "Group" + label[5:]
            parent, _ = _one(root, label, "group")
            group = parent[label]
            spot = _one(actual["KeePassFile"]["Root"], label, "edit-mismatch")[0][label]
            new = [key for key in spot if key.startswith("Entry[") and key not in group]
            known = set(_labels(doc))
            if len(new) != 1 or new[0][6:-1] in known or len(b64decode(new[0][6:-1], validate=True)) != 16:
                raise ValueError("edit-mismatch")
            stamp = {"text": kdbx_time(now)}
            entry = {"UUID": {"text": new[0][6:-1]}, "IconID": {"text": "0"}, "ForegroundColor": {},
                     "BackgroundColor": {}, "OverrideURL": {}, "Tags": {}, "History": {},
                     "Times": {key: dict(stamp) for key in ("LastModificationTime", "CreationTime",
                                                            "LastAccessTime", "ExpiryTime", "LocationChanged")}
                     | {"Expires": {"text": "False"}, "UsageCount": {"text": "0"}},
                     "AutoType": {"Enabled": {"text": "True"}, "DataTransferObfuscation": {"text": "0"},
                                  "DefaultSequence": {}},
                     "field-order": list(STANDARD)}
            for key, value in zip(STANDARD, arguments[1:]):
                entry[f"String[{key}]"] = {"Key": {"text": key}, "Value": _leaf(value, key == "Password")}
            group[new[0]] = entry
            continue
        parent, groups = _one(root, label, "entry")
        entry = parent[label]
        if name == "remove-entry":
            meta = doc.get("Meta", {})
            bin_id = meta.get("RecycleBinUUID", {}).get("text")
            enabled = meta.get("RecycleBinEnabled", {}).get("text") == "True"
            inside = any(group.get("UUID", {}).get("text") == bin_id for group in groups)
            del parent[label]
            if enabled and not inside:
                # The codec would make a recycle bin with a random identity.
                if not bin_id or bin_id == NIL_UUID:
                    raise ValueError("unsupported-edit")
                trash, _ = _one(root, f"Group[{bin_id}]", "recycle-bin")
                entry["Times"]["LocationChanged"] = {"text": kdbx_time(now)}
                entry["PreviousParentGroup"] = {"text": parent["UUID"]["text"]}
                trash[f"Group[{bin_id}]"][label] = entry
            else:
                gone = "DeletedObject[%s]" % entry["UUID"]["text"]
                if gone in root.get("DeletedObjects", {gone: None}):
                    raise ValueError("unsupported-edit")
                root["DeletedObjects"][gone] = {"UUID": dict(entry["UUID"]),
                                                "DeletionTime": {"text": kdbx_time(now)}}
            continue
        kind = "String" if "field" in name else "Binary"
        item = f"{kind}[{arguments[1]}]"
        if item + "#1" in entry or (name.startswith("remove") and item not in entry):
            raise ValueError("field" if kind == "String" else "attachment")
        _archive(doc, entry, now)
        if name == "set-field":
            if item not in entry:
                entry.setdefault("field-order", []).append(arguments[1])
            entry[item] = {"Key": _leaf(arguments[1]), "Value": _leaf(arguments[2], arguments[3])}
        elif name == "set-attachment":
            content = {"flags": 1, "sha256": sha256(arguments[2]).hexdigest()}
            entry[item] = {"Key": _leaf(arguments[1]), "Value": {"content": content}}
        else:
            del entry[item]
            if kind == "String":
                entry["field-order"].remove(arguments[1])
    return expected
