"""Deterministic contract checks using only generated synthetic snapshots."""
from hashlib import sha256
from io import BytesIO
import sys
from unittest import TestCase
from unittest.mock import patch

import adapter
import corpus
import generate
import policy
import reader
import worker
from test_adapter import PASSWORD, modified, ROOT, ENTRY


class Limits(TestCase):
    def test_bounds(self):
        for case, reason in (("file", "outer-extension"), ("M", "profile"),
                             ("I", "profile"), ("P", "profile"), ("inflated", "inflated-limit")):
            with self.subTest(case=case):
                result = worker.trial(*corpus.fixture(case))
                print(case, result, flush=True)
                self.assertEqual(result["read_only"], reason)
                self.assertGreater(result["worker_kib"], 0)
                self.assertGreater(result["codec_kib"], 0)
                data, password, keyfile = corpus.fixture(case + "-over")
                if case == "inflated":
                    result = worker.trial(data, password, keyfile)
                    self.assertEqual(result["error"], "inflated-limit")
                    self.assertEqual(result["codec_kib"], 0)
                else:
                    code = "file-limit" if case == "file" else "kdf-limit"
                    with patch.object(reader, "derive") as derive, self.assertRaisesRegex(ValueError, code):
                        adapter.Adapter("openvireo").open(data, password, keyfile)
                    derive.assert_not_called()

    def test_framing(self):
        data = generate.create("v41", PASSWORD)
        source = BytesIO(data)
        source.seek(12)
        list(reader.fields(source))
        block = source.tell() + 64 + 32
        for invalid in (data[:12] + generate.field(3, bytes(4)) + data[12:],
                        data[:13] + bytes([255])*4 + data[17:],
                        data[:block] + bytes([255])*4 + data[block+4:]):
            with patch.object(reader, "derive") as derive, self.assertRaisesRegex(ValueError, "header|truncated"):
                policy.inspect_snapshot(invalid, PASSWORD)
            derive.assert_not_called()

    def test_doctype(self):
        for case in ("external", "dtd"):
            self.assertEqual(worker.trial(*corpus.fixture(case))["error"], "doctype")
        xml = '<!DOCTYPE KeyFile SYSTEM "urn:marker"><KeyFile/>'.encode("utf-16")
        with self.assertRaisesRegex(ValueError, "doctype"):
            reader.parse_xml(xml)

    def test_worker_failures(self):
        data = generate.create("v41", PASSWORD)
        digest = sha256(data).digest()
        for code, script, timeout in (
                ("panic", "raise RuntimeError()", 5),
                ("timeout", "import time; time.sleep(10)", 0.2),
                ("memory", "import worker; worker.ADDRESS_SPACE = 128 << 20; "
                 "worker._evaluate = lambda: bytes(256 << 20); worker.main()", 5)):
            with self.subTest(code=code):
                result = worker._run([sys.executable, "-B", "-c", script], data, timeout)
                self.assertEqual(result["error"], code)
                self.assertEqual(sha256(data).digest(), digest)
        self.assertIsNone(worker.trial(data, PASSWORD)["read_only"])


class WritePolicy(TestCase):
    def test_markup(self):
        payload = generate.payload
        for markup in (b"<!--marker-->", b"<?marker trial?>"):
            def wrapped(*args):
                prefix, binaries, xml = payload(*args)
                return prefix, binaries, xml.replace(b"<Times>", markup + b"<Times>", 1)

            with patch.object(generate, "payload", wrapped):
                data = generate.create("v41", PASSWORD)
            db = adapter.Adapter("openvireo")
            db.open(data, PASSWORD)
            self.assertEqual(db.read_only_reason, "xml-extension")

    def test_compression(self):
        # No alignment comment or other reason to refuse this profile.
        data = generate.create("v41", PASSWORD)
        field = generate.field(3, b"\1\0\0\0")
        plain = data.replace(field, generate.field(3, bytes(4)), 1)
        self.assertEqual(policy.outer(plain, False)[0], "profile")

    def test_failed_trial_revokes_snapshot(self):
        data = generate.create("v41", PASSWORD)
        db = adapter.Adapter("openvireo")
        with patch.object(db, "save", side_effect=MemoryError), self.assertRaises(MemoryError):
            db.open(data, PASSWORD)
        with self.assertRaisesRegex(ValueError, "closed"):
            db.copy(sha256(data).digest())

    def test_disagreement(self):
        data = generate.create("v41", PASSWORD)
        db = adapter.Adapter("openvireo")
        with patch.object(adapter.dom_reader, "read", return_value={}):
            revision = db.open(data, PASSWORD)
            self.assertEqual(db.read_only_reason, "reader-disagreement")
            with self.assertRaisesRegex(ValueError, "reader-disagreement"):
                db.save(revision)

    def test_punctuation_and_history(self):
        values = ("C++,work", "@home,work", "home/office,r&d,it's,e\u0301")

        def change(tree):
            entry = tree.find("Root/Group/Entry")
            for item, value in zip([entry, *entry.findall("History/Entry")], values, strict=True):
                item.find("Tags").text = value

        db = adapter.Adapter("openvireo")
        data = modified(change)
        saved = db.save(db.open(data, PASSWORD))
        entry = corpus.agree(saved, PASSWORD, None)["KeePassFile"]["Root"][ROOT][ENTRY]
        self.assertEqual(entry["Tags"]["text"], "C++;work")
        for index, label in enumerate(("old", "recent")):
            old = entry["History"][f"Entry[{index}]"]
            self.assertEqual(old["Tags"]["text"], values[index+1].replace(",", ";"))
            self.assertEqual(old["AutoType"]["Association"]["Window"]["text"], "marker-" + label)


class Lifetime(TestCase):
    def test_synthetic_references(self):
        # Hold one observer reference per object. Count only additional
        # references. This cannot see native copies or allocator residue.
        import gc
        data, password, keyfile = corpus.fixture("keyfile")
        db = adapter.Adapter("openvireo")
        keys = []
        derive = reader.derive

        def observed(*args):
            key = derive(*args)
            keys.append(key)
            return key

        def counts():
            gc.collect()
            return [sys.getrefcount(item) - 3 for item in markers]

        for failed in (False, True):
            keys.clear()
            with patch.object(reader, "derive", observed):
                db.open(data, password, keyfile)
            entry = db._snapshot["KeePassFile"]["Root"][ROOT][ENTRY]
            markers = [keys[0], entry["String[Password]"]["Value"]["text"]]
            del entry
            keys.clear()
            before = counts()
            if failed:
                with self.assertRaises(ValueError):
                    db.open(b"", password)
            else:
                db.close()
            after = counts()
            print("failed reopen" if failed else "close", before, after, flush=True)
            self.assertGreater(before[1], 0)
            self.assertEqual(after, [0, 0])

    def test_memory_counts_across_read_boundary(self):
        from memory_trial import count_region
        markers = {"raw": bytes(range(32)), "short": b"control"}
        data = b"x" * ((1 << 20) - 20) + markers["short"] + markers["raw"]
        counts = dict.fromkeys(markers, 0)
        count_region(BytesIO(data), 0, len(data), markers, counts)
        self.assertEqual(counts, {"raw": 1, "short": 1})
        with self.assertRaisesRegex(RuntimeError, "incomplete"):
            count_region(BytesIO(data), 0, len(data) + 1, markers, counts)

    def test_missing_memory_control_fails(self):
        from memory_trial import count_mappings
        with self.assertRaisesRegex(RuntimeError, "missing positive control"):
            count_mappings(BytesIO(b"absent"), ["0-6 rw-p 0 00:00 0"], {"control": b"marker"})
