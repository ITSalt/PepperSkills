import json
from hashlib import sha256
from pathlib import Path
import tempfile
import unittest
from xml.etree import ElementTree as ET
from unittest.mock import patch

import corpus
from snapshot import compare


ROOT = "Group[SBNJTRN+FjG7owHVrKtuew==]"
LIVE = "Entry[JHYQ9N7dSrckfQfb2hnIHA==]"
TRASH = "Group[4G2jBDS5BKBjoTQT344vFA==]"
DISCARDED = "Entry[H8xLNxQcEr29Jt3ps4J00w==]"
ICON = "Icon[wtS0RqRM5U+rjgEVDiTdJA==]"
# Pinned in references/ under the passwords of the generated cases.
REFERENCES = ("v40", "v41", "no-bin", "empty", "keyfile", "rich", "public")


class Fixtures(unittest.TestCase):
    def test_repeated_children(self):
        original = corpus.generate.payload

        def snapshot(items, reverse=False):
            def modified(*args):
                prefix, binaries, xml = original(*args)
                tree = ET.fromstring(xml)
                for custom in tree.iter("CustomData"):
                    for key, value in items:
                        item = ET.SubElement(custom, "Item")
                        ET.SubElement(item, "Key").text = key
                        ET.SubElement(item, "Value").text = value
                    if reverse:
                        custom[:] = reversed(list(custom))
                for path in ("Meta/CustomIcons/Icon", "Root/DeletedObjects/DeletedObject",
                             "Root/Group/Group", "Root/Group/Entry"):
                    parent = tree.find(path + "/..")
                    sibling = ET.Element(path.split("/")[-1])
                    ET.SubElement(sibling, "UUID").text = "AQEBAQEBAQEBAQEBAQEBAQ=="
                    parent.insert(0 if reverse else len(parent), sibling)
                return prefix, binaries, ET.tostring(tree)

            with patch.object(corpus.generate, "payload", modified):
                data = corpus.generate.create("rich", b"synthetic")
            return corpus.agree(data, b"synthetic", None)

        extra = [("extra", "first")]
        baseline = snapshot(extra)
        self.assertEqual(compare(baseline, snapshot(extra, True)), [])
        duplicate = snapshot(extra * 2)
        distinct = extra + [("extra", "second")]
        self.assertEqual(compare(snapshot(distinct), snapshot(distinct, True)), [])
        for before, after, suffix, change in (
            (baseline, snapshot([]), "Item[extra]", "removed"),
            (baseline, snapshot([("extra", "changed")]), "Item[extra]/Value/text", "changed"),
            (duplicate, baseline, "Item[extra]#1", "removed"),
        ):
            changes = compare(before, after)
            self.assertEqual(len(changes), 5)
            for diff in changes:
                self.assertTrue(diff["path"].endswith("/CustomData/" + suffix), diff)
                self.assertEqual(diff["change"], change)

    def test_nonempty_inner_end(self):
        # Whitespace before the XML root could conceal an incorrect offset.
        data = corpus.generate.create("empty-values", b"synthetic")
        self.assertIn("KeePassFile", corpus.dom_reader.read(data, b"synthetic"))

    def test_reference_strings(self):
        data = corpus.generate.create("empty-values", b"synthetic")
        db = corpus.agree(data, b"synthetic", None)
        self.assertNotIn("String[AbsentValue]", db["KeePassFile"]["Root"][ROOT][LIVE])

    def test_standard_metadata(self):
        for case in ("rich", "v40", "v41"):
            password = b"synthetic-test"
            data = corpus.generate.create(case, password)
            db = corpus.agree(data, password, None)["KeePassFile"]
            group = db["Root"][ROOT]
            entry = group[LIVE]
            self.assertEqual(len(db["Meta"]["CustomIcons"]), 2)
            icon_id = group["CustomIconUUID"]["text"]
            self.assertIn(f"Icon[{icon_id}]", db["Meta"]["CustomIcons"])
            self.assertEqual(len(db["Root"]["DeletedObjects"]), 2)
            self.assertEqual(entry["AutoType"]["Association[1]"]["Window"]["text"], "marker-window-*")
            for i in range(2):
                old = entry["History"][f"Entry[{i}]"]
                self.assertIn("LastModificationTime", old["Times"])
                self.assertEqual(len(old["CustomData"]), 2)
                self.assertIn("Tags", old)
            dates = set()
            for item in (entry, group):
                times = item["Times"]
                self.assertEqual(times["Expires"]["text"], "True")
                for tag in ("CreationTime", "LastModificationTime", "LastAccessTime",
                            "ExpiryTime", "LocationChanged"):
                    dates.add(times[tag]["text"])
            self.assertEqual(len(dates), 10)
            for item, label in ((db["Meta"], "meta"), (group, "group"), (entry, "entry")):
                self.assertEqual(len(item["CustomData"]), 2)
                custom = item["CustomData"][f"Item[marker-{label}-key]"]
                self.assertEqual(custom["Value"]["text"], "marker-" + label + "-value")
                self.assertEqual("LastModificationTime" in custom, case != "v40")
            self.assertEqual("Tags" in group, case != "v40")
            icon = db["Meta"]["CustomIcons"][ICON]
            self.assertEqual("LastModificationTime" in icon, case != "v40")
            self.assertEqual(entry["String[PlainLines]"]["Value"],
                             {"text": "marker-line-one\r\nmarker-line-two\nmarker-line-three"})
            self.assertEqual(entry["String[Empty]"]["Value"], {})
            self.assertEqual(entry["String[EmptyProtected]"]["Value"], {"@Protected": "True"})
            self.assertEqual(entry["AutoType"]["Association"]["Window"]["text"], "marker-window")

    def test_empty_values(self):
        data = Path(__file__).with_name("empty-values.kdbx").read_bytes()
        group = corpus.agree(data, b"synthetic-marker-passphrase-empty-values", None)[
            "KeePassFile"]["Root"][ROOT]
        entry = group[LIVE]
        self.assertEqual(entry["String[]"]["Value"]["text"], "marker-empty-name")
        self.assertEqual(entry["Binary[]"]["Value"]["content"],
                         {"flags": 1, "sha256": sha256(b"").hexdigest()})
        self.assertEqual(entry["String[EmptyPlain]"]["Value"], {})
        self.assertNotIn("String[AbsentValue]", entry)
        self.assertEqual(entry["String[BeforePassword]"]["Value"], {"@Protected": "True"})
        self.assertEqual(entry["String[Password]"]["Value"]["text"], "marker-password")
        discarded = group[TRASH][DISCARDED]
        self.assertEqual(discarded["String[Password]"]["Value"], {"@Protected": "True"})

    def test_corpus(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            manifest = corpus.build(root)

            def snapshot(case):
                return json.loads((root / f"{case}.json").read_text(encoding="utf-8"))

            self.assertEqual(len(manifest), 64)
            self.assertEqual(manifest["keepassxc"]["status"], "reference")
            self.assertEqual((root / "keepassxc.kdbx").read_bytes(),
                             Path(__file__).with_name("keepassxc.kdbx").read_bytes())
            self.assertEqual(manifest["no-bin"]["status"], "reference")
            self.assertNotIn(TRASH, snapshot("no-bin")["KeePassFile"]["Root"][ROOT])
            self.assertEqual(manifest["missing-value"]["status"], "malformed")
            malformed = snapshot("missing-value")["KeePassFile"]["Root"][ROOT][LIVE]
            self.assertNotIn("Value", malformed["String[AbsentValue]"])
            self.assertEqual(manifest["empty-values"]["status"], "reference")
            pinned = Path(__file__).with_name("empty-values.kdbx").read_bytes()
            self.assertEqual(snapshot("empty-values"), corpus.agree(
                pinned, manifest["empty-values"]["password"].encode(), None))
            # The small references that the save chain cycles on every system.
            pinned = Path(__file__).with_name("references")
            self.assertEqual(sorted(path.name for path in pinned.iterdir()), sorted(
                ["marker.keyx"] + [case + ".kdbx" for case in REFERENCES]))
            self.assertEqual((pinned / "marker.keyx").read_bytes(), (root / "marker.keyx").read_bytes())
            for case in REFERENCES:
                with self.subTest(reference=case):
                    keyfile = (root / "marker.keyx").read_bytes() if manifest[case]["keyfile"] else None
                    self.assertEqual(snapshot(case), corpus.agree(
                        (pinned / f"{case}.kdbx").read_bytes(), manifest[case]["password"].encode(), keyfile))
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
                    self.assertEqual(len(record["differences"]), 3 if name == "uuid" else 1, name)
            for name, suffix in (("empty-plain", "String[Empty]/Value"),
                                 ("empty-protected", "String[EmptyProtected]/Value"),
                                 ("icon-modified", f"CustomIcons/{ICON}/LastModificationTime")):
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
            entry = snapshot("rich")["KeePassFile"]["Root"][ROOT][LIVE]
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
