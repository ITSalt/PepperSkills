"""Run python3 compat/corpus.py artifacts/compat on Linux to rebuild all files."""
import argparse
import json
from pathlib import Path

import dom_reader
import generate
import reader
from snapshot import compare

GOOD = ("rich", "v40", "v41", "keepassxc", "no-bin", "empty", "empty-values",
        "keyfile", "public", "file", "inflated", "M", "I", "P")
OVER = ("file-over", "inflated-over", "M-over", "I-over", "P-over")
BAD = {"header-auth": "authentication", "corrupt": "authentication", "truncated": "truncated", "wrong-key": "authentication",
       "unknown-kdf": "profile", "unknown-cipher": "profile", "dtd": "doctype",
       "external": "doctype"}


def fixture(case):
    password = f"synthetic-marker-passphrase-{case}".encode()
    keyfile = generate.KEYFILE if case == "keyfile" else None
    if case == "keepassxc":
        data = Path(__file__).with_name("keepassxc.kdbx").read_bytes()
    else:
        data = generate.create(case, b"alternate-marker" if case == "wrong-key" else password)
    return data, password, keyfile


def agree(data, password, keyfile, error=None, metrics=None):
    results = []
    for decoder in (reader, dom_reader):
        try:
            options = {"metrics": metrics} if decoder is reader else {}
            snapshot = decoder.read(data, password, keyfile, **options)
        except ValueError as exc:
            if str(exc) != error:
                raise
        else:
            if error:
                raise ValueError(f"expected {error}")
            results.append(snapshot)
    if results:
        if results[0] != results[1]:
            raise ValueError(f"reader disagreement: {compare(*results, allowed=[])}")
        return results[0]


def write_json(path, value):
    path.write_text(json.dumps(value, indent=2, sort_keys=True) + "\n", encoding="utf-8")


def build(directory):
    directory.mkdir(parents=True, exist_ok=True)
    (directory / "marker.keyx").write_bytes(generate.KEYFILE)
    manifest = {}
    for case in (*GOOD, "missing-value", *generate.LOSSES, *OVER, *BAD):
        data, password, keyfile = fixture(case)
        (directory / f"{case}.kdbx").write_bytes(data)
        record = dict(password=password.decode(), keyfile="marker.keyx" if keyfile else None,
                      status="quarantined")
        manifest[case] = record
        write_json(directory / "manifest.json", manifest)
        metrics = {}
        result = agree(data, password, keyfile, BAD.get(case), metrics)
        if metrics:
            record["metrics"] = metrics
        if case in BAD:
            record.update(status="reject", reason=BAD[case])
        elif case in OVER:
            record.update(status="reject", reason="limit")
        else:
            if case == "rich":
                baseline = result
            if case == "missing-value":
                record.update(status="malformed", reason="String without Value")
            elif case in generate.LOSSES:
                changes = compare(baseline, result)
                if {d["class"] for d in changes} != {generate.LOSS_CLASSES[case]}:
                    raise ValueError(f"{case}: {changes}")
                record.update(status="loss", differences=changes)
            else:
                record.update(status="reference")
            write_json(directory / f"{case}.json", result)
        write_json(directory / "manifest.json", manifest)
        print(case, record["status"], flush=True)
    return manifest


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    build(parser.parse_args().directory)
