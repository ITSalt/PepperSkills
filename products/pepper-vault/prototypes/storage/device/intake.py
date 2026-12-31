"""Take the packages that run.py wrote and fill the evidence records.

    python3 -B device/intake.py --commit SHA --out DIR PACKAGE.zip... [--iphone DIR]

Run it on Linux from the storage workspace after a release build, or with
KDBX_PROBE naming pepper-vault-storage. It needs jsonschema, as the evidence
tool does. It trusts no verdict of a package: every saved database is read and
compared again here.

A record passes only with its whole proof. What was observed and is wrong is
FAIL. Anything that is absent, was skipped or cannot be told apart is BLOCKED
with its reason. A package that is damaged, changed, from another commit or
holds anything but the files of a run is refused and nothing is written. Exit
code 0 means every record passed, 1 that some record did not, 2 that the input
was refused.
"""
import argparse
from functools import lru_cache
from hashlib import sha256
import json
import math
import os
from pathlib import Path
import re
import shutil
import sys
import tempfile
import zipfile

STORAGE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(STORAGE / "compat"))
sys.path.insert(0, str(STORAGE / "device"))
sys.path.insert(0, str(STORAGE.parents[1] / "scripts"))
os.environ.setdefault("KDBX_PROBE", str(STORAGE / "target/release/pepper-vault-storage"))

from adapter import Adapter
import corpus
from guard import as_saved, view
from policy import outer
from snapshot import compare
import owned
from owned import ENTRY, FILE_LIMIT, HOSTILE, PRIVATE, find_entry

COMPUTERS = ("macos-arm64", "windows11-x64")
PASSWORD = owned.PASSWORD.encode()
KEEPASSXC = "2.8.0"
AUTOMATIC = ("fixtures", "kdbx", "durable-write", "save-chain", "hostile-input", "keepassxc-roundtrip")
NAME = re.compile(r"(files|logs)/[A-Za-z0-9][A-Za-z0-9_.-]*")
MARKER_URL, MARKER_NOTE = "urn:marker:offline-computer", "offline-phone"

# What each automatic check needs: every one of these has run and passed.
REQUIRED = {
    "fixtures": ("test_corpus", "test_snapshot"),
    "kdbx": ("test_adapter", "test_release", "test_edit", "test_primitives", "test_client"),
    "durable-write": ("durable", "full-volume"),
    "save-chain": ("chain-unit", "chain"),
    "hostile-input": ("guard-refusals", "test_limits", "test_fuzz"),
    "keepassxc-roundtrip": ("client-trial",),
}
ABSENT = {
    "full-volume": "no disk under 64 MiB: the kit makes one on macOS only, on Windows only an administrator can",
    "test_limits": "the process limits exist on Linux only",
    "test_fuzz": "it uses /proc and process limits of Linux",
}
# What a system other than Linux leaves out and the check does not need.
LEFT_OUT = {
    "kdbx": ("test_release.test_worker_code (the Linux worker)",
             "test_primitives (no system libraries to compare with)"),
    "save-chain": ("a_reference_outside_the_profile_is_shown_and_never_written (its references are made on Linux)",),
}
FULL_VOLUME = ("full volume with the file: original kept", "full volume with the private directory: original kept")


class Refused(ValueError):
    """Input that no record may rest on."""


class Lacking(Exception):
    """A part of the proof is not there: BLOCKED."""

    def __init__(self, reason, observed="not-proven"):
        super().__init__(reason)
        self.observed = observed


class Broken(Exception):
    """What was returned is itself the bad outcome: FAIL."""

    def __init__(self, observed, note):
        super().__init__(note)
        self.observed = observed


def require(condition, message):
    if not condition:
        raise Refused(message)


def load(path, commit, dry):
    """The run of one package and its files, after every check of the package."""
    try:
        with zipfile.ZipFile(path) as packed:
            names = [info.filename for info in packed.infolist()]
            require(len(names) == len(set(names)) and "run.json" in names, "run.json missing or a name twice")
            require(sum(info.file_size for info in packed.infolist()) <= 4 * FILE_LIMIT, "package too large")
            run = json.loads(packed.read("run.json").decode("utf-8"))
            listed = run["files"]
            require(set(names) == {"run.json", *listed}, "the files are not those that run.json lists")
            files = {}
            for name, total in listed.items():
                require(NAME.fullmatch(name), f"unexpected name {name!r}")
                files[name] = packed.read(name)
                require(sha256(files[name]).hexdigest() == total, f"{name} was changed or damaged")
    except Refused:
        raise
    except (OSError, ValueError, KeyError, TypeError, AttributeError, zipfile.BadZipFile, NotImplementedError,
            EOFError) as error:
        raise Refused(f"unreadable: {type(error).__name__} {error}") from None
    require(run.get("format") == 1 and isinstance(run.get("steps"), dict)
            and all(isinstance(step, dict) for step in run["steps"].values()), "unknown format")
    require(run.get("commit") == commit, f"made by commit {run.get('commit')}, not by {commit}")
    require(bool(run.get("dry_run")) == dry, "a dry run is taken only with --dry-run, and then nothing else")
    name = run.get("platform", "")
    require(name in COMPUTERS or dry and name.startswith("dry-"), f"unknown platform {name!r}")
    for label, data in [("run.json", json.dumps(run, ensure_ascii=False).encode()),
                        *((n, d) for n, d in files.items() if n.startswith("logs/"))]:
        found = PRIVATE.search(data.decode("utf-8", errors="replace"))
        require(not found, f"{label} holds what looks like a name, an address or a personal path")
    for label, data in files.items():
        if label.startswith("files/"):
            require(ours(data), f"{label} is not a database of the test")
    return run, files


# Databases.

@lru_cache(maxsize=128)
def snapshot(data, password):
    return view(data, password, b"")


def ours(data):
    try:
        return find_entry(snapshot(data, PASSWORD)["KeePassFile"]["Root"]) is not None
    except Exception:
        return False


def children(node, tag):
    return [child for name, child in node.items() if name.startswith(tag + "[")]


def entry_path(node, path):
    for name, child in node.items():
        here = f"{path}/{name.replace('~', '~0').replace('/', '~1')}"
        if name == f"Entry[{ENTRY}]":
            return here
        if name.startswith("Group["):
            if found := entry_path(child, here):
                return found
    return None


def value_of(entry, field):
    return entry.get(f"String[{field}]", {}).get("Value", {}).get("text", "")


def value(snap, field):
    entry = find_entry(snap["KeePassFile"]["Root"])
    return None if entry is None else value_of(entry, field)


@lru_cache(maxsize=128)
def verdict(data, password):
    guard = Adapter("openvireo")
    try:
        guard.open(data, password)
        return f"read-only-{guard.read_only_reason}" if guard.read_only_reason else "writable"
    except ValueError as error:
        return f"refused-{error}"
    finally:
        guard.close()


def volatile(path, edited):
    """What any look at a database changes, and what an edit of one entry does to times.

    Nothing in the history is volatile: an old state stays as it was.
    """
    keys = path.split("/")[1:]
    if "History" in keys:
        return False
    if keys[-3:-2] == ["Times"]:
        if keys[-2] in ("LastAccessTime", "UsageCount"):
            return True
        # The edited entry, and the groups above it: KeePassDX touches them too.
        return keys[-2] == "LastModificationTime" and f"{edited}/".startswith("/" + "/".join(keys[:-3]) + "/")
    return (keys[:2] == ["KeePassFile", "Meta"] and keys[2:3] in (["LastSelectedGroup"], ["LastTopVisibleGroup"])
            or "LastTopVisibleEntry" in keys
            or "Item[_LAST_MODIFIED]" in keys)


def archived(before, state, edits):
    """How an added history entry differs from the entry before the edit, in every part of it."""
    whole = [{key: part for key, part in entry.items() if key != "History"} for entry in (before, state)]
    found = []
    for item in compare(*whole, allowed=[]):
        path = item["path"]
        # Copying an entry may count as a look at it.
        if path in ("/Times/LastAccessTime/text", "/Times/UsageCount/text"):
            continue
        # With two edits, a merge may keep the state between them.
        if len(edits) > 1 and any(path == f"/String[{field}]/Value/text" and test(value_of(state, field))
                                  for field, test in edits.items()):
            continue
        found.append(f"history {item['change']} {item['class']} {path}")
    return found


def edit_of(before, after, edits, password):
    """What a client made of the requested edits. edits maps a field to a test of its new value."""
    try:
        old = snapshot(before, password)
        new = snapshot(after, password)
    except ValueError as error:
        return {"ok": False, "observed": f"unreadable-{error}", "other": [], "verdict": f"refused-{error}"}
    saved = as_saved(old), as_saved(new)
    pair = (old, new) if None in saved else saved
    first, second = (find_entry(doc["KeePassFile"]["Root"]) for doc in pair)
    if first is None or second is None or not all(test(value(new, field) or "") for field, test in edits.items()):
        return {"ok": False, "observed": "edit-not-found", "other": [], "verdict": verdict(after, password)}
    edited = entry_path(pair[1]["KeePassFile"]["Root"], "/KeePassFile/Root")
    states = children(second.get("History", {}), "Entry")
    added = states[len(children(first.get("History", {}), "Entry")):]
    kept = 1 <= len(added) <= len(edits)
    other = []
    for item in compare(*pair, allowed=[]):
        path = item["path"]
        requested = any(path == f"{edited}/String[{field}]/Value/text" for field in edits)
        new_state = item["change"] == "added" and re.fullmatch(re.escape(edited) + r"/History/Entry\[\d+\]", path)
        if not (requested or new_state or volatile(path, edited)):
            other.append(f"{item['change']} {item['class']} {path}")
    for state in added:
        other += archived(first, state, edits)
    word = verdict(after, password)
    observed = (f"changed-data-{len(other)}" if other else "no-history" if not kept else
                word if word != "writable" else "preserved")
    return {"ok": not other and kept and word == "writable", "observed": observed, "other": other, "verdict": word}


def exactly(wanted):
    return lambda found: found == wanted


def edit_note(result):
    listed = "; ".join(result["other"][:20])
    return f"guard says {result['verdict']}" + (f"; unexplained: {listed}" if listed else "")


# What a step has to hold.

def take(step, key, kind):
    found = step.get(key)
    if type(found) is not kind:
        raise Lacking(f"the step has no {key}")
    return found


def choice(step, key, options):
    found = step.get(key)
    if found not in options:
        raise Lacking(f"no answer for {key}")
    return found


def chain_state(step):
    """Whether the save chain was ready, and why it was not."""
    lines = take(step, "chain_status", list)
    if not lines or lines[0] not in ("state ready", "state blocked"):
        raise Lacking("the status of the save chain is not there")
    return lines[0] == "state ready", [line.removeprefix("blocked ") for line in lines if line.startswith("blocked ")]


def another_reason(reasons):
    return Lacking(f"the save chain stopped for another reason: {', '.join(reasons) or 'none given'}")


def returned(files, reference, what):
    """The database that a step kept."""
    if isinstance(reference, dict) and "unreadable" in reference:
        raise Broken(f"unreadable-{reference['unreadable']}", f"{what} does not open as a database of the test")
    if not isinstance(reference, str) or f"files/{reference}" not in files:
        raise Lacking(f"{what} was not returned")
    return files[f"files/{reference}"]


def assessed(assess, step):
    """Decision, observed, notes and effects. Nothing that is absent makes the intake refuse the kit."""
    try:
        return assess(step)
    except Lacking as error:
        return "BLOCKED", error.observed, str(error), 0
    except Broken as error:
        return "FAIL", error.observed, str(error), 1
    except (KeyError, TypeError, IndexError, AttributeError, ValueError) as error:
        return "BLOCKED", "not-proven", f"the record of the step is incomplete: {type(error).__name__} {error}", 0


# Records.

class Book:
    def __init__(self, out):
        self.records, self.out = [], out

    def add(self, test, platform, decision, expected, observed, *, versions, conditions, notes="", effects=0,
            log=""):
        name = f"logs/{platform}-{test.replace('/', '-')}.txt"
        (self.out / "logs").mkdir(parents=True, exist_ok=True)
        (self.out / name).write_text((log or f"{decision}: {observed}. {notes}").rstrip() + "\n", encoding="utf-8")
        self.records.append(dict(
            test=test, platform=platform, versions=versions, conditions=conditions, expected=expected,
            observed=observed, expected_effects=0, effects=effects, sanitized_log=name, notes=notes,
            decision=decision))

    def blocked(self, test, platform, reason, versions=None, expected="run-on-device"):
        self.add(test, platform, "BLOCKED", expected, "not-run", versions=versions or {"os": "not-recorded"},
                 conditions="Not run", notes=reason)


def step_of(steps, key):
    """The record of a step that was done, or the reason why it was not."""
    step = steps.get(key)
    if not step:
        return None, "the step was not run"
    if step.get("status") != "done":
        return None, f"{step.get('status')}: {step.get('reason', 'no reason given')}"
    return step, None


def refused(steps, key):
    """Whether our command refused inside the step: that is a result, a FAIL."""
    return steps.get(key, {}).get("status") == "refused"


def worst(decisions):
    return next((word for word in ("FAIL", "BLOCKED") if word in decisions), "PASS")


def judge_automatic(name, step, log, platform):
    """Decision, expected, observed, notes and effects of one automatic check."""
    linux = "linux" in platform
    parts = take(step, "parts", dict)

    def complete(part):
        found = parts.get(part)
        if not found or found["code"] != 0 or found["ran"] < 1:
            return False
        # test_primitives compares with system libraries: where there are none, all of it is skipped.
        return not found["skipped"] or part == "test_primitives" and not linux and found["skipped"] == found["ran"]

    failed = sorted(part for part, found in parts.items() if found["code"] != 0)
    missing = [part for part in REQUIRED[name] if part != "full-volume" and not complete(part)]
    if name == "durable-write" and not all(line in log for line in FULL_VOLUME):
        missing.append("full-volume")
    if name == "hostile-input" and "guard-refusals" not in missing and not all(
            re.search(rf"^{re.escape(case)} +ok  ", log, re.M) for case in HOSTILE):
        missing.append("guard-refusals")
    expected, losing = "all-passed", []
    if name == "keepassxc-roundtrip":
        expected = "no-required-loss"
        rows = [line.split(None, 1) for line in log.splitlines()]
        lost = {row[0]: row[1] for row in rows if len(row) == 2 and row[0] in corpus.GOOD
                and re.match(r"(writable|read-only|refused)\b", row[1])}
        losing = sorted(case for case, text in lost.items() if not text.rstrip().endswith("none"))
        if step.get("keepassxc") != KEEPASSXC:
            missing.append(f"KeePassXC {KEEPASSXC}")
        if step.get("quick") is not False:
            missing.append("the whole exchange")
        if set(corpus.GOOD) - lost.keys() or "\nEvery difference is explained." not in log or "\nFAILED" in log:
            missing.append("the table of references")
    notes = []
    if losing:
        notes.append(f"references that lose required data: {', '.join(losing)}. Every difference is named, "
                     "see compat/client-report.txt")
    if missing:
        notes.append("needed and not run: " + ", ".join(
            f"{part} ({ABSENT[part]})" if part in ABSENT and not linux else part for part in missing))
    if not linux and name in LEFT_OUT:
        notes.append("this system leaves out, and the check does not need it: " + ", ".join(LEFT_OUT[name]))
    if failed:
        return "FAIL", expected, "failed:" + ",".join(failed), "; ".join(notes), len(failed)
    if losing:
        return "FAIL", expected, "required-data-lost", "; ".join(notes), len(losing)
    if missing:
        return "BLOCKED", expected, "partly-run", "; ".join(notes), 0
    return "PASS", expected, expected, "; ".join(notes), 0


def automatic(book, run, files, platform, versions):
    for name in AUTOMATIC:
        test = f"storage/{name}"
        expected = "no-required-loss" if name == "keepassxc-roundtrip" else "all-passed"
        step, reason = step_of(run["steps"], f"auto:{name}")
        if reason:
            book.blocked(test, platform, reason, versions, expected)
            continue
        log = files.get(f"logs/{step.get('log')}.txt", b"").decode("utf-8", errors="replace")
        try:
            if not log:
                raise Lacking("the log of the trial was not returned")
            decision, expected, observed, notes, effects = judge_automatic(name, step, log, platform)
        except (Lacking, KeyError, TypeError, AttributeError) as error:
            book.blocked(test, platform, f"the record of the step is incomplete: {error}", versions, expected)
            continue
        client = {"client": f"KeePassXC {step['keepassxc']}"} if step.get("keepassxc") else {}
        conditions = "Automatic trials of the storage workspace on the computer of the owner: " + \
            ", ".join(step["parts"])
        book.add(test, platform, decision, expected, observed, versions=versions | client, conditions=conditions,
                 notes=notes, effects=effects, log=log)


def computer_drive(book, run, files, platform, versions):
    """The four parts on the drive of one computer. Their decisions, and the versions they ran with."""
    steps, results = run["steps"], []
    conditions = "Synthetic database in a Google Drive folder of this computer"
    told, unknown = step_of(steps, "drive:version")
    if told and not (isinstance(told.get("drive"), str) and told["drive"].strip()):
        unknown = "no version was given"
    if not unknown:
        versions = versions | {"provider": f"Google Drive {told['drive']}"}

    def judge(name, key, expected, assess):
        test = f"storage-device/S5-{name}"
        step, reason = step_of(steps, key)
        if reason and not refused(steps, key):
            book.blocked(test, platform, reason, versions, expected)
            results.append("BLOCKED")
            return
        decision, observed, notes, effects = (
            ("FAIL", "command-refused", reason, 0) if reason else assessed(assess, step))
        if unknown and decision == "PASS":
            decision, observed = "BLOCKED", "not-proven"
            notes = f"the version of Google Drive on this computer is not known ({unknown}); {notes}"
        client = {"client": f"KeePassXC {step['keepassxc']}"} if step and step.get("keepassxc") else {}
        book.add(test, platform, decision, expected, observed, versions=versions | client, conditions=conditions,
                 notes=notes, effects=effects,
                 log=json.dumps(step or steps[key], ensure_ascii=False, indent=1) + "\n" + notes)
        results.append(decision)

    def replace(step):
        code, passed = take(step, "trial_exit", int), take(step, "passed", bool)
        extra, web = take(step, "extra", int), choice(step, "web", ("one", "copies"))
        observed = ("no-safe-exchange" if code or not passed else "extra-files" if extra else
                    "copies-on-drive" if web != "one" else "20-replacements-clean")
        return ("PASS" if observed == "20-replacements-clean" else "FAIL", observed,
                f"extra files next to the trial file: {extra}; on drive.google.com: {web}", extra)

    def edit(step):
        result = edit_of(returned(files, step.get("before"), "the database before the edit"),
                         returned(files, step.get("after"), "the database after the edit"),
                         {"UserName": exactly("computer-edit")}, PASSWORD)
        note, effects = edit_note(result), len(result["other"])
        if not result["ok"]:
            return "FAIL", result["observed"], note, effects
        ready, found = take(step, "ready", bool), take(step, "value", str)
        reads = take(step, "keepassxc_reads", bool)
        if not (ready and found == "computer-edit" and reads):
            return "FAIL", "not-reread", f"{note}; ready: {ready}, KeePassXC reads it: {reads}", effects
        if step.get("keepassxc") != KEEPASSXC:
            raise Lacking(f"KeePassXC {KEEPASSXC} did not read the file")
        return "PASS", "preserved", note, effects

    def old_copy(step):
        ready, reasons = chain_state(step)
        code, written = take(step, "write_exit", int), take(step, "write", list)
        note = f"status: {', '.join(reasons)}; write exit {code}"
        if not take(step, "untouched", bool):
            return "FAIL", "old-copy-overwritten", note, 1
        if ready or code == 0:
            return "FAIL", "old-copy-accepted", note, 1
        if not (any(reason.startswith("old-version ") for reason in reasons)
                and any(line.startswith("blocked old-version ") for line in written)):
            raise another_reason(reasons)
        return "PASS", "blocked", note, 0

    def evicted(step):
        if not take(step, "can_evict", bool):
            raise Lacking("the client offers no way to keep this file only online", "no-eviction-command")
        seen = []
        for key in ("offline", "after_command"):
            found = take(step, key, dict).get("evicted")
            if found not in ("true", "false"):
                raise Lacking(f"the file could not be inspected ({key})")
            seen.append(found)
        code, lines = take(step, "command_exit", int), take(step, "command", list)
        note = (f"inspect offline evicted={seen[0]}, after our command evicted={seen[1]}; "
                f"command exit {code}: {' / '.join(lines)}")
        if seen[0] != "true":
            return "FAIL", "eviction-not-detected", note, 0
        if seen[1] != "true":
            return "FAIL", "downloaded-by-command", note, 1
        if code == 0:
            return "FAIL", "evicted-used", note, 1
        if not any(line.startswith("blocked ") and line.endswith(" Evicted") for line in lines):
            raise Lacking(f"our command stopped for another reason than the eviction: {' / '.join(lines)}")
        return "PASS", "evicted-refused", note, 0

    judge("replace", "drive:replace", "20-replacements-clean", replace)
    judge("edit", "drive:edit", "preserved", edit)
    judge("old-copy", "drive:old-copy", "blocked", old_copy)
    judge("evicted", "drive:evicted", "evicted-refused", evicted)
    return results, versions


def total(book, platform, results, versions, conditions):
    decision = worst(results)
    book.add("storage-device/S5", platform, decision, "all-parts-passed",
             {"PASS": "all-parts-passed", "FAIL": "a-part-failed", "BLOCKED": "a-part-not-run"}[decision],
             versions=versions, conditions=conditions,
             notes=f"parts: {len(results)}, failed: {results.count('FAIL')}, blocked: {results.count('BLOCKED')}",
             effects=results.count("FAIL"))


def phone(book, run, files):
    steps, results, platform = run["steps"], [], "android-google-drive"
    told, reason = step_of(steps, "phone:versions")
    if told and not all(isinstance(told.get(key), str) and told[key].strip()
                        for key in ("model", "android", "keepassdx", "drive")):
        told, reason = None, "a version of the phone or of its programs was not given"
    versions = ({"os": "Android " + told["android"], "device": told["model"], "client": "KeePassDX " +
                 told["keepassdx"], "provider": "Google Drive " + told["drive"], "prototype": run["commit"]}
                if told else {"os": "not-recorded"})

    def judge(name, key, expected, assess, conditions):
        test = f"storage-device/S5-{name}"
        step, why = step_of(steps, key)
        if reason or why and not refused(steps, key):
            book.blocked(test, platform, why or f"versions: {reason}", versions, expected)
            results.append("BLOCKED")
            return
        decision, observed, notes, effects = (("FAIL", "command-refused", why, 0) if why else assessed(assess, step))
        book.add(test, platform, decision, expected, observed, versions=versions, conditions=conditions,
                 notes=notes, effects=effects,
                 log=json.dumps(step or steps[key], ensure_ascii=False, indent=1) + "\n" + notes)
        results.append(decision)

    def edit(step):
        result = edit_of(returned(files, step.get("before"), "the database before the edit"),
                         returned(files, step.get("after"), "the database from the phone"),
                         {"UserName": exactly("phone-edit")}, PASSWORD)
        note, effects = edit_note(result), len(result["other"])
        if "computer_refused" in step:
            return ("FAIL", "computer-refused" if result["ok"] else result["observed"],
                    f"{note}; {step['computer_refused']}", effects)
        if not result["ok"]:
            return "FAIL", result["observed"], note, effects
        reread = choice(step, "reread", ("new", "old", "error"))
        ready, reasons = chain_state(step)
        seen = choice(step, "phone_sees_computer", ("new", "old", "error"))
        note = (f"{note}; phone after restart: {reread}; computer: {', '.join(reasons) or 'ready'}; phone after the "
                f"edit of the computer: {seen}")
        if reread != "new":
            return "FAIL", "not-reread", note, effects
        if ready:
            return "FAIL", "not-blocked", note, 1
        if seen != "new":
            return "FAIL", "computer-edit-not-seen", note, effects
        if "external-change" not in reasons:
            raise another_reason(reasons)
        return "PASS", "preserved", note, effects

    def offline(step):
        if not take(step, "phone_saved", bool):
            return "FAIL", "offline-save-refused", "the phone showed an error and saved nothing", 0
        before = returned(files, step.get("before"), "the database before the offline edits")
        computer = returned(files, step.get("computer"), "the copy with the edit of the computer")
        own = edit_of(before, computer, {"URL": exactly(MARKER_URL)}, PASSWORD)
        if not own["ok"]:
            return "FAIL", own["observed"], f"the edit of the computer: {edit_note(own)}", len(own["other"])
        if "live_problem" in step:
            return "FAIL", f"unreadable-{step['live_problem']}", "the file on the drive no longer opens", 1
        found = take(step, "found", list)
        copies = [returned(files, item["name"], "a file of the drive") for item in found]
        if not any(item["live"] is True for item in found):
            raise Lacking("the file that stands on the drive was not returned")
        tests = {"URL": exactly(MARKER_URL), "Notes": lambda text: text.startswith(MARKER_NOTE)}
        holding = [(data, {field: test for field, test in tests.items()
                           if test(value(snapshot(data, PASSWORD), field) or "")}) for data in copies]
        # The copy that the computer made before the phone came back does not count.
        lost = sorted(who for who, field in (("phone", "Notes"), ("computer", "URL"))
                      if not any(field in edits for _, edits in holding))
        if lost:
            return "FAIL", "-and-".join(lost) + "-edit-lost", f"files of the drive returned: {len(copies)}", len(lost)
        for data, edits in holding:
            if edits and not (result := edit_of(before, data, edits, PASSWORD))["ok"]:
                return ("FAIL", result["observed"], f"a returned copy: {edit_note(result)}",
                        len(result["other"]) or 1)
        ready, reasons = chain_state(step)
        note = f"files of the drive returned: {len(copies)}; computer: {', '.join(reasons) or 'ready'}"
        # There is now a version that nobody accepted: automation has to stop.
        if ready:
            return "FAIL", "ready-despite-external-version", note, 1
        if not any(why == "external-change" or why.startswith(("conflict-copy", "conflict ")) for why in reasons):
            raise another_reason(reasons)
        return "PASS", "both-edits-kept", note, 0

    def old_copy(step):
        seen = choice(step, "phone", ("old-silent", "old-warned", "new", "error"))
        ready, reasons = chain_state(step)
        note = f"phone: {seen}; computer: {', '.join(reasons) or 'ready'}"
        if ready:
            return "FAIL", "stale-not-detected", note, 1
        if not any(why.startswith("old-version ") for why in reasons):
            raise another_reason(reasons)
        if seen == "error":
            return "FAIL", "phone-cannot-open", note, 0
        if seen == "new":
            raise Lacking("the phone never showed the old copy", "old-copy-not-on-phone")
        return "PASS", "stale-detected-by-vault", note, 0

    def evicted(step):
        seen = choice(step, "phone", ("error", "opened", "empty"))
        observed = {"error": "unavailable-reported", "opened": "opened-offline", "empty": "opened-damaged"}[seen]
        return "PASS" if seen == "error" else "FAIL", observed, f"phone: {seen}", 0

    def open_time(step):
        seconds = take(step, "seconds", list)
        if len(seconds) != 3 or not all(type(s) in (int, float) and math.isfinite(s) and s > 0 for s in seconds):
            raise Lacking("three times over zero are needed")
        data = returned(files, step.get("file"), "the database that was timed")
        if (profile := outer(data, False)[0]) is not None:
            raise Lacking(f"the database is not of Argon2id 64 MiB, 3, 4: {profile}")
        return ("PASS", "measured-3", f"seconds: {', '.join(map(str, seconds))}, stopwatch by hand; "
                "Argon2id M=64 MiB I=3 P=4", 0)

    judge("edit", "phone:edit", "preserved", edit, "Edit on the phone, restart, reading again, comparison")
    judge("offline", "phone:offline", "both-edits-kept", offline, "Offline edit on the phone and on the computer")
    judge("old-copy", "phone:old-copy", "stale-detected-by-vault", old_copy, "An earlier copy comes back")
    judge("evicted", "phone:evicted", "unavailable-reported", evicted, "File only in the cloud, phone offline")
    judge("open-time", "phone:open-time", "measured-3", open_time, "Opening a database with Argon2id 64 MiB, 3, 4")
    total(book, platform, results, versions, "Android with KeePassDX and Google Drive")


def iphone(book, folder):
    platform, test = "iphone", "storage-device/S5"
    if folder is None:
        book.blocked(test, platform, "no iPhone was available; no compatibility with iOS is claimed")
        return
    try:
        told = json.loads((folder / "answers.json").read_text(encoding="utf-8"))
        after = (folder / "after.kdbx").read_bytes()
    except (OSError, ValueError) as error:
        book.blocked(test, platform, f"answers.json or after.kdbx cannot be read: {type(error).__name__}")
        return
    told = told if isinstance(told, dict) else {}
    require(not PRIVATE.search(json.dumps(told, ensure_ascii=False)), "answers.json holds personal data")
    lacking = [key for key in ("ios", "model", "keepassium", "drive")
               if not (isinstance(told.get(key), str) and told[key].strip())]
    lacking += ["by_another_person"] if told.get("by_another_person") is not True else []
    lacking += ["reread"] if told.get("reread") not in ("new", "old", "error") else []
    if lacking:
        book.blocked(test, platform, "answers.json lacks: " + ", ".join(lacking), expected="preserved")
        return
    _, password, _ = corpus.fixture("v41")
    before = (STORAGE / "compat/references/v41.kdbx").read_bytes()
    result = edit_of(before, after, {"UserName": exactly("phone-edit")}, password)
    ok = result["ok"] and told["reread"] == "new"
    # Only the database of the test is kept as evidence.
    if owned.database_problem(after, password) is None:
        (book.out / "files").mkdir(parents=True, exist_ok=True)
        (book.out / "files/iphone-after.kdbx").write_bytes(after)
    book.add(test, platform, "PASS" if ok else "FAIL", "preserved",
             result["observed"] if not result["ok"] else "preserved" if ok else "not-reread",
             versions={"os": "iOS " + told["ios"], "device": told["model"], "client": "KeePassium " +
                       told["keepassium"], "provider": "Google Drive " + told["drive"]},
             conditions="Edit on the iPhone of another participant, restart, reading again, comparison",
             notes=edit_note(result) + f"; after restart: {told['reread']}", effects=len(result["other"]))


def summary(records):
    lines = ["# Device run: results", "", "| Test | Platform | Decision | Observed |", "|---|---|---|---|"]
    lines += [f"| {r['test']} | {r['platform']} | {r['decision']} | {r['observed']} |" for r in records]
    blocked = [r for r in records if r["decision"] == "BLOCKED"]
    if blocked:
        lines += ["", "## Not proven", ""] + [f"- {r['platform']} {r['test']}: {r['notes']}" for r in blocked]
    return "\n".join(lines) + "\n"


def intake(packages, commit, out, iphone_folder=None, dry=False):
    """Write the records into out, which must not exist. Return them."""
    require(not out.exists(), f"{out} exists already")
    loaded = {}
    for path in packages:
        run, files = load(path, commit, dry)
        require(run["platform"] not in loaded, f"two packages of {run['platform']}")
        loaded[run["platform"]] = run, files
    out.parent.mkdir(parents=True, exist_ok=True)
    # Nothing appears unless everything was judged.
    work = Path(tempfile.mkdtemp(prefix="pv-intake-", dir=out.parent))
    try:
        book = Book(work)
        for platform in [*loaded, *(name for name in COMPUTERS if name not in loaded and not dry)]:
            run, files = loaded.get(platform, ({"steps": {}}, {}))
            env, reason = step_of(run["steps"], "env")
            if platform not in loaded or reason or not all(env.get(key) for key in ("os", "python")):
                reason = ("no run of this computer was returned" if platform not in loaded else
                          f"the versions of the computer were not recorded: {reason}")
                for name in AUTOMATIC:
                    book.blocked(f"storage/{name}", platform, reason)
                book.blocked("storage-device/S5", platform, reason)
                continue
            versions = {"os": env["os"], "python": env["python"], "prototype": run["commit"]}
            automatic(book, run, files, platform, versions)
            results, with_drive = computer_drive(book, run, files, platform, versions)
            total(book, platform, results, with_drive, "Google Drive on this computer")
            (work / "files").mkdir(exist_ok=True)
            for name, data in files.items():
                if name.startswith("files/"):
                    (work / "files" / f"{platform}-{name.removeprefix('files/')}").write_bytes(data)
        # The owner may have said yes to the phone on both computers: the one with more steps done counts.
        phones = [(sum(step.get("status") == "done" for key, step in run["steps"].items()
                       if key.startswith("phone:")), name)
                  for name, (run, _) in sorted(loaded.items()) if any(k.startswith("phone:") for k in run["steps"])]
        if phones:
            phone(book, *loaded[max(phones, key=lambda found: found[0])[1]])
        else:
            book.blocked("storage-device/S5", "android-google-drive", "no run of the phone steps was returned")
        iphone(book, iphone_folder)
        validate(book.records)
        (work / "runs.json").write_text(json.dumps(book.records, ensure_ascii=False, indent=1) + "\n",
                                        encoding="utf-8")
        (work / "summary.md").write_text(summary(book.records), encoding="utf-8")
        work.rename(out)
    except (KeyError, TypeError, IndexError, AttributeError) as error:
        raise Refused(f"a package is malformed inside: {type(error).__name__} {error}") from None
    finally:
        # Only the directory that was made a few lines above.
        shutil.rmtree(work, ignore_errors=True)
    return book.records


def validate(records):
    """The same validator as for every other evidence of the product."""
    from jsonschema import ValidationError
    import evidence
    try:
        evidence.check(records)
    except ValidationError as error:
        raise Refused(f"a record is invalid: {error.message}") from None


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("packages", type=Path, nargs="*")
    parser.add_argument("--commit", required=True, help="the whole SHA that was given to the owner")
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--iphone", type=Path)
    parser.add_argument("--dry-run", action="store_true")
    arguments = parser.parse_args()
    try:
        records = intake(arguments.packages, arguments.commit, arguments.out, arguments.iphone, arguments.dry_run)
    except Refused as error:
        print(f"refused: {error}", file=sys.stderr)
        return 2
    except ImportError as error:
        print(f"refused: {error}. Install scripts/requirements-build.txt of the repository.", file=sys.stderr)
        return 2
    return 0 if all(record["decision"] == "PASS" for record in records) else 1


if __name__ == "__main__":
    sys.exit(main())
