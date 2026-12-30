"""Exchange every healthy reference with the official KeePassXC in both directions.

    KEEPASSXC_CLI=... python3 -B compat/client_trial.py

Run it after a release build, from any directory. ci/keepassxc prints the path
of the program. Names of jobs or references as arguments select some of them.
Everything here is invented data. client-report.txt describes
the trial, client.py the rules. Any difference that no rule names fails.

What a step must give is computed before the step, from the state before it and
the edit that was asked for. The file afterwards is only ever the other side of
the comparison.
"""
from base64 import b64encode
from concurrent.futures import ProcessPoolExecutor
from copy import deepcopy
from datetime import datetime, timezone
from functools import lru_cache
import gzip
from hashlib import sha256
import os
from pathlib import Path
import platform
import shutil
import subprocess
import sys
import tempfile
import threading
from time import sleep, time
from xml.etree import ElementTree as ET

HERE = Path(__file__).resolve().parent
BUILD = Path(os.environ.get("STORAGE_BUILD", HERE.parent / "target/release"))
EXE = ".exe" if os.name == "nt" else ""
# Before the imports: primitives.py and adapter.py read it once.
os.environ["KDBX_PROBE"] = str(BUILD / f"pepper-vault-storage{EXE}")

from adapter import Adapter
import client
import container
import corpus
import dom_reader
import generate
from policy import comparison_snapshot, kdbx_time
import reader
from snapshot import compare

ENTRY = "JHYQ9N7dSrckfQfb2hnIHA=="
VALUE = "urn:marker:наша-правка-値"
BLOB = b"\0\xffmarker attachment\r\n" * 99
# What the guard says about the healthy references. The rest it may write.
READ_ONLY = {"rich": "xml-extension", "public": "public", "file": "outer-extension",
             "inflated": "inflated-limit", "M": "profile", "I": "profile", "P": "profile"}
COMMON = {"carriage-return", "icon-number", "custom-data-time", "force-once"}
# Required data that the first save by KeePassXC loses, per reference.
LOST = {case: COMMON for case in corpus.GOOD}
LOST |= {"keepassxc": set(), "rich": COMMON | {"unknown-element"},
         # KDBX 4.0 has no times of custom data items.
         "v40": COMMON - {"custom-data-time"},
         "file": COMMON | {"history-limit"}, "inflated": COMMON | {"history-limit"}}


# Every edit of the exchange, and the step that must stop when it does nothing.
STEPS = ("our URL", "our attachment", "first edit", "our Notes", "second edit", "their attachment")
MERGE_STEPS = ("add", "merge", "our Password")
# Database custom data of the reference that a merge of a newer source deletes.
REMOVED = {"marker-meta-key", "marker-meta-second-key"}


def check(condition, message):
    if not condition:
        raise AssertionError(message)


def same(expected, actual, what):
    found = compare(expected, actual, allowed=[])
    check(not found, f"{what}: " + "; ".join(f"{d['change']} {d['path']}" for d in found[:20]))


def field(name, value, protected=False):
    return {f"String[{name}]": {"Key": {"text": name},
                                "Value": {"text": value} | ({"@Protected": "True"} if protected else {})}}


def attachment(name, content):
    return {f"Binary[{name}]": {"Key": {"text": name},
                                "Value": {"content": {"flags": 1, "sha256": sha256(content).hexdigest()}}}}


# Both readers ask for the same key of the same file, and it costs the most.
reader.derive = dom_reader.derive = lru_cache(maxsize=4)(reader.derive)


@lru_cache(maxsize=2)
def read(data, password, keyfile=None):
    """Both of our readers, without the codec."""
    snapshot = reader.read(data, password, keyfile)
    same(snapshot, dom_reader.read(data, password, keyfile), "readers")
    return snapshot


class Bench:
    """One database in a directory of its own, the command and the client.

    known is the state that the last step had to give. skip is the number of an
    edit that reports success and does nothing.
    """

    def __init__(self, root, name, data, password, keyfile=None, skip=None):
        self.skip, self.edits = skip, 0
        self.root, self.password, self.keyfile = root / name, password, keyfile
        (self.root / "work").mkdir(parents=True)
        self.file = self.root / "work" / f"{name}.kdbx"
        self.key = self.root / "marker.keyx"
        self.blob = self.root / "blob.bin"
        self.blob.write_bytes(BLOB)
        if keyfile:
            self.key.write_bytes(keyfile)
        if data:
            self.file.write_bytes(data)
            self.known = comparison_snapshot(self.snapshot())

    def skipped(self):
        self.edits += 1
        return self.edits - 1 == self.skip

    def snapshot(self):
        return read(self.file.read_bytes(), self.password, self.keyfile)

    def client(self, command, *arguments, key=True, password=None, rest=b"", quiet=True):
        """keepassxc-cli. The password travels on standard input."""
        if command in ("add", "edit", "attachment-import", "merge") and self.skipped():
            return subprocess.CompletedProcess(command, 0, b"", b"")
        options = ["-k", str(self.key)] if self.keyfile and key else []
        environment = {k: v for k, v in os.environ.items() if k not in ("LANG", "LC_ALL")}
        environment |= {"HOME": str(self.root), "QT_QPA_PLATFORM": "offscreen"}
        return subprocess.run([os.environ["KEEPASSXC_CLI"], command, *["-q"][:quiet], *options, *map(str, arguments)],
                              input=(self.password if password is None else password) + b"\n" + rest,
                              capture_output=True, env=environment, timeout=300)

    def does(self, command, *arguments, **options):
        result = self.client(command, *arguments, **options)
        check(result.returncode == 0, f"KeePassXC {command}: {result.stderr.decode(errors='replace')[-300:]}")
        return result.stdout

    def seen(self):
        """What KeePassXC itself reads from the file."""
        xml = self.does("export", "-f", "xml", self.file)
        if os.name == "nt":
            # Its standard output is in text mode there: every LF became CR LF.
            xml = xml.replace(b"\r\n", b"\n")
        return client.exported(xml)

    def chain(self, command, *arguments, password=None, rest=b"", key=True):
        if command in ("set", "attach") and self.skipped():
            return 0, [], []
        options = ["--key-file", str(self.key)] if self.keyfile and key else []
        result = subprocess.run(
            [str(BUILD / f"pepper-vault-chain{EXE}"), command, "--state", str(self.root / "state"),
             "--file", str(self.file), *options, *map(str, arguments)],
            input=(self.password if password is None else password) + b"\n" + rest, capture_output=True,
            env=os.environ | {"PEPPER_VAULT_GUARD": str(HERE / "guard.py"), "PYTHON": sys.executable})
        return result.returncode, result.stdout.decode().splitlines(), result.stderr.decode().splitlines()

    def ours(self, command, *arguments, **options):
        code, lines, errors = self.chain(command, *arguments, **options)
        check(code == 0, f"{command}: {errors}")
        return lines

    def refused(self, reason, command, *arguments, **options):
        before = self.file.read_bytes()
        code, _, errors = self.chain(command, *arguments, **options)
        check(code == 1 and reason in errors, f"{command}: {reason} expected, not {errors}")
        check(self.file.read_bytes() == before, f"{command} wrote")

    def before(self):
        """The state that the next step starts from. Nothing else touched the file."""
        same(self.known, comparison_snapshot(self.snapshot()), "changed between two steps")
        return self.known

    def saves(self, what, expected, action):
        """Run a step that writes, and compare the file with what was expected before."""
        begin = time() - 5
        action()
        actual, end = comparison_snapshot(self.snapshot()), time() + 5
        settled = client.settle(expected, actual, begin, end)
        same(settled, actual, what)
        self.known, self.last = settled, (expected, actual, begin, end)

    def sets(self, what, field_name, value, uuid=ENTRY, protected=False):
        expected = client.ours(self.before(), uuid, field(field_name, value, protected))
        self.saves(what, expected, lambda: self.ours(
            # Without the flag the command also takes the protection away.
            "set", "--entry", uuid, "--field", field_name, *["--protect"][:protected], rest=value.encode()))

    def attaches(self, what, name):
        expected = client.ours(self.before(), ENTRY, attachment(name, BLOB))
        self.saves(what, expected, lambda: self.ours(
            "attach", "--entry", ENTRY, "--name", name, "--from", self.blob))

    def client_reads(self, what):
        """KeePassXC finds in the file what the last step had to give, up to the rules."""
        expected, _ = client.rewritten(self.before())
        begin = time() - 5
        actual = self.seen()
        expected, actual = map(client.without_content, (expected, actual))
        same(client.settle(expected, actual, begin, time() + 5), actual, what)
        self.before()

    def client_edits(self, what, command, arguments, changes, oversized=0):
        """Let KeePassXC edit. Return the names of the rules that explain the rest."""
        expected, used = client.rewritten(self.before())
        expected, cut = client.edited(expected, ENTRY, changes, oversized)
        expected, own = client.saved(expected)
        self.saves(what, expected, lambda: self.does(command, *arguments))
        return used | cut | own

    def sets_user(self, what, name, oversized=0):
        return self.client_edits(what, "edit", ("-u", name, self.file, "marker-title"),
                                 field("UserName", name), oversized)

    def accept(self):
        """The way of the owner after a foreign edit: blocked, compared, accepted."""
        now = sha256(self.file.read_bytes()).hexdigest()
        code, lines, _ = self.chain("status")
        check(code == 1 and "blocked external-change" in lines, f"not blocked: {lines}")
        self.refused("blocked external-change", "show")
        lines = self.ours("compare", "accepted", "live")
        check(f"second {now}" in lines, "compared another version")
        self.ours("reconcile", "--accept", now)
        check(self.ours("status")[0] == "state ready", "not ready")
        self.before()
        return [line for line in lines if line.startswith("difference ")]


def merge_newer(bench, source, password):
    """keepassxc-cli merge with a source that is read in a later second than the target.

    KeePassXC stamps each database with the time of reading, and the newer one
    decides about the database custom data. It reads the target first and asks
    for the password of the source after that, so a pause before the second
    password makes the source newer on every machine.
    """
    if bench.skipped():
        return
    environment = {k: v for k, v in os.environ.items() if k not in ("LANG", "LC_ALL")}
    environment |= {"HOME": str(bench.root), "QT_QPA_PLATFORM": "offscreen"}
    with tempfile.TemporaryFile() as output, subprocess.Popen(
            [os.environ["KEEPASSXC_CLI"], "merge", str(bench.file), str(source.file)], stdin=subprocess.PIPE,
            stdout=output, stderr=subprocess.PIPE, env=environment) as process:
        watchdog = threading.Timer(300, process.kill)
        watchdog.start()
        try:
            process.stdin.write(bench.password + b"\n")
            process.stdin.flush()
            prompts = b""
            # The second prompt names the source.
            while source.file.name.encode() not in prompts:
                chunk = os.read(process.stderr.fileno(), 4096)
                check(chunk, f"KeePassXC merge asked for no second password: {prompts[-300:]!r}")
                prompts += chunk
            sleep(1.5)
            _, errors = process.communicate(password + b"\n")
        finally:
            watchdog.cancel()
        check(process.returncode == 0, f"KeePassXC merge: {errors.decode(errors='replace')[-300:]}")


def verdict(data, password, keyfile=None):
    """The word of the guard about a file: writable, read-only CODE or refused CODE."""
    guard = Adapter("openvireo")
    try:
        guard.open(data, password, keyfile)
        return f"read-only {guard.read_only_reason}" if guard.read_only_reason else "writable"
    except ValueError as error:
        return f"refused {error}"
    finally:
        guard.close()


def exchange(root, case, skip=None):
    """There and back twice for one reference."""
    data, password, keyfile = corpus.fixture(case)
    if (HERE / "references" / f"{case}.kdbx").exists():
        data = (HERE / "references" / f"{case}.kdbx").read_bytes()
    bench = Bench(root, case if skip is None else f"skip-{skip}", data, password, keyfile, skip)
    bench.client_reads("reads the reference")
    bench.ours("init")
    reason = READ_ONLY.get(case)
    listing = bench.ours("show")
    check([line for line in listing if line.startswith("read-only")] == ([f"read-only {reason}"] if reason else []),
          "another verdict of the guard")

    # Ours, then theirs.
    if reason:
        bench.refused(f"refused {reason}", "set", "--entry", ENTRY, "--field", "URL", rest=VALUE.encode())
    else:
        bench.sets(STEPS[0], "URL", VALUE)
        bench.client_reads("reads our URL")
        bench.attaches(STEPS[1], "marker-ours.bin")
        bench.client_reads("reads our attachment")
        exported = bench.root / "exported.bin"
        bench.does("attachment-export", bench.file, "marker-title", "marker-ours.bin", exported)
        check(exported.read_bytes() == BLOB, "attachment")
    # The reference file and inflated carry their padding in the oldest state.
    lost = bench.sets_user(STEPS[2], "marker-xc-first", int(case in ("file", "inflated"))) & client.LOSSES
    check(lost == LOST[case], f"losses: {sorted(lost)}")

    # Theirs, then ours. The owner sees the loss before accepting it.
    shown = {line.split()[2] for line in bench.accept()}
    check(("newlines" in shown, "icon" in shown) == ("carriage-return" in lost, "icon-number" in lost),
          f"shown to the owner: {sorted(shown)}")
    check(bench.ours("read", "--entry", ENTRY, "--field", "UserName") == ["marker-xc-first"], "their edit")
    after = [line for line in bench.ours("show") if line.startswith("read-only")]
    after = after[0] if after else "writable"
    if after == "writable":
        bench.sets(STEPS[3], "Notes", VALUE)
        bench.client_reads("reads our edit of its file")

    first = f"read-only {reason}" if reason else "writable"
    line = f"{case:13}{first:27}{after:22}{' '.join(sorted(lost)) or 'none'}"
    # A refused edit of ours is one too.
    count = (2 if reason else 3) + 3 * (after == "writable")
    if after != "writable":
        check(bench.edits == count, f"{bench.edits} edits of {count}")
        return line

    # A file that KeePassXC has saved once loses nothing more.
    again = bench.sets_user(STEPS[4], "marker-xc-second")
    again |= bench.client_edits(STEPS[5], "attachment-import", (bench.file, "marker-title", "marker-xc.bin", bench.blob),
                                attachment("marker-xc.bin", BLOB))
    check(not again & client.LOSSES, f"second pass: {sorted(again & client.LOSSES)}")
    if case == "v41":
        bench.accept()
        bench.ours("verify")
    check(bench.edits == count <= len(STEPS), f"{bench.edits} edits of {count}")
    return line


def skipped(root, function, steps, index):
    """An edit that reports success and does nothing must stop the trial there."""
    try:
        globals()[function](root, *(["v41"] if function == "exchange" else []), index)
    except AssertionError as error:
        check(str(error).startswith(steps[index] + ": "), f"{steps[index]} was left out, and this stopped: {error}")
        return f"{steps[index]:20}left out, found at this step"
    raise AssertionError(f"{steps[index]} was left out, and nothing stopped")


def wrong_keys(root):
    """Both programs refuse, and neither touches the file."""
    data, password, keyfile = corpus.fixture("keyfile")
    bench = Bench(root, "wrong-keys", data, password, keyfile)

    def both(**options):
        bench.refused("refused authentication", "init", **options)
        result = bench.client("edit", "-u", "marker", bench.file, "marker-title", quiet=False, **options)
        check(result.returncode != 0 and b"HMAC mismatch" in result.stderr, f"KeePassXC: {result.stderr.decode(errors='replace')[-300:]}")

    for name in ("marker-xc-first", "marker-xc-second"):
        both(password=b"synthetic-marker-other")
        both(password=b"")
        both(key=False)
        bench.key.write_bytes(generate.key_file(sha256(b"another component").digest()))
        both()
        bench.key.write_bytes(keyfile)
        before = bench.file.read_bytes()
        bench.sets_user("edit", name)
        check(bench.file.read_bytes() != before, "no edit")
    return "wrong password, empty password, missing and wrong key file: both refuse, before and after a save by KeePassXC"


def defaults(root):
    """Databases that KeePassXC makes by itself."""
    lines = []
    password = b"synthetic-marker-default"
    source = Bench(root, "export", corpus.fixture("keepassxc")[0], corpus.fixture("keepassxc")[1])
    xml = source.root / "export.xml"
    xml.write_bytes(source.does("export", "-f", "xml", source.file))
    for name, reason, command in (("db-create", "version", ("db-create", "-p")),
                                  ("db-create-time", "version", ("db-create", "-p", "-t", "100")),
                                  ("import", "profile", ("import", "-p", xml))):
        bench = Bench(root, name, None, password)
        # The new password is asked for twice.
        bench.does(*command, bench.file, rest=password + b"\n")
        bench.does("add", "-u", "marker-user", "-p", bench.file, "marker-new", rest=b"marker-password\n")
        bench.refused(f"refused {reason}", "init")
        check(bench.does("show", "-s", "-a", "Password", bench.file, "marker-new").strip() == b"marker-password", name)
        head = bench.file.read_bytes()[8:12]
        lines.append(f"{name}: KDBX {head[2]}.{head[0]}, refused {reason}")

    return "\n".join(lines)


def merge(root, skip=None):
    """The way in for a database that KeePassXC made: merge it into one of our profile."""
    password = b"synthetic-marker-default"
    target = Bench(root, f"merge-{skip}", *corpus.fixture("keepassxc")[:2], skip=skip)
    target.ours("init")
    source = Bench(root, f"source-{skip}", None, password, skip=skip)
    source.does("db-create", "-p", source.file, rest=password + b"\n")
    begin = time() - 5
    source.does("add", "-u", "marker-user", "-p", source.file, "marker-new", rest=b"marker-password\n")
    # Our readers do not read KDBX 3.1, so the new entry comes from an export.
    group, = client.children(source.seen()["KeePassFile"]["Root"], "Group")
    found = client.children(group, "Entry")
    check(len(found) == 1, f"{MERGE_STEPS[0]}: {len(found)} entries")
    uuid = found[0]["UUID"]["text"]
    # KDBX 3.1 writes times as text, KDBX 4 as a number of seconds.
    for node in found[0]["Times"].values():
        if node["text"].endswith("Z"):
            node["text"] = kdbx_time(int(datetime.fromisoformat(node["text"].replace("Z", "+00:00")).timestamp()))
    wanted = {"UUID": {"text": uuid}, **deepcopy(client.ENTRY), "Times": deepcopy(client.TIMES), "History": {},
              "field-order": sorted(client.STANDARD), **field("Title", "marker-new"),
              **field("UserName", "marker-user"), **field("Password", "marker-password", True)}
    wanted |= {f"String[{name}]": {"Key": {"text": name}, "Value": {}} for name in ("URL", "Notes")}
    wanted = client.settle(wanted, found[0], begin, time() + 5)
    same(wanted, found[0], MERGE_STEPS[0])

    expected, _ = client.rewritten(target.before())
    # The source is newer: see merge_newer. What it lacks goes from the target.
    expected, removed = client.merged(expected, source.seen())
    check(removed == REMOVED, f"{client.MERGE_LOSS}: {sorted(removed)}")
    root_group, = client.children(expected["KeePassFile"]["Root"], "Group")
    root_group[f"Entry[{uuid}]"] = wanted
    target.edits = source.edits
    target.saves(MERGE_STEPS[1], client.saved(expected)[0],
                 lambda: merge_newer(target, source, password))
    shown = target.accept()
    check(verdict(target.file.read_bytes(), target.password) == "writable", "merge")
    target.sets(MERGE_STEPS[2], "Password", VALUE, uuid, True)
    target.client_reads("reads the merged entry")
    check(target.does("show", "-s", "-a", "Password", target.file, "marker-new").decode().strip() == VALUE, "merged")
    return "\n  ".join([f"merge of db-create into keepassxc: writable, {client.MERGE_LOSS} "
                        f"{' '.join(sorted(removed))}, {len(shown)} differences", *shown])


def variant(change=lambda xml: xml, records=lambda items: items, header=lambda raw: raw):
    """The reference v41 with one trait changed, sealed anew."""
    data, password, _ = corpus.fixture("v41")
    items, xml = container.split(container.unseal(data, password))
    key = dict(items)[2]
    plain = container.reveal(xml, key).decode()
    new = change(plain)
    payload = container.body(records(items), container.protect(new.encode(), key))
    return container.seal(header(container.standard_header()), gzip.compress(payload), password), password


def swap(old, new):
    def change(xml):
        check(old in xml, f"no {old}")
        return xml.replace(old, new, 1)
    return change


def item(key, value):
    return f"<Item><Key>{key}</Key><Value>{value}</Value></Item>"


def foreign(place, *data):
    """Put an item in front of the custom data item marker-PLACE-key."""
    anchor = f"<Item><Key>marker-{place}-key"
    return (swap(anchor, item(*data) + anchor),)


def alone(*data, before=""):
    """Give the entry in the recycle bin custom data with this one item."""
    anchor = "<Value>marker-discarded</Value></String>"
    return (swap(anchor, f"{anchor}{before}<CustomData>{item(*data)}</CustomData>"),)


SPELLINGS = [word for name in ("True", "False") for word in (name, name.lower(), name.upper(), name[:-1] + "E")]
CHECKS = [(spelling, bad, first) for spelling in SPELLINGS for bad in ("true", "false") for first in (True, False)]


def every_check(xml):
    """An entry for each spelling of QualityCheck with each KnownBad, in both orders."""
    entries = ""
    for index, (spelling, bad, first) in enumerate(CHECKS):
        parts = [f"<QualityCheck>{spelling}</QualityCheck>", f"<CustomData>{item('KnownBad', bad)}</CustomData>"]
        uuid = b64encode(sha256(b"marker" + bytes([index])).digest()[:16]).decode()
        entries += (f"<Entry><UUID>{uuid}</UUID>{''.join(parts if first else parts[::-1])}"
                    f"<String><Key>Title</Key><Value>marker-check-{index}</Value></String></Entry>")
    end = "</Entry></Group></Group><DeletedObjects>"
    return swap(end, "</Entry>" + entries + end[len("</Entry>"):])(xml)


def every_boolean(xml):
    """Every place of a boolean that the reference holds, in another spelling.

    No value changes: see TRAITS "protection setting changed" for one that does.
    """
    for name, old, new in (("RecycleBinEnabled", "True", "TRUE"), ("ProtectUserName", "False", "fALSE"),
                           ("ProtectNotes", "False", "false"), ("IsExpanded", "True", "true"),
                           ("Expires", "True", "true"), ("Enabled", "True", "TRUE"), ("QualityCheck", "False", "false"),
                           ("EnableAutoType", "True", "TRUE"), ("EnableSearching", "False", "FALSE")):
        xml = swap(f"<{name}>{old}<", f"<{name}>{new}<")(xml)
    return xml


LAST, SLUG, FOREIGN = "_LAST_MODIFIED", "KPXC_RANDOM_SLUG", {"foreign-custom-data"}
LIVE_TAGS = "<Tags>marker-alpha;marker-beta</Tags>"
# Name: arguments of variant, rules beyond those of v41, verdict before and after.
TRAITS = {
    "none": ((), set(), "writable", "writable"),
    "CR in group notes": ((swap("marker-group-notes", "marker&#13;notes"),), set(), "writable", "writable"),
    "C1 character in notes": ((swap("marker-notes", "marker\u0081\u0085notes"),), {"control-characters"},
                              "writable", "writable"),
    "tags out of order": ((swap(LIVE_TAGS, "<Tags>b;a;b</Tags>"),), {"tag-list"}, "writable", "writable"),
    "quote in tags": ((swap(LIVE_TAGS, '<Tags>a;b"c</Tags>'),), set(), "writable", "read-only loss"),
    "backslash in tags": ((swap(LIVE_TAGS, "<Tags>a;b\\c</Tags>"),), set(), "writable", "read-only loss"),
    "protected user names": ((swap("<ProtectUserName>False", "<ProtectUserName>True"),), {"protection-changed"},
                             "writable", "writable"),
    "two old states allowed": ((swap("<HistoryMaxItems>23", "<HistoryMaxItems>2"),), {"history-limit"},
                               "writable", "writable"),
    "attachments without flag": ((lambda xml: xml, lambda items: [(tag, b"\0" + value[1:]) if tag == 3 else (tag, value)
                                                                  for tag, value in items]),
                                 {"attachment-flag"}, "writable", "writable"),
    "attachment without name": ((swap("marker-current.bin", ""),), {"unnamed-attachment"}, "writable", "writable"),
    "unknown element": ((swap("<QualityCheck>False", "<FutureEntry>marker</FutureEntry><QualityCheck>False"),),
                        {"unknown-element"}, "read-only xml-extension", "writable"),
    "own time in entry data": (foreign("entry", LAST, "Tue Dec 1 09:02:26 2026 GMT"), set(), "writable", "writable"),
    "own time, nothing else": (alone(LAST, "Tue Dec 1 09:02:26 2026 GMT"), FOREIGN, "writable", "writable"),
    "own time on a wrong weekday": (foreign("entry", LAST, "Mon Dec 1 09:02:26 2026 GMT"), FOREIGN, "writable", "writable"),
    "foreign time in entry": (foreign("entry", LAST, "marker-foreign"), FOREIGN, "writable", "writable"),
    "foreign time in old state": (foreign("old", LAST, "marker-foreign"), FOREIGN, "writable", "writable"),
    "foreign time in group": (foreign("group", LAST, "marker-foreign"), FOREIGN, "writable", "writable"),
    "foreign time in database": (foreign("meta", LAST, "marker-foreign"), FOREIGN, "writable", "writable"),
    "foreign time, nothing else": (alone(LAST, "marker-foreign"), FOREIGN, "writable", "writable"),
    "foreign random slug": (foreign("meta", SLUG, "marker-foreign"), FOREIGN, "writable", "writable"),
    "random slug of 1022 digits": (foreign("meta", SLUG, "a1" * 511), set(), "writable", "writable"),
    "random slug of 129 digits": (foreign("meta", SLUG, "a" * 129), FOREIGN, "writable", "writable"),
    "random slug of 1024 digits": (foreign("meta", SLUG, "a1" * 512), FOREIGN, "writable", "writable"),
    "KnownBad true": (alone("KnownBad", "true"), {"legacy-quality-check"}, "writable", "writable"),
    "KnownBad with other text": (alone("KnownBad", "marker-foreign"), FOREIGN, "writable", "writable"),
    "KnownBad and QualityCheck": ((every_check,), FOREIGN | {"legacy-quality-check", "unknown-boolean"},
                                  "read-only loss", "writable"),
    "booleans in other case": ((every_boolean,), {"unknown-boolean", "boolean-case"}, "read-only loss", "writable"),
    "protection setting changed": ((swap("<ProtectUserName>False<", "<ProtectUserName>tRUE<"),),
                                   {"unknown-boolean", "protection-changed"}, "read-only loss", "writable"),
    "empty booleans": ((swap("<IsExpanded>True<", "<IsExpanded><"),), {"empty-boolean"}, "read-only loss", "writable"),
}


def without_41(xml):
    """Leave only traits of KDBX 4.1 that KeePassXC does not look at."""
    root = reader.parse_xml(xml.encode())[0]
    live = [root.find("Root/Group"), *root.findall("Root/Group/Entry"), *root.findall("Root/Group/Group")]
    for parent, names in [(live[0], ["Tags"]), *((node, ["QualityCheck", "PreviousParentGroup"]) for node in live),
                          *((icon, ["Name", "LastModificationTime"]) for icon in root.iter("Icon"))]:
        for name in names:
            if (child := parent.find(name)) is not None:
                parent.remove(child)
    return ET.tostring(root, encoding="unicode").replace("\r", "&#13;")


def lost_group(xml):
    """The same, and the entry names a previous group that does not exist."""
    known = "<PreviousParentGroup>4G2jBDS5BKBjoTQT344vFA=="
    live, history, old = without_41(xml).partition("<History>")
    check(known in old, "no previous group")
    return swap("<OverrideURL>", known.replace("4G2j", "5G2j") + "</PreviousParentGroup><OverrideURL>")(live) + history + old


TRAITS["unknown previous group"] = ((lost_group,), {"version-lowered", "version-lowered-data"}, "writable", "writable")
TRAITS["4.1 only in old states"] = ((without_41,), {"version-lowered", "version-lowered-data"}, "writable", "writable")


# For each rule: a trait, and damage next to what the rule allows, as a path in
# the file that KeePassXC saved and the wrong value there. None removes it.
TOP = ("KeePassFile", "Root", "Group[SBNJTRN+FjG7owHVrKtuew==]")
LIVE, BIN = (*TOP, f"Entry[{ENTRY}]"), (*TOP, "Group[4G2jBDS5BKBjoTQT344vFA==]")
DISCARDED = (*BIN, "Entry[H8xLNxQcEr29Jt3ps4J00w==]")
OLD = (*LIVE, "History", "Entry[0]")
META = ("KeePassFile", "Meta")
WRONG = "marker-damage"
DAMAGE = {
    "carriage-return": ("none", (*LIVE, "String[PlainLines]", "Value", "text"), "marker-line-one marker-line-two"),
    "control-characters": ("C1 character in notes", (*LIVE, "String[Notes]", "Value", "text"), "marker-notes 雪🫑é"),
    "icon-number": ("none", (*LIVE, "CustomIconUUID", "text"), "y+VMd8/o+HVY/a4nE0dyjw=="),
    "custom-data-time": ("none", (*LIVE, "CustomData", "Item[marker-entry-key]", "Value", "text"), WRONG),
    "force-once": ("none", (*META, "MasterKeyChangeForce", "text"), "731"),
    "unknown-element": ("unknown element", (*LIVE, "QualityCheck"), None),
    "unnamed-attachment": ("attachment without name", (*OLD, "Binary[marker-archived.bin]", "Value", "content", "sha256"),
                           sha256(b"").hexdigest()),
    "history-limit": ("two old states allowed", (*LIVE, "History", "Entry[1]"), None),
    "tag-list": ("tags out of order", (*LIVE, "Tags", "text"), "a"),
    "protection-changed": ("protected user names", (*LIVE, "String[URL]", "Value", "@Protected"), "True"),
    "attachment-flag": ("attachments without flag", (*OLD, "Binary[marker-archived.bin]", "Value", "content", "sha256"),
                        sha256(b"").hexdigest()),
    "foreign-custom-data": ("foreign random slug", (*META, "CustomData", "Item[marker-meta-key]", "Value", "text"), WRONG),
    "empty-boolean": ("empty booleans", (*TOP, "EnableSearching", "text"), "true"),
    "version-lowered-data": ("4.1 only in old states", (*OLD, "Tags", "text"), WRONG),
    "version-lowered": ("4.1 only in old states", ("header", "version"), 0x30001),
    "tag-separator": ("none", (*LIVE, "Tags", "text"), "marker-alpha marker-beta"),
    "field-order": ("none", (*LIVE, "field-order"), ["Title"]),
    "protection-added": ("none", (*DISCARDED, "String[URL]", "Value", "@Protected"), "True"),
    "legacy-quality-check": ("KnownBad true", (*DISCARDED, "QualityCheck", "text"), "True"),
    "boolean-case": ("none", (*TOP, "EnableSearching", "text"), "true"),
    "unknown-boolean": ("booleans in other case", (*TOP, "EnableSearching", "text"), "true"),
    "default-dropped": ("none", (*LIVE, "QualityCheck"), None),
    "default-added": ("none", (*BIN, "IconID", "text"), "49"),
    "own-custom-data": ("none", (*LIVE, "CustomData", "Item[_LAST_MODIFIED]", "Value", "text"), WRONG),
}


def trait(root, index):
    name, (arguments, rules, before, after) = list(TRAITS.items())[index]
    data, password = variant(*arguments)
    bench = Bench(root, f"trait-{index}", data, password)
    check(verdict(data, password) == before, f"{name}: {verdict(data, password)} before")
    used = bench.sets_user(name, "marker-xc-user")
    usual = client.rewritten(read(*corpus.fixture("v41")[:2]))[1]
    check(rules <= used and used - rules <= usual, f"{name}: {sorted(used ^ usual)}")
    found = verdict(bench.file.read_bytes(), password)
    check(found == after, f"{name}: {found} after")

    expected, actual, begin, end = bench.last
    for rule, (where, path, value) in DAMAGE.items():
        if where == name:
            check(rule in used, f"{name}: {rule} did not apply")
            damaged = deepcopy(actual)
            node = damaged
            for key in path[:-1]:
                node = node[key]
            check(node.get(path[-1]) != value, f"{rule}: no damage")
            if value is None:
                del node[path[-1]]
            else:
                node[path[-1]] = value
            paths = [d["path"] for d in compare(client.settle(expected, damaged, begin, end), damaged, allowed=[])]
            pointer = "".join("/" + key.replace("~", "~0").replace("/", "~1") for key in path)
            check(paths == [pointer], f"{rule}: damage at {pointer}, found {paths}")
    return f"{name:28}{before:25}{after:18}{' '.join(sorted(rules)) or '-'}"


def headers(root):
    """Files that the window of KeePassXC would write. Their headers are made here."""
    argon2d = bytes.fromhex("ef636ddf8c29444b91f7a9a403e30a0c")
    data, password = variant(header=lambda raw: raw.replace(generate.ARGON, argon2d))
    found = verdict(data, password)
    check(found == "refused profile", found)
    public = generate.field(12, generate.variants(KPXC_PUBLIC_UUID=bytes(range(16))))
    data, password = variant(header=lambda raw: raw[:-9] + public + raw[-9:])
    check(verdict(data, password) == "read-only public", verdict(data, password))
    bench = Bench(root, "headers", data, password)
    bench.sets_user("edit", "marker-xc-user")
    kept = verdict(bench.file.read_bytes(), password)
    check(kept == "read-only public", kept)
    return "Argon2d: refused profile\nKPXC_PUBLIC_UUID in the open header: read-only public, and stays after a save"


def conditions(root):
    """Which old values pass for those of KeePassXC, value by value. The traits run some of them."""
    good = "Tue Dec 1 09:02:26 2026 GMT"
    cases = [(SLUG, "a" * length, None, length in (128, 1022))
             for length in (0, 126, 128, 129, 1022, 1023, 1024)]
    cases += [(SLUG, "A1" * 64, None, False), (SLUG, "g1" * 64, None, False), (SLUG, " " + "a1" * 64, None, False),
              (SLUG, "a1" * 64 + "\n", None, False), (SLUG, "a1" * 64, kdbx_time(1), True),
              (SLUG, "a1" * 64, "2026-12-01T09:02:26Z", False), (SLUG, "a1" * 64, kdbx_time(1 << 36), False)]
    cases += [(LAST, text, None, text == good) for text in (
        good, "", "marker", good + " ", " " + good, good.lower(), good[:-4], good[:-3] + "UTC", good.replace("1 ", "01 ", 1),
        good.replace("Tue", "Mon"), good.replace(" 1 ", "  1 "), good.replace("2026", "2999").replace("Tue", "Sun"),
        "Wed Dec 31 23:59:59 1969 GMT", "Fri Feb 30 09:02:26 2024 GMT", "Sun Feb 29 09:02:26 2026 GMT",
        "Tue Dec 1 24:02:26 2026 GMT", "Tue Dec 1 09:02:60 2026 GMT", "2026-12-01T09:02:26Z", kdbx_time(1))]
    cases += [(LAST, good, kdbx_time(1), False)]
    # The clock that reads may be a little behind: five minutes are allowed.
    def ahead(seconds):
        moment = datetime.fromtimestamp(int(time()) + seconds, timezone.utc)
        return f"{moment:%a %b} {moment.day} {moment:%H:%M:%S} {moment.year:04} GMT"

    cases += [(LAST, ahead(client.CLOCK_SKEW - 60), None, True), (LAST, ahead(client.CLOCK_SKEW + 60), None, False),
              (LAST, ahead(10 * 365 * 86400), None, False)]
    cases += [("KnownBad", text, None, text in ("true", "false"))
              for text in ("true", "false", "True", "FALSE", "", "1", "true ")]
    usual = comparison_snapshot(read(*corpus.fixture("v41")[:2]))

    def losses(change):
        snapshot = deepcopy(usual)
        change(snapshot["KeePassFile"])
        expected, used = client.rewritten(snapshot)
        return (used | client.saved(expected)[1]) & (
            FOREIGN | {"legacy-quality-check", "empty-boolean", "unknown-boolean"})

    for name, text, moment, own in cases:
        def put(document):
            entry = document["Root"][TOP[2]][LIVE[3]]
            entry.pop("QualityCheck")
            place = entry if name == "KnownBad" else document["Meta"]
            place["CustomData"][f"Item[{name}]"] = (
                {"Key": {"text": name}, "Value": {"text": text} if text else {}}
                | ({"LastModificationTime": {"text": moment}} if moment else {}))
        check(("foreign-custom-data" not in losses(put)) == own, f"{name} {text[:40]!r} {len(text)} {moment}")

    def checked(spelling, bad, first):
        def put(document):
            entry = document["Root"][TOP[2]][LIVE[3]]
            data = entry.pop("CustomData")
            entry.pop("QualityCheck")
            data["Item[KnownBad]"] = {"Key": {"text": "KnownBad"}, "Value": {"text": bad}}
            parts = [("QualityCheck", {"text": spelling} if spelling else {}), ("CustomData", data)]
            entry.update(parts if first else parts[::-1])
        return losses(put)

    for spelling, bad, first in CHECKS:
        known = spelling in client.KNOWN_BOOLEANS
        agrees = known and (spelling.lower() == "false") == (bad == "true")
        expected = {"legacy-quality-check"} if agrees else FOREIGN
        check(checked(spelling, bad, first) == expected | (set() if known else {"unknown-boolean"}),
              f"QualityCheck {spelling}, KnownBad {bad}, {first}")
    check("empty-boolean" in checked("", "true", True), "empty QualityCheck")
    return f"{len(cases)} old values and {len(CHECKS)} pairs of QualityCheck and KnownBad are judged as the source says"


def controls(root):
    """The comparison must notice what it exists for."""
    check(DAMAGE.keys() == client.RULES.keys() and {row[0] for row in DAMAGE.values()} <= TRAITS.keys(),
          "a rule without damage")
    data, password, _ = corpus.fixture("keepassxc")
    bench = Bench(root, "controls", data, password)
    bench.sets_user("edit", "marker-xc-user-2")
    expected, actual, _, _ = bench.last
    stale = client.settle(expected, actual, time() + 60, time() + 90)
    check(len(compare(stale, actual, allowed=[])) > 3, "times are not checked")
    bench.file.write_bytes(data)
    try:
        bench.before()
    except AssertionError:
        return "damage next to each rule, times outside the run and a change between two steps are found"
    raise AssertionError("a change between two steps was not noticed")


def run(job):
    function, root, *arguments = job
    begin = time()
    title = [str(part) for part in arguments if not isinstance(part, tuple)]
    try:
        passed, text = True, globals()[function](Path(root), *arguments)
    except Exception as error:
        passed, text = False, f"FAILED {function} {title}: {type(error).__name__} {error}"
    return passed, text, f"{' '.join([function, *title])} {time() - begin:.0f} s"


def main():
    sys.stdout.reconfigure(errors="backslashreplace")
    version = subprocess.run([os.environ["KEEPASSXC_CLI"], "--version"], capture_output=True, check=True)
    print(platform.platform(), platform.machine(), version.stdout.decode().strip(), flush=True)
    root = Path(tempfile.mkdtemp(prefix="pv-client-"))
    # The large references first: they take the longest.
    cases = sorted(corpus.GOOD, key=lambda case: case not in ("inflated", "file", "M", "I", "P"))
    groups = {"references: guard before, guard after, required data lost": [("exchange", case) for case in cases],
              "traits: guard before, guard after, rules": [("trait", index) for index in range(len(TRAITS))],
              "keys": [("wrong_keys",)], "databases made by KeePassXC": [("defaults",), ("merge",)],
              "headers": [("headers",)], "controls": [("controls",), ("conditions",)],
              "edits that do nothing": [("skipped", "exchange", STEPS, index) for index in range(len(STEPS))]
              + [("skipped", "merge", MERGE_STEPS, index) for index in range(len(MERGE_STEPS))]}
    if chosen := sys.argv[1:]:
        groups = {title: [job for job in jobs if job[0] in chosen or str(job[-1]) in chosen]
                  for title, jobs in groups.items()}
    good = True
    try:
        spent = []
        with ProcessPoolExecutor(int(os.environ.get("CLIENT_WORKERS", min(4, os.cpu_count() or 1)))) as pool:
            pending = {title: [pool.submit(run, (name, str(root), *rest)) for name, *rest in jobs]
                       for title, jobs in groups.items()}
            for title, jobs in pending.items():
                print(f"\n{title}", flush=True)
                for job in jobs:
                    passed, text, seconds = job.result()
                    spent.append(seconds)
                    good = good and passed
                    print(text, flush=True)
        print("\ntime:", ", ".join(spent))
    finally:
        shutil.rmtree(root, ignore_errors=True)
    print("\nEvery difference is explained. Required data is lost, see the lists above."
          if good else "\nFAILED", flush=True)
    return 0 if good else 1


if __name__ == "__main__":
    sys.exit(main())
