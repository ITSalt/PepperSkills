"""Review every resolved package before compiling any dependencies.

Arguments go to `cargo metadata`. Pass the feature selection of the commands
that compile, or optional dependencies escape the review.
"""
import json
from pathlib import Path
import re
import subprocess
import sys
import urllib.request

LICENSES = {
    "GPL-3.0-only", "GPL-3.0-or-later", "MIT", "Apache-2.0", "BSD-2-Clause",
    "BSD-3-Clause", "ISC", "Zlib", "Unicode-3.0", "0BSD", "CC0-1.0",
    "Apache-2.0 WITH LLVM-exception",
}
PRODUCT = Path(__file__).resolve().parents[1]
# For the window alone: Tauri and the clipboard bring unmodified crates under
# these licenses, and both may be combined with GPL-3.0. See desktop/README.md.
DESKTOP_LICENSES = LICENSES | {"MPL-2.0", "BSL-1.0"}


def approved(expression, licenses=LICENSES):
    """Parse the whole expression, including unchosen alternatives."""
    if not isinstance(expression, str):
        return False
    tokens = iter(re.findall(r"[A-Za-z0-9.-]+|[^\s]", expression))
    token = next(tokens, None)

    def take():
        nonlocal token
        current, token = token, next(tokens, None)
        return current

    def identifier():
        if (token in (None, "AND", "OR", "WITH")
                or not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9.-]*", token)):
            raise ValueError("Expected SPDX identifier")
        return take()

    def term():
        if token == "(":
            take()
            result = alternatives()
            if take() != ")":
                raise ValueError("Expected closing parenthesis")
            return result
        license_id = identifier()
        if token == "WITH":
            take()
            license_id += " WITH " + identifier()
        return license_id in licenses

    def conjunction():
        result = term()
        while token == "AND":
            take()
            result &= term()
        return result

    def alternatives():
        result = conjunction()
        while token in ("OR", "/"):
            take()
            result |= conjunction()
        return result

    try:
        return alternatives() and token is None
    except ValueError:
        return False


def exceptions(root):
    path = Path(root) / "advisory-exceptions.json"
    if not path.exists():
        return {}
    entries = json.loads(path.read_text(encoding="utf-8"))
    if not isinstance(entries, list):
        raise ValueError("Expected an array of advisory exceptions")
    result = {}
    for entry in entries:
        if (not isinstance(entry, dict) or set(entry) != {"id", "package", "version", "reason"}
                or not all(isinstance(v, str) and v.strip() for v in entry.values())):
            raise ValueError("Invalid advisory exception")
        key = entry["id"], entry["package"], entry["version"]
        if key in result:
            raise ValueError(f"Duplicate advisory exception: {key}")
        result[key] = entry["reason"]
    return result


def informational(record, name):
    # RustSec marks individual affected packages in OSV.
    affected = [item for item in record.get("affected", [])
                if item["package"]["ecosystem"] == "crates.io"
                and item["package"]["name"] == name]
    return bool(affected) and all(item.get("database_specific", {}).get("informational")
                                  in ("unmaintained", "notice") for item in affected)


def advisories(name, version):
    body = {"package": {"ecosystem": "crates.io", "name": name}, "version": version}
    request = urllib.request.Request("https://api.osv.dev/v1/query",
                                     data=json.dumps(body).encode(),
                                     headers={"Content-Type": "application/json"})
    with urllib.request.urlopen(request, timeout=30) as response:
        result = json.load(response)
    if not isinstance(result, dict) or result.keys() - {"vulns", "next_page_token"}:
        raise ValueError("Unexpected OSV response")
    if result.get("next_page_token") or not isinstance(result.get("vulns", []), list):
        raise ValueError("Incomplete OSV response")
    return result.get("vulns", [])


def check(metadata):
    allowed = exceptions(metadata["workspace_root"])
    desktop = Path(metadata["workspace_root"]).resolve() == PRODUCT / "desktop"
    licenses = DESKTOP_LICENSES if desktop else LICENSES
    errors = []
    for package in metadata["packages"]:
        name, version = package["name"], package["version"]
        license_id = package["license"]
        if package["id"] in metadata["workspace_members"]:
            if license_id != "GPL-3.0-only":
                raise ValueError(f"{name} must use GPL-3.0-only")
            continue
        if (desktop and package["source"] is None and license_id == "GPL-3.0-only"
                and any(Path(package["manifest_path"]).resolve().is_relative_to(PRODUCT / own)
                        for own in ("core", "launcher"))):
            continue  # The window runs on the core and the launcher of this product.
        if not approved(license_id, licenses):
            raise ValueError(f"{name}: unapproved license {license_id}")
        if package["source"] != "registry+https://github.com/rust-lang/crates.io-index":
            raise ValueError(f"{name}: cannot audit non-registry dependency")
        for record in advisories(name, version):
            key = record["id"], name, version
            label = f"{name} {version}: OSV advisory {record['id']}"
            if informational(record, name):
                print(f"{label} (informational)")
            elif key in allowed:
                print(f"{label} (exception: {allowed.pop(key)})")
            else:
                errors.append(label)
    errors.extend(f"Unused advisory exception: {key}" for key in allowed)
    if errors:
        raise ValueError("\n".join(errors))


if __name__ == "__main__":
    check(json.loads(subprocess.check_output(
        ["cargo", "metadata", "--locked", "--format-version", "1", *sys.argv[1:]])))
