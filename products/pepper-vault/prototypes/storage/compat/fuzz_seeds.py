"""Write the starting inputs for the fuzz targets from the repository fixtures.

Run python3 compat/fuzz_seeds.py DIRECTORY from the storage workspace.
"""
import gzip
from hashlib import sha256
from pathlib import Path
from struct import pack
import sys
from xml.etree import ElementTree as ET

import container
import corpus
import generate
import policy
from generate import AES, ARGON, field, variants

STREAM = bytes(range(64))
CASES = ("v40", "v41", "rich", "no-bin", "empty-values", "missing-value",
         "attribute", "misplaced", *generate.LOSSES)
CHACHA = bytes.fromhex("d6038a2b8b6f4cb5a524339a31dbb59a")
ARGON_D = bytes.fromhex("ef636ddf8c29444b91f7a9a403e30a0c")
AES_KDF = bytes.fromhex("c9d9f39a628a4460bf740d08c18a4fea")
SMALL = (b'<KeePassFile><Meta><Generator>marker</Generator></Meta><Root><Group><UUID>'
         b'AQEBAQEBAQEBAQEBAQEBAQ==</UUID><Name>marker</Name></Group></Root></KeePassFile>')
OLD = (b'<KeePassFile><Meta><Generator>marker</Generator><Binaries><Binary ID="0">bWFya2Vy'
       b'</Binary><Binary ID="1" Compressed="True">%s</Binary></Binaries></Meta><Root><Group>'
       b'<UUID>AQEBAQEBAQEBAQEBAQEBAQ==</UUID><Entry><UUID>AgICAgICAgICAgICAgICAg==</UUID>'
       b'<Times><CreationTime>2026-12-29T01:02:03Z</CreationTime></Times><String><Key>Title</Key>'
       b'<Value>marker</Value></String><Binary><Key>a</Key><Value Ref="1"/></Binary></Entry>'
       b'</Group></Root></KeePassFile>') % generate.b64(gzip.compress(b"marker", mtime=0)).encode()


def fragments():
    """One small document per kind of element. Mutates and runs faster."""
    source = ET.fromstring(container.reveal(generate.payload("v41", 1, STREAM)[2], STREAM))
    for path in ("Meta", "Root", "Root/Group", "Root/Group/Entry", "Root/Group/Entry/History/Entry"):
        for index, child in enumerate(source.find(path)):
            if path + "/" + child.tag in ("Root/Group", "Root/Group/Entry"):
                continue
            tree = ET.fromstring(SMALL)
            node = tree
            for name in path.split("/"):
                found = node.find(name)
                node = ET.SubElement(node, name) if found is None else found
            node.append(child)
            xml = container.protect(ET.tostring(tree, encoding="utf-8").replace(b"\r", b"&#13;"), STREAM)
            yield f"{path.replace('/', '-')}-{index}", ([(1, pack("<I", 3)), (2, STREAM)], xml)


def pinned():
    for name in ("empty-values", "keepassxc"):
        password = f"synthetic-marker-passphrase-{name}".encode()
        data = Path(__file__).with_name(name + ".kdbx").read_bytes()
        yield name + "-file", container.split(container.unseal(data, password))


def payloads():
    for case in CASES:
        prefix, binaries, xml = generate.payload(case, int(case != "v40"), STREAM)
        records, _ = container.split(prefix + field(0, b""))
        yield case, (records + [(3, blob) for blob in binaries], xml)
    yield from pinned()
    yield from fragments()


def pad(data):
    count = 16 - len(data) % 16
    return data + bytes([count]) * count


def blocks(data, *sizes):
    result = b""
    for size in (*sizes, len(data), 0):
        block, data = data[:size], data[size:]
        result += bytes(32) + pack("<I", len(block)) + block
    return result


def outer():
    """Files with cheap derivation. Blocks hold plaintext, MACs are blank."""
    inner = container.body([(1, pack("<I", 3)), (2, STREAM)], SMALL)
    slow = dict(S=bytes([5])*32, V=19, M=8 << 10, I=1, P=1)
    for name, minor, algorithm, kdf, extra, sizes in (
            ("aes-kdf", 1, AES, dict(R=1, S=bytes(32), **{"$UUID": AES_KDF}), b"", ()),
            ("argon2id", 1, AES, {"$UUID": ARGON, **slow}, b"", (16, 32)),
            ("argon2d", 0, AES, {"$UUID": ARGON_D, **slow, "V": 16}, b"", ()),
            ("chacha", 1, CHACHA, {"$UUID": ARGON, **slow, "K": b"key", "A": b"data"}, b"", (7,)),
            ("public", 1, AES, {"$UUID": ARGON, **slow},
             field(12, variants(marker=b"synthetic")) + field(42, b"marker"), ())):
        header = (container.SIGNATURE + pack("<I", 0x40000 + minor) + field(2, algorithm)
                  + field(3, pack("<I", name != "argon2d")) + field(4, bytes([7])*32)
                  + field(7, bytes([9]) * (12 if algorithm == CHACHA else 16))
                  + field(11, variants(**kdf)) + extra + field(0, b"\r\n\r\n"))
        body = inner if name == "argon2d" else gzip.compress(inner, 1, mtime=0)
        yield name, header + bytes(64) + blocks(body if algorithm == CHACHA else pad(body), *sizes)

    def short(tag, value):
        return pack("<BH", tag, len(value)) + value

    header = (container.SIGNATURE + pack("<I", 0x30001) + short(2, AES) + short(3, pack("<I", 0))
              + short(4, bytes([7])*32) + short(5, bytes(32)) + short(6, pack("<Q", 1))
              + short(7, bytes([9])*16) + short(8, bytes(32)) + short(9, bytes(32))
              + short(10, pack("<I", 2)) + short(0, b"\r\n\r\n"))
    body = bytes(32) + b"".join(pack("<I", i) + (sha256(part).digest() if part else bytes(32))
                                + pack("<I", len(part)) + part for i, part in enumerate((OLD, b"")))
    yield "v31", header + pad(body)


def dictionary():
    """Tokens for libFuzzer: names, extreme values, markup and field headers."""
    words = {name.encode() for parent, names in policy.CHILDREN.items()
             for name in (parent, *(names if isinstance(names, tuple) else (names,))[0].split())}
    words |= {b"<%s>" % word for word in words} | {b"</%s>" % word for word in words}
    words |= {b"True", b"False", b"null", b"-1", b"4294967296", b"18446744073709551616",
              b' Protected="True">', b' ProtectInMemory="True"', b' Compressed="True"', b' Ref="0"',
              b"&#13;", b"&#xD800;", b"&amp;", b"]]>", b"<![CDATA[", b"<!--", b"-->", b"<?x ?>",
              b"9999-12-31T23:59:59+99:99", b"AAAAAAAAAIA=", b"/////////38=", b"AAAAAAAAAAA=",
              b"$UUID", AES, CHACHA, ARGON, ARGON_D, AES_KDF, pack("<Q", 1 << 63), bytes([255]) * 4}
    words |= {pack("<BI", tag, size) for tag in (0, 1, 2, 3, 11, 12) for size in (0, 1, 4)}
    return "".join('"%s"\n' % "".join(f"\\x{byte:02x}" for byte in word) for word in sorted(words))


def build(directory):
    def write(target, name, data):
        path = directory / target
        path.mkdir(parents=True, exist_ok=True)
        (path / name).write_bytes(data)

    for name, data in outer():
        write("outer", name, data)
    for case, (records, xml) in payloads():
        plain = container.body(records, xml)
        write("inner", case, b"\x01" + plain)
        write("xml", case, container.reveal(xml, dict(records)[2]))
        if case in ("v41", "rich"):
            write("inner", case + "-gzip", b"\x00" + gzip.compress(plain, mtime=0))
            write("inner", case + "-plain", b"\x02" + plain)
    write("xml", "old", OLD)
    (directory / "dictionary").write_text(dictionary())


if __name__ == "__main__":
    build(Path(sys.argv[1]))
