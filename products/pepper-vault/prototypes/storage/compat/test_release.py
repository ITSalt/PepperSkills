"""Nothing may be released unless an independent reading of the file confirms it."""
from base64 import b64decode, b64encode
from functools import cache
import gzip
from hashlib import sha256
import re
from struct import pack
from unittest import TestCase
from unittest.mock import patch

import adapter
import container
import corpus
import generate
import reader
from test_adapter import LIVE, PASSWORD
import worker

OTHER = bytes(range(16))
TRASH = b"4G2jBDS5BKBjoTQT344vFA=="
TITLE = b"<Key>Title</Key><Value>marker-title</Value>"
UUID = b"<UUID>%s</UUID>" % b64encode(LIVE)
EXTRA = b"<Entry><UUID>%s</UUID><String>%s</String></Entry>"
# Every element between the document and a value, and the values themselves.
ELEMENTS = ("KeePassFile", "Meta", "Root", "Group", "Entry", "UUID", "String", "Key", "Value",
            "Binary", "History", "CustomData", "Item", "AutoType", "Times")
FORMS = {
    "prefix": lambda name, xml: re.sub(rb"<(/?)%s(?=[ />])" % name, rb"<\1p:%s" % name, xml),
    "default": lambda name, xml: re.sub(rb"<%s(?=[ />])" % name, b'<%s xmlns="urn:marker"' % name, xml, count=1),
    "attribute": lambda name, xml: re.sub(rb"<%s(?=[ />])" % name, b'<%s p:marker="x"' % name, xml),
    # The library takes the declared prefix for an attribute of that name.
    "declaration": lambda name, xml: re.sub(rb"<%s(?=[ />])" % name, b'<%s xmlns:marker="x"' % name, xml),
    "reserved": lambda name, xml: re.sub(rb"<%s(?=[ />])" % name, b'<%s xml:marker="x"' % name, xml),
}


class Release(TestCase):
    @classmethod
    def setUpClass(cls):
        records, cls.xml = container.split(container.unseal(generate.create("v41", PASSWORD), PASSWORD))
        cls.records = records
        cls.header = container.standard_header()
        # One salt for all files here, so derive only once in this process.
        derive = patch.object(reader, "derive", cache(reader.derive))
        derive.start()
        cls.addClassCleanup(derive.stop)

    def sealed(self, xml, records=None):
        payload = container.body(self.records if records is None else records, xml)
        return container.seal(self.header, gzip.compress(payload, 1), PASSWORD)

    def replaced(self, old, new):
        self.assertIn(old, self.xml)
        return self.xml.replace(old, new, 1)

    def refused(self, data, code, uuid=LIVE, field="Title"):
        before = sha256(data).digest()
        db = adapter.Adapter("openvireo")
        try:
            revision = db.open(data, PASSWORD)
        except ValueError as error:
            self.assertEqual(str(error), code)
        else:
            self.fail(f"opened, {db.read_only_reason}, released {db.read_entry(uuid, field)!r}")
        for release in (lambda: db.read_entry(uuid, field), lambda: db.copy(before), lambda: db.save(before)):
            with self.assertRaisesRegex(ValueError, "closed"):
                release()
        self.assertIsNone(db.read_only_reason)
        self.assertEqual(sha256(data).digest(), before)

    def test_control(self):
        db = adapter.Adapter("openvireo")
        db.open(self.sealed(self.xml), PASSWORD)
        self.assertIsNone(db.read_only_reason)
        self.assertEqual(db.read_entry(LIVE, "Title"), "marker-title")

    def test_namespaces(self):
        with patch.object(adapter, "_codec", wraps=adapter._codec) as codec:
            for form, edit in FORMS.items():
                for name in ELEMENTS:
                    with self.subTest(form=form, name=name):
                        xml = edit(name.encode(), self.xml)
                        self.assertNotEqual(xml, self.xml)
                        if b"p:" in xml:
                            xml = re.sub(rb"KeePassFile(?=[ >])", b'KeePassFile xmlns:p="urn:marker"', xml, count=1)
                        self.refused(self.sealed(xml), "namespace")
            codec.assert_not_called()

    def test_declared_protection(self):
        # Only the library sees Protected here, and it would decrypt the text.
        for name in (b"xmlns:Protected", b"xml:Protected"):
            with self.subTest(name=name):
                value = b'<Value %s="True">bWFya2Vy</Value>' % name
                self.refused(self.sealed(self.replaced(b"<Value>marker-title</Value>", value)), "namespace")

    def test_worker_code(self):
        xml = self.replaced(b"<KeePassFile", b'<KeePassFile xmlns="urn:marker"')
        result = worker.trial(self.sealed(xml), PASSWORD)
        self.assertEqual((result["error"], result["codec_kib"]), ("namespace", 0))

    def test_disagreement(self):
        extra = EXTRA % (b64encode(OTHER), TITLE)
        for label, old, new, uuid, field in (
                ("protection spelling", b"<Value>marker-title", b'<Value Protected="true">bWFya2Vy', LIVE, "Title"),
                ("memory protection", b"<Value>marker-title", b'<Value ProtectInMemory="True">marker-title', LIVE, "Title"),
                ("second value", TITLE, TITLE + b"<Value>marker-other</Value>", LIVE, "Title"),
                ("second key", TITLE, b"<Key>Other</Key>" + TITLE, LIVE, "Title"),
                ("no value", TITLE, b"<Key>Title</Key>", LIVE, "Title"),
                ("no key", TITLE, b"<Value>marker-title</Value>", LIVE, ""),
                ("split value", b"marker-title<", b"marker<Extra/>title<", LIVE, "Title"),
                ("second root group", b"<DeletedObjects>", b"<Group>" + extra + b"</Group><DeletedObjects>", LIVE, "Title"),
                ("second root", b"</KeePassFile>", b"<Root><Group>" + extra + b"</Group></Root></KeePassFile>", LIVE, "Title"),
                ("short identifier", UUID, b"<UUID>AAAA</UUID>", bytes(16), "Title"),
                ("identifier outside ASCII", UUID, "<UUID>\u00e9</UUID>".encode(), bytes(16), "Title"),
                ("second identifier", UUID, UUID + b"<UUID>%s</UUID>" % b64encode(OTHER), OTHER, "Title"),
                ("no identifier", UUID, b"", bytes(16), "Title")):
            with self.subTest(label=label):
                self.refused(self.sealed(self.replaced(old, new)), "reader-disagreement", uuid, field)

    def test_other_inner_stream(self):
        # The library decrypts Salsa20. The reader takes ChaCha20 for granted.
        records = [(1, pack("<I", 2)) if tag == 1 else (tag, value) for tag, value in self.records]
        self.refused(self.sealed(self.xml, records), "reader-disagreement", field="Password")

    def test_repeated_identifier(self):
        copy = EXTRA % (b64encode(LIVE), TITLE.replace(b"marker-title", b"marker-other"))
        for spelling in (copy, copy.replace(b"<UUID>", b"<UUID> ")):
            self.refused(self.sealed(self.replaced(b"<Entry>", spelling + b"<Entry>")), "duplicate-entry")

    def test_every_field(self):
        # One changed field anywhere must stop the snapshot, not only that field.
        genuine = adapter._codec("openvireo", "open", self.sealed(self.xml), PASSWORD, None)
        for old, new in ((b"marker-discarded", b"marker-changed"), (b"<Key>URL<", b"<Key>Url<"),
                         (b"<Key>Empty<", b"<Key>EmptY<")):
            with self.subTest(old=old), patch.object(adapter, "_codec", return_value=genuine):
                self.refused(self.sealed(self.replaced(old, new)), "reader-disagreement")

    def test_harmless_reasons_stay_readable(self):
        fields = dict(Title="marker-title", Password="marker-password", Empty="",
                      Multiline="marker-first\r\nmarker-second\nmarker-third")
        for case in ("rich", "public", "attribute", "misplaced", "outer-extension", "inner-extension", "P"):
            with self.subTest(case=case):
                db = adapter.Adapter("openvireo")
                db.open(generate.create(case, PASSWORD), PASSWORD)
                self.assertIsNotNone(db.read_only_reason)
                self.assertEqual({name: db.read_entry(LIVE, name) for name in fields}, fields)
        for reason, old, new in (
                ("loss", b"marker-alpha;marker-beta", b"marker-alpha,marker;beta"),
                ("recycle-bin", b"<RecycleBinUUID>" + TRASH, b"<RecycleBinUUID>" + b64encode(OTHER)),
                ("xml-extension", b"<Value>marker-title<", b"<Value>marker<!--x-->-title<")):
            with self.subTest(reason=reason):
                db = adapter.Adapter("openvireo")
                db.open(self.sealed(self.replaced(old, new)), PASSWORD)
                self.assertEqual(db.read_only_reason, reason)
                self.assertEqual({name: db.read_entry(LIVE, name) for name in fields}, fields)
