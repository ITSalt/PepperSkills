"""Exchange every healthy reference with the official KeePassXC in both directions.

    KEEPASSXC_CLI=... python3 -B compat/client_trial.py

Run it after a release build, from any directory. ci/keepassxc prints the path
of the program. Names of jobs or references as arguments select some of them.
Everything here is invented data. client-report.txt describes
the trial, client.py the rules. Any difference that no rule names fails.
"""
from concurrent.futures import ProcessPoolExecutor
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
from time import time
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
from policy import comparison_snapshot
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


def check(condition, message):
    if not condition:
        raise AssertionError(message)


def same(expected, actual, what):
    found = compare(expected, actual, allowed=[])
    check(not found, f"{what}: " + "; ".join(f"{d['change']} {d['path']}" for d in found[:20]))


# Both readers ask for the same key of the same file, and it costs the most.
reader.derive = dom_reader.derive = lru_cache(maxsize=4)(reader.derive)


@lru_cache(maxsize=2)
def read(data, password, keyfile=None):
    """Both of our readers, without the codec."""
    snapshot = reader.read(data, password, keyfile)
    same(snapshot, dom_reader.read(data, password, keyfile), "readers")
    return snapshot


class Bench:
    """One database in a directory of its own, the command and the client."""

    def __init__(self, root, name, data, password, keyfile=None):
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

    def snapshot(self):
        return read(self.file.read_bytes(), self.password, self.keyfile)

    def client(self, command, *arguments, key=True, password=None, rest=b"", quiet=True):
        """keepassxc-cli. The password travels on standard input."""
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

    def set(self, field, value):
        return self.ours("set", "--entry", ENTRY, "--field", field, rest=value.encode())

    def client_reads_ours(self, what):
        """KeePassXC and our readers find the same in the file, up to the rules."""
        expected, _ = client.rewritten(self.snapshot())
        begin = time() - 5
        actual = self.seen()
        expected, actual = map(client.without_content, (expected, actual))
        same(client.settle(expected, actual, begin, time() + 5), actual, what)

    def client_edits(self, what, command, arguments, changes, oversized=0):
        """Let KeePassXC edit. Return the names of the rules that explain the rest."""
        expected, used = client.rewritten(self.snapshot())
        expected, more = client.edited(expected, ENTRY, changes, oversized)
        begin = time() - 5
        self.does(command, *arguments)
        actual = comparison_snapshot(self.snapshot())
        same(client.settle(client.saved(expected), actual, begin, time() + 5), actual, what)
        return used | more

    def sets_user(self, what, name, oversized=0):
        return self.client_edits(what, "edit", ("-u", name, self.file, "marker-title"),
                                 {"String[UserName]": {"Key": {"text": "UserName"}, "Value": {"text": name}}},
                                 oversized)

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
        return [line for line in lines if line.startswith("difference ")]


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


def exchange(root, case):
    """There and back twice for one reference."""
    data, password, keyfile = corpus.fixture(case)
    if (HERE / "references" / f"{case}.kdbx").exists():
        data = (HERE / "references" / f"{case}.kdbx").read_bytes()
    bench = Bench(root, case, data, password, keyfile)
    bench.client_reads_ours("reads the reference")
    bench.ours("init")
    reason = READ_ONLY.get(case)
    listing = bench.ours("show")
    check([line for line in listing if line.startswith("read-only")] == ([f"read-only {reason}"] if reason else []),
          "another verdict of the guard")

    # Ours, then theirs.
    if reason:
        bench.refused(f"refused {reason}", "set", "--entry", ENTRY, "--field", "URL", rest=VALUE.encode())
    else:
        bench.set("URL", VALUE)
        bench.ours("attach", "--entry", ENTRY, "--name", "marker-ours.bin", "--from", bench.blob)
        bench.client_reads_ours("reads our save")
        exported = bench.root / "exported.bin"
        bench.does("attachment-export", bench.file, "marker-title", "marker-ours.bin", exported)
        check(exported.read_bytes() == BLOB, "attachment")
    # The reference file and inflated carry their padding in the oldest state.
    lost = bench.sets_user("first edit", "marker-xc-first", int(case in ("file", "inflated"))) & client.LOSSES
    check(lost == LOST[case], f"losses: {sorted(lost)}")

    # Theirs, then ours. The owner sees the loss before accepting it.
    shown = {line.split()[2] for line in bench.accept()}
    check(("newlines" in shown, "icon" in shown) == ("carriage-return" in lost, "icon-number" in lost),
          f"shown to the owner: {sorted(shown)}")
    check(bench.ours("read", "--entry", ENTRY, "--field", "UserName") == ["marker-xc-first"], "their edit")
    after = [line for line in bench.ours("show") if line.startswith("read-only")]
    after = after[0] if after else "writable"
    if after == "writable":
        bench.set("Notes", VALUE)
        bench.client_reads_ours("reads our edit of its file")

    first = f"read-only {reason}" if reason else "writable"
    line = f"{case:13}{first:27}{after:22}{' '.join(sorted(lost)) or 'none'}"
    if after != "writable":
        return line

    # A file that KeePassXC has saved once loses nothing more.
    again = bench.sets_user("second edit", "marker-xc-second")
    again |= bench.client_edits(
        "their attachment", "attachment-import", (bench.file, "marker-title", "marker-xc.bin", bench.blob),
        {"Binary[marker-xc.bin]": {"Key": {"text": "marker-xc.bin"},
                                   "Value": {"content": {"flags": 1, "sha256": sha256(BLOB).hexdigest()}}}})
    check(not again & client.LOSSES, f"second pass: {sorted(again & client.LOSSES)}")
    if case == "v41":
        bench.accept()
        bench.ours("verify")
    return line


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

    # The way in: merge into a file of our profile that KeePassXC has saved.
    target = Bench(root, "merge", *corpus.fixture("keepassxc")[:2])
    target.ours("init")
    target.does("merge", target.file, root / "db-create/work/db-create.kdbx", rest=password + b"\n")
    found = target.accept()
    check(verdict(target.file.read_bytes(), target.password) == "writable", "merge")
    new = [line.split()[1] for line in target.ours("show") if line.startswith("entry ")]
    new = [uuid for uuid in new if target.chain("read", "--entry", uuid, "--field", "Title")[1] == ["marker-new"]]
    check(len(new) == 1, "merged entry")
    target.ours("set", "--entry", new[0], "--field", "Password", rest=VALUE.encode())
    check(target.does("show", "-s", "-a", "Password", target.file, "marker-new").decode().strip() == VALUE, "merged")
    lines.append(f"merge of db-create into keepassxc: writable, {len(found)} differences")
    return "\n".join(lines + ["  " + line for line in found])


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


LIVE_TAGS = "<Tags>marker-alpha;marker-beta</Tags>"
# Name: arguments of variant, rules beyond those of v41, verdict before and after.
TRAITS = {
    "CR in group notes": ((swap("marker-group-notes", "marker&#13;notes"),), set(), "writable", "writable"),
    "C1 character in notes": ((swap("marker-notes", "marker\u0081\u0085notes"),), {"control-characters"},
                              "writable", "writable"),
    "tags out of order": ((swap(LIVE_TAGS, "<Tags>b;a;b</Tags>"),), {"tag-list"}, "writable", "writable"),
    "quote in tags": ((swap(LIVE_TAGS, '<Tags>a;b"c</Tags>'),), set(), "writable", "read-only loss"),
    "backslash in tags": ((swap(LIVE_TAGS, "<Tags>a;b\\c</Tags>"),), set(), "writable", "read-only loss"),
    "protected user names": ((swap("<ProtectUserName>False", "<ProtectUserName>True"),), {"protection-added"},
                             "writable", "writable"),
    "two old states allowed": ((swap("<HistoryMaxItems>23", "<HistoryMaxItems>2"),), {"history-limit"},
                               "writable", "writable"),
    "attachments without flag": ((lambda xml: xml, lambda items: [(tag, b"\0" + value[1:]) if tag == 3 else (tag, value)
                                                                  for tag, value in items]),
                                 {"attachment-flag"}, "writable", "writable"),
    "attachment without name": ((swap("marker-current.bin", ""),), {"unnamed-attachment"}, "writable", "writable"),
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


TRAITS["4.1 only in old states"] = ((without_41,), {"version-lowered", "version-lowered-data"}, "writable", "writable")


def trait(root, index):
    name, (arguments, rules, before, after) = list(TRAITS.items())[index]
    data, password = variant(*arguments)
    bench = Bench(root, f"trait-{index}", data, password)
    check(verdict(data, password) == before, f"{name}: {verdict(data, password)} before")
    used = bench.sets_user(name, "marker-xc-user") & client.RULES.keys()
    usual = client.rewritten(read(*corpus.fixture("v41")[:2]))[1]
    check(rules <= used and used - rules <= usual, f"{name}: {sorted(used ^ usual)}")
    found = verdict(bench.file.read_bytes(), password)
    check(found == after, f"{name}: {found} after")
    return f"{name:27}{before:12}{after:18}{' '.join(sorted(rules)) or '-'}"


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


def controls(root):
    """The comparison must notice what it exists for."""
    data, password, _ = corpus.fixture("keepassxc")
    bench = Bench(root, "controls", data, password)
    before = bench.snapshot()
    expected = client.saved(client.edited(client.rewritten(before)[0], ENTRY, {})[0])
    begin = time() - 5
    bench.does("edit", "-u", "marker-xc-user-2", bench.file, "marker-title")
    actual = comparison_snapshot(bench.snapshot())
    settled = client.settle(expected, actual, begin, time() + 5)
    paths = [d["path"] for d in compare(settled, actual, allowed=[])]
    check(len(paths) == 1 and paths[0].endswith("/String[UserName]/Value/text"), f"{paths}")
    stale = client.settle(expected, actual, time() + 60, time() + 90)
    check(len(compare(stale, actual, allowed=[])) > 3, "times are not checked")
    return "an unannounced edit and times outside the run are found"


def run(job):
    function, root, *arguments = job
    begin = time()
    try:
        passed, text = True, globals()[function](Path(root), *arguments)
    except Exception as error:
        passed, text = False, f"FAILED {function} {arguments}: {type(error).__name__} {error}"
    return passed, text, f"{function} {' '.join(map(str, arguments))} {time() - begin:.0f} s"


def main():
    sys.stdout.reconfigure(errors="backslashreplace")
    version = subprocess.run([os.environ["KEEPASSXC_CLI"], "--version"], capture_output=True, check=True)
    print(platform.platform(), platform.machine(), version.stdout.decode().strip(), flush=True)
    root = Path(tempfile.mkdtemp(prefix="pv-client-"))
    # The large references first: they take the longest.
    cases = sorted(corpus.GOOD, key=lambda case: case not in ("inflated", "file", "M", "I", "P"))
    groups = {"references: guard before, guard after, required data lost": [("exchange", case) for case in cases],
              "traits: guard before, guard after, rules": [("trait", index) for index in range(len(TRAITS))],
              "keys": [("wrong_keys",)], "databases made by KeePassXC": [("defaults",)],
              "headers": [("headers",)], "controls": [("controls",)]}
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
