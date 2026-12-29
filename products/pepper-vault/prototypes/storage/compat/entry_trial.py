"""Time worker.trial for databases with many small entries.

python3 -B entry_trial.py GROUP_SIZE COUNT... prints one line per count. Each
entry has a title, user name and protected password and no history. The library
fills in every default first, so the measured file is writable.
"""
import gzip
from struct import pack
import sys
from time import monotonic

import adapter
import container
from generate import b64
import worker

PASSWORD = b"synthetic-trial"
STREAM = bytes(range(64))


def uid(number):
    return b64(pack("<QQ", 1, number)).encode()


def database(count, size):
    entries = [b"<Entry><UUID>%s</UUID><String><Key>Title</Key><Value>marker-%d</Value></String>"
               b"<String><Key>UserName</Key><Value>marker-user</Value></String><String><Key>Password"
               b'</Key><Value Protected="True">marker-password-%d</Value></String></Entry>'
               % (uid(number), number, number) for number in range(count)]
    groups = b"".join(b"<Group><UUID>%s</UUID><Name>marker</Name>%s</Group>" %
                      (uid(1 << 40 | at), b"".join(entries[at:at + size])) for at in range(0, count, size))
    xml = (b"<KeePassFile><Meta><Generator>marker</Generator></Meta><Root><Group><UUID>%s</UUID>%s"
           b"</Group></Root></KeePassFile>" % (uid(1 << 50), groups))
    payload = container.body([(1, pack("<I", 3)), (2, STREAM)], container.protect(xml, STREAM))
    sparse = container.seal(container.standard_header(), gzip.compress(payload, 1), PASSWORD)
    return adapter._codec("openvireo", "save", sparse, PASSWORD, None)


if __name__ == "__main__":
    for number in map(int, sys.argv[2:]):
        data = database(number, int(sys.argv[1]))
        expanded = len(container.unseal(data, PASSWORD))
        start = monotonic()
        result = worker.trial(data, PASSWORD)
        print(number, f"file={len(data)} expanded={expanded} seconds={monotonic() - start:.1f}", result, flush=True)
