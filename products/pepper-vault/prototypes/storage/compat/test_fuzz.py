"""Minimal inputs from the fuzzing runs. See fuzz-report.txt.

Each one is checked twice: against the library alone, so an update that changes
the behaviour is noticed, and through the worker, which must refuse it.
"""
from base64 import b64encode
import gzip
from hashlib import sha256, sha512
from struct import pack
from unittest import TestCase

import adapter
import container
from generate import b64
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

    def test_earliest_time(self):
        data = sealed(document(b"<DatabaseNameChanged>%s</DatabaseNameChanged>" % EARLIEST))
        result = self.library(data)
        if result == "panic":  # overflow checks on, as in the stream check
            self.refused(data, "panic")
        else:  # wrapped: the earliest time became the latest
            self.assertIn(b"<DatabaseNameChanged>%s<" % LATEST, result)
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
        for item in (data, sealed(spaced)):
            self.assertEqual(self.refused(item, "compression")["codec_kib"], 0)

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
                result = self.library(data) if library else adapter._codec(
                    "openvireo", "open", data, PASSWORD, None)
                self.assertEqual(result, library or b"")
                self.assertEqual(self.refused(data, "invalid")["codec_kib"], 0)
