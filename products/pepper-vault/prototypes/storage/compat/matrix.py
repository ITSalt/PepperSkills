"""Reproduce every reference cell with a fresh synthetic input."""
from base64 import b64decode
from hashlib import sha256

from adapter import Adapter, CANDIDATES
import corpus
import generate


def trial(candidate, data, password, keyfile):
    adapter = Adapter(candidate)
    try:
        revision = adapter.open(data, password, keyfile)
        uuid = b64decode("JHYQ9N7dSrckfQfb2hnIHA==")
        if adapter.read_entry(uuid, "Password") != "marker-password":
            return "wrong-value"
        adapter.save(revision)
        return f"saved:{len(adapter.differences)}"
    except ValueError as error:
        return str(error)
    finally:
        adapter.close()


def matrix():
    for case in corpus.GOOD:
        password = f"synthetic-marker-passphrase-{case}".encode()
        keyfile = generate.KEYFILE if case == "keyfile" else None
        data = generate.create(case, password)
        corpus.agree(data, password, keyfile)
        digest = sha256(data).digest()
        results = [trial(candidate, data, password, keyfile) for candidate in CANDIDATES]
        if digest != sha256(data).digest():
            raise ValueError("source changed")
        print(case, *results, flush=True)
        yield case, results


if __name__ == "__main__":
    print("case", *CANDIDATES, flush=True)
    list(matrix())
