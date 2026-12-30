"""Ask the Python guard of the storage prototype about every file of the corpus.

    KDBX_PROBE=.../pepper-vault-storage python3 -B judge.py ../corpus

Linux only, with the libraries that the prototype names in compat/README.txt
and its codec probe built. Writes every file, and index.rs with the answer of
the guard: refused with a code, read-only with a code, or writable. For a
file that opens it also records a digest of everything the prototype read,
so that the codec can be held to the same content and not only to the same
answer. tests/judge.rs compares. Synthetic data only.

The files are made anew at each run, with new salts and, for the mutated
ones, the same seeds. Run it again only to change the corpus, and review
what changes in index.rs.
"""
from base64 import b64encode
from copy import deepcopy
import gzip
from hashlib import sha256
from io import BytesIO
from pathlib import Path
from random import Random
import re
from struct import pack
import sys
import tempfile
from unittest.mock import patch
from xml.etree import ElementTree as ET

COMPAT = Path(__file__).resolve().parents[4] / "prototypes" / "storage" / "compat"
sys.path.insert(0, str(COMPAT))

import container  # noqa: E402
import corpus  # noqa: E402
import fuzz_seeds  # noqa: E402
import fuzz_worker  # noqa: E402
import generate  # noqa: E402
import policy  # noqa: E402
import reader  # noqa: E402
import worker  # noqa: E402

PASSWORD = b"synthetic-trial"
LIVE = b"JHYQ9N7dSrckfQfb2hnIHA=="
OTHER = bytes(range(16))
TITLE = b"<Key>Title</Key><Value>marker-title</Value>"
UUID = b"<UUID>%s</UUID>" % LIVE
EXTRA = b"<Entry><UUID>%s</UUID><String>%s</String></Entry>"
TRASH = b"4G2jBDS5BKBjoTQT344vFA=="
STREAM = bytes(range(64))
RECORDS = [(1, pack("<I", 3)), (2, STREAM)]
MUTATIONS = 40


def modified(edit, case="v41"):
    """A generated reference with its XML changed, as test_adapter.py does."""
    payload = generate.payload

    def changed(*args):
        prefix, binaries, xml = payload(*args)
        tree = ET.fromstring(xml)
        edit(tree)
        return prefix, binaries, ET.tostring(tree, encoding="utf-8").replace(b"\r", b"&#13;")

    with patch.object(generate, "payload", changed):
        return generate.create(case, PASSWORD)


def replaced_payload(old, new, case="v41"):
    payload = generate.payload

    def changed(*args):
        prefix, binaries, xml = payload(*args)
        assert old in xml
        return prefix, binaries, xml.replace(old, new, 1)

    with patch.object(generate, "payload", changed):
        return generate.create(case, PASSWORD)


def references():
    for case in ("v40", "v41", "no-bin", "empty", "keyfile", "rich", "public"):
        data = (COMPAT / "references" / f"{case}.kdbx").read_bytes()
        yield f"ref-{case}", data, f"synthetic-marker-passphrase-{case}".encode(), case == "keyfile"
    for case in ("empty-values", "keepassxc"):
        data = (COMPAT / f"{case}.kdbx").read_bytes()
        yield f"ref-{case}", data, f"synthetic-marker-passphrase-{case}".encode(), False
    # The costs at their limits and one unit above. The large files of the
    # corpus are made by the tests themselves.
    for case in ("M", "I", "P", "M-over", "I-over", "P-over"):
        yield f"cost-{case.lower()}", generate.create(case, PASSWORD), PASSWORD, False


def keys():
    data = (COMPAT / "references" / "v41.kdbx").read_bytes()
    password = b"synthetic-marker-passphrase-v41"
    yield "key-wrong-passphrase", data, b"synthetic-marker-passphrase-v40", False
    yield "key-empty-passphrase", data, b"", False
    yield "key-surplus-file", data, password, True
    data = (COMPAT / "references" / "keyfile.kdbx").read_bytes()
    yield "key-missing-file", data, b"synthetic-marker-passphrase-keyfile", False


def generated():
    for case in ("missing-value", *generate.LOSSES):
        yield f"loss-{case}", generate.create(case, PASSWORD), PASSWORD, False
    for case in corpus.BAD:
        password = b"alternate-marker" if case == "wrong-key" else PASSWORD
        yield f"bad-{case}", generate.create(case, password), PASSWORD, False
    for case in ("attribute", "misplaced", "outer-extension", "inner-extension", "future-version"):
        yield f"odd-{case}", generate.create(case, PASSWORD), PASSWORD, False
    data = generate.create("v41", PASSWORD)
    terminal = bytearray(data)
    terminal[-36] ^= 1
    yield "bad-last-mac", bytes(terminal), PASSWORD, False
    yield "bad-trailing", data + b"extra", PASSWORD, False
    source = BytesIO(data)
    source.seek(12)
    list(reader.fields(source))
    block = source.tell() + 64 + 32
    yield "bad-repeated-field", data[:12] + generate.field(3, bytes(4)) + data[12:], PASSWORD, False
    yield "bad-field-length", data[:13] + bytes([255]) * 4 + data[17:], PASSWORD, False
    yield "bad-block-length", data[:block] + bytes([255]) * 4 + data[block + 4:], PASSWORD, False
    plain = data.replace(generate.field(3, b"\1\0\0\0"), generate.field(3, bytes(4)), 1)
    yield "bad-compression-flag", plain, PASSWORD, False


def recycle_bins():
    def dangling(tree):
        tree.find("Root/Group").remove(tree.find("Root/Group/Group"))

    def nested(tree):
        root = tree.find("Root/Group")
        child = deepcopy(root)
        child.find("UUID").text = "AQEBAQEBAQEBAQEBAQEBAQ=="
        child.remove(child.find("Entry"))
        root.remove(root.find("Group"))
        root.append(child)

    yield "bin-dangling", modified(dangling), PASSWORD, False
    yield "bin-nested", modified(nested), PASSWORD, False
    for index, (path, raw) in enumerate((("Entry/Tags", "one,two;three"), ("Entry/Tags", r"one\,two"),
                                         ("Entry/Tags", '"one,two"'), ("Entry/Tags", "one,,two"),
                                         ("Tags", "one,two"), ("Entry/Tags", "one,two"),
                                         ("Entry/Tags", "C++,work"))):
        def change(tree, path=path, raw=raw):
            tree.find("Root/Group/" + path).text = raw

        yield f"tags-{index}", modified(change), PASSWORD, False


def repeated_fields():
    for index, path in enumerate(("Root/Group/Entry", "Root/Group/Entry/History/Entry")):
        for first in ("marker-other", ""):
            def repeat(tree, path=path, first=first):
                entry = tree.find(path)
                name = "UserName" if "History" not in path else "Title"
                copy = deepcopy(entry.find(f"String[Key='{name}']"))
                copy.find("Value").text = first
                entry.insert(0, copy)

            yield f"repeated-field-{index}-{len(first)}", modified(repeat), PASSWORD, False
    for index, markup in enumerate((b"<!--marker-->", b"<?marker trial?>")):
        yield f"markup-{index}", replaced_payload(b"<Times>", markup + b"<Times>"), PASSWORD, False


class Release:
    """The inputs of test_release.py: one header and one salt for all."""

    def __init__(self):
        self.records, self.xml = container.split(container.unseal(generate.create("v41", PASSWORD), PASSWORD))
        self.header = container.standard_header()

    def sealed(self, xml, records=None):
        payload = container.body(self.records if records is None else records, xml)
        return container.seal(self.header, gzip.compress(payload, 1), PASSWORD)

    def replaced(self, old, new):
        assert old in self.xml
        return self.xml.replace(old, new, 1)

    def cases(self):
        elements = ("KeePassFile", "Meta", "Root", "Group", "Entry", "UUID", "String", "Key", "Value",
                    "Binary", "History", "CustomData", "Item", "AutoType", "Times")
        forms = {
            "prefix": lambda name, xml: re.sub(rb"<(/?)%s(?=[ />])" % name, rb"<\1p:%s" % name, xml),
            "default": lambda name, xml: re.sub(rb"<%s(?=[ />])" % name, b'<%s xmlns="urn:marker"' % name, xml,
                                                count=1),
            "attribute": lambda name, xml: re.sub(rb"<%s(?=[ />])" % name, b'<%s p:marker="x"' % name, xml),
            "declaration": lambda name, xml: re.sub(rb"<%s(?=[ />])" % name, b'<%s xmlns:marker="x"' % name, xml),
            "reserved": lambda name, xml: re.sub(rb"<%s(?=[ />])" % name, b'<%s xml:marker="x"' % name, xml),
        }
        yield "release-control", self.sealed(self.xml)
        for form, edit in forms.items():
            for name in elements:
                xml = edit(name.encode(), self.xml)
                if b"p:" in xml:
                    xml = re.sub(rb"KeePassFile(?=[ >])", b'KeePassFile xmlns:p="urn:marker"', xml, count=1)
                yield f"namespace-{form}-{name.lower()}", self.sealed(xml)
        for index, name in enumerate((b"xmlns:Protected", b"xml:Protected")):
            value = b'<Value %s="True">bWFya2Vy</Value>' % name
            yield f"namespace-protected-{index}", self.sealed(self.replaced(b"<Value>marker-title</Value>", value))
        extra = EXTRA % (b64encode(OTHER), TITLE)
        for label, old, new in (
                ("protection-spelling", b"<Value>marker-title", b'<Value Protected="true">bWFya2Vy'),
                ("memory-protection", b"<Value>marker-title", b'<Value ProtectInMemory="True">marker-title'),
                ("second-value", TITLE, TITLE + b"<Value>marker-other</Value>"),
                ("second-key", TITLE, b"<Key>Other</Key>" + TITLE),
                ("no-value", TITLE, b"<Key>Title</Key>"),
                ("no-key", TITLE, b"<Value>marker-title</Value>"),
                ("split-value", b"marker-title<", b"marker<Extra/>title<"),
                ("second-root-group", b"<DeletedObjects>", b"<Group>" + extra + b"</Group><DeletedObjects>"),
                ("second-root", b"</KeePassFile>", b"<Root><Group>" + extra + b"</Group></Root></KeePassFile>"),
                ("short-identifier", UUID, b"<UUID>AAAA</UUID>"),
                ("identifier-outside-ascii", UUID, "<UUID>\u00e9</UUID>".encode()),
                ("second-identifier", UUID, UUID + b"<UUID>%s</UUID>" % b64encode(OTHER)),
                ("no-identifier", UUID, b"")):
            yield f"disagree-{label}", self.sealed(self.replaced(old, new))
        records = [(1, pack("<I", 2)) if tag == 1 else (tag, value) for tag, value in self.records]
        yield "disagree-inner-stream", self.sealed(self.xml, records)
        copy = EXTRA % (LIVE, TITLE.replace(b"marker-title", b"marker-other"))
        for index, spelling in enumerate((copy, copy.replace(b"<UUID>", b"<UUID> "))):
            yield f"repeated-entry-{index}", self.sealed(self.replaced(b"<Entry>", spelling + b"<Entry>"))
        for reason, old, new in (
                ("loss", b"marker-alpha;marker-beta", b"marker-alpha,marker;beta"),
                ("bin", b"<RecycleBinUUID>" + TRASH, b"<RecycleBinUUID>" + b64encode(OTHER)),
                ("comment", b"<Value>marker-title<", b"<Value>marker<!--x-->-title<")):
            yield f"harmless-{reason}", self.sealed(self.replaced(old, new))


def findings():
    """The minimal inputs of test_fuzz.py, one for each defect of the library."""
    def document(meta=b"", group=b""):
        return b"<KeePassFile><Meta>%s</Meta><Root><Group>%s</Group></Root></KeePassFile>" % (meta, group)

    def sealed(xml):
        header = container.standard_header()
        return container.seal(header, gzip.compress(container.body(RECORDS, xml), 1), PASSWORD)

    def attachment(value):
        return document(group=b"<Entry><Binary><Key>a</Key><Value %s</Value></Binary></Entry>" % value)

    header = container.standard_header(costs=dict(M=64 << 20, I=3, P=1 << 29))
    yield "finding-lanes", header + sha256(header).digest() + bytes(32 + 36)
    slow = {"$UUID": fuzz_seeds.AES_KDF, "R": 10**9, "S": bytes(32)}
    large = {"$UUID": generate.ARGON, "S": bytes(32), "V": 19, "M": 1 << 30, "I": 16, "P": 1}
    for name, kdf in (("rounds", slow), ("memory", large)):
        old = container.standard_header()
        fields = list(reader.fields(BytesIO(old[12:])))
        header = old[:12] + b"".join(
            generate.field(tag, generate.variants(**kdf) if tag == 11 else value) for tag, value in fields)
        yield f"finding-{name}", header + sha256(header).digest() + bytes(32 + 36)
    records, xml = container.split(container.unseal(generate.create("v41", PASSWORD), PASSWORD))
    tag = b"<DatabaseNameChanged>%s</DatabaseNameChanged>"
    ordinary, = re.findall(tag % b"([^<]+)", xml)
    for name, value in (("earliest", pack("<q", -1 << 63)), ("latest", pack("<q", (1 << 63) - 1))):
        payload = container.body(records, xml.replace(tag % ordinary, tag % b64encode(value)))
        yield f"finding-time-{name}", container.seal(container.standard_header(), gzip.compress(payload, 1), PASSWORD)
    for index, text in enumerate((b"a\x1ab", b"a&#26;b")):
        yield f"finding-control-{index}", sealed(document(b"<Generator>%s</Generator>" % text))
    digest = reader.sha512(STREAM).digest()
    value = reader.cipher(b"a\xff\xfeb", digest[:32], bytes(4) + digest[32:44], stream=True)
    yield "finding-protected-bytes", sealed(document(
        group=b'<Entry><String><Key>Password</Key><Value Protected="True">%s</Value></String></Entry>'
        % b64encode(value)))
    bomb = b64encode(gzip.compress(bytes(64 << 20)))
    yield "finding-compressed-value", sealed(attachment(b'Compressed="True">' + bomb))
    yield "finding-compressed-prefix", sealed(attachment(b'xmlns:p="urn:marker" p:Compressed="True">' + bomb))
    yield "finding-dangling-attachment", sealed(attachment(b'Ref="7">'))
    for index, name in enumerate((b"a:b:c", b"::")):
        yield f"finding-name-{index}", sealed(document(group=b"<%s/>" % name))
    for depth in (100, 500, 5000):
        yield f"finding-nesting-{depth}", sealed(document(group=b"<Group>" * depth + b"</Group>" * depth))


def seeds(directory):
    """The starting inputs of the fuzz targets, as complete files."""
    fuzz_seeds.build(directory)
    for path in sorted((directory / "outer").iterdir()):
        yield f"seed-outer-{path.name}", path.read_bytes()
    header = container.standard_header()
    for case, (records, xml) in fuzz_seeds.payloads():
        payload = gzip.compress(container.body(records, xml), 1, mtime=0)
        yield f"seed-inner-{case.lower()}", container.seal(header, payload, PASSWORD)


def mutations(directory):
    """What fuzz_worker.py sends to the guard, from the same seeds each time."""
    for target in ("outer", "inner", "xml"):
        rng = Random(f"{target}-901")
        inputs = [path.read_bytes() for path in sorted((directory / target).iterdir())]
        header = container.standard_header(rng.randbytes)
        bases = list(fuzz_worker.dense())
        plain = bases[0]
        if target == "inner":
            bases = [b"\1" + item for item in bases]
        elif target == "xml":
            split = [container.split(item) for item in bases]
            bases = [container.reveal(xml, dict(records)[2]) for records, xml in split]
        for index in range(MUTATIONS):
            source = rng.choice(bases if target != "outer" and rng.random() < 0.5 else inputs)
            yield f"mutated-{target}-{index:02}", fuzz_worker.convert(target, rng, source, header, plain)


def frame(state, data):
    state.update(len(data).to_bytes(8, "little"))
    state.update(data)


def content(data, password, keyfile):
    """A digest of the whole document as the prototype read it.

    Names, attributes in their order, text and the text after each element,
    with protected values decrypted, and the attachment behind every Ref.
    tests/judge.rs computes the same from what the codec's reader gives.
    """
    seen = {}

    def keep(inner, root, builder):
        seen["root"] = root

    snapshot = reader.read(data, password, keyfile, inspect=keep)
    records, _ = container.split(container.unseal(data, password, keyfile))
    pool = [value for tag, value in records if tag == 3]
    state = sha256()
    frame(state, pack("<I", snapshot["header"]["version"]))
    frame(state, bytes.fromhex(snapshot["header"]["public"]))

    def walk(node):
        frame(state, node.tag.encode())
        frame(state, str(len(node.attrib)).encode())
        for name, value in node.attrib.items():
            frame(state, name.encode())
            frame(state, value.encode())
        frame(state, (node.text or "").encode())
        frame(state, (node.tail or "").encode())
        if "Ref" in node.attrib:
            blob = pool[int(node.get("Ref"))]
            frame(state, blob[:1])
            frame(state, sha256(blob[1:]).digest())
        frame(state, str(len(node)).encode())
        for child in node:
            walk(child)

    walk(seen["root"])
    return state.hexdigest()


def judged(name, data, password, keyfile):
    result = worker.trial(data, password, generate.KEYFILE if keyfile else None)
    if "error" in result:
        return f"refused {result['error'].replace(' ', '-')}", ""
    verdict = "writable" if result["read_only"] is None else f"read-only {result['read_only']}"
    return verdict, content(data, password, generate.KEYFILE if keyfile else None)


def main(output):
    output = Path(output)
    output.mkdir(parents=True, exist_ok=True)
    for old in output.glob("*.kdbx"):
        old.unlink()
    (output / "marker.keyx").write_bytes(generate.KEYFILE)
    with tempfile.TemporaryDirectory() as scratch:
        scratch = Path(scratch)
        cases = [*references(), *keys(), *generated(), *recycle_bins(), *repeated_fields()]
        for group in (Release().cases(), findings(), seeds(scratch), mutations(scratch)):
            cases.extend((name, data, PASSWORD, False) for name, data in group)
    lines = ["// Written by judge/judge.py: the answers of the Python guard of the storage",
             "// prototype. Do not edit by hand.",
             "pub const CASES: &[Case] = &["]
    names = set()
    for name, data, password, keyfile in cases:
        assert re.fullmatch(r"[a-z0-9-]+", name) and name not in names, name
        names.add(name)
        verdict, digest = judged(name, data, password, keyfile)
        (output / f"{name}.kdbx").write_bytes(data)
        print(name, verdict, flush=True)
        lines.append(f'    Case {{ name: "{name}", passphrase: "{password.decode()}", key_file: '
                     f'{str(keyfile).lower()}, verdict: "{verdict}", content: "{digest}", '
                     f'file: include_bytes!("{name}.kdbx") }},')
    lines.append("];")
    (output / "index.rs").write_text("\n".join(lines) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main(*sys.argv[1:])
