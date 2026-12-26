import json
from hashlib import sha256
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import corpus
from snapshot import compare


class Fixtures(unittest.TestCase):
    def test_standard_metadata(self):
        for case in ("rich", "v40", "v41"):
            password = b"synthetic-test"
            data = corpus.generate.create(case, password)
            db = corpus.agree(data, password, None)["KeePassFile"]
            group = db["Root"]["Group[0]"]
            entry = group["Entry[0]"]
            dates = set()
            for item in (entry, group):
                times = item["Times"]
                self.assertEqual(times["Expires"]["text"], "True")
                for tag in ("CreationTime", "LastModificationTime", "LastAccessTime",
                            "ExpiryTime", "LocationChanged"):
                    dates.add(times[tag]["text"])
            self.assertEqual(len(dates), 10)
            for item, label in ((db["Meta"], "meta"), (group, "group"), (entry, "entry")):
                custom = item["CustomData"]["Item"]
                self.assertEqual(custom["Value"]["text"], "marker-" + label + "-value")
                self.assertEqual("LastModificationTime" in custom, case != "v40")
            self.assertEqual("Tags" in group, case != "v40")
            icon = db["Meta"]["CustomIcons"]["Icon"]
            self.assertEqual("LastModificationTime" in icon, case != "v40")
            self.assertEqual(entry["String[PlainLines]"]["Value"],
                             {"text": "marker-line-one\r\nmarker-line-two\nmarker-line-three"})
            self.assertEqual(entry["String[Empty]"]["Value"], {})
            self.assertEqual(entry["String[EmptyProtected]"]["Value"], {"@Protected": "True"})
            self.assertEqual(entry["AutoType"]["Association"]["Window"]["text"], "marker-window")

    def test_empty_values(self):
        data = Path(__file__).with_name("empty-values.kdbx").read_bytes()
        group = corpus.agree(data, b"synthetic-marker-passphrase-empty-values", None)[
            "KeePassFile"]["Root"]["Group[0]"]
        entry = group["Entry[0]"]
        self.assertEqual(entry["String[]"]["Value"]["text"], "marker-empty-name")
        self.assertEqual(entry["Binary[]"]["Value"]["content"],
                         {"flags": 1, "sha256": sha256(b"").hexdigest()})
        self.assertEqual(entry["String[EmptyPlain]"]["Value"], {})
        self.assertNotIn("Value", entry["String[AbsentValue]"])
        self.assertEqual(entry["String[BeforePassword]"]["Value"], {"@Protected": "True"})
        self.assertEqual(entry["String[Password]"]["Value"]["text"], "marker-password")
        discarded = group["Group[0]"]["Entry[0]"]
        self.assertEqual(discarded["String[Password]"]["Value"], {"@Protected": "True"})

    def test_corpus(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            manifest = corpus.build(root)

            def snapshot(case):
                return json.loads((root / f"{case}.json").read_text(encoding="utf-8"))

            self.assertEqual(len(manifest), 60)
            pinned = Path(__file__).with_name("empty-values.kdbx").read_bytes()
            self.assertEqual(snapshot("empty-values"), corpus.agree(
                pinned, manifest["empty-values"]["password"].encode(), None))
            self.assertEqual({k for k, v in manifest.items() if v["status"] == "loss"},
                             {"uuid", "protection", "unicode", "newlines", "history",
                              "attachment", "metadata", "tags", "recycle", "deleted",
                              "history-attachment", "unknown-meta", "unknown-entry",
                              "order", "icon", "entry-times", "group-times", "entry-expiry",
                              "group-expiry", "entry-expires", "group-expires", "meta-custom",
                              "group-custom", "entry-custom", "auto-type", "association",
                              "foreground", "background", "override", "group-notes",
                              "group-tags", "icon-name", "icon-modified", "empty-plain",
                              "empty-protected", "plain-newlines"})
            for name, record in manifest.items():
                if record["status"] == "loss":
                    self.assertEqual(len(record["differences"]), 4 if name == "uuid" else 1, name)
            for name, suffix in (("empty-plain", "String[Empty]/Value"),
                                 ("empty-protected", "String[EmptyProtected]/Value"),
                                 ("icon-modified", "CustomIcons/Icon/LastModificationTime")):
                loss, = manifest[name]["differences"]
                self.assertEqual(loss["change"], "removed")
                self.assertTrue(loss["path"].endswith(suffix))
            for name, limit in [("file", 64 << 20), ("inflated", 256 << 20),
                                ("M", 512 << 20), ("I", 10), ("P", 8)]:
                for suffix, delta in [("", 0), ("-over", 1)]:
                    record = manifest[name + suffix]
                    self.assertEqual(record["metrics"][name], limit + delta)
                    self.assertEqual(record["status"], "reject" if delta else "reference")
            self.assertEqual(manifest["empty"]["metrics"]["end"], "")
            metrics = manifest["v41"]["metrics"]
            self.assertEqual(metrics["end"], "0d0a0d0a")
            self.assertEqual([metrics[k] for k in ("M", "I", "P", "salt", "compression")],
                             [64 << 20, 3, 4, 32, 1])
            self.assertEqual(snapshot("v40")["header"]["version"], 0x40000)
            self.assertEqual(snapshot("v41")["header"], {"version": 0x40001, "public": ""})
            self.assertTrue(snapshot("public")["header"]["public"])
            for equivalent in ("empty", "keyfile", "M", "I", "P"):
                self.assertEqual(compare(snapshot("v41"), snapshot(equivalent)), [])
            entry = snapshot("rich")["KeePassFile"]["Root"]["Group[0]"]["Entry[0]"]
            self.assertEqual(entry["String[Multiline]"]["Value"]["text"],
                             "marker-first\r\nmarker-second\nmarker-third")
            self.assertEqual(entry["String[Notes]"]["Value"]["text"], "marker-notes 雪🫑e\u0301")
            old = entry["History"]["Entry[0]"]
            self.assertEqual(old["String[Password]"]["Value"]["text"], "marker-old")
            self.assertEqual(old["Binary[marker-archived.bin]"]["Value"]["content"],
                             {"flags": 1, "sha256": sha256(b"\0\xffmarker-archived.bin").hexdigest()})
            key_data = (root / "keyfile.kdbx").read_bytes()
            corpus.agree(key_data, manifest["keyfile"]["password"].encode(), None, "authentication")

    def test_disagreement_quarantines_file(self):
        with tempfile.TemporaryDirectory() as tmp, patch.object(corpus.dom_reader, "read", return_value={}):
            root = Path(tmp)
            with self.assertRaisesRegex(ValueError, "reader disagreement"):
                corpus.build(root)
            record = json.loads((root / "manifest.json").read_text())["rich"]
            self.assertEqual(record["status"], "quarantined")
            self.assertFalse((root / "rich.json").exists())
