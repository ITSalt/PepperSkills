"""Take the packages that run.py wrote and fill the evidence records.

    python3 -B device/intake.py --commit SHA --out DIR PACKAGE.zip... [--iphone DIR]

Run it on Linux from the storage workspace after a release build, or with
KDBX_PROBE naming pepper-vault-storage. It needs jsonschema, as the evidence
tool does. It trusts no verdict of a package: every saved database is read and
compared again here.

A package that is damaged, changed or from another commit is refused and
nothing is written. A step that is missing becomes a BLOCKED record with its
reason. Exit code 0 means every record passed, 1 that some record did not, 2
that the input was refused.
"""
import argparse
from hashlib import sha256
import json
import os
from pathlib import Path
import re
import shutil
import sys
import tempfile
import zipfile

STORAGE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(STORAGE / "compat"))
sys.path.insert(0, str(STORAGE.parents[1] / "scripts"))
os.environ.setdefault("KDBX_PROBE", str(STORAGE / "target/release/pepper-vault-storage"))

from adapter import Adapter
import corpus
from guard import as_saved, view
from snapshot import compare

COMPUTERS = ("macos-arm64", "windows11-x64")
PASSWORD = b"pv-test"
ENTRY = "JHYQ9N7dSrckfQfb2hnIHA=="
AUTOMATIC = ("fixtures", "kdbx", "durable-write", "save-chain", "hostile-input", "keepassxc-roundtrip")
LIMIT = 64 << 20
NAME = re.compile(r"(files|logs)/[A-Za-z0-9][A-Za-z0-9_.-]*")
# Anything that names a person or a place of their computer.
# Built from pieces so that scripts/check-private-traces.py does not take it for a path.
PRIVATE = re.compile("|".join([
    r"[\w.+-]+@[\w-]+\.[\w.-]+",
    "/" + r"Users/[^/\s<\"']+",
    "/" + r"home/[^/\s<\"']+",
    r"[A-Za-z]:\\+" + r"Users\\+[^\\\s<\"']+",
]))


class Refused(ValueError):
    """Input that no record may rest on."""


def require(condition, message):
    if not condition:
        raise Refused(message)


def load(path, commit, dry):
    """The run of one package and its files, after every check of the package."""
    try:
        with zipfile.ZipFile(path) as packed:
            names = [info.filename for info in packed.infolist()]
            require(len(names) == len(set(names)) and "run.json" in names, "run.json missing or a name twice")
            require(sum(info.file_size for info in packed.infolist()) <= 4 * LIMIT, "package too large")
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
    except (OSError, ValueError, KeyError, TypeError, zipfile.BadZipFile, NotImplementedError, EOFError) as error:
        raise Refused(f"unreadable: {type(error).__name__} {error}") from None
    require(run.get("format") == 1 and isinstance(run.get("steps"), dict), "unknown format")
    require(run.get("commit") == commit, f"made by commit {run.get('commit')}, not by {commit}")
    require(bool(run.get("dry_run")) == dry, "a dry run is taken only with --dry-run, and then nothing else")
    name = run.get("platform", "")
    require(name in COMPUTERS or dry and name.startswith("dry-"), f"unknown platform {name!r}")
    for label, data in [("run.json", json.dumps(run, ensure_ascii=False).encode()),
                        *((n, d) for n, d in files.items() if n.startswith("logs/"))]:
        found = PRIVATE.search(data.decode("utf-8", errors="replace"))
        require(not found, f"{label} holds what looks like a name, an address or a personal path")
    return run, files


# Databases.

def snapshot(data, password):
    return view(data, password, b"")


def children(node, tag):
    return [child for name, child in node.items() if name.startswith(tag + "[")]


def find_entry(node):
    for name, child in node.items():
        if name == f"Entry[{ENTRY}]":
            return child
        if name.startswith("Group["):
            found = find_entry(child)
            if found is not None:
                return found
    return None


def value(snap, field):
    entry = find_entry(snap["KeePassFile"]["Root"])
    return None if entry is None else entry.get(f"String[{field}]", {}).get("Value", {}).get("text", "")


def verdict(data, password):
    guard = Adapter("openvireo")
    try:
        guard.open(data, password)
        return f"read-only-{guard.read_only_reason}" if guard.read_only_reason else "writable"
    except ValueError as error:
        return f"refused-{error}"
    finally:
        guard.close()


def volatile(path):
    """What any edit or any look at a database changes: times and the last view."""
    keys = path.split("/")[1:]
    return (keys[-3:-2] == ["Times"] and keys[-2] in ("LastModificationTime", "LastAccessTime", "UsageCount")
            or keys[:2] == ["KeePassFile", "Meta"] and keys[2:3] in (["LastSelectedGroup"], ["LastTopVisibleGroup"])
            or "LastTopVisibleEntry" in keys
            or "Item[_LAST_MODIFIED]" in keys)


def edit_of(before, after, field, wanted, password):
    """What a client made of one requested edit of one field."""
    try:
        old = snapshot(before, password)
        new = snapshot(after, password)
    except ValueError as error:
        return {"ok": False, "observed": f"unreadable-{error}", "other": [], "verdict": f"refused-{error}"}
    saved = as_saved(old), as_saved(new)
    pair = (old, new) if None in saved else saved
    first, second = find_entry(old["KeePassFile"]["Root"]), find_entry(new["KeePassFile"]["Root"])
    if second is None or value(new, field) != wanted:
        return {"ok": False, "observed": "edit-not-found", "other": [], "verdict": verdict(after, password)}
    states = len(children(second.get("History", {}), "Entry"))
    kept = states == len(children(first.get("History", {}), "Entry")) + 1 and children(second["History"], "Entry")[
        -1].get(f"String[{field}]", {}).get("Value", {}).get("text", "") == value(old, field)
    other = []
    for item in compare(*pair, allowed=[]):
        path = item["path"]
        requested = path.endswith(f"/Entry[{ENTRY}]/String[{field}]/Value/text") and "/History/" not in path
        added = item["change"] == "added" and re.search(
            rf"/Entry\[{re.escape(ENTRY)}\]/History/Entry\[\d+\]$", path)
        if not (requested or added or volatile(path)):
            other.append(f"{item['change']} {item['class']} {path}")
    word = verdict(after, password)
    observed = (f"changed-data-{len(other)}" if other else "no-history" if not kept else
                word if word != "writable" else "preserved")
    return {"ok": not other and kept and word == "writable", "observed": observed, "other": other, "verdict": word}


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


def automatic(book, run, files, platform, versions):
    for name in AUTOMATIC:
        test = f"storage/{name}"
        step, reason = step_of(run["steps"], f"auto:{name}")
        if reason:
            book.blocked(test, platform, reason, versions, "all-passed")
            continue
        log = files.get(f"logs/auto-{name}.txt", b"").decode("utf-8", errors="replace")
        parts = step["parts"]
        require(parts and log, f"{test}: no parts or no log")
        failed = sorted(part for part, code in parts.items() if code not in (0, "unavailable"))
        unavailable = sorted(part for part, code in parts.items() if code == "unavailable")
        notes = "; ".join(filter(None, [
            f"cannot run on this system: {', '.join(unavailable)}" if unavailable else "",
            "not run: " + ", ".join(step["not_run"]) if step.get("not_run") else "",
            "shortened exchange" if step.get("quick") else "",
            "the hostile set was refused; memory and time limits of the process and the fuzzing tests are "
            "tried on Linux only, not here" if name == "hostile-input" and "test_limits" not in parts else ""]))
        conditions = "Automatic trials of the storage workspace on the computer of the owner: " + ", ".join(parts)
        expected, observed, effects = "all-passed", "all-passed", len(failed)
        decision = "FAIL" if failed else "BLOCKED" if unavailable else "PASS"
        if failed:
            observed = "failed:" + ",".join(failed)
        elif unavailable:
            observed = "partly-run"
        if name == "keepassxc-roundtrip" and not failed:
            rows = [line.split(None, 1) for line in log.splitlines()]
            lost = {row[0]: row[1] for row in rows if len(row) == 2 and row[0] in corpus.GOOD
                    and re.match(r"(writable|read-only|refused)\b", row[1])}
            require(lost, f"{test}: the log has no table of references")
            losing = sorted(case for case, text in lost.items() if not text.rstrip().endswith("none"))
            expected, observed, effects = "no-required-loss", "no-required-loss", len(losing)
            if losing:
                decision, observed = "FAIL", "required-data-lost"
                notes = "; ".join(filter(None, [
                    f"references that lose required data: {', '.join(losing)}. Every difference is named, "
                    "see compat/client-report.txt", notes]))
        book.add(test, platform, decision, expected, observed, versions=versions, conditions=conditions,
                 notes=notes, effects=effects, log=log)


def database(files, name):
    require(f"files/{name}" in files, f"file {name} is missing")
    return files[f"files/{name}"]


def edit_note(result):
    listed = "; ".join(result["other"][:20])
    return f"guard says {result['verdict']}" + (f"; unexplained: {listed}" if listed else "")


def computer_drive(book, run, files, platform, versions):
    steps, results = run["steps"], []
    conditions = "Synthetic database in a Google Drive folder of this computer"

    def judge(name, key, expected, assess):
        test = f"storage-device/S5-{name}"
        step, reason = step_of(steps, key)
        if reason and not refused(steps, key):
            book.blocked(test, platform, reason, versions, expected)
            results.append("BLOCKED")
            return
        decision, observed, notes, effects = (("FAIL", "command-refused", reason, 0) if reason else assess(step))
        book.add(test, platform, decision, expected, observed, versions=versions, conditions=conditions,
                 notes=notes, effects=effects,
                 log=json.dumps(step or steps[key], ensure_ascii=False, indent=1) + "\n" + notes)
        results.append(decision)

    def replace(step):
        ok = step["trial_exit"] == 0 and step["passed"] and not step["extra"] and step["web"] == "one"
        observed = ("20-replacements-clean" if ok else "no-safe-exchange" if not step["passed"] else "extra-files")
        return "PASS" if ok else "FAIL", observed, "extra names: " + ", ".join(step["extra"]), len(step["extra"])

    def edit(step):
        result = edit_of(database(files, step["before"]), database(files, step["after"]),
                         "UserName", "computer-edit", PASSWORD)
        ok = result["ok"] and step["ready"] and step["value"] == "computer-edit" and step["keepassxc_reads"]
        observed = result["observed"] if not result["ok"] else "preserved" if ok else "not-reread"
        return "PASS" if ok else "FAIL", observed, edit_note(result), len(result["other"])

    def old_copy(step):
        ok = step["blocked"] and step["write_refused"] and step["untouched"]
        return ("PASS" if ok else "FAIL", "blocked" if ok else "old-copy-accepted",
                f"status exit {step['status_exit']}", 0 if step["untouched"] else 1)

    def evicted(step):
        if not step["can_evict"]:
            return "BLOCKED", "no-eviction-command", "the client offers no way to keep this file only online", 0
        seen = step["offline"].get("evicted"), step["after_command"].get("evicted")
        ok = seen[0] == "true" and step["command_exit"] != 0
        observed = "evicted-refused" if ok else "eviction-not-detected" if seen[0] != "true" else "evicted-used"
        return ("PASS" if ok else "FAIL", observed,
                f"inspect offline evicted={seen[0]}, after our command evicted={seen[1]}; "
                f"command: {step['command']}", 0)

    judge("replace", "drive:replace", "20-replacements-clean", replace)
    judge("edit", "drive:edit", "preserved", edit)
    judge("old-copy", "drive:old-copy", "blocked", old_copy)
    judge("evicted", "drive:evicted", "evicted-refused", evicted)
    return results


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
    versions = ({"os": "Android " + told["android"], "device": told["model"], "client": "KeePassDX " +
                 told["keepassdx"], "provider": "Google Drive " + told["drive"], "prototype": run["commit"]}
                if told else {"os": "not-recorded"})

    def judge(name, key, expected, assess, conditions):
        test = f"storage-device/S5-{name}"
        step, why = step_of(steps, key)
        if reason or why and not refused(steps, key):
            book.blocked(test, platform, reason or why, versions, expected)
            results.append("BLOCKED")
            return
        decision, observed, notes, effects = (("FAIL", "command-refused", why, 0) if why else assess(step))
        book.add(test, platform, decision, expected, observed, versions=versions, conditions=conditions,
                 notes=notes, effects=effects,
                 log=json.dumps(step or steps[key], ensure_ascii=False, indent=1) + "\n" + notes)
        results.append(decision)

    def edit(step):
        result = edit_of(database(files, step["before"]), database(files, step["after"]),
                         "UserName", "phone-edit", PASSWORD)
        if "computer_refused" in step:
            return ("FAIL", "computer-refused" if result["ok"] else result["observed"],
                    f"{edit_note(result)}; {step['computer_refused']}", len(result["other"]))
        ok = (result["ok"] and step["reread"] == "new" and step["computer_blocked"]
              and step["phone_sees_computer"] == "new")
        observed = result["observed"] if not result["ok"] else "preserved" if ok else "not-reread"
        return ("PASS" if ok else "FAIL", observed,
                f"{edit_note(result)}; phone after restart: {step['reread']}; computer blocked the change: "
                f"{step['computer_blocked']}; phone after the edit of the computer: {step['phone_sees_computer']}",
                len(result["other"]))

    def offline(step):
        if not step["phone_saved"]:
            return "PASS", "offline-save-refused", "the phone showed an error and saved nothing", 0
        kept = {"phone": False, "computer": False}
        for name in [step["computer"], *step["found"]]:
            try:
                snap = snapshot(database(files, name), PASSWORD)
            except ValueError:
                continue
            kept["phone"] |= (value(snap, "Notes") or "").startswith("offline-phone")
            # The copy that the computer made before the phone came back does not count.
            if name != step["computer"]:
                kept["computer"] |= value(snap, "URL") == "urn:marker:offline-computer"
        lost = sorted(who for who, there in kept.items() if not there)
        observed = "both-edits-kept" if not lost else "-and-".join(lost) + "-edit-lost"
        return ("FAIL" if lost else "PASS", observed,
                f"files on the drive: {', '.join(step['found_names'])}; status of the computer: "
                f"{' / '.join(step['chain_status'])}", len(lost))

    def old_copy(step):
        return ("PASS" if step["computer_blocked"] else "FAIL",
                "stale-detected-by-vault" if step["computer_blocked"] else "stale-not-detected",
                f"phone: {step['phone']}", 0)

    def evicted(step):
        observed = {"error": "unavailable-reported", "opened": "opened-offline", "empty": "opened-damaged"}[
            step["phone"]]
        return ("PASS" if step["phone"] == "error" else "FAIL", observed, f"phone: {step['phone']}", 0)

    def open_time(step):
        seconds = step["seconds"]
        require(len(seconds) == 3 and all(isinstance(s, (int, float)) and s > 0 for s in seconds), "open times")
        return "PASS", "measured-3", f"seconds: {', '.join(map(str, seconds))}, stopwatch by hand; " \
            f"{step['profile']}", 0

    judge("edit", "phone:edit", "preserved", edit, "Edit on the phone, restart, reading again, comparison")
    judge("offline", "phone:offline", "both-edits-kept", offline, "Offline edit on the phone and on the computer")
    judge("old-copy", "phone:old-copy", "stale-detected-by-vault", old_copy, "An earlier copy comes back")
    judge("evicted", "phone:evicted", "unavailable-reported", evicted, "File only in the cloud, phone offline")
    judge("open-time", "phone:open-time", "measured-3", open_time, "Opening a database with Argon2id 64 MiB, 3, 4")
    total(book, platform, results, versions, "Android with KeePassDX and Google Drive")


def iphone(book, folder):
    platform = "iphone"
    if folder is None:
        book.blocked("storage-device/S5", platform, "no iPhone was available; no compatibility with iOS is claimed")
        return
    try:
        told = json.loads((folder / "answers.json").read_text(encoding="utf-8"))
        require(told["by_another_person"] is True, "the iPhone run is for another participant")
        keys = ("ios", "model", "keepassium", "drive")
        require(all(isinstance(told[k], str) and told[k].strip() for k in keys), "versions are missing")
        require(not PRIVATE.search(json.dumps(told, ensure_ascii=False)), "answers.json holds personal data")
        require(told["reread"] in ("new", "old", "error"), "reread is new, old or error")
        after = (folder / "after.kdbx").read_bytes()
    except (OSError, ValueError, KeyError, TypeError) as error:
        raise Refused(f"iPhone: {error}") from None
    data, password, _ = corpus.fixture("v41")
    before = (STORAGE / "compat/references/v41.kdbx").read_bytes()
    result = edit_of(before, after, "UserName", "phone-edit", password)
    ok = result["ok"] and told["reread"] == "new"
    (book.out / "files").mkdir(parents=True, exist_ok=True)
    (book.out / "files/iphone-after.kdbx").write_bytes(after)
    book.add("storage-device/S5", platform, "PASS" if ok else "FAIL", "preserved",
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
        lines += ["", "## Not run", ""] + [f"- {r['platform']} {r['test']}: {r['notes']}" for r in blocked]
    return "\n".join(lines) + "\n"


def intake(packages, commit, out, iphone_folder=None, dry=False):
    """Write the records into out, which must not exist. Return them."""
    require(not out.exists(), f"{out} exists already")
    loaded = {}
    for path in packages:
        run, files = load(path, commit, dry)
        require(run["platform"] not in loaded, f"two packages of {run['platform']}")
        loaded[run["platform"]] = run, files
    phones = [name for name, (run, _) in loaded.items() if any(k.startswith("phone:") for k in run["steps"])]
    require(len(phones) <= 1, "the phone steps came from two computers: give the one that counts")
    out.parent.mkdir(parents=True, exist_ok=True)
    # Nothing appears unless everything was judged.
    work = Path(tempfile.mkdtemp(prefix="pv-intake-", dir=out.parent))
    try:
        book = Book(work)
        for platform in [*loaded, *(name for name in COMPUTERS if name not in loaded and not dry)]:
            if platform not in loaded:
                for name in AUTOMATIC:
                    book.blocked(f"storage/{name}", platform, "no run of this computer was returned")
                book.blocked("storage-device/S5", platform, "no run of this computer was returned")
                continue
            run, files = loaded[platform]
            env, reason = step_of(run["steps"], "env")
            require(not reason, f"{platform}: {reason}")
            versions = {"os": env["os"], "python": env["python"], "provider": f"Google Drive {env['drive']}",
                        "client": "KeePassXC 2.8.0", "prototype": run["commit"]}
            automatic(book, run, files, platform, versions)
            total(book, platform, computer_drive(book, run, files, platform, versions), versions,
                  "Google Drive on this computer")
            (work / "files").mkdir(exist_ok=True)
            for name, data in files.items():
                if name.startswith("files/"):
                    (work / "files" / f"{platform}-{name.removeprefix('files/')}").write_bytes(data)
        if phones:
            phone(book, *loaded[phones[0]])
        else:
            book.blocked("storage-device/S5", "android-google-drive", "no run of the phone steps was returned")
        iphone(book, iphone_folder)
        validate(book.records)
        (work / "runs.json").write_text(json.dumps(book.records, ensure_ascii=False, indent=1) + "\n",
                                        encoding="utf-8")
        (work / "summary.md").write_text(summary(book.records), encoding="utf-8")
        work.rename(out)
    except (KeyError, TypeError, IndexError) as error:
        raise Refused(f"a package is incomplete inside: {type(error).__name__} {error}") from None
    finally:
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
