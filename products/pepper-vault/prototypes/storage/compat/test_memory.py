"""Manual Linux integration test. Requires a memory-trial codec and procfs."""
import sys
from unittest import TestCase

import adapter
import memory_trial


class Remnants(TestCase):
    def test_synthetic_children(self):
        frame, needles = memory_trial.fixture()
        for name, command in (("adapter", [sys.executable, "-B", memory_trial.__file__]),
                              ("codec", [adapter.PROBE, "openvireo", "open"])):
            with self.subTest(process=name):
                results = memory_trial.measure(command, frame, needles)
                print(name, results, flush=True)
                for stage in ("open", "closed"):
                    self.assertEqual(results[stage].keys(), needles.keys())
                    self.assertGreater(results[stage]["control"], 0)
                for field in ("password", "notes", "history_title", "master", "keyfile"):
                    self.assertGreater(results["open"][field], 0, field)
                # Residue is allocator-dependent. Never require erasure or a leak.
