"""Minimal inputs from the fuzzing runs. See fuzz-report.txt.

Each one is checked twice: against the library alone, so an update that changes
the behaviour is noticed, and through the worker, which must refuse it.
"""
from base64 import b64encode
import gzip
from hashlib import sha256, sha512
from io import BytesIO
from random import Random
import re
from struct import pack
from unittest import TestCase
from unittest.mock import patch
from xml.etree import ElementTree as ET

import adapter
import container
import corpus
import entry_trial
from fuzz_seeds import AES_KDF
import fuzz_worker
import generate
from generate import ARGON, b64, field, variants
from primitives import cipher
import worker

PASSWORD = b"synthetic-trial"
STREAM = bytes(range(64))
RECORDS = [(1, pack("<I", 3)), (2, STREAM)]
EARLIEST = b64(pack("<q", -1 << 63)).encode()
LATEST = b64(pack("<q", (1 << 63) - 1)).encode()


def document(meta=b"", group=b""):
    return b"<KeePassFile><Meta>%s</Meta><Root><Group>%s</Group></Root></KeePassFile>" % (meta, group)


def sealed(xml):
    header = container.standard_header()
    return container.seal(header, gzip.compress(container.body(RECORDS, xml), 1), PASSWORD)


def protected(raw):
    digest = sha512(STREAM).digest()
    value = cipher(raw, digest[:32], bytes(4) + digest[32:44], stream=True)
    return document(group=b'<Entry><String><Key>Password</Key><Value Protected="True">%s</Value>'
                          b'</String></Entry>' % b64encode(value))


def attachment(value):
    return document(group=b"<Entry><Binary><Key>a</Key><Value %s</Value></Binary></Entry>" % value)


class Findings(TestCase):
    def library(self, data):
        """Save without the guard. Return the reason or the saved XML."""
        try:
            saved = adapter._codec("openvireo", "save", data, PASSWORD, None)
        except ValueError as error:
            return str(error)
        records, xml = container.split(container.unseal(saved, PASSWORD))
        return container.reveal(xml, dict(records)[2])

    def refused(self, data, code):
        digest = sha256(data).digest()
        result = worker.trial(data, PASSWORD)
        self.assertEqual(result.get("error", result.get("read_only")), code)
        self.assertEqual(sha256(data).digest(), digest)
        return result

    def test_lane_overflow_before_authentication(self):
        # No password needed: only the unkeyed header digest has to match.
        header = container.standard_header(costs=dict(M=64 << 20, I=3, P=1 << 29))
        data = header + sha256(header).digest() + bytes(32 + 36)
        # Wrapped arithmetic falls through to the next range check instead.
        self.assertIn(self.library(data), ("panic", "open"))
        self.assertEqual(self.refused(data, "kdf-limit")["codec_kib"], 0)

    def test_slow_derivation_before_authentication(self):
        # The library alone spends about a minute on each of these small files.
        slow = {"$UUID": AES_KDF, "R": 10**9, "S": bytes(32)}
        large = {"$UUID": ARGON, "S": bytes(32), "V": 19, "M": 1 << 30, "I": 16, "P": 1}
        for kdf, code in ((slow, "profile"), (large, "kdf-limit")):
            with self.subTest(code=code):
                old = container.standard_header()
                fields = list(container.reader.fields(BytesIO(old[12:])))
                header = old[:12] + b"".join(
                    field(tag, variants(**kdf) if tag == 11 else value) for tag, value in fields)
                data = header + sha256(header).digest() + bytes(32 + 36)
                self.assertLess(len(data), 400)
                self.assertEqual(self.refused(data, code)["codec_kib"], 0)

    def test_earliest_time(self):
        # A sparse document is refused for its missing defaults whatever the
        # date. Change one date in a reference that is writable without it.
        records, xml = container.split(container.unseal(generate.create("v41", PASSWORD), PASSWORD))
        tag = b"<DatabaseNameChanged>%s</DatabaseNameChanged>"
        ordinary, = re.findall(tag % b"([^<]+)", xml)

        def dated(value):
            payload = container.body(records, xml.replace(tag % ordinary, tag % value))
            return container.seal(container.standard_header(), gzip.compress(payload, 1), PASSWORD)

        self.assertNotIn(ordinary, (EARLIEST, LATEST))
        self.refused(dated(ordinary), None)
        data = dated(EARLIEST)
        result = self.library(data)
        if result == "panic":  # overflow checks on, as in the stream check
            self.refused(data, "panic")
        else:  # wrapped: the earliest time became the latest
            self.assertIn(tag % LATEST, result)
            self.refused(data, "loss")

    def test_control_characters(self):
        for text in (b"a\x1ab", b"a&#26;b"):
            with self.subTest(text=text):
                data = sealed(document(b"<Generator>%s</Generator>" % text))
                self.assertIn(b"<Generator>ab<", self.library(data))
                self.assertEqual(self.refused(data, "invalid")["codec_kib"], 0)

    def test_protected_bytes_outside_utf8(self):
        data = sealed(protected(b"a\xff\xfeb"))
        self.assertIn(">a\ufffd\ufffdb<".encode(), self.library(data))
        self.assertEqual(self.refused(data, "invalid")["codec_kib"], 0)

    def test_compressed_value(self):
        # 64 MiB is enough to show the second expansion.
        bomb = b64encode(gzip.compress(bytes(64 << 20)))
        data = sealed(attachment(b'Compressed="True">' + bomb))
        self.assertLess(len(data), 4096)
        saved = adapter._codec("openvireo", "save", data, PASSWORD, None)
        self.assertGreater(len(container.unseal(saved, PASSWORD)), 64 << 20)
        spaced = attachment(b'xmlns:p="urn:marker" p:Compressed="True">' + bomb)
        for item, code in ((data, "compression"), (sealed(spaced), "namespace")):
            self.assertEqual(self.refused(item, code)["codec_kib"], 0)

    def test_dangling_attachment(self):
        data = sealed(attachment(b'Ref="7">'))
        self.assertIn(b'Ref="7"', self.library(data))
        self.refused(data, "invalid")

    def test_element_names(self):
        # One prefix is dropped per save. The second name becomes unreadable.
        for name, saved, reopens in ((b"a:b:c", b"<b:c/>", True), (b"::", b"<:/>", False)):
            with self.subTest(name=name):
                data = sealed(document(group=b"<%s/>" % name))
                output = adapter._codec("openvireo", "save", data, PASSWORD, None)
                self.assertIn(saved, container.unseal(output, PASSWORD))
                if reopens:
                    adapter._codec("openvireo", "open", output, PASSWORD, None)
                else:
                    with self.assertRaisesRegex(ValueError, "open"):
                        adapter._codec("openvireo", "open", output, PASSWORD, None)
                self.assertEqual(self.refused(data, "invalid")["codec_kib"], 0)

    def test_nesting(self):
        for depth, library in ((500, None), (5000, "open")):
            with self.subTest(depth=depth):
                data = sealed(document(group=b"<Group>" * depth + b"</Group>" * depth))
                if library:
                    self.assertEqual(self.library(data), library)
                else:
                    adapter._codec("openvireo", "open", data, PASSWORD, None)
                self.assertEqual(self.refused(data, "invalid")["codec_kib"], 0)


class Evidence(TestCase):
    """The checks that fuzz_worker.py reports must be able to fail."""

    def exchanged(self, plain, path):
        """Swap the values of the first two children of one container."""
        records, xml = container.split(plain)
        tree = ET.fromstring(xml)
        first, second = tree.find(path)[:2] if path.endswith("CustomData") else tree.find(path).findall("Binary")[:2]
        one, two = first.find("Value"), second.find("Value")
        self.assertNotEqual(first.findtext("Key"), second.findtext("Key"))
        one.text, two.text = two.text, one.text
        one.attrib, two.attrib = two.attrib, one.attrib
        return container.body(records, ET.tostring(tree, encoding="utf-8").replace(b"\r", b"&#13;"))

    def test_exchanged_values_are_seen(self):
        data, password, _ = corpus.fixture("empty-values")
        plain = container.unseal(data, password)
        before = fuzz_worker.leaves(plain)
        self.assertEqual(fuzz_worker.leaves(plain), before)
        for path in ("Root/Group/Entry", "Meta/CustomData", "Root/Group/CustomData", "Root/Group/Entry/CustomData"):
            with self.subTest(path=path):
                after = fuzz_worker.leaves(self.exchanged(plain, path))
                # Each of the two owners lost its value and got the other one.
                self.assertEqual(sum((before - after).values()), 2)
                self.assertEqual(sum((after - before).values()), 2)

    def test_a_skipped_read_is_not_a_comparison(self):
        with patch.object(fuzz_worker, "PASSWORD", entry_trial.PASSWORD):
            for count, expected in ((0, None), (1, False)):
                with self.subTest(count=count):
                    data = entry_trial.database(count, 1)
                    with patch.object(adapter.Adapter, "read_entry", autospec=True,
                                      side_effect=adapter.Adapter.read_entry) as read:
                        self.assertIs(fuzz_worker.misread(Random(0), data), expected)
                    self.assertEqual(read.call_count, count)
            # A wrong value is still reported.
            with patch.object(adapter.Adapter, "read_entry", return_value="marker-other"):
                self.assertIs(fuzz_worker.misread(Random(0), entry_trial.database(1, 1)), True)
