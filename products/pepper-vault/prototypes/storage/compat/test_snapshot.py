import unittest

from snapshot import ALLOWED, compare


class Contract(unittest.TestCase):
    def test_complete_report_and_exact_exceptions(self):
        before = {"History": {"Entry[0]": {"Binary[a/b~c]": {"flags": 1}}},
                  "Meta": {"FutureMeta": {"text": "marker"}}}
        after = {"History": {"Entry[0]": {}}, "Meta": {"Tags": {}}}
        expected = [
            {"path": "/History/Entry[0]/Binary[a~1b~0c]", "class": "history-attachment",
             "change": "removed"},
            {"path": "/Meta/FutureMeta", "class": "extension", "change": "removed"},
            {"path": "/Meta/Tags", "class": "tags", "change": "added"},
        ]
        self.assertEqual(ALLOWED, [])
        self.assertEqual(compare(before, after), expected)
        self.assertEqual(compare(before, after, expected[:1]), expected[1:])
        self.assertEqual(compare(after, before, expected), [
            dict(item, change="removed" if item["change"] == "added" else "added")
            for item in expected
        ])

    def test_value_losses_are_independent_of_field_name(self):
        for name in ("Notes", "PlainLines", "Arbitrary"):
            def snapshot(value):
                return {f"String[{name}]": {"Value": {"text": value}}}

            for after, category in (("a雪", "newlines"), ("a\n", "unicode"), ("b雪\n", "value")):
                diff, = compare(snapshot("a雪\n"), snapshot(after))
                self.assertEqual(diff["class"], category)

    def test_nested_binary_content_and_protection(self):
        before = {"Binary[name]": {"content": {"sha256": "a"}}, "@Protected": "True"}
        after = {"Binary[name]": {"content": {"sha256": "b"}}, "@Protected": "False"}
        self.assertEqual([d["class"] for d in compare(before, after)],
                         ["protection", "attachment"])
