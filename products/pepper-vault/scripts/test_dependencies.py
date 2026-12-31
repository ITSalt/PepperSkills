import io
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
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

    @patch("dependencies.advisories", return_value=[])
    def test_workspace_license(self, lookup):
        self.metadata["workspace_members"] = ["demo"]
        with self.assertRaisesRegex(ValueError, "GPL-3.0-only"):
            dependencies.check(self.metadata)
        self.package.update(license="GPL-3.0-only", source=None)
        dependencies.check(self.metadata)
        lookup.assert_not_called()

    @patch("dependencies.advisories", return_value=[])
    def test_source(self, lookup):
        self.package["source"] = None
        with self.assertRaisesRegex(ValueError, "non-registry"):
            dependencies.check(self.metadata)

    @patch("dependencies.advisories", return_value=[])
    def test_desktop(self, lookup):
        """Two more licenses and the crates of the core, for the window alone."""
        for license_id in ("MPL-2.0", "BSL-1.0"):
            self.package["license"] = license_id
            for name, passes in (("desktop", True), ("core", False), ("prototypes/storage", False)):
                self.metadata["workspace_root"] = str(dependencies.PRODUCT / name)
                with self.subTest(license=license_id, workspace=name):
                    if passes:
                        dependencies.check(self.metadata)
                    else:
                        with self.assertRaisesRegex(ValueError, "unapproved license"):
                            dependencies.check(self.metadata)
        self.metadata["workspace_root"] = str(dependencies.PRODUCT / "desktop")
        self.package.update(source=None, license="GPL-3.0-only")
        for folder, passes in (("core/codec", True), ("launcher", True),
                               ("prototypes/storage", False), ("../x", False)):
            self.package["manifest_path"] = str(dependencies.PRODUCT / folder / "Cargo.toml")
            with self.subTest(folder=folder):
                if passes:
                    dependencies.check(self.metadata)
                else:
                    with self.assertRaisesRegex(ValueError, "non-registry"):
                        dependencies.check(self.metadata)

    @patch("dependencies.advisories")
    def test_informational(self, lookup):
        affected = {"package": {"name": "demo", "ecosystem": "crates.io"}}
        lookup.return_value = [{"id": "TEST-1", "affected": [affected]}]
        for kind in ("notice", "unmaintained"):
            affected["database_specific"] = {"informational": kind}
            with self.subTest(kind=kind), patch("sys.stdout", new_callable=io.StringIO) as output:
                dependencies.check(self.metadata)
                self.assertIn("TEST-1 (informational)", output.getvalue())
        self.exceptions(self.entry)
        with self.assertRaisesRegex(ValueError, "Unused advisory exception"):
            dependencies.check(self.metadata)
        for kind in ("unsound", "unknown"):
            with self.subTest(kind=kind):
                affected["database_specific"] = {"informational": kind}
                self.exceptions()
                with self.assertRaisesRegex(ValueError, "advisory TEST-1"):
                    dependencies.check(self.metadata)
                self.exceptions(self.entry)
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


class OptionalDependency(unittest.TestCase):
    """The real check.sh on a workspace whose only dependency is optional and unauditable."""

    def check(self, stream, workspace):
        # The same fallback as in check.sh.
        path = os.environ["PATH"] if shutil.which("cargo") else \
            os.pathsep.join([str(Path.home() / ".cargo/bin"), os.environ["PATH"]])
        environment = {k: v for k, v in os.environ.items() if k != "CARGO_TARGET_DIR"}
        environment |= dict(PATH=path, PYTHON=sys.executable, CARGO_NET_OFFLINE="true")

        def run(*command, folder):
            return subprocess.run(command, cwd=folder, env=environment, text=True,
                                  stdout=subprocess.PIPE, stderr=subprocess.STDOUT)

        with TemporaryDirectory() as folder:
            product = Path(folder)
            shutil.copytree(Path(dependencies.__file__).parent, product / "scripts",
                            ignore=shutil.ignore_patterns("__pycache__"))
            root, outside = product / workspace, product / "outside"
            for package in (root, outside):
                (package / "src").mkdir(parents=True)
            version = run("rustc", "--version", folder=product).stdout.split()[1]
            (root / "rust-toolchain.toml").write_text(f'[toolchain]\nchannel = "{version}"\n')
            manifest = '[package]\nname = "{}"\nversion = "0.0.0"\nedition = "2024"\nlicense = "{}"\n'
            (outside / "Cargo.toml").write_text(manifest.format("outside", "MIT"))
            (outside / "src/lib.rs").write_text("//! Never compiled here.\n")
            (root / "Cargo.toml").write_text(manifest.format("demo", "GPL-3.0-only") + (
                "[features]\nextra = [\"dep:outside\"]\n[dependencies]\n"
                f"outside = {{ path = {json.dumps(os.path.relpath(outside, root))}, optional = true }}\n"))
            (root / "src/lib.rs").write_text("#[test]\nfn runs() {}\n")
            lock = run("cargo", "generate-lockfile", folder=root)
            self.assertEqual(lock.returncode, 0, lock.stdout)
            result = run("bash", "scripts/check.sh", stream, folder=product)
            return result, (root / "target").exists()

    def test_core_refuses_before_compiling(self):
        result, compiled = self.check("core", "core")
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn("outside: cannot audit non-registry dependency", result.stdout)
        self.assertFalse(compiled)

    def test_prototype_neither_audits_nor_compiles_it(self):
        result, compiled = self.check("storage", "prototypes/storage")
        self.assertEqual(result.returncode, 0, result.stdout)
        self.assertNotIn("outside", result.stdout)
        self.assertTrue(compiled)
