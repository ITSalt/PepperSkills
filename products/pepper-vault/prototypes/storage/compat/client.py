"""What KeePassXC 2.8.0 makes of a database, predicted from the snapshot before.

Each rule below names one kind of rewriting, says why it happens and where the
source of KeePassXC does it. client_trial.py runs the official program and
fails on any difference that these rules do not predict. Paths are relative to
https://github.com/keepassxreboot/keepassxc/tree/2.8.0/src .
"""
from base64 import b64decode, b64encode
from copy import deepcopy
from datetime import datetime, timezone
from hashlib import sha256
from os import urandom
import re
from struct import unpack
from time import time as clock

from container import body, protect, seal, standard_header
from policy import EPOCH, NIL_UUID, STANDARD, _groups, _one, comparison_snapshot, expected_save, live_entries
import reader

# kind, reason, source. "loss" is data that chapter S2 of the specification
# requires to survive. "change" keeps the data and says it differently.
# "own" is data that KeePassXC adds for itself. A value that was there before and
# comes back changed is a loss, unless the rule looks at the old value and knows
# that the new one means the same.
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
    "protection-changed": ("loss", "An unprotected standard field that MemoryProtection names comes back "
                           "protected, in old states too", "format/KdbxXmlWriter.cpp writeEntry"),
    "attachment-flag": ("loss", "Every attachment is written with the flag for memory protection",
                        "format/Kdbx4Writer.cpp writeAttachments"),
    "foreign-custom-data": ("loss", "A value of the owner or of another program under _LAST_MODIFIED, KnownBad or, in "
                            "the database, KPXC_RANDOM_SLUG is overwritten or removed",
                            "core/CustomData.cpp updateLastModified, format/KdbxXmlReader.cpp parseEntry, "
                            "core/Database.cpp saveAs"),
    "empty-boolean": ("loss", "An empty boolean is read and written as False", "format/KdbxXmlReader.cpp readBool"),
    "version-lowered-data": ("loss", "In a file that becomes 4.0, times of the custom data of the database, "
                             "QualityCheck and PreviousParentGroup of old states, and a PreviousParentGroup "
                             "that names no group are not written",
                             "format/KdbxXmlWriter.cpp writeCustomDataItem, writeEntry"),
    "version-lowered": ("change", "Reading the KDF parameters forgets version 4.1. The file becomes 4.0 unless a "
                        "group tag, a named or dated icon, or QualityCheck False or a known PreviousParentGroup "
                        "of a live object needs 4.1", "core/Database.cpp setKdf, format/KeePass2Writer.cpp kdbxVersionRequired"),
    "tag-separator": ("change", "Entry tags are joined with commas", "core/Entry.cpp tags"),
    "field-order": ("change", "Fields are kept in a map and written in the order of their names",
                    "core/EntryAttributes.h m_attributes"),
    "protection-added": ("change", "A standard field that was absent and that MemoryProtection names is added "
                         "as protected", "format/KdbxXmlWriter.cpp writeEntry"),
    "legacy-quality-check": ("change", "KnownBad true or false in the custom data of an entry becomes QualityCheck",
                             "format/KdbxXmlReader.cpp parseEntry"),
    "unknown-boolean": ("loss", "A boolean that is not an element of its text alone, one of True, False, true, "
                        "false (or null where there are three values), comes back in another form or not at all",
                        "format/KdbxXmlReader.cpp readBool, format/KdbxXmlWriter.cpp writeBool, writeTriState"),
    "boolean-case": ("change", "True and False in the two cases above. EnableAutoType and EnableSearching are written in "
                     "lower case, all others as True or False",
                     "format/KdbxXmlReader.cpp readBool, parseGroup, format/KdbxXmlWriter.cpp writeBool, writeTriState"),
    "default-dropped": ("change", "QualityCheck True and empty group tags equal their absence",
                        "format/KdbxXmlWriter.cpp writeEntry, writeGroup"),
    "default-added": ("change", "Absent elements are written with defaults, the five standard fields included. "
                      "Absent times become the time of reading", "format/KdbxXmlWriter.cpp, core/TimeInfo.cpp"),
    "own-custom-data": ("own", "Every custom data container with other items gets _LAST_MODIFIED with the time of "
                        "reading, and one without them disappears. A save sets KPXC_RANDOM_SLUG in the database",
                        "core/CustomData.cpp updateLastModified, core/Database.cpp saveAs"),
}
LOSSES = frozenset(name for name, (kind, *_) in RULES.items() if kind == "loss")
# A merge is not a save: see merged. Database custom data of the target that a
# newer source does not have is deleted. S2 asks for metadata to stay.
MERGE_LOSS = "merge-removed-data"
# KeePassXC never deletes these (core/CustomData.cpp isProtected).
MERGE_KEEPS = ("_CREATED_", "FDO_SECRETS_EXPOSED_GROUP", "KPXC_REMOTE_SYNC_SETTINGS")
# The clock that reads may be behind the one that wrote. A time this far ahead
# still counts as written by KeePassXC, one further ahead as foreign.
CLOCK_SKEW = 5 * 60
KNOWN_BOOLEANS = ("True", "False", "true", "false")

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


def spoken(text):
    """Seconds of a time as KeePassXC writes it into _LAST_MODIFIED, or None."""
    try:
        time = datetime.strptime(text, "%a %b %d %H:%M:%S %Y GMT").replace(tzinfo=timezone.utc)
    except ValueError:
        return None
    # The same text again: strptime also takes other spaces, digits and a wrong weekday.
    same = f"{time:%a %b} {time.day} {time:%H:%M:%S} {time.year:04} GMT" == text
    return time.timestamp() if same else None


def stamp(text):
    """Seconds of a time element of KDBX 4, or None."""
    try:
        raw = b64decode(text, validate=True)
    except ValueError:
        return None
    return unpack("<q", raw)[0] - EPOCH if len(raw) == 8 and b64encode(raw).decode() == text else None


def slug(text):
    """64 to 511 random bytes in lower case hex (core/Database.cpp saveAs, core/Random.cpp)."""
    return re.fullmatch("(?:[0-9a-f]{2}){64,511}", text) is not None


def own(name, item, timed=False):
    """Whether KeePassXC could have written this custom data item under its own name.

    Exactly the forms that its source writes. In doubt the item is foreign.
    A clock counts from 1970, and nothing was written further in the future
    than CLOCK_SKEW.
    """
    def past(seconds):
        return seconds is not None and 0 <= seconds <= clock() + CLOCK_SKEW

    text = item.get("Value", {}).get("text", "")
    rest = dict(item)
    time = rest.pop("LastModificationTime", None)
    if rest != {"Key": {"text": name}, "Value": {"text": text}}:
        return False
    if time is not None and not (timed and time.keys() == {"text"} and past(stamp(time["text"]))):
        return False
    if name == "_LAST_MODIFIED":
        return time is None and past(spoken(text))
    if name == "KPXC_RANDOM_SLUG":
        return slug(text)
    return text in ("true", "false")


def code_units(text):
    """Qt compares strings by their UTF-16 code units."""
    return text.encode("utf-16-be", "surrogatepass")


def children(node, tag):
    return [child for name, child in node.items() if name.startswith(tag + "[")]


def rewritten(snapshot):
    """The snapshot as KeePassXC holds it after reading, and the rules that applied."""
    result = comparison_snapshot(snapshot)
    used = set()
    document = result["KeePassFile"]
    meta = document["Meta"]

    def booleans(node, names, words=("True", "False")):
        """Qt is not modelled. Known is an element with nothing but its text, exactly
        True, False, true or false, and null where there are three values. KeePassXC
        may read more, such as other cases; anything else is a named loss."""
        for name in names:
            if name not in node:
                continue
            item = node[name]
            text = item.get("text", "")
            empty = not text and "null" not in words
            if empty:
                used.add("empty-boolean")
            known = text in KNOWN_BOOLEANS or text == "null" and "null" in words
            if item.keys() - {"text"} or not (known or empty):
                used.add("unknown-boolean")
            # What KeePassXC writes back, for the text it is sure to read.
            word = "False" if empty else next(
                (word for word in words if text.isascii() and text.lower() == word.lower()), None)
            if word is None:
                continue
            if known and text != word:
                used.add("boolean-case")
            node[name] = {"text": word}

    booleans(meta, ["RecycleBinEnabled"])
    booleans(meta.get("MemoryProtection", {}), ["Protect" + name for name in STANDARD])
    protected = {name for name in STANDARD
                 if meta.get("MemoryProtection", {}).get("Protect" + name, {}).get("text") == "True"}

    def add(node, defaults):
        for name, value in defaults.items():
            if name not in node:
                node[name] = deepcopy(value)
                used.add("default-added")

    def custom_data(node, timed=False, entry=False, sure=True):
        data = node.get("CustomData", {})
        items = children(data, "Item")
        if not items:
            return
        # KeePassXC removes its time when no other item is left. So one that stands alone is not its own.
        last = data.pop("Item[_LAST_MODIFIED]", None)
        used.add("own-custom-data" if last is None or len(items) > 1 and own("_LAST_MODIFIED", last)
                 else "foreign-custom-data")
        for item in children(data, "Item"):
            if not timed and item.pop("LastModificationTime", None) is not None:
                used.add("custom-data-time")
        if entry:
            quality_check(node, data, sure)
        if children(data, "Item"):
            data["Item[_LAST_MODIFIED]"] = {"Key": {"text": "_LAST_MODIFIED"}, "Value": {"text": SPOKEN}}
        else:
            del node["CustomData"]

    def quality_check(node, data, sure):
        old = data.pop("Item[KnownBad]", None)
        if old is None:
            return
        excluded = {"text": "False"}
        bad = old.get("Value", {}).get("text") == "true"
        # An unsure QualityCheck cannot be shown to agree.
        agrees = "QualityCheck" not in node or sure and (node["QualityCheck"] == excluded) == bad
        used.add("legacy-quality-check" if own("KnownBad", old) and agrees else "foreign-custom-data")
        # The later element wins. The snapshot keeps the order of the file.
        order = list(node)
        if "QualityCheck" not in node or order.index("QualityCheck") < order.index("CustomData"):
            node.pop("QualityCheck", None)
            if bad:
                node["QualityCheck"] = excluded

    def common(node, defaults, sure=True):
        for name in UNKNOWN:
            if node.pop(name, None) is not None:
                used.add("unknown-element")
        booleans(node.get("Times", {}), ["Expires"])
        add(node, {**defaults, "Times": TIMES})
        if node.get("CustomIconUUID", {}).get("text", NIL_UUID) != NIL_UUID and node["IconID"] != {"text": "0"}:
            node["IconID"] = {"text": "0"}
            used.add("icon-number")
        custom_data(node, entry=defaults is ENTRY, sure=sure)

    def entry(node, live):
        check = node.get("QualityCheck")
        sure = check is None or check.keys() == {"text"} and check["text"] in KNOWN_BOOLEANS
        booleans(node, ["QualityCheck"])
        booleans(node.get("AutoType", {}), ["Enabled"])
        common(node, ENTRY, sure)
        raw = node["Tags"].get("text", "")
        tags = [tag.strip() for tag in re.split("[,;\t]", raw) if tag]
        order = sorted(set(tags), key=code_units)
        if tags != order or re.sub("[,;\t]", ",", raw) != ",".join(tags):
            used.add("tag-list")
        elif raw != ",".join(tags):
            used.add("tag-separator")
        node["Tags"] = {"text": ",".join(order)} if tags else {}
        if node.get("QualityCheck") == {"text": "True"}:
            del node["QualityCheck"]
            used.add("default-dropped")
        present = set(node)
        add(node, {f"String[{name}]": {"Key": {"text": name}, "Value": {}} for name in STANDARD})
        for name in protected:
            if "@Protected" not in node[f"String[{name}]"]["Value"]:
                node[f"String[{name}]"]["Value"]["@Protected"] = "True"
                used.add("protection-changed" if f"String[{name}]" in present else "protection-added")
        order = sorted((name[7:-1] for name in node if name.startswith("String[")), key=code_units)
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
        booleans(node, ["IsExpanded"])
        booleans(node, ["EnableAutoType", "EnableSearching"], ("true", "false", "null"))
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
                            ] + [(state, ["QualityCheck", "PreviousParentGroup"]) for state in old
                            ] + [(node, ["PreviousParentGroup"]) for node in
                                 [*_groups(document["Root"]), *live_entries(document)]]:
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
    """A save sets random data against deduplication. Returns the rules too."""
    result = deepcopy(expected)
    data = result["KeePassFile"]["Meta"].setdefault("CustomData", {})
    old = data.get("Item[KPXC_RANDOM_SLUG]")
    # Only KDBX 4.1 has the time of an item.
    timed = result["header"]["version"] == 0x40001
    used = {"own-custom-data" if old is None or own("KPXC_RANDOM_SLUG", old, timed) else "foreign-custom-data"}
    data["Item[KPXC_RANDOM_SLUG]"] = {"Key": {"text": "KPXC_RANDOM_SLUG"}, "Value": {"text": SLUG}}
    if timed:
        data["Item[KPXC_RANDOM_SLUG]"]["LastModificationTime"] = {"text": NOW}
    data["Item[_LAST_MODIFIED]"] = {"Key": {"text": "_LAST_MODIFIED"}, "Value": {"text": SPOKEN}}
    return result, used


def edited(expected, uuid, changes, oversized=0):
    """One edit of an entry in either program: the old state joins the history,
    two times are set.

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


def ours(snapshot, uuid, changes):
    """What our command makes of the snapshot before its edit."""
    result, lost = edited(expected_save(snapshot), uuid, changes)
    assert not lost
    return result


def merged(expected, source):
    """The database custom data after KeePassXC merged a source that is newer.

    expected is the target as rewritten, source what KeePassXC reads from the
    source. Merger.cpp mergeMetadata: keys of the target that the source does
    not have are removed, other keys of the source are copied, except the two
    that KeePassXC makes itself. A source that is not newer brings nothing.
    Returns the result and the removed keys, which are the loss MERGE_LOSS.
    """
    def items(snapshot):
        data = snapshot["KeePassFile"]["Meta"].get("CustomData", {})
        return {item["Key"]["text"]: item for item in children(data, "Item")}

    result = deepcopy(expected)
    theirs = items(source)
    data = result["KeePassFile"]["Meta"].get("CustomData", {})
    removed = {key for key in items(expected)
               if key not in theirs and key not in MERGE_KEEPS and not key.startswith("KPXC_BROWSER_")}
    for key in removed:
        del data[f"Item[{key}]"]
    for key, item in theirs.items():
        old = data.get(f"Item[{key}]", {}).get("Value", {})
        if key not in ("_LAST_MODIFIED", "KPXC_RANDOM_SLUG") and old != item.get("Value", {}):
            data[f"Item[{key}]"] = {**deepcopy(item), "LastModificationTime": {"text": NOW}}
    return result, removed


def settle(expected, actual, begin, end):
    """Replace each stand-in by the actual value, once that value is plausible."""
    def fits(kind, text):
        if kind == SLUG:
            return slug(text)
        seconds = stamp(text) if kind == NOW else spoken(text)
        return seconds is not None and int(begin) <= seconds <= end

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
