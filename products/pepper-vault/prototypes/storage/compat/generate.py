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
KEYFILE = (f'<KeyFile><Meta><Version>2.0</Version></Meta><Key><Data '
           f'Hash="{sha256(KEY).hexdigest()[:8].upper()}">{KEY.hex().upper()}'
           '</Data></Key></KeyFile>').encode()
LOSSES = ("uuid", "protection", "unicode", "newlines", "history", "attachment",
          "metadata", "tags", "recycle", "deleted", "history-attachment",
          "unknown-entry", "unknown-meta", "order", "icon")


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


def payload(case, minor, stream_key):
    def uid(name):
        return b64(sha256(name.encode()).digest()[:16])

    def node(parent, tag, text=None, **attrs):
        element = ET.SubElement(parent, tag, attrs)
        element.text = text
        return element

    document = ET.Element("KeePassFile")
    meta = node(document, "Meta")
    node(meta, "Generator", "SyntheticFixture")
    if case != "metadata":
        node(meta, "DatabaseName", "marker-database")
    node(meta, "RecycleBinEnabled", "True")
    node(meta, "RecycleBinUUID", uid("trash"))
    icon = node(node(meta, "CustomIcons"), "Icon")
    node(icon, "UUID", uid("icon"))
    node(icon, "Data", "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=")
    if minor:
        node(icon, "Name", "marker-icon")
    if case != "unknown-meta" and (case == "rich" or case in LOSSES):
        node(node(meta, "FutureMeta", flag="marker-attribute"), "Child", "marker-meta")
    root = node(document, "Root")
    group = node(root, "Group")
    node(group, "UUID", uid("root"))
    node(group, "Name", "marker-root")
    entry = node(group, "Entry")
    node(entry, "UUID", uid("replacement" if case == "uuid" else "live"))
    if case != "icon":
        node(entry, "IconID", "17")
    node(entry, "CustomIconUUID", uid("icon"))
    if case != "tags":
        node(entry, "Tags", "marker-alpha;marker-beta")
    if minor:
        node(entry, "QualityCheck", "False")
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
        node(node(entry, "String"), "Key", "AbsentValue")
    string(entry, "Password", "marker-password", case != "protection")
    string(entry, "URL", "urn:marker:url")
    string(entry, "Notes", "marker-notes" + ("" if case == "unicode" else " 雪🫑e\u0301"))
    string(entry, "Multiline", "marker-first" + ("" if case == "newlines" else "\r\n") +
           "marker-second\nmarker-third", True)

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
    for label in ("old", "recent"):
        if label == "recent" and case == "history":
            continue
        prior = node(history, "Entry")
        node(prior, "UUID", entry.findtext("UUID"))
        string(prior, "Password", "marker-" + label, True)
        if label == "old" and case != "history-attachment":
            attach(prior, "marker-archived.bin")
    trash = node(group, "Group")
    node(trash, "UUID", uid("trash"))
    node(trash, "Name", "marker-trash")
    if case != "recycle":
        discarded = node(trash, "Entry")
        node(discarded, "UUID", uid("discarded"))
        string(discarded, "Title", "marker-discarded")
        if case == "empty-values":
            string(discarded, "Password", "", True)
    deleted = node(root, "DeletedObjects")
    if case != "deleted":
        obj = node(deleted, "DeletedObject")
        node(obj, "UUID", uid("deleted"))
        node(obj, "DeletionTime", b64(pack("<Q", 63840000000)))

    protected = [v for v in document.iter("Value") if v.get("Protected")]
    chunks = [(v.text or "").encode() for v in protected]
    digest = sha512(stream_key).digest()
    encrypted = cipher(b''.join(chunks), digest[:32], bytes(4) + digest[32:44], stream=True)
    for value, chunk in zip(protected, chunks):
        value.text = b64(encrypted[:len(chunk)])
        encrypted = encrypted[len(chunk):]
    xml = ET.tostring(document, encoding="utf-8")
    if case == "dtd":
        xml = b'<!DOCTYPE KeePassFile>' + xml
    if case == "external":
        xml = (b'<!DOCTYPE KeePassFile [<!ENTITY x SYSTEM "urn:marker:external">]>' +
               xml.replace(b"marker-title", b"&x;"))
    return field(1, pack("<I", 3)) + field(2, stream_key), binaries, xml


def create(case, password):
    minor = int(case != "v40")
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
    if case == "public":
        header += field(12, variants(marker=b"synthetic-public"))
    end = field(0, b'' if case == "empty" else b'\r\n\r\n')
    prefix, binaries, xml = payload(case, minor, stream)
    prefix += b"".join(field(3, blob) for blob in binaries[:-1])
    last = binaries[-1]
    trailer = field(0, b"\r\n\r\n" if case == "empty-values" else b"") + xml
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
    component = sha256(password).digest() + (KEY if case == "keyfile" else b'')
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
    if case == "corrupt":
        result[len(header) + 64 + 36] ^= 1
    if case == "truncated":
        del result[-45:]
    return bytes(result)
