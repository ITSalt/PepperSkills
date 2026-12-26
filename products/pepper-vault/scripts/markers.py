"""Scan synthetic test captures without printing markers or captured data."""
import argparse
import base64
import json
import os
from pathlib import Path

AREAS = ("workspace", "temp", "argv", "logs", "diagnostics", "traffic",
         "outbox", "conversation", "mcp")


def encodings(marker):
    if not marker.strip():
        raise ValueError("Empty marker")
    raw = marker.encode()
    return {"utf8": raw, "utf16le": marker.encode("utf-16le"),
            "utf16be": marker.encode("utf-16be"), "base64": base64.b64encode(raw),
            "hex": raw.hex().encode(), "HEX": raw.hex().upper().encode()}


def files(path):
    if path.is_symlink():
        raise ValueError("Symlink outside capture scope")
    if path.is_file():
        yield path
    elif path.is_dir():
        for child in path.iterdir():
            yield from files(child)
    else:
        raise ValueError("Not a regular capture")


def scan(captures, marker):
    patterns = encodings(marker)
    if captures.keys() - set(AREAS):
        raise ValueError("Unknown capture area")
    report = {}
    for area in AREAS:
        hits = set()
        checked = False
        if area in captures:
            try:
                for path in files(Path(captures[area])):
                    data = path.read_bytes()
                    hits.update(label for label, value in patterns.items() if value in data)
                    checked = True
            except (OSError, ValueError):
                checked = False
        report[area] = {"checked": checked, "hits": sorted(hits)}
    return report


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("manifest", type=Path)
    parser.add_argument("--control", action="store_true")
    args = parser.parse_args()
    captures = json.loads(args.manifest.read_text(encoding="utf-8"))
    marker = os.environ["VAULT_TEST_MARKER"]
    report = scan(captures, marker)
    print(json.dumps(report, indent=2))
    expected = sorted(encodings(marker)) if args.control else []
    if not captures or any(not report[key]["checked"] or report[key]["hits"] != expected
                           for key in captures):
        raise SystemExit(1)
