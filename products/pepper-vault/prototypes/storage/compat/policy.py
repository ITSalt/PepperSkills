"""Narrow, synthetic KDBX 4.x profile for the codec experiment."""
from copy import deepcopy
from hashlib import sha256
from io import BytesIO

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


def outer(data, output):
    source = BytesIO(data)
    reader.take(source, 8)  # reader checks signature and authenticates the entire header
    version = int.from_bytes(reader.take(source, 4), "little")
    if version not in ((0x40001,) if output else (0x40000, 0x40001)):
        raise ValueError("version")
    pairs = list(reader.fields(source))
    header = dict(pairs)
    if len(header) != len(pairs) or not {0, 2, 3, 4, 7, 11} <= header.keys():
        raise ValueError("header")
    if header[0] not in (b"", b"\r\n\r\n") or len(header[4]) != 32 or len(header[7]) != 16:
        raise ValueError("header")
    if header[3] not in (bytes(4), b"\1\0\0\0"):
        raise ValueError("compression")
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
    # reader independently checks AES-256-CBC, Argon2id and V=19.
    costs = tuple(int.from_bytes(values[k], "little") for k in (b"M", b"I", b"P"))
    reason = None
    if header.get(12) or (output and 12 in header):
        reason = "public"
    elif header.keys() - {0, 2, 3, 4, 7, 11, 12}:
        reason = "outer-extension"
    elif costs != (64 << 20, 3, 4) or header[3] != b"\1\0\0\0":
        reason = "profile"
    return reason, [sha256(v).digest() for v in (values[b"S"], header[4], header[7])]


def inspect_snapshot(data, password, keyfile=None, *, output=False):
    reason, fingerprints = outer(data, output)

    def inspect(inner, root):
        nonlocal reason
        tags = [tag for tag, _ in inner]
        fields = dict(inner)
        if (tags.count(1) != 1 or tags.count(2) != 1 or fields[1] != b"\3\0\0\0"
                or fields[2][0] not in (32, 64) or set(tags) - {0, 1, 2, 3}
                or any(value not in (b"\0", b"\1") for tag, value in inner if tag == 3)):
            reason = reason or "inner-extension"
        else:
            fingerprints.append(fields[2][1])
        if root.tag != "KeePassFile" or not known_xml(root):
            reason = reason or "xml-extension"

    snapshot = reader.read(data, password, keyfile, inspect=inspect)
    if output and reason:
        raise ValueError(reason)
    return snapshot, reason, fingerprints


def expected_save(snapshot):
    """Predict only explicit serialization defaults of the sparse trash fixture.

    Keep the raw comparison separately. Never erase an existing value, ignore a
    changed path, or use candidate output to decide the expected value.
    """
    expected = deepcopy(snapshot)
    expected["header"]["version"] = 0x40001
    doc = expected["KeePassFile"]
    trash_key = "Group[" + doc["Meta"]["RecycleBinUUID"]["text"] + "]"
    group, = (group for key, group in doc["Root"].items() if key.startswith("Group["))
    for key in ("EnableSearching", "EnableAutoType"):
        if key in group and group[key].get("text") in ("True", "False"):
            group[key]["text"] = group[key]["text"].lower()
    trash = group[trash_key]
    times = {k: {"text": "APeRdw4AAAA="} for k in
             ("CreationTime", "LastAccessTime", "LastModificationTime", "ExpiryTime", "LocationChanged")}
    times.update(Expires={"text": "False"}, UsageCount={"text": "0"})
    for key, value in {
        "IconID": {"text": "48"}, "IsExpanded": {"text": "True"}, "Times": times,
        "Notes": {}, "DefaultAutoTypeSequence": {}, "EnableAutoType": {"text": "null"},
        "EnableSearching": {"text": "null"}, "LastTopVisibleEntry": {"text": "AAAAAAAAAAAAAAAAAAAAAA=="},
    }.items():
        trash.setdefault(key, value)
    for key, entry in trash.items():
        if key.startswith("Entry["):
            for name in ("ForegroundColor", "BackgroundColor", "OverrideURL", "Tags"):
                entry.setdefault(name, {})
            entry.setdefault("Times", times)
            entry.setdefault("IconID", {"text": "0"})
            entry.setdefault("History", {"text": "\n\t\t\t\t\t"})
    return expected
