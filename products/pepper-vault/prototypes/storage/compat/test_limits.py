"""Deterministic contract checks using only generated synthetic snapshots."""
from copy import deepcopy
from hashlib import sha256
from io import BytesIO
from pathlib import Path
import sys
from tempfile import TemporaryDirectory
from time import monotonic, sleep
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


    def test_descendants_end_with_the_worker(self):
        # The stand-in codec never exits by itself and shares the group.
        script = ("import os,signal,subprocess,sys,time; "
                  "orphan = subprocess.Popen(['sleep', '60']); "
                  "open(sys.argv[1], 'w').write(str(orphan.pid)); %s")
        for code, ending, timeout in (
                ("panic", "os.kill(os.getpid(), signal.SIGKILL)", 20),
                ("protocol", "sys.exit(0)", 20),
                ("timeout", "time.sleep(60)", 1)):
            with self.subTest(code=code), TemporaryDirectory() as directory:
                path = Path(directory) / "pid"
                started = monotonic()
                result = worker._run([sys.executable, "-B", "-c", script % ending, str(path)], b"", timeout)
                self.assertEqual(result, {"error": code})
                self.assertLess(monotonic() - started, 20)
                pid = int(path.read_text())
                while monotonic() - started < 25 and running(pid):
                    sleep(0.01)
                self.assertFalse(running(pid))

    def test_malformed_replies(self):
        sizes = '"worker_kib": 1, "codec_kib": 1'
        for reply in ("''", "'{'", "'plain text'", "'[' * 4000", "'[1, 2, 3]'", "'null'",
                      "'{\"read_only\": null}'", "'{\"error\": \"surprise\", %s}'" % sizes,
                      "'{\"read_only\": \"surprise\", %s}'" % sizes, "'{\"other\": null, %s}'" % sizes,
                      "'{\"error\": [], %s}'" % sizes,
                      "'{\"read_only\": null, \"worker_kib\": 1, \"codec_kib\": \"1\"}'",
                      # A repeated key must not let the last value win.
                      "'{\"read_only\": \"loss\", \"read_only\": null, %s}'" % sizes,
                      "'{\"error\": \"panic\", \"error\": \"loss\", %s}'" % sizes,
                      "'{\"read_only\": null, \"worker_kib\": -1, \"worker_kib\": 1, \"codec_kib\": 1}'",
                      "'{\"read_only\": null, \"read_only\": null, %s}'" % sizes,
                      "'\\xff'", "'x' * (200 << 20)"):
            with self.subTest(reply=reply[:60]):
                command = [sys.executable, "-B", "-c", f"import sys; sys.stdout.write({reply})"]
                self.assertEqual(worker._run(command, b"frame", 20), {"error": "protocol"})
        good = "'{\"read_only\": null, %s}'" % sizes
        result = worker._run([sys.executable, "-B", "-c", f"print({good})"], b"frame", 20)
        self.assertEqual(result, {"read_only": None, "worker_kib": 1, "codec_kib": 1})


def running(pid):
    try:
        return Path(f"/proc/{pid}/stat").read_text().rpartition(")")[2].split()[0] != "Z"
    except (FileNotFoundError, ProcessLookupError):
        return False


class WritePolicy(TestCase):
    def test_repeated_entry_field(self):
        for path in ("Root/Group/Entry", "Root/Group/Entry/History/Entry"):
            for first in ("marker-other", ""):
                with self.subTest(path=path, first=first):
                    def repeat(tree):
                        entry = tree.find(path)
                        copy = deepcopy(entry.find("String[Key='UserName']"
                                                   if "History" not in path else "String[Key='Title']"))
                        copy.find("Value").text = first
                        entry.insert(0, copy)

                    data = modified(repeat)
                    db = adapter.Adapter("openvireo")
                    with patch.object(adapter, "_codec") as codec:
                        with self.assertRaisesRegex(ValueError, "duplicate-field"):
                            db.open(data, PASSWORD)
                        codec.assert_not_called()
                    self.assertIn("duplicate-field", worker.REFUSALS)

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
