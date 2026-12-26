"""Validate one successful run or a complete M0 evidence array."""
import argparse
from collections import Counter
import json
from pathlib import Path

from jsonschema import Draft202012Validator

DOCS = Path(__file__).resolve().parents[1] / "docs"
SCHEMA = json.loads((DOCS / "evidence.schema.json").read_text())
Draft202012Validator.check_schema(SCHEMA)
VALIDATOR = Draft202012Validator(SCHEMA)


def required():
    registry = json.loads((DOCS / "required.json").read_text())
    return {(f"{group}/{test}", platform)
            for group, suite in registry.items()
            for test in suite["tests"] for platform in suite["platforms"]}


def check(records, complete=False):
    if not isinstance(records, list) or not records:
        raise ValueError("Expected a nonempty list of runs")
    seen = set()
    counts = Counter()
    for record in records:
        VALIDATOR.validate(record)
        key = record["test"], record["platform"]
        counts[record["decision"]] += 1
        if record["decision"] == "PASS":
            if (record["expected"] != record["observed"]
                    or record["effects"] != record["expected_effects"]):
                raise ValueError(f"Contradictory PASS for {key}")
            seen.add(key)
    if counts["PASS"] != len(records):
        raise ValueError(f"Unsuccessful evidence: {dict(counts)}")
    if complete:
        missing = required() - seen
        if missing:
            raise ValueError(f"Missing combinations: {sorted(missing)}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--complete", action="store_true")
    parser.add_argument("file", type=Path)
    args = parser.parse_args()
    value = json.loads(args.file.read_text(encoding="utf-8"))
    check(value if args.complete else [value], args.complete)
