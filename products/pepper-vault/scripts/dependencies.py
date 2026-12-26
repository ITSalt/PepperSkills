"""Review every resolved package before compiling any dependencies."""
import json
import subprocess
import urllib.request

LICENSES = {
    "GPL-3.0-only", "GPL-3.0-or-later", "MIT", "Apache-2.0", "BSD-2-Clause",
    "BSD-3-Clause", "ISC", "Zlib", "Unicode-3.0", "0BSD", "CC0-1.0",
    "MIT OR Apache-2.0", "Apache-2.0 OR MIT",
}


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
    for package in metadata["packages"]:
        name, version = package["name"], package["version"]
        license_id = package["license"]
        if package["id"] in metadata["workspace_members"]:
            if license_id != "GPL-3.0-only":
                raise ValueError(f"{name} must use GPL-3.0-only")
            continue
        if license_id not in LICENSES:
            raise ValueError(f"{name}: unapproved license {license_id}")
        if package["source"] != "registry+https://github.com/rust-lang/crates.io-index":
            raise ValueError(f"{name}: cannot audit non-registry dependency")
        if advisories(name, version):
            raise ValueError(f"{name} {version}: OSV advisory found")


if __name__ == "__main__":
    check(json.loads(subprocess.check_output(
        ["cargo", "metadata", "--locked", "--format-version", "1"])))
