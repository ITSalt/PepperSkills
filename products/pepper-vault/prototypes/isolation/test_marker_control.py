from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

import marker_control as control


class MarkerControlTests(unittest.TestCase):
    def setUp(self):
        temp = TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.label = self.root / "fixture.label"

    def test_missing_or_wrong_label_stops_capture(self):
        for label in (None, b"unknown"):
            if label:
                self.label.write_bytes(label)
            with self.assertRaises(ValueError):
                control.measure(self.root)
            self.assertFalse((self.root / "fixture.bin").exists())

    def test_positive_and_negative_controls(self):
        self.label.write_bytes(control.LABEL)
        record, reports = control.measure(self.root)
        self.assertEqual(record["decision"], "PASS")
        for area in ("logs", "workspace"):
            self.assertEqual(set(reports["positive"][area]["hits"]), control.EXPECTED)
            self.assertEqual(reports["negative"][area], {"checked": True, "hits": []})

    def test_missing_encoding_fails_both_positive_captures(self):
        self.label.write_bytes(control.LABEL)
        original = control.markers.encodings

        def incomplete(marker):
            patterns = original(marker)
            del patterns["utf16be"]
            return patterns

        with patch.object(control.markers, "encodings", incomplete):
            record, _ = control.measure(self.root)
        self.assertEqual(record["decision"], "FAIL")
        self.assertEqual(record["effects"], 2)
