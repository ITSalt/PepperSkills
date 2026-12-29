"""Streaming field reader and ElementTree snapshot for trusted test files."""
from base64 import b64decode
import gzip
import json
from hashlib import sha256, sha512
import hmac
from io import BytesIO
from struct import unpack
from xml.etree import ElementTree as ET

from primitives import cipher, derive


def take(source, length):
    data = source.read(length)
    if len(data) != length:
        raise ValueError("truncated")
    return data


def sized(source):
    return take(source, unpack("<I", take(source, 4))[0])


def fields(source):
    while True:
        tag = take(source, 1)[0]
        yield tag, sized(source)
        if not tag:
            break


class ProfileTree(ET.TreeBuilder):
    markup = False
    namespace = False

    def doctype(self, name, pubid, system):
        raise ValueError("doctype")

    def start_ns(self, prefix, uri):
        # ElementTree drops unused declarations. A codec may still read them.
        self.namespace = True

    def comment(self, text):
        self.markup = True

    def pi(self, target, text):
        self.markup = True


def parse_xml(data):
    builder = ProfileTree()
    root = ET.fromstring(data, parser=ET.XMLParser(target=builder))
    return root, builder


def read(data, password, keyfile=None, *, metrics=None, inspect=None, limit=None):
    source = BytesIO(data)
    if take(source, 8) != bytes.fromhex("03d9a29a67fb4bb5"):
        raise ValueError("signature")
    version = unpack("<I", take(source, 4))[0]
    header = dict(fields(source))
    raw = data[:source.tell()]
    if sha256(raw).digest() != take(source, 32):
        raise ValueError("digest")
    params = BytesIO(header[11][2:])
    kdf = {}
    while take(params, 1) != b'\0':
        name = sized(params)
        kdf[name] = sized(params)
    if (header[2].hex() != "31c1f2e6bf714350be5805216afc5aff"
            or kdf[b"$UUID"].hex() != "9e298b1956db4773b23dfc3ec6f0a1e6"
            or kdf[b"V"] != b'\x13\0\0\0'):
        raise ValueError("profile")
    components = sha256(password).digest()
    if keyfile:
        element = parse_xml(keyfile)[0].find("Key/Data")
        key = bytes.fromhex(element.text)
        if sha256(key).hexdigest()[:8].upper() != element.get("Hash"):
            raise ValueError("keyfile")
        components += key
    transformed = derive(sha256(components).digest(), kdf[b"S"],
                         *(int.from_bytes(kdf[k], "little") for k in (b"M", b"I", b"P")))
    material = header[4] + transformed
    base = sha512(material + b'\x01').digest()

    def verify(index, message, expected):
        actual = hmac.digest(sha512(index + base).digest(), message, "sha256")
        if not hmac.compare_digest(actual, expected):
            raise ValueError("authentication")

    verify(b'\xff'*8, raw, take(source, 32))
    blocks = BytesIO()
    index = 0
    while True:
        tag = take(source, 32)
        block = sized(source)
        prefix = index.to_bytes(8, "little")
        verify(prefix, prefix + len(block).to_bytes(4, "little") + block, tag)
        if not block:
            break
        blocks.write(block)
        index += 1
    if source.read():
        raise ValueError("trailing data")
    body = cipher(blocks.getvalue(), sha256(material).digest(), header[7])
    stream = BytesIO(body)
    if header[3] == b'\x01\0\0\0':
        stream = gzip.GzipFile(fileobj=stream)
    if limit is not None:
        # Count authenticated output in bounded chunks before materializing
        # any inner record. Include headers, attachments and all gzip members.
        while stream.read(min(1 << 20, limit + 1 - stream.tell())):
            if stream.tell() > limit:
                raise ValueError("inflated-limit")
        size = stream.tell()
        stream.seek(0)
    binaries = []
    inner = []
    while True:
        tag = take(stream, 1)[0]
        length = unpack("<I", take(stream, 4))[0]
        if limit is not None and length > size - stream.tell():
            raise ValueError("truncated")
        value = take(stream, length)
        if not tag:
            break
        if inspect is not None:
            # Keep only metadata for binary records and a fingerprint for the key.
            inner.append((tag, (len(value), sha256(value).digest()) if tag == 2 else
                          value[:1] if tag == 3 else value))
        if tag == 2:
            digest = sha512(value).digest()
        if tag == 3:
            binaries.append(dict(flags=value[0], sha256=sha256(memoryview(value)[1:]).hexdigest()))
    xml = stream.read()
    if metrics is not None:
        metrics.update(file=len(data), inflated=stream.tell(), end=header[0].hex(),
                       salt=len(kdf[b"S"]), compression=int.from_bytes(header[3], "little"))
        for name in ("M", "I", "P"):
            metrics[name] = int.from_bytes(kdf[name.encode()], "little")
    root, builder = parse_xml(xml)
    if inspect is not None:
        inspect(inner, root, builder)
    protected = [el for el in root.iter() if el.get("Protected") == "True"]
    chunks = [b64decode(el.text or "") for el in protected]
    plain = BytesIO(cipher(b''.join(chunks), digest[:32], bytes(4)+digest[32:44], stream=True))
    for el, chunk in zip(protected, chunks):
        el.text = take(plain, len(chunk)).decode()

    def visit(el):
        result = {"@" + k: v for k, v in el.attrib.items() if k != "Ref"}
        if "Ref" in el.attrib:
            result["content"] = binaries[int(el.get("Ref"))]
        if el.text and (not len(el) or el.text.strip()):
            result["text"] = el.text
        counts = {}
        identified = {}
        for child in el:
            name = child.tag
            index = counts.get(name, 0)
            counts[name] = index + 1
            if name in ("String", "Binary") or (el.tag == "CustomData" and name == "Item"):
                key = child.findtext("Key")
                if name == "String":
                    result.setdefault("field-order", []).append(key)
                identified.setdefault(f"{name}[{key}]", []).append(visit(child))
                continue
            if (el.tag, name) in {("CustomIcons", "Icon"), ("DeletedObjects", "DeletedObject"),
                                  ("Root", "Group"), ("Group", "Group"), ("Group", "Entry")}:
                uid = child.findtext("UUID")
                identified.setdefault(f"{name}[{uid}]", []).append(visit(child))
                continue
            if name in ("Entry", "Group") or index:
                name += f"[{index}]"
            if name in result:
                raise ValueError("duplicate key")
            result[name] = visit(child)
        for label, copies in identified.items():
            if len(copies) > 1:
                copies.sort(key=lambda item: json.dumps(item, sort_keys=True))
            for index, item in enumerate(copies):
                result[label if not index else f"{label}#{index}"] = item
        return result

    return {"schema": 1, "header": {"version": version, "public": header.get(12, b'').hex()},
            root.tag: visit(root)}
