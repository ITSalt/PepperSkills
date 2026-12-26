import io
import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

import dependencies


class DependencyPolicy(unittest.TestCase):
    def setUp(self):
        folder = TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        self.package = dict(id="demo", name="demo", version="1.0.0", license="MIT",
                            source="registry+https://github.com/rust-lang/crates.io-index")
        self.metadata = dict(packages=[self.package], workspace_members=[],
                             workspace_root=str(self.root))
        self.entry = dict(id="TEST-1", package="demo", version="1.0.0", reason="Reviewed fixture")

    def exceptions(self, *entries):
        (self.root / "advisory-exceptions.json").write_text(json.dumps(entries))

    @patch("dependencies.advisories", return_value=[])
    def test_expressions(self, lookup):
        for expression in ("(MIT OR Apache-2.0) AND Unicode-3.0", "MIT/Apache-2.0",
                           "Unlicense OR MIT", "MIT OR Zlib OR Apache-2.0",
                           "Apache-2.0 WITH LLVM-exception",
                           "MIT OR Apache-2.0 AND LicenseRef-Proprietary"):
            with self.subTest(expression=expression):
                self.package["license"] = expression
                dependencies.check(self.metadata)
        for expression in (None, "", "unknown", "LicenseRef-Proprietary", "MIT OR",
                           "MIT AND LicenseRef-Proprietary", "MIT WITH unknown",
                           "MIT OR (Apache-2.0", "MIT OR AND", "MIT OR @", "MIT MIT"):
            with self.subTest(expression=expression), self.assertRaisesRegex(ValueError, "license"):
                self.package["license"] = expression
                dependencies.check(self.metadata)

    @patch("dependencies.advisories", return_value=[{"id": "TEST-1"}])
    def test_advisory(self, lookup):
        with self.assertRaisesRegex(ValueError, "advisory TEST-1"):
            dependencies.check(self.metadata)
        lookup.assert_called_once_with("demo", "1.0.0")

    @patch("dependencies.advisories")
    def test_informational(self, lookup):
        lookup.return_value = [{"id": "TEST-2", "affected": [
            {"package": {"name": "demo", "ecosystem": "crates.io"},
             "database_specific": {"informational": "unmaintained"}}]}]
        with patch("sys.stdout", new_callable=io.StringIO) as output:
            dependencies.check(self.metadata)
        self.assertIn("TEST-2", output.getvalue())
        self.exceptions(self.entry)
        with self.assertRaisesRegex(ValueError, "TEST-1"):
            dependencies.check(self.metadata)

    @patch("dependencies.advisories", return_value=[{"id": "TEST-1"}])
    def test_exceptions(self, lookup):
        self.exceptions(self.entry)
        dependencies.check(self.metadata)
        for change in (dict(id="TEST-3"), dict(package="other"), dict(version="1.0.1"),
                       dict(reason=" ")):
            self.exceptions(self.entry | change)
            with self.subTest(change=change), self.assertRaises(ValueError):
                dependencies.check(self.metadata)
        self.exceptions(self.entry, self.entry)
        with self.assertRaisesRegex(ValueError, "Duplicate"):
            dependencies.check(self.metadata)
        self.exceptions(self.entry)
        lookup.return_value += [{"id": "TEST-3"}, {"id": "TEST-4"}]
        with self.assertRaisesRegex(ValueError, "(?s)TEST-3.*TEST-4"):
            dependencies.check(self.metadata)

    @patch("urllib.request.urlopen", side_effect=TimeoutError)
    def test_unavailable(self, lookup):
        self.exceptions(self.entry)
        with self.assertRaises(TimeoutError):
            dependencies.check(self.metadata)
