"""Generate synthetic KDBX files. See https://keepass.info/help/kb/kdbx.html."""
from base64 import b64encode
import gzip
from hashlib import sha256, sha512
import hmac
from os import urandom
from struct import pack
from xml.etree import ElementTree as ET

from primitives import cipher, derive

MIB = 1 << 20
AES = bytes.fromhex("31c1f2e6bf714350be5805216afc5aff")
ARGON = bytes.fromhex("9e298b1956db4773b23dfc3ec6f0a1e6")
KEY = sha256(b"fixture-key-component").digest()


def key_file(component):
    return (f'<KeyFile><Meta><Version>2.0</Version></Meta><Key><Data '
            f'Hash="{sha256(component).hexdigest()[:8].upper()}">{component.hex().upper()}'
            '</Data></Key></KeyFile>').encode()


KEYFILE = key_file(KEY)
BASE_LOSSES = ("uuid", "protection", "unicode", "newlines", "history", "attachment",
               "metadata", "tags", "recycle", "deleted", "history-attachment",
               "unknown-entry", "unknown-meta", "order", "icon")


# Remove one subtree at a time, after constructing the full reference.
# Selectors are relative to the live objects, never historical copies.
REMOVALS = {
    "entry-times": ("entry", "Times"),
    "group-times": ("group", "Times"),
    "entry-expiry": ("entry", "Times/ExpiryTime"),
    "group-expiry": ("group", "Times/ExpiryTime"),
    "entry-expires": ("entry", "Times/Expires"),
    "group-expires": ("group", "Times/Expires"),
    "meta-custom": ("meta", "CustomData"),
    "group-custom": ("group", "CustomData"),
    "entry-custom": ("entry", "CustomData"),
    "auto-type": ("entry", "AutoType"),
    "association": ("entry", "AutoType/Association[2]"),
    "foreground": ("entry", "ForegroundColor"),
    "background": ("entry", "BackgroundColor"),
    "override": ("entry", "OverrideURL"),
    "group-notes": ("group", "Notes"),
    "group-tags": ("group", "Tags"),
    "icon-name": ("icon", "Name"),
    "icon-modified": ("icon", "LastModificationTime"),
    "empty-plain": ("entry", "String[Key='Empty']/Value"),
    "empty-protected": ("entry", "String[Key='EmptyProtected']/Value"),
}
LOSS_CLASSES = {case: case for case in BASE_LOSSES}
LOSS_CLASSES.update(dict.fromkeys(REMOVALS, "metadata"))
LOSS_CLASSES.update({"group-tags": "tags", "plain-newlines": "newlines",
                     "empty-plain": "value", "empty-protected": "value",
                     "unknown-entry": "extension", "unknown-meta": "extension"})
LOSSES = tuple(LOSS_CLASSES)


def b64(data):
    return b64encode(data).decode()


def field(index, data):
    return pack("<BI", index, len(data)) + data


def variants(**items):
    return b'\x00\x01' + b''.join(
        field(0x42 if isinstance(value, bytes) else 4 if name in ("P", "V") else 5,
              name.encode()) + pack("<I", len(raw)) + raw
        for name, value in items.items()
        for raw in [value if isinstance(value, bytes) else
                    pack("<I" if name in ("P", "V") else "<Q", value)]
    ) + b'\0'


def payload(case, minor, stream_key, *, notes="marker-group-notes",
            password="marker-password", history_title="marker-title-old"):
    def uid(name):
        return b64(sha256(name.encode()).digest()[:16])

    def node(parent, tag, text=None, **attrs):
        element = ET.SubElement(parent, tag, attrs)
        element.text = text
        return element

    def timestamp(offset):
        return b64(pack("<Q", 63840000000 + offset))

    def custom(parent, label, offset):
        data = node(parent, "CustomData")
        for i, name in enumerate((label, label + "-second")):
            item = node(data, "Item")
            node(item, "Key", f"marker-{name}-key")
            node(item, "Value", f"marker-{name}-value")
            if minor:
                node(item, "LastModificationTime", timestamp(offset + i))

    def times(parent, offset):
        item = node(parent, "Times")
        for index, tag in enumerate(("CreationTime", "LastModificationTime",
                                     "LastAccessTime", "LocationChanged")):
            node(item, tag, timestamp(offset + index))
        node(item, "ExpiryTime", timestamp(offset + 500000000))
        node(item, "Expires", "True")
        node(item, "UsageCount", str(offset))

    document = ET.Element("KeePassFile")
    meta = node(document, "Meta")
    node(meta, "Generator", "SyntheticFixture")
    if case != "metadata":
        node(meta, "DatabaseName", "marker-database")
    node(meta, "RecycleBinEnabled", "True")
    node(meta, "RecycleBinUUID", uid("trash"))
    for index, tag in enumerate(("SettingsChanged", "DatabaseNameChanged",
                                 "DatabaseDescriptionChanged", "DefaultUserNameChanged",
                                 "MasterKeyChanged", "RecycleBinChanged",
                                 "EntryTemplatesGroupChanged"), 1):
        node(meta, tag, timestamp(index))
    for tag, value in {
        "DatabaseDescription": "marker-description", "DefaultUserName": "marker-default",
        "MaintenanceHistoryDays": "123", "Color": "#123456",
        "MasterKeyChangeRec": "365", "MasterKeyChangeForce": "730",
        "MasterKeyChangeForceOnce": "False", "HistoryMaxItems": "23",
        "HistoryMaxSize": "8388608", "EntryTemplatesGroup": uid("root"),
        "LastSelectedGroup": uid("trash"), "LastTopVisibleGroup": uid("root"),
    }.items():
        node(meta, tag, value)
    protection = node(meta, "MemoryProtection")
    for key in ("Title", "UserName", "Password", "URL", "Notes"):
        node(protection, "Protect" + key, str(key == "Password"))
    custom(meta, "meta", 8)
    icons = node(meta, "CustomIcons")
    icon = node(icons, "Icon")
    node(icon, "UUID", uid("icon"))
    node(icon, "Data", "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=")
    if minor:
        node(icon, "Name", "marker-icon")
        node(icon, "LastModificationTime", timestamp(9))
    second = node(icons, "Icon")
    node(second, "UUID", uid("group-icon"))
    node(second, "Data", "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+ip1sAAAAASUVORK5CYII=")
    if minor:
        node(second, "Name", "marker-group-icon")
        node(second, "LastModificationTime", timestamp(15))
    if case != "unknown-meta" and (case == "rich" or case in LOSSES):
        node(node(meta, "FutureMeta", flag="marker-attribute"), "Child", "marker-meta")
    root = node(document, "Root")
    group = node(root, "Group")
    node(group, "UUID", uid("root"))
    node(group, "Name", "marker-root")
    node(group, "Notes", notes)
    node(group, "IconID", "48")
    node(group, "CustomIconUUID", uid("group-icon"))
    node(group, "IsExpanded", "True")
    node(group, "DefaultAutoTypeSequence", "{USERNAME}{TAB}{PASSWORD}")
    node(group, "EnableAutoType", "True")
    node(group, "EnableSearching", "False")
    node(group, "LastTopVisibleEntry", uid("replacement" if case == "uuid" else "live"))
    if minor:
        node(group, "Tags", "marker-group-alpha;marker-group-beta")
    times(group, 10)
    custom(group, "group", 14)
    entry = node(group, "Entry")
    node(entry, "UUID", uid("replacement" if case == "uuid" else "live"))
    if case != "icon":
        node(entry, "IconID", "17")
    node(entry, "CustomIconUUID", uid("icon"))
    times(entry, 20)
    custom(entry, "entry", 24)
    node(entry, "ForegroundColor", "#112233")
    node(entry, "BackgroundColor", "#DDEEFF")
    node(entry, "OverrideURL", "urn:marker:override")
    auto = node(entry, "AutoType")
    node(auto, "Enabled", "True")
    node(auto, "DataTransferObfuscation", "1")
    node(auto, "DefaultSequence", "{PASSWORD}{ENTER}")
    association = node(auto, "Association")
    node(association, "Window", "marker-window")
    node(association, "KeystrokeSequence", "{USERNAME}{ENTER}")
    association = node(auto, "Association")
    node(association, "Window", "marker-window-*")
    node(association, "KeystrokeSequence", "{PASSWORD}{TAB}")
    if case != "tags":
        node(entry, "Tags", "marker-alpha;marker-beta")
    if minor:
        node(entry, "QualityCheck", "False")
        node(entry, "PreviousParentGroup", uid("trash"))
    if case != "unknown-entry" and (case == "rich" or case in LOSSES):
        node(entry, "FutureEntry", "marker-entry")

    def string(parent, key, value, protected=False):
        item = node(parent, "String")
        node(item, "Key", key)
        node(item, "Value", value, **({"Protected": "True"} if protected else {}))

    pairs = [("Title", "marker-title"), ("UserName", "marker-user")]
    for key, value in (reversed(pairs) if case == "order" else pairs):
        string(entry, key, value)
    if case == "empty-values":
        string(entry, "", "marker-empty-name")
        string(entry, "BeforePassword", "", True)
        string(entry, "EmptyPlain", "")
    if case == "missing-value":
        node(node(entry, "String"), "Key", "AbsentValue")
    string(entry, "Password", password, case != "protection")
    string(entry, "URL", "urn:marker:url")
    string(entry, "Notes", "marker-notes" + ("" if case == "unicode" else " 雪🫑e\u0301"))
    string(entry, "Multiline", "marker-first" + ("" if case == "newlines" else "\r\n") +
           "marker-second\nmarker-third", True)

    string(entry, "Empty", "")
    string(entry, "EmptyProtected", "", True)
    string(entry, "PlainLines", "marker-line-one" +
           ("" if case == "plain-newlines" else "\r\n") + "marker-line-two\nmarker-line-three")

    binaries = []

    def attach(parent, name):
        item = node(parent, "Binary")
        node(item, "Key", name)
        node(item, "Value", Ref=str(len(binaries)))
        binaries.append(b"\x01\0\xff" + name.encode())

    if case == "empty-values":
        attach(entry, "")
        binaries[-1] = b"\x01"  # flags only
    if case != "attachment":
        attach(entry, "marker-current.bin")
    history = node(entry, "History")
    revisions = () if case == "no-bin" else (("old", 1), ("recent", 11))
    for label, offset in revisions:
        if label == "recent" and case == "history":
            continue
        prior = node(history, "Entry")
        node(prior, "UUID", entry.findtext("UUID"))
        times(prior, offset)
        custom(prior, label, offset + 4)
        node(prior, "IconID", str(offset))
        node(prior, "CustomIconUUID", uid("icon"))
        node(prior, "Tags", "marker-" + label)
        if case != "empty-values":  # Preserve the pinned fixture.
            historical = node(prior, "AutoType")
            node(historical, "Enabled", "True")
            node(historical, "DataTransferObfuscation", "1")
            node(historical, "DefaultSequence", "{USERNAME}{TAB}")
            association = node(historical, "Association")
            node(association, "Window", "marker-" + label)
            node(association, "KeystrokeSequence", "{PASSWORD}{ENTER}")
        node(prior, "ForegroundColor", "#123456")
        node(prior, "BackgroundColor", "#654321")
        node(prior, "OverrideURL", "urn:marker:" + label)
        if minor:
            node(prior, "QualityCheck", "True")
            node(prior, "PreviousParentGroup", uid("trash"))
        string(prior, "Title", history_title if label == "old" else "marker-title-" + label)
        string(prior, "Password", "marker-" + label, True)
        if label == "old" and case != "history-attachment":
            attach(prior, "marker-archived.bin")
    trash = node(group, "Group")
    node(trash, "UUID", uid("trash"))
    node(trash, "Name", "marker-trash")
    if minor:
        node(trash, "PreviousParentGroup", uid("root"))
    if case != "recycle":
        discarded = node(trash, "Entry")
        node(discarded, "UUID", uid("discarded"))
        string(discarded, "Title", "marker-discarded")
        if case == "empty-values":
            string(discarded, "Password", "", True)
    deleted = node(root, "DeletedObjects")
    other = node(deleted, "DeletedObject")
    node(other, "UUID", uid("deleted-second"))
    node(other, "DeletionTime", timestamp(40))
    if case != "deleted":
        obj = node(deleted, "DeletedObject")
        node(obj, "UUID", uid("deleted"))
        node(obj, "DeletionTime", b64(pack("<Q", 63840000000)))

    if case == "no-bin":
        meta.find("RecycleBinEnabled").text = "False"
        meta.find("RecycleBinUUID").text = b64(bytes(16))
        meta.find("LastSelectedGroup").text = uid("root")
        group.remove(trash)
        group.remove(group.find("Tags"))
        entry.remove(entry.find("PreviousParentGroup"))
        entry.find("Tags").clear()
        deleted.clear()

    if case in REMOVALS:
        scope, selector = REMOVALS[case]
        parent = {"entry": entry, "group": group, "meta": meta, "icon": icon}[scope]
        path, _, tag = selector.rpartition("/")
        if path:
            parent = parent.find(path)
        parent.remove(parent.find(tag))

    protected = [v for v in document.iter("Value") if v.get("Protected")]
    chunks = [(v.text or "").encode() for v in protected]
    digest = sha512(stream_key).digest()
    encrypted = cipher(b''.join(chunks), digest[:32], bytes(4) + digest[32:44], stream=True)
    for value, chunk in zip(protected, chunks):
        value.text = b64(encrypted[:len(chunk)])
        encrypted = encrypted[len(chunk):]
    xml = ET.tostring(document, encoding="utf-8")
    # Literal CR is normalized to LF by XML parsers.
    xml = xml.replace(b"\r", b"&#13;")
    if case == "dtd":
        xml = b'<!DOCTYPE KeePassFile>' + xml
    if case == "external":
        xml = (b'<!DOCTYPE KeePassFile [<!ENTITY x SYSTEM "urn:marker:external">]>' +
               xml.replace(b"marker-title", b"&x;"))
    return field(1, pack("<I", 3)) + field(2, stream_key), binaries, xml


def create(case, password, *, key_component=KEY, markers=None):
    minor = 2 if case == "future-version" else int(case != "v40")
    salt, seed, iv, stream = urandom(32), urandom(32), urandom(16), urandom(64)
    options = dict(M=64*MIB, I=3, P=4)
    for key, limit in [("M", 512*MIB), ("I", 10), ("P", 8)]:
        if case in (key, key + "-over"):
            options[key] = limit + int(case.endswith("-over"))
    kdf = variants(**{"$UUID": bytes(16) if case == "unknown-kdf" else ARGON},
                   S=salt, V=19, **options)
    compressed = not case.startswith("file")
    header = (pack("<III", 0x9AA2D903, 0xB54BFB67, 0x40000 + minor)
              + field(2, bytes(16) if case == "unknown-cipher" else AES)
              + field(3, pack("<I", compressed)) + field(4, seed)
              + field(7, iv) + field(11, kdf))
    if case == "outer-extension":
        header += field(42, b"marker-outer")
    if case == "public":
        header += field(12, variants(marker=b"synthetic-public"))
    end = field(0, b'' if case == "empty" else b'\r\n\r\n')
    prefix, binaries, xml = payload(case, minor, stream, **(markers or {}))
    if case == "inner-extension":
        prefix += field(42, b"marker-inner")
    if case == "attribute":
        xml = xml.replace(b"<Times>", b'<Times future="marker">', 1)
    if case == "misplaced":
        xml = xml.replace(b"<Times>", b"<Times><Name>marker</Name>", 1)
    prefix += b"".join(field(3, blob) for blob in binaries[:-1])
    last = binaries[-1]
    trailer = field(0, b"marker-inner-end" if case == "empty-values" else b"") + xml
    size = len(prefix) + 5 + len(last) + len(trailer)
    extra = int(case.endswith("-over"))
    if not compressed:
        # 64 one-MiB-or-smaller blocks, terminator, header digest and MAC.
        available = 64*MIB + extra - len(header + end) - 64 - 65*36 - 5
        header += field(1, b'X' * (available % 16))
        size = available // 16 * 16 - 1  # one byte of CBC padding
    if case.startswith("inflated"):
        size = 256*MIB + extra
    header += end
    # Extend the final referenced binary, keeping the XML small.
    length = size - len(prefix) - 5 - len(trailer)
    raw = b"".join([prefix, pack("<BI", 3, length), last, bytes(length-len(last)), trailer])
    if compressed:
        raw = gzip.compress(raw, compresslevel=1)
    component = sha256(password).digest() + (key_component if case == "keyfile" else b'')
    transformed = derive(sha256(component).digest(), salt, options["M"], options["I"], options["P"])
    encrypted = cipher(raw, sha256(seed + transformed).digest(), iv, encrypt=True)
    base = sha512(seed + transformed + b'\x01').digest()

    def mac(index, message):
        return hmac.digest(sha512(index + base).digest(), message, "sha256")

    result = bytearray(header + sha256(header).digest() + mac(b'\xff'*8, header))
    for index in range((len(encrypted)+MIB-1)//MIB + 1):
        block = encrypted[index*MIB:(index+1)*MIB]
        number = pack("<Q", index)
        length = pack("<I", len(block))
        result.extend(mac(number, number + length + block) + length + block)
    if case == "header-auth":
        # Change the IV, updating only the public digest. Leave the MAC untouched.
        result[header.index(field(7, iv)) + 5] ^= 1
        result[len(header):len(header)+32] = sha256(result[:len(header)]).digest()
    if case == "corrupt":
        result[len(header) + 64 + 36] ^= 1
    if case == "truncated":
        del result[-45:]
    return bytes(result)
