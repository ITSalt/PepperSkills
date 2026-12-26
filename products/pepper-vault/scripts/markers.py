"""Scan synthetic test captures without printing markers or captured data."""
import argparse
import base64
import json
import os
import re
from pathlib import Path

AREAS = ("workspace", "temp", "argv", "logs", "diagnostics", "traffic",
         "outbox", "conversation", "mcp")


def base64_pattern(raw, offset):
    """Match every marker bit, leaving adjacent bytes unconstrained."""
    alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"
    encoded = base64.b64encode(bytes(offset) + raw).rstrip(b"=")
    first, leading = divmod(offset * 8, 6)
    trailing = (-8 * (offset + len(raw))) % 6

    def boundary(char, mask):
        value = alphabet.index(char) & mask
        choices = bytes(c for i, c in enumerate(alphabet) if i & mask == value)
        return b"[" + re.escape(choices) + b"]"

    return re.compile(boundary(encoded[first], 63 >> leading)
                      + re.escape(encoded[first + 1:-1])
                      + boundary(encoded[-1], 63 << trailing))


def encodings(marker):
    if not marker.strip():
        raise ValueError("Empty marker")
    raw = marker.encode()
    return {"utf8": raw, "utf16le": marker.encode("utf-16le"),
            "utf16be": marker.encode("utf-16be"),
            "hex": raw.hex().encode(), "HEX": raw.hex().upper().encode()}


def controls(marker):
    """Positive fixtures force both alphabets, wrapping and all byte offsets."""
    samples = encodings(marker)
    samples["json"] = json.dumps(marker, ensure_ascii=True)[1:-1].encode()
    for offset in range(3):
        block = b"x" * offset + marker.encode() + b"\xff" * 3
        for label, encode in (("base64", base64.b64encode),
                              ("base64url", base64.urlsafe_b64encode)):
            encoded = encode(block)
            split = offset + 1
            samples[f"{label}-{offset}"] = encoded[:split] + b"\n" + encoded[split:]
    return samples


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


def scan(captures, marker, control=False):
    patterns = encodings(marker)
    encoded = [base64_pattern(marker.encode(), i) for i in range(3)]
    escaped = json.dumps(marker, ensure_ascii=True)[1:-1].encode()
    # Fold only hexadecimal digits in Unicode escapes, preserving literal case.
    json_pattern = re.compile(b"".join(
        b"(?i:" + re.escape(part) + b")" if i % 2 else re.escape(part)
        for i, part in enumerate(re.split(rb"(\\u[0-9a-f]{4})", escaped))))

    def detect(data):
        hits = {label for label, value in patterns.items() if value in data}
        compact = data.translate(bytes.maketrans(b"-_", b"+/"), b" \t\r\n")
        for i, pattern in enumerate(encoded):
            if pattern.search(compact):
                hits.add(f"base64-{i}" if control else "base64")
        if (control or escaped != patterns["utf8"]) and json_pattern.search(data):
            hits.add("json")
        return hits

    if control:
        # Check each fixture independently so another sample cannot mask a miss.
        samples = {key: value for key, value in controls(marker).items()
                   if key.replace("base64url", "base64") in detect(value)}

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
                    if control:
                        hits.update(k for k, value in samples.items() if value in data)
                    else:
                        hits.update(detect(data))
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
    report = scan(captures, marker, args.control)
    print(json.dumps(report, indent=2))
    expected = sorted(controls(marker)) if args.control else []
    if not captures or any(not report[key]["checked"] or report[key]["hits"] != expected
                           for key in captures):
        raise SystemExit(1)
