"""The rules of client.py that need no KeePassXC and no clock of this machine."""
from copy import deepcopy
from functools import lru_cache
from unittest import TestCase
from unittest.mock import patch

import client
import corpus
from policy import comparison_snapshot
import reader

ROOT = "Group[SBNJTRN+FjG7owHVrKtuew==]"
LIVE = "Entry[JHYQ9N7dSrckfQfb2hnIHA==]"
# 2026-12-01 09:02:26 UTC.
NOW = 1796115746
WRITTEN = "Tue Dec 1 09:02:26 2026 GMT"


@lru_cache(maxsize=None)
def reference():
    return comparison_snapshot(reader.read(*corpus.fixture("v41")))


def judged(change):
    """The rules that apply to the reference v41 after one change."""
    snapshot = deepcopy(reference())
    change(snapshot["KeePassFile"]["Root"][ROOT][LIVE])
    result, used = client.rewritten(snapshot)
    return used


def last_modified():
    return {"Key": {"text": "_LAST_MODIFIED"}, "Value": {"text": WRITTEN}}


class Clock(TestCase):
    """RB-126: the clock that reads may be five minutes behind the writer."""

    def own_at(self, now):
        with patch.object(client, "clock", lambda: now):
            return client.own("_LAST_MODIFIED", last_modified())

    def test_small_rollback_is_still_ours(self):
        for behind in (1, 60, 300):
            with self.subTest(behind=behind):
                self.assertTrue(self.own_at(NOW - behind))

    def test_further_ahead_is_foreign(self):
        self.assertEqual(client.CLOCK_SKEW, 5 * 60)
        for behind in (client.CLOCK_SKEW + 1, 3600, 10 * 365 * 86400):
            with self.subTest(behind=behind):
                self.assertFalse(self.own_at(NOW - behind))


class Booleans(TestCase):
    """RB-127: only the text alone, in one of the four spellings, is known."""

    def check(self, spelling, extra=None, bad="false", element=True):
        def change(entry):
            entry["QualityCheck"] = {"text": spelling} | (extra or {})
            entry["CustomData"]["Item[KnownBad]"] = {"Key": {"text": "KnownBad"}, "Value": {"text": bad}}

        return judged(change)

    def test_known_spellings(self):
        for spelling in client.KNOWN_BOOLEANS:
            with self.subTest(spelling=spelling):
                used = self.check(spelling, bad=str(spelling.lower() == "false").lower())
                self.assertIn("legacy-quality-check", used)
                self.assertNotIn("unknown-boolean", used)
                self.assertNotIn("foreign-custom-data", used)

    def test_contradiction_is_a_loss(self):
        self.assertIn("foreign-custom-data", self.check("False", bad="false"))

    def test_anything_else_is_a_named_loss(self):
        # U+017F folds to s in Qt: KeePassXC reads it as False.
        cases = [("fal\u017fe", None), ("FALSE", None), ("tRUE", None), ("1", None), (" True", None),
                 ("False", {"@marker": "1"}), ("True", {"Child": {"text": "marker"}})]
        for spelling, extra in cases:
            with self.subTest(spelling=spelling, extra=extra):
                used = self.check(spelling, extra)
                self.assertIn("unknown-boolean", used & client.LOSSES)

    def test_unsure_value_never_agrees_with_known_bad(self):
        for spelling, extra in (("fal\u017fe", None), ("False", {"@marker": "1"})):
            with self.subTest(spelling=spelling):
                self.assertIn("foreign-custom-data", self.check(spelling, extra, bad="true"))

    def test_other_places(self):
        def change(entry):
            entry["AutoType"]["Enabled"] = {"text": "True", "@marker": "1"}

        self.assertIn("unknown-boolean", judged(change))


class Merge(TestCase):
    """RB-128: a newer source deletes what only the target has."""

    def test_target_only_data_is_removed_and_named(self):
        def items(*names):
            return {"KeePassFile": {"Meta": {"CustomData": {
                f"Item[{name}]": {"Key": {"text": name}, "Value": {"text": "marker-" + name}}
                for name in names}}}}

        target = items("_LAST_MODIFIED", "KPXC_RANDOM_SLUG", "marker-own", "_CREATED_", "KPXC_BROWSER_marker")
        source = items("_LAST_MODIFIED", "KPXC_RANDOM_SLUG", "marker-theirs")
        result, removed = client.merged(target, source)
        self.assertEqual(removed, {"marker-own"})
        self.assertEqual(sorted(result["KeePassFile"]["Meta"]["CustomData"]), sorted(
            f"Item[{name}]" for name in ("_LAST_MODIFIED", "KPXC_RANDOM_SLUG", "_CREATED_",
                                         "KPXC_BROWSER_marker", "marker-theirs")))
