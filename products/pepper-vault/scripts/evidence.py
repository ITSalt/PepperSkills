"""Validate one run or a complete M0 evidence array."""
import argparse
from collections import Counter
import json
from pathlib import Path
import sys

from jsonschema import Draft202012Validator, ValidationError

DOCS = Path(__file__).resolve().parents[1] / "docs"
SCHEMA = json.loads((DOCS / "evidence.schema.json").read_text())
Draft202012Validator.check_schema(SCHEMA)
VALIDATOR = Draft202012Validator(SCHEMA)


def required():
    registry = json.loads((DOCS / "required.json").read_text())
    return {(f"{group}/{test}", platform)
            for group, suite in registry.items()
            for test in suite["tests"] for platform in suite["platforms"]}


class Incomplete(ValueError):
    """Valid runs that do not establish all required results."""


def check(records, complete=False):
    if not isinstance(records, list) or not records:
        raise ValueError("Expected a nonempty list of runs")
    latest = {}
    counts = Counter()
    for record in records:
        VALIDATOR.validate(record)
        key = record["test"], record["platform"]
        counts[record["decision"]] += 1
        if record["decision"] == "PASS":
            if (record["expected"] != record["observed"]
                    or record["effects"] != record["expected_effects"]):
                raise ValueError(f"Contradictory PASS for {key}")
        latest[key] = record["decision"]
    print(json.dumps(counts, sort_keys=True))
    if complete:
        missing = {key for key in required() if latest.get(key) != "PASS"}
        if missing:
            raise Incomplete(f"Missing latest PASS for combinations: {sorted(missing)}")
        return True
    return counts["PASS"] == len(records)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--complete", action="store_true")
    parser.add_argument("file", type=Path)
    args = parser.parse_args()
    try:
        value = json.loads(args.file.read_text(encoding="utf-8"))
        success = check(value if args.complete else [value], args.complete)
    except Incomplete as error:
        print(error, file=sys.stderr)
        sys.exit(1)
    except (OSError, ValueError, ValidationError) as error:
        print(error, file=sys.stderr)
        sys.exit(2)
    sys.exit(0 if success else 1)
