"""What KeePassXC 2.8.0 makes of a database, predicted from the snapshot before.

Each rule below names one kind of rewriting, says why it happens and where the
source of KeePassXC does it. client_trial.py runs the official program and
fails on any difference that these rules do not predict. Paths are relative to
https://github.com/keepassxreboot/keepassxc/tree/2.8.0/src .
"""
from base64 import b64decode
from copy import deepcopy
from datetime import datetime, timezone
from hashlib import sha256
from os import urandom
import re
from struct import unpack

from container import body, protect, seal, standard_header
from policy import EPOCH, NIL_UUID, STANDARD, _groups, _one, comparison_snapshot, live_entries
import reader

# kind, reason, source. "loss" is data that chapter S2 of the specification
# requires to survive. "change" keeps the data and says it differently.
# "own" is data that KeePassXC adds for itself.
RULES = {
    "carriage-return": ("loss", "Values outside the protected stream are written with a bare CR, which every "
                        "XML parser reads as LF. CR LF and CR become LF", "format/KdbxXmlWriter.cpp writeEntry, writeString"),
    "control-characters": ("loss", "U+007F to U+009F without U+0085 are cut from values outside the protected stream",
                           "format/KdbxXmlWriter.cpp stripInvalidXml10Chars"),
    "icon-number": ("loss", "Setting the custom icon resets the number of the standard icon to 0",
                    "core/Entry.cpp and core/Group.cpp setIcon(QUuid)"),
    "custom-data-time": ("loss", "The time of a custom data item is written for the database only, not for "
                         "groups and entries", "format/KdbxXmlWriter.cpp writeCustomDataItem"),
    "force-once": ("loss", "MasterKeyChangeForceOnce is not read", "format/KdbxXmlReader.cpp parseMeta"),
    "unknown-element": ("loss", "Unknown elements are skipped with a warning",
                        "format/KdbxXmlReader.cpp skipCurrentElement"),
    "unnamed-attachment": ("loss", "The content of an attachment with an empty name is not looked up",
                           "format/KdbxXmlReader.cpp parseEntry, binaryRefs"),
    "history-limit": ("loss", "An edit applies HistoryMaxItems and HistoryMaxSize of the database to the "
                      "edited entry, oldest states first", "core/Entry.cpp endUpdate, truncateHistory"),
    "tag-list": ("loss", "Entry tags are split at comma, semicolon and tab, trimmed, sorted and freed of "
                 "duplicates", "core/Entry.cpp setTags"),
    "version-lowered-data": ("loss", "In a file that becomes 4.0, times of the custom data of the database and "
                             "QualityCheck and PreviousParentGroup of old states are not written",
                             "format/KdbxXmlWriter.cpp writeCustomDataItem, writeEntry"),
    "version-lowered": ("change", "Reading the KDF parameters forgets version 4.1. The file becomes 4.0 unless a "
                        "group tag, a named or dated icon, or QualityCheck False or a known PreviousParentGroup "
                        "of a live object needs 4.1", "core/Database.cpp setKdf, format/KeePass2Writer.cpp kdbxVersionRequired"),
    "tag-separator": ("change", "Entry tags are joined with commas", "core/Entry.cpp tags"),
    "field-order": ("change", "Fields are kept in a map and written in the order of their names",
                    "core/EntryAttributes.h m_attributes"),
    "protection-added": ("change", "A standard field that MemoryProtection names becomes protected",
                         "format/KdbxXmlWriter.cpp writeEntry"),
    "attachment-flag": ("change", "Every attachment is written with the flag for memory protection",
                        "format/Kdbx4Writer.cpp writeAttachments"),
    "boolean-case": ("change", "EnableAutoType and EnableSearching are written in lower case",
                     "format/KdbxXmlWriter.cpp writeTriState"),
    "default-dropped": ("change", "QualityCheck True and empty group tags equal their absence",
                        "format/KdbxXmlWriter.cpp writeEntry, writeGroup"),
    "default-added": ("change", "Absent elements are written with defaults, the five standard fields included. "
                      "Absent times become the time of reading", "format/KdbxXmlWriter.cpp, core/TimeInfo.cpp"),
    "own-custom-data": ("own", "Every nonempty custom data container gets _LAST_MODIFIED with the time of reading. "
                        "A save adds KPXC_RANDOM_SLUG to the database", "core/CustomData.cpp set, core/Database.cpp saveAs"),
}
LOSSES = frozenset(name for name, (kind, *_) in RULES.items() if kind == "loss")

# Stand-ins for values that only the actual file can supply. settle checks them.
NOW, SPOKEN, SLUG = "\0now", "\0spoken", "\0slug"
CUT = re.compile("[\x7f-\x84\x86-\x9f\ufffe\uffff]")
UNKNOWN = ("FutureMeta", "FutureEntry")
GROUP = {"Notes": {}, "IconID": {"text": "48"}, "IsExpanded": {"text": "True"}, "DefaultAutoTypeSequence": {},
         "EnableAutoType": {"text": "null"}, "EnableSearching": {"text": "null"},
         "LastTopVisibleEntry": {"text": NIL_UUID}}
ENTRY = {"IconID": {"text": "0"}, "ForegroundColor": {}, "BackgroundColor": {}, "OverrideURL": {}, "Tags": {},
         "AutoType": {"Enabled": {"text": "True"}, "DataTransferObfuscation": {"text": "0"}, "DefaultSequence": {}}}
TIMES = {**{name: {"text": NOW} for name in ("CreationTime", "LastModificationTime", "LastAccessTime",
                                             "ExpiryTime", "LocationChanged")},
         "Expires": {"text": "False"}, "UsageCount": {"text": "0"}}


def children(node, tag):
    return [child for name, child in node.items() if name.startswith(tag + "[")]


def rewritten(snapshot):
    """The snapshot as KeePassXC holds it after reading, and the rules that applied."""
    result = comparison_snapshot(snapshot)
    used = set()
    document = result["KeePassFile"]
    meta = document["Meta"]
    protected = {name for name in STANDARD
                 if meta.get("MemoryProtection", {}).get("Protect" + name, {}).get("text") == "True"}

    def add(node, defaults):
        for name, value in defaults.items():
            if name not in node:
                node[name] = deepcopy(value)
                used.add("default-added")

    def custom_data(node, timed):
        items = children(node.get("CustomData", {}), "Item")
        if not items:
            return
        for item in items:
            if not timed and item.pop("LastModificationTime", None):
                used.add("custom-data-time")
        node["CustomData"]["Item[_LAST_MODIFIED]"] = {"Key": {"text": "_LAST_MODIFIED"}, "Value": {"text": SPOKEN}}
        used.add("own-custom-data")

    def common(node, defaults):
        for name in UNKNOWN:
            if node.pop(name, None) is not None:
                used.add("unknown-element")
        add(node, {**defaults, "Times": TIMES})
        if node.get("CustomIconUUID", {}).get("text", NIL_UUID) != NIL_UUID and node["IconID"] != {"text": "0"}:
            node["IconID"] = {"text": "0"}
            used.add("icon-number")
        custom_data(node, False)

    def entry(node, live):
        common(node, ENTRY)
        raw = node["Tags"].get("text", "")
        tags = [tag.strip() for tag in re.split("[,;\t]", raw) if tag]
        if tags != sorted(set(tags)) or re.sub("[,;\t]", ",", raw) != ",".join(tags):
            used.add("tag-list")
        elif raw != ",".join(tags):
            used.add("tag-separator")
        node["Tags"] = {"text": ",".join(sorted(set(tags)))} if tags else {}
        if node.get("QualityCheck") == {"text": "True"}:
            del node["QualityCheck"]
            used.add("default-dropped")
        add(node, {f"String[{name}]": {"Key": {"text": name}, "Value": {}} for name in STANDARD})
        for name in protected:
            if "@Protected" not in node[f"String[{name}]"]["Value"]:
                node[f"String[{name}]"]["Value"]["@Protected"] = "True"
                used.add("protection-added")
        # The map of Qt compares UTF-16 code units.
        order = sorted((name[7:-1] for name in node if name.startswith("String[")),
                       key=lambda name: name.encode("utf-16-be"))
        if order != node.get("field-order"):
            node["field-order"] = order
            used.add("field-order")
        for name, item in node.items():
            if name.startswith("Binary["):
                content = item["Value"]["content"]
                if content["flags"] != 1:
                    content["flags"] = 1
                    used.add("attachment-flag")
                if name == "Binary[]" and content["sha256"] != sha256(b"").hexdigest():
                    content["sha256"] = sha256(b"").hexdigest()
                    used.add("unnamed-attachment")
        if live:
            add(node, {"History": {}})
            for old in children(node["History"], "Entry"):
                entry(old, False)

    def group(node):
        common(node, GROUP)
        for name in ("EnableAutoType", "EnableSearching"):
            text = node[name].get("text", "")
            if text != text.lower():
                node[name] = {"text": text.lower()}
                used.add("boolean-case")
        if node.get("Tags") == {}:
            del node["Tags"]
            used.add("default-dropped")
        for child in children(node, "Entry"):
            entry(child, True)
        for child in children(node, "Group"):
            group(child)

    def texts(node):
        """Everything outside the protected stream travels as plain XML text."""
        if "@Protected" not in node and "text" in node:
            text = CUT.sub("", node["text"])
            if text != node["text"]:
                used.add("control-characters")
            if "\r" in text:
                text = text.replace("\r\n", "\n").replace("\r", "\n")
                used.add("carriage-return")
            node["text"] = text
            if not text:
                del node["text"]
        for child in node.values():
            if isinstance(child, dict):
                texts(child)

    for root in children(document["Root"], "Group"):
        group(root)
    for name in UNKNOWN:
        if meta.pop(name, None) is not None:
            used.add("unknown-element")
    if meta.pop("MasterKeyChangeForceOnce", None) is not None:
        used.add("force-once")
    custom_data(meta, True)
    if result["header"]["version"] == 0x40001 and not needs_41(document):
        result["header"]["version"] = 0x40000
        used.add("version-lowered")
        old = [state for entry in live_entries(document) for state in children(entry["History"], "Entry")]
        for node, names in [(item, ["LastModificationTime"]) for item in children(meta.get("CustomData", {}), "Item")
                            ] + [(state, ["QualityCheck", "PreviousParentGroup"]) for state in old]:
            for name in names:
                if node.pop(name, None) is not None:
                    used.add("version-lowered-data")
    texts(document)
    return result, used


def needs_41(document):
    """What KeePassXC looks at when it chooses the version."""
    groups = list(_groups(document["Root"]))
    known = {group["UUID"]["text"] for group in groups}
    live = groups + list(live_entries(document))
    return (any("Tags" in group for group in groups)
            or any(node.get("PreviousParentGroup", {}).get("text") in known for node in live)
            or any(node.get("QualityCheck") == {"text": "False"} for node in live)
            or any(icon.get("Name") or "LastModificationTime" in icon
                   for icon in children(document["Meta"].get("CustomIcons", {}), "Icon")))


def saved(expected):
    """A save adds random data against deduplication."""
    result = deepcopy(expected)
    data = result["KeePassFile"]["Meta"].setdefault("CustomData", {})
    data["Item[KPXC_RANDOM_SLUG]"] = {"Key": {"text": "KPXC_RANDOM_SLUG"}, "Value": {"text": SLUG}}
    if result["header"]["version"] == 0x40001:
        data["Item[KPXC_RANDOM_SLUG]"]["LastModificationTime"] = {"text": NOW}
    data["Item[_LAST_MODIFIED]"] = {"Key": {"text": "_LAST_MODIFIED"}, "Value": {"text": SPOKEN}}
    return result


def edited(expected, uuid, changes, oversized=0):
    """One edit of an entry: the old state joins the history, two times are set.

    changes maps members of the entry to their new content. oversized is the
    number of oldest states that exceed HistoryMaxSize, which the snapshot
    does not show because it keeps only fingerprints of attachments.
    """
    result = deepcopy(expected)
    label = f"Entry[{uuid}]"
    entry = _one(result["KeePassFile"]["Root"], label, "entry")[0][label]
    old = deepcopy(entry)
    states = [*children(old.pop("History"), "Entry"), old]
    limit = int(result["KeePassFile"]["Meta"]["HistoryMaxItems"]["text"])
    kept = states[max(oversized, len(states) - limit if limit >= 0 else 0):]
    entry["History"] = {f"Entry[{index}]": state for index, state in enumerate(kept)}
    for name, content in deepcopy(changes).items():
        # A new value leaves the protection of its field alone.
        for mark in ["@Protected"][:"@Protected" in entry.get(name, {}).get("Value", {})]:
            content["Value"][mark] = "True"
        entry[name] = content
    for name in ("LastModificationTime", "LastAccessTime"):
        entry["Times"][name] = {"text": NOW}
    return result, {"history-limit"} if len(kept) < len(states) else set()


def settle(expected, actual, begin, end):
    """Replace each stand-in by the actual value, once that value is plausible."""
    def fits(kind, text):
        try:
            if kind == SLUG:
                return re.fullmatch("[0-9a-f]{128,1024}", text) is not None
            if kind == NOW:
                seconds = unpack("<q", b64decode(text, validate=True))[0] - EPOCH
            else:
                seconds = datetime.strptime(text, "%a %b %d %H:%M:%S %Y GMT").replace(tzinfo=timezone.utc).timestamp()
        except ValueError:
            return False
        return int(begin) <= seconds <= end

    def walk(a, b):
        for name, value in a.items():
            other = b.get(name)
            if isinstance(value, dict) and isinstance(other, dict):
                walk(value, other)
            elif value in (NOW, SPOKEN, SLUG) and isinstance(other, str) and fits(value, other):
                a[name] = other

    result = deepcopy(expected)
    walk(result, actual)
    return result


def without_content(snapshot):
    """An export names attachments and leaves out what they hold. It has every
    value as plain text, so it cannot show a CR, not even in a protected one."""
    def walk(node):
        node.pop("content", None)
        if "text" in node:
            node["text"] = node["text"].replace("\r\n", "\n").replace("\r", "\n")
        for child in node.values():
            if isinstance(child, dict):
                walk(child)

    result = deepcopy(snapshot)
    del result["header"]
    walk(result)
    return result


def exported(xml):
    """The snapshot of an XML export: what KeePassXC itself read from the file.

    Sealing the export into a container lets the one projection of reader.py
    serve both. KeePassXC alone has parsed the original file by then.
    """
    key, password = urandom(64), b"synthetic-marker-export"
    xml = protect(xml.replace(b' ProtectInMemory="True"', b' Protected="True"'), key)
    records = [(1, b"\3\0\0\0"), (2, key), (3, b"\1")]
    return comparison_snapshot(reader.read(seal(standard_header(compressed=False), body(records, xml), password), password))
