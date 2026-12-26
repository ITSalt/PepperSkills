"""Run a synthetic scanner control. Supply a new directory for sanitized evidence."""
import argparse
import base64
import json
from pathlib import Path
import platform
import secrets
import subprocess
import sys
from tempfile import TemporaryDirectory

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "scripts"))
import markers

LABEL = b"pepper-vault-synthetic-control-v1"
EXPECTED = {"utf8", "utf16le", "utf16be", "base64", "hex", "HEX"}


def capture(root, marker):
    label = root / "fixture.label"
    if label.is_symlink() or not label.is_file() or label.read_bytes() != LABEL:
        raise ValueError("Synthetic fixture label required")
    raw = marker.encode("utf-8")
    # Construct the reference independently of the scanner's encoding table.
    payload = b"\n".join((raw, marker.encode("utf-16-le"), marker.encode("utf-16-be"),
                          base64.b64encode(raw), raw.hex().encode(), raw.hex().upper().encode()))
    workspace = root / "fixture.bin"
    logs = root / "stdout.bin"
    with workspace.open("xb") as fixture:
        fixture.write(payload)
    with logs.open("xb") as output:
        subprocess.run([sys.executable, "-I", "-c",
                        "import sys; sys.stdout.buffer.write(sys.stdin.buffer.read())"],
                       input=payload, stdout=output, check=True)
    return {"workspace": workspace, "logs": logs}


def measure(root):
    marker = "control-Ω-" + secrets.token_hex(16)
    paths = capture(root, marker)
    reports = {"positive": markers.scan(paths, marker),
               "negative": markers.scan(paths, "absent-" + secrets.token_hex(16))}
    count = sum(reports[case][area]["checked"] and
                set(reports[case][area]["hits"]) == expected
                for case, expected in (("positive", EXPECTED), ("negative", set()))
                for area in paths)
    passed = count == 4
    record = {
        "test": "isolation/marker-control",
        "platform": f"{sys.platform}-{platform.machine()}",
        "versions": {"os": platform.release(), "prototype": "marker-control-1"},
        "conditions": "Synthetic file and captured child stdout, positive and absent markers",
        "expected": "all-controls-matched",
        "observed": "all-controls-matched" if passed else "control-mismatch",
        "expected_effects": 4,
        "effects": count,
        "sanitized_log": "reports.json",
        "notes": "Count matching area and control pairs. Other areas and OS boundaries untested.",
        "decision": "PASS" if passed else "FAIL",
    }
    return record, reports


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("destination", type=Path)
    args = parser.parse_args()
    args.destination.mkdir()
    with TemporaryDirectory() as temp:
        root = Path(temp)
        (root / "fixture.label").write_bytes(LABEL)
        record, reports = measure(root)
    for name, data in (("reports", reports), ("run", record)):
        with (args.destination / f"{name}.json").open("x", encoding="utf-8") as out:
            json.dump(data, out, indent=2)
    sys.exit(0 if record["decision"] == "PASS" else 1)
