from base64 import b64decode
from copy import deepcopy
from hashlib import sha256
from unittest import TestCase
from unittest.mock import patch
from xml.etree import ElementTree as ET

import adapter
import corpus
import generate
import matrix
from policy import comparison_snapshot, expected_save, inspect_snapshot

PASSWORD = b"synthetic-trial"
LIVE = b64decode("JHYQ9N7dSrckfQfb2hnIHA==")
ROOT = "Group[SBNJTRN+FjG7owHVrKtuew==]"
ENTRY = "Entry[JHYQ9N7dSrckfQfb2hnIHA==]"
TRASH = "Group[4G2jBDS5BKBjoTQT344vFA==]"


def modified(edit, case="v41"):
    payload = generate.payload

    def changed(*args):
        prefix, binaries, xml = payload(*args)
        tree = ET.fromstring(xml)
        edit(tree)
        return prefix, binaries, ET.tostring(tree, encoding="utf-8").replace(b"\r", b"&#13;")

    with patch.object(generate, "payload", changed):
        return generate.create(case, PASSWORD)


class Trials(TestCase):
    def test_matrix(self):
        expected = {
            "rich": ["xml-extension", "unsupported", "xml-extension"],
            "public": ["public", "unsupported", "public"],
            "file": ["outer-extension", "unsupported", "outer-extension"],
            "inflated": ["inflated-limit", "unsupported", "inflated-limit"],
            "v40": ["loss", "loss", "saved:18"],
            "keepassxc": ["loss", "loss", "saved:3"],
            "no-bin": ["loss", "unsupported", "saved:4"],
            "empty-values": ["loss", "open", "saved:17"],
        }
        for case in ("v41", "empty", "keyfile"):
            expected[case] = ["loss", "unsupported", "saved:17"]
        for case in ("M", "I", "P"):
            expected[case] = ["profile", "unsupported", "profile"]
        self.assertEqual(set(expected), set(corpus.GOOD))
        self.assertEqual(dict(matrix.matrix()), expected)

    def test_keepassxc_round_trip(self):
        data, password, keyfile = corpus.fixture("keepassxc")
        before = corpus.agree(data, password, keyfile)["KeePassFile"]["Root"][ROOT]
        self.assertEqual(before[ENTRY]["Tags"]["text"], "marker-alpha,marker-beta")
        self.assertEqual(before[TRASH]["Entry[H8xLNxQcEr29Jt3ps4J00w==]"]["History"], {})
        snapshot = adapter.Adapter("openvireo")
        revision = snapshot.open(data, password)
        self.assertEqual(snapshot.read_entry(LIVE, "UserName"), "marker-xc-user")
        saved = snapshot.save(revision)
        after = corpus.agree(saved, password, keyfile)["KeePassFile"]["Root"][ROOT]
        for entry in (after[ENTRY], after[ENTRY]["History"]["Entry[2]"]):
            self.assertEqual(entry["Tags"]["text"], "marker-alpha;marker-beta")
        self.assertEqual(after[ENTRY]["History"]["Entry[2]"]["String[UserName]"]["Value"]["text"],
                         "marker-user")
        snapshot.save(snapshot.open(saved, password))
        self.assertEqual(snapshot.differences, [])

    def test_no_bin(self):
        data, password, keyfile = corpus.fixture("no-bin")
        snapshot = adapter.Adapter("openvireo")
        saved = snapshot.save(snapshot.open(data, password))
        actual = corpus.agree(saved, password, keyfile)["KeePassFile"]
        self.assertNotIn(TRASH, actual["Root"][ROOT])
        self.assertEqual(actual["Meta"]["RecycleBinUUID"]["text"], "AAAAAAAAAAAAAAAAAAAAAA==")
        self.assertEqual(actual["Meta"]["RecycleBinEnabled"]["text"], "False")

    def test_dangling_bin(self):
        data = modified(lambda tree: tree.find("Root/Group").remove(tree.find("Root/Group/Group")))
        snapshot = adapter.Adapter("openvireo")
        revision = snapshot.open(data, PASSWORD)
        self.assertEqual(snapshot.read_only_reason, "recycle-bin")
        with self.assertRaisesRegex(ValueError, "recycle-bin"):
            snapshot.save(revision)

    def test_nested_bin(self):
        def nest(tree):
            root = tree.find("Root/Group")
            child = deepcopy(root)
            child.find("UUID").text = "AQEBAQEBAQEBAQEBAQEBAQ=="
            child.remove(child.find("Entry"))
            root.remove(root.find("Group"))
            root.append(child)

        snapshot = adapter.Adapter("openvireo")
        snapshot.save(snapshot.open(modified(nest), PASSWORD))

    def test_refuse_ambiguous_tag_rewrites(self):
        snapshot = adapter.Adapter("openvireo")
        for path, raw in (("Entry/Tags", "one,two;three"), ("Entry/Tags", r"one\,two"),
                          ("Entry/Tags", '"one,two"'), ("Entry/Tags", "one,,two"), ("Tags", "one,two")):
            with self.subTest(path=path, raw=raw):
                def change(tree):
                    tree.find("Root/Group/" + path).text = raw

                revision = snapshot.open(modified(change), PASSWORD)
                self.assertEqual(snapshot.read_only_reason, "loss")
                with self.assertRaisesRegex(ValueError, "loss"):
                    snapshot.save(revision)

    def test_refuse_lost_text_tag_or_bin(self):
        def source(tree):
            tree.find("Root/Group/Entry/Tags").text = "one,two"
            tree.find("Root/Group/Notes").text = "  "

        snapshot = adapter.Adapter("openvireo")
        revision = snapshot.open(modified(source), PASSWORD)
        snapshot.save(revision)  # The control must pass with the same defaults.
        for path, value in (("Notes", ""), ("Entry/Tags", "one"),
                            ("Entry/Tags", "onetwo"), ("Entry/Tags", "o,ne,two"), ("Group", None)):
            with self.subTest(path=path):
                def lose(tree):
                    source(tree)
                    group = tree.find("Root/Group")
                    if value is None:
                        group.remove(group.find(path))
                    else:
                        group.find(path).text = value

                # Serialize a genuine candidate output with just this loss.
                damaged = adapter._codec("openvireo", "save", modified(lose), PASSWORD, None)
                with patch.object(adapter, "_codec", return_value=damaged):
                    with self.assertRaisesRegex(ValueError, "loss"):
                        snapshot.save(revision)

    def test_revision_close_and_randomness(self):
        data = generate.create("v41", PASSWORD)
        snapshot = adapter.Adapter("openvireo")
        revision = snapshot.open(data, PASSWORD)
        self.assertEqual(revision, sha256(data).digest())
        self.assertEqual(snapshot.copy(revision), data)
        self.assertEqual(snapshot.read_entry(LIVE, "Notes"), "marker-notes 雪🫑e\u0301")
        with self.assertRaisesRegex(ValueError, "revision"):
            snapshot.save(bytes(32))
        with self.assertRaises(TypeError):
            snapshot.save(revision, iterations=1)
        original, _, randoms = inspect_snapshot(data, PASSWORD)
        fingerprints = [randoms]
        for _ in range(2):
            saved = snapshot.save(revision)
            metrics = {}
            actual = corpus.agree(saved, PASSWORD, None, metrics=metrics)
            self.assertEqual(comparison_snapshot(actual), expected_save(original))
            self.assertEqual(actual["header"], {"public": "", "version": 0x40001})
            self.assertEqual([metrics[k] for k in ("compression", "salt", "M", "I", "P")],
                             [1, 32, 64 << 20, 3, 4])
            fingerprints.append(inspect_snapshot(saved, PASSWORD, output=True)[2])
        self.assertEqual(len(randoms), 4)
        for component in zip(*fingerprints, strict=True):
            self.assertEqual(len(set(component)), 3)
        with patch.object(adapter, "_codec", return_value=data):
            with self.assertRaisesRegex(ValueError, "reused-randomness"):
                snapshot.save(revision)
        # A second generation should no longer add any defaults.
        new = snapshot.open(saved, PASSWORD)
        with self.assertRaisesRegex(ValueError, "revision"):
            snapshot.save(revision)
        snapshot.save(new)
        self.assertEqual(snapshot.differences, [])
        snapshot.close()
        with self.assertRaisesRegex(ValueError, "closed"):
            snapshot.read_entry(LIVE, "Password")
        with self.assertRaisesRegex(ValueError, "closed"):
            snapshot.save(new)

    def test_read_only(self):
        for case, reason in (("public", "public"), ("rich", "xml-extension"),
                             ("attribute", "xml-extension"), ("misplaced", "xml-extension"),
                             ("outer-extension", "outer-extension"), ("inner-extension", "inner-extension"),
                             ("P", "profile")):
            with self.subTest(case=case):
                source = bytearray(generate.create(case, PASSWORD))
                before = bytes(source)
                snapshot = adapter.Adapter("openvireo")
                revision = snapshot.open(source, PASSWORD)
                with patch.object(adapter, "_codec") as codec:
                    for operation in (snapshot.save, snapshot.copy):
                        with self.assertRaisesRegex(ValueError, reason):
                            operation(revision)
                    codec.assert_not_called()
                self.assertEqual(bytes(source), before)

    def test_authentication_before_release(self):
        snapshot = adapter.Adapter("openvireo")
        data = generate.create("v41", PASSWORD)
        revision = snapshot.open(data, PASSWORD)
        terminal = bytearray(data)
        terminal[-36] ^= 1
        cases = [(data, b"wrong", "authentication"), (terminal, PASSWORD, "authentication"),
                 (data + b"extra", PASSWORD, "trailing data"),
                 (generate.create("keyfile", PASSWORD), PASSWORD, "authentication"),
                 (generate.create("future-version", PASSWORD), PASSWORD, "version")]
        for case, reason in corpus.BAD.items():
            if case != "wrong-key":
                cases.append((generate.create(case, PASSWORD), PASSWORD, reason))
        with patch.object(adapter, "_codec") as codec:
            for source, password, reason in cases:
                before = bytes(source)
                with self.assertRaisesRegex(ValueError, reason):
                    snapshot.open(source, password)
                with self.assertRaisesRegex(ValueError, "closed"):
                    snapshot.read_entry(LIVE, "Title")
                with self.assertRaisesRegex(ValueError, "closed"):
                    snapshot.save(revision)
                self.assertEqual(bytes(source), before)
            codec.assert_not_called()

    def test_loss_not_released(self):
        snapshot = adapter.Adapter("openvireo")
        revision = snapshot.open(generate.create("v41", PASSWORD), PASSWORD)
        def changed(*args):
            prefix, binaries, xml = original(*args)
            return prefix, binaries, xml.replace(b"marker-title", b"marker-changed", 1)

        original = generate.payload
        with patch.object(generate, "payload", changed):
            other = generate.create("v41", PASSWORD)
        with patch.object(adapter, "_codec", return_value=other):
            with self.assertRaisesRegex(ValueError, "loss"):
                snapshot.save(revision)
        self.assertEqual([d["class"] for d in snapshot.differences], ["value"])
