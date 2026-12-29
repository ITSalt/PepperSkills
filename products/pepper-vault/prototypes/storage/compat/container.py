"""Seal arbitrary bytes into a valid container. Synthetic fuzzing input only.

generate.create builds well-formed references. This accepts any payload, so
damaged content passes authentication and reaches the parser behind it.
"""
from base64 import b64decode, b64encode
import gzip
from hashlib import sha256, sha512
import hmac
from io import BytesIO
from os import urandom
from struct import pack
from unittest.mock import patch
from xml.etree import ElementTree as ET

from generate import AES, ARGON, field, variants
from primitives import cipher, derive
import reader

SIGNATURE = bytes.fromhex("03d9a29a67fb4bb5")
COSTS = dict(M=64 << 20, I=3, P=4)
_keys = {}


def standard_header(random=urandom, *, compressed=True, minor=1, costs=COSTS):
    kdf = variants(**{"$UUID": ARGON}, S=random(32), V=19, **costs)
    return (SIGNATURE + pack("<I", 0x40000 + minor) + field(2, AES)
            + field(3, pack("<I", compressed)) + field(4, random(32))
            + field(7, random(16)) + field(11, kdf) + field(0, b"\r\n\r\n"))


def seal(header, payload, password, *, blocks=None):
    """Authenticate any header with known seed, IV and Argon2id settings.

    payload is the content before encryption, already compressed if needed.
    blocks overrides the encrypted block sizes.
    """
    source = BytesIO(header)
    source.seek(12)
    outer = dict(reader.fields(source))
    params = BytesIO(outer[11][2:])
    kdf = {}
    while kind := params.read(1):
        if kind == b"\0":
            break
        name = reader.sized(params)
        kdf[name] = reader.sized(params)
    inputs = (sha256(sha256(password).digest()).digest(), kdf[b"S"],
              *(int.from_bytes(kdf[k], "little") for k in (b"M", b"I", b"P")))
    # Reusing the salt across damaged copies avoids a derivation per input.
    if inputs not in _keys:
        _keys.clear()
        _keys[inputs] = derive(*inputs)
    material = outer[4] + _keys[inputs]
    base = sha512(material + b"\x01").digest()

    def mac(index, message):
        return hmac.digest(sha512(index + base).digest(), message, "sha256")

    encrypted = cipher(payload, sha256(material).digest(), outer[7], encrypt=True)
    result = bytearray(header + sha256(header).digest() + mac(b"\xff"*8, header))
    sizes = list(blocks or [1 << 20] * (len(encrypted) // (1 << 20) + 1))
    index = 0
    while True:
        size = sizes.pop(0) if sizes else len(encrypted)
        block, encrypted = encrypted[:size], encrypted[size:]
        prefix = pack("<Q", index) + pack("<I", len(block))
        result += mac(prefix[:8], prefix + block) + prefix[8:] + block
        index += 1
        if not block:
            return bytes(result)


def body(records, xml):
    """Join an inner header and XML. records holds (id, value) pairs."""
    return b"".join(field(tag, value) for tag, value in records) + field(0, b"") + xml


class _Payload(Exception):
    pass


def unseal(data, password, keyfile=None):
    """Authenticate a file and return its decompressed payload, unparsed."""
    def capture(content, *args):
        raise _Payload(cipher(content, *args))

    with patch.object(reader, "cipher", capture):
        try:
            reader.read(data, password, keyfile)
        except _Payload as result:
            plain, = result.args
    return gzip.decompress(plain) if plain[:2] == b"\x1f\x8b" else plain


def split(payload):
    """Undo body for a well-formed payload."""
    source = BytesIO(payload)
    records = list(reader.fields(source))
    return records[:-1], source.read()


def _stream(xml, key, transform):
    tree = ET.fromstring(xml)
    items = [node for node in tree.iter() if node.get("Protected") == "True"]
    chunks = [transform[0](node.text or "") for node in items]
    digest = sha512(key).digest()
    joined = cipher(b"".join(chunks), digest[:32], bytes(4) + digest[32:44], stream=True)
    for node, chunk in zip(items, chunks, strict=True):
        node.text = transform[1](joined[:len(chunk)])
        joined = joined[len(chunk):]
    return ET.tostring(tree, encoding="utf-8").replace(b"\r", b"&#13;")


def reveal(xml, key):
    """Replace protected values with their plaintext."""
    return _stream(xml, key, (b64decode, lambda raw: raw.decode()))


def protect(xml, key):
    """Encrypt plaintext protected values in document order."""
    return _stream(xml, key, (lambda text: text.encode(), lambda raw: b64encode(raw).decode()))
