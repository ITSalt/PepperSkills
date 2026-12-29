"""The primitives from the probe against OpenSSL and libargon2.

Outside Linux the Python readers take them from the probe. This runs where
both exist and compares them, then reads a reference with the probe alone.
"""
from random import Random
from unittest import TestCase
from unittest.mock import patch

import corpus
import primitives


class Probe(TestCase):
    def setUp(self):
        if not primitives.NATIVE:
            self.skipTest("no system libraries to compare with")

    def both(self, function, *arguments, **options):
        native = function(*arguments, **options)
        with patch.object(primitives, "NATIVE", False):
            self.assertEqual(function(*arguments, **options), native)
        return native

    def test_same_results(self):
        rng = Random(7)
        key, iv = rng.randbytes(32), rng.randbytes(16)
        for size in (0, 1, 15, 16, 17, 63, 64, 65, 4096, 100_001):
            with self.subTest(size=size):
                data = rng.randbytes(size)
                sealed = self.both(primitives.cipher, data, key, iv, encrypt=True)
                self.assertEqual(self.both(primitives.cipher, sealed, key, iv), data)
                self.both(primitives.cipher, data, key, iv, stream=True)
        # A counter that is not zero, and a stream that crosses a block.
        self.both(primitives.cipher, rng.randbytes(200), key, bytes([5, 0, 0, 0]) + iv[4:], stream=True)
        for costs in ((64 << 20, 3, 4), (8192, 1, 1), (1 << 20, 2, 8)):
            with self.subTest(costs=costs):
                self.both(primitives.derive, rng.randbytes(32), rng.randbytes(32), *costs)

    def test_same_refusals(self):
        key, iv = bytes(32), bytes(16)
        for native in (True, False):
            with self.subTest(native=native), patch.object(primitives, "NATIVE", native):
                # Not a whole block, and a block with wrong padding.
                for data in (bytes(15), bytes(16)):
                    with self.assertRaisesRegex(ValueError, "^cipher$"):
                        primitives.cipher(data, key, iv)
                with self.assertRaisesRegex(ValueError, "^Argon2id$"):
                    primitives.derive(bytes(32), bytes(32), 8192, 0, 1)

    def test_same_reading(self):
        data, password, keyfile = corpus.fixture("keyfile")
        native = corpus.agree(data, password, keyfile)
        with patch.object(primitives, "NATIVE", False):
            self.assertEqual(corpus.agree(data, password, keyfile), native)
