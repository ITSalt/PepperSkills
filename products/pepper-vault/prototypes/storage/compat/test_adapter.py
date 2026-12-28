from base64 import b64decode
from hashlib import sha256
from unittest import TestCase
from unittest.mock import patch

import adapter
import corpus
import generate
import matrix
from policy import expected_save, inspect_snapshot

PASSWORD = b"synthetic-trial"
LIVE = b64decode("JHYQ9N7dSrckfQfb2hnIHA==")


class Trials(TestCase):
    def test_matrix(self):
        expected = {
            "rich": ["xml-extension", "unsupported", "xml-extension"],
            "public": ["public", "unsupported", "public"],
            "file": ["outer-extension", "unsupported", "outer-extension"],
            "v40": ["loss", "loss", "saved:18"],
            "empty-values": ["loss", "open", "saved:17"],
        }
        for case in ("v41", "empty", "keyfile", "inflated"):
            expected[case] = ["loss", "unsupported", "saved:17"]
        for case in ("M", "I", "P"):
            expected[case] = ["profile", "unsupported", "profile"]
        self.assertEqual(set(expected), set(corpus.GOOD))
        self.assertEqual(dict(matrix.matrix()), expected)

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
            self.assertEqual(actual, expected_save(original))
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
