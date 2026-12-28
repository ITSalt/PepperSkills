"""Snapshot v1. Paths are JSON pointers. Values never appear in reports."""
import json
from pathlib import Path

ALLOWED = json.loads(Path(__file__).with_name("allowed.json").read_text())


def category(path, before, after):
    if path[-1:] == ["@Protected"]:
        return "protection"
    if any(key.startswith("String[") for key in path):
        if path[-1] == "text" and isinstance(before, str) and isinstance(after, str):
            def endings(text):
                return [ch for ch in text if ch in "\r\n"]

            if endings(before) != endings(after):
                return "newlines"
            if [c for c in before if not c.isascii()] != [c for c in after if not c.isascii()]:
                return "unicode"
        return "value"
    if any(key.startswith("Binary[") for key in path):
        return "history-attachment" if "History" in path else "attachment"
    if sum(key.startswith("Group[") for key in path) == 2:
        return "recycle"
    if path[-1].startswith("Entry[") and "History" not in path:
        return "uuid"
    for key, label in [
        ("UUID", "uuid"), ("History", "history"), ("DeletedObjects", "deleted"),
        ("RecycleBinUUID", "recycle"),
        ("RecycleBinEnabled", "recycle"),
        ("IconID", "icon"), ("Tags", "tags"), ("@Protected", "protection"),
        ("LastTopVisibleEntry", "uuid"),
        ("FutureEntry", "extension"), ("FutureMeta", "extension"),
        ("field-order", "order"), ("Meta", "metadata"), ("header", "header")
    ]:
        if key in path:
            return label
    if any(key in path for key in ("Times", "CustomData", "AutoType", "ForegroundColor",
                                   "BackgroundColor", "OverrideURL", "Notes")):
        return "metadata"
    return "xml"


def compare(before, after, allowed=ALLOWED):
    differences = []

    def walk(a, b, path):
        if isinstance(a, dict) and isinstance(b, dict):
            for key in sorted(a.keys() | b.keys()):
                walk(a.get(key, missing), b.get(key, missing), path + [key])
        elif type(a) != type(b) or a != b:
            pointer = ''.join('/' + p.replace('~', '~0').replace('/', '~1') for p in path)
            diff = dict(path=pointer, **{"class": category(path, a, b)},
                        change="added" if a is missing else "removed" if b is missing else "changed")
            if diff not in allowed:
                differences.append(diff)

    missing = object()
    walk(before, after, [])
    return differences
