"""Reproduce every reference cell with the same inputs as the corpus."""
from base64 import b64decode
from hashlib import sha256

from adapter import Adapter, CANDIDATES
import corpus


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
        data, password, keyfile = corpus.fixture(case)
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
