"""The runner on a computer: only what it made, to the end whatever is skipped.

The programs of the storage workspace and KeePassXC are stubs here. The
databases are real: what the runner takes and removes depends on them.
"""
from base64 import b64decode
import contextlib
from functools import cache
from hashlib import sha256
import io
import json
import os
from pathlib import Path
import re
import shutil
import sys
import tempfile
import time
import unittest
from unittest.mock import patch
import zipfile

STORAGE = Path(__file__).resolve().parents[1]
if (STORAGE / "target/release").is_dir():
    os.environ.setdefault("KDBX_PROBE", str(STORAGE / "target/release/pepper-vault-storage"))

import run
import owned
from adapter import Adapter
import generate

MAC = "macos-arm64"
CREATE = generate.create
DISCONNECT = ("Отключите интернет", "режим «В самолёте».", "включите режим «В самолёте»")
RECONNECT = ("Включите на этом компьютере интернет обратно", "ТЕЛЕФОН: выключите режим «В самолёте».")
# Names that the kit uses, on things that it did not make.
FOREIGN = {
    "pv-device-macos-arm64/pv-trial.bin": b"a film of the owner",
    "pv-device-macos-arm64/edit-macos-arm64.kdbx": b"passwords of the owner",
    "pv-device-macos-arm64/marker.txt": b"unrelated",
    "pv-device-macos-arm64-0badcafe/offline-macos-arm64 notes.txt": b"notes of the owner",
    "offline-macos-arm64 notes.txt": b"more notes of the owner",
    "pv-trial.bin": b"another file of the owner",
    "Документы/паспорт.txt": b"personal",
}


@cache
def database(password=owned.PASSWORD):
    return CREATE("v41", password.encode())


@cache
def changed(data, field, value):
    guard = Adapter("openvireo")
    try:
        revision = guard.open(data, owned.PASSWORD.encode())
        return guard.edit(revision, [("set-field", b64decode(owned.ENTRY), field, value, False)], int(time.time()))
    finally:
        guard.close()


def fill(folder, files=FOREIGN):
    for name, content in files.items():
        path = Path(folder) / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(content)


def tree(folder):
    """Every name under folder and every byte, links not followed."""
    found = {}
    for root, directories, files in os.walk(folder):
        for name in directories + files:
            path = Path(root) / name
            key = path.relative_to(folder).as_posix()
            if path.is_symlink():
                found[key] = f"link {os.readlink(path)}"
            elif path.is_file():
                found[key] = sha256(path.read_bytes()).hexdigest()
            else:
                found[key] = "directory"
    return found


class Scripted(run.Owner):
    """The person at the keyboard: goes the way of the dry run, except at one question."""

    def __init__(self, drive, at=None, answer="п", on_prompt=None):
        self.drive, self.at, self.answer, self.on_prompt = drive, at, answer, on_prompt
        self.asked, self.transcript, self.default = 0, [], ""

    def say(self, text):
        self.transcript.append(text)

    def ask(self, prompt):
        self.transcript.append("? " + prompt)
        if "Что именно не получается" in prompt:
            return "так получилось"
        self.asked += 1
        if self.on_prompt:
            self.on_prompt(self.transcript)
        if self.asked == self.at:
            if self.answer is KeyboardInterrupt:
                raise KeyboardInterrupt
            return self.answer
        if "перетащите" in prompt:
            return str(self.drive)
        return self.default if "Номер ответа" in prompt or "не получается):" in prompt else ""

    def done(self, text, simulate):
        super().done(text, simulate)
        simulate()

    def wait(self, text, simulate=None):
        super().wait(text, simulate)
        if simulate:
            simulate()

    def choose(self, question, options, default):
        wanted = "yes" if "Выгрузите" in question else default
        self.default = str([value for value, _ in options].index(wanted) + 1)
        return super().choose(question, options, default)

    def text(self, question, default, pattern=r"\S.*"):
        self.default = default
        return super().text(question, default, pattern)


class Stubbed(run.Run):
    def step(self, key, action):
        self.owner.transcript.append(f"== {key}")
        super().step(key, action)

    def automatic(self, name):
        log = self.fresh_log(f"auto-{name}")
        self.log(log, "ok")
        return {"log": log, "parts": {name: {"code": 0, "ran": 1, "skipped": 0}}, "quick": False}

    def keepassxc(self):
        return "keepassxc-cli", "2.8.0"

    def client_edit(self, file, *arguments):
        field = "UserName" if arguments[0] == "-u" else "Notes"
        file.write_bytes(changed(file.read_bytes(), field, arguments[1]))

    def program(self, log, command, **options):
        self.log(log, "stub")
        words = [str(word) for word in command]
        if "trial" in words:
            with open(words[2], "xb") as output:
                output.write(b"synthetic round 0020\n" * 3)
            return 0, "PASS 20 replacements"
        if "inspect" in words:
            return 0, "macos regular=true evicted=true flags=0x1 length=1"
        return 0, ""

    def chain(self, log, file, command, *arguments, rest=b""):
        if command == "status":
            return 0, "state blocked\nblocked external-change"
        if command == "verify":
            return 1, "blocked file-unreadable Evicted"
        return 0, ""


class Kits(unittest.TestCase):
    def setUp(self):
        self.root = Path(tempfile.mkdtemp(prefix="pv-run-test-"))
        self.addCleanup(shutil.rmtree, self.root)
        self.drive = self.root / "My Drive"
        fill(self.drive)
        self.foreign = tree(self.drive)
        self.kit = self.new_kit()
        cached = cache(owned.database_problem)
        for target, name, value in (
                (generate, "create", lambda case, password: database()),
                (owned, "database_problem", cached),
                (run, "drive_folders", lambda: [self.drive]),
                (run, "drive_version", lambda: "100.0")):
            patched = patch.object(target, name, value)
            patched.start()
            self.addCleanup(patched.stop)
        quiet = contextlib.redirect_stdout(io.StringIO())
        quiet.__enter__()
        self.addCleanup(quiet.__exit__, None, None, None)

    def new_kit(self):
        kit = self.root / f"kit-{len(list(self.root.glob('kit-*')))}" / "pv-device-kit"
        kit.mkdir(parents=True)
        (kit / "kit.json").write_text(json.dumps({"commit": "0" * 40}), encoding="utf-8")
        return kit

    def start(self, owner=None, kit=None):
        owner = owner or Scripted(self.drive)
        with patch.object(run, "KIT", kit or self.kit):
            return Stubbed(owner, MAC), owner

    def go(self, owner=None, kit=None, cleanup=False):
        runner, owner = self.start(owner, kit)
        with patch.object(run, "KIT", kit or self.kit):
            archive, interrupted = run.session(runner, None)
            if cleanup:
                runner.cleanup()
        return runner, owner, archive, interrupted

    def folder_of(self, runner):
        return Path(runner.state["folders"]["drive"]["path"])

    def packed(self, archive):
        with zipfile.ZipFile(archive) as packed:
            return {name: packed.read(name) for name in packed.namelist()}

    def untouched(self):
        now = tree(self.drive)
        self.assertEqual({name: now.get(name) for name in self.foreign}, self.foreign)

    def nothing_new(self):
        self.assertEqual(tree(self.drive), self.foreign)

    def reconnected(self, transcript):
        """After a step that switched a network off, before the next one starts."""
        off = None
        for text in transcript:
            if any(word in text for word in RECONNECT):
                off = None
            elif text.startswith("== "):
                self.assertIsNone(off, f"{text} started while a network was still off")
            elif any(word in text for word in DISCONNECT):
                off = text
        self.assertIsNone(off, "nobody said to switch the network on")

    def taken_as_a_skip(self, transcript, at):
        """What followed the answer to question number at."""
        prompts = [text for text in transcript if text.startswith("? ") and "Что именно" not in text]
        index = next(i for i, text in enumerate(transcript) if text is prompts[at - 1])
        if "когда сделаете" not in transcript[index]:
            later = [text for text in transcript[index + 1:] if text.startswith("? ")]
            self.assertIn("Что именно", later[0], f"not taken as a skip: {transcript[index]}")

    # Only what this run made.

    def test_a_complete_run_and_cleanup_leave_everything_else_as_it_was(self):
        runner, owner, archive, interrupted = self.go()
        self.assertFalse(interrupted)
        steps = runner.state["steps"]
        self.assertEqual({key: step["status"] for key, step in steps.items() if step["status"] != "done"}, {})
        folder = self.folder_of(runner)
        self.assertRegex(folder.name, r"^pv-device-macos-arm64-[0-9a-f]{8}$")
        self.untouched()
        with patch.object(run, "KIT", self.kit):
            runner.cleanup()
        self.assertFalse(folder.exists())
        self.nothing_new()

    def test_a_taken_name_is_never_adopted(self):
        fill(self.drive, {"pv-device-macos-arm64-11111111/pv-trial.bin": b"a film"})
        self.foreign = tree(self.drive)
        with patch.object(owned.secrets, "token_hex", side_effect=["11111111", "22222222"]):
            record = owned.new_directory(self.drive, "pv-device-macos-arm64")
        self.assertEqual(Path(record["path"]).name, "pv-device-macos-arm64-22222222")
        Path(record["path"]).rmdir()
        self.nothing_new()

    def test_a_second_run_and_two_at_once(self):
        first, _, _, _ = self.go()
        second, _ = self.start(kit=self.new_kit())
        third, _ = self.start(kit=self.new_kit())
        # Two programs that work in turns, on one drive.
        with patch.object(run, "KIT", second.journal.path.parent):
            second.step("drive:replace", second.replace)
        with patch.object(run, "KIT", third.journal.path.parent):
            third.step("drive:replace", third.replace)
            third.computer(None)
        with patch.object(run, "KIT", second.journal.path.parent):
            second.computer(None)
        folders = {self.folder_of(runner) for runner in (first, second, third)}
        self.assertEqual(len(folders), 3)
        for runner in (first, second, third):
            with patch.object(run, "KIT", runner.journal.path.parent):
                runner.cleanup()
        self.nothing_new()
        lock = self.kit / "journal.lock"
        held = owned.lock(lock)
        self.addCleanup(held.close)
        self.assertIsNone(owned.lock(lock))

    def test_a_run_resumes_with_exactly_what_it_made(self):
        first, _, _, interrupted = self.go(Scripted(self.drive, at=4, answer=KeyboardInterrupt))
        self.assertTrue(interrupted)
        folder = self.folder_of(first)
        again, _, _, _ = self.go()
        self.assertEqual(self.folder_of(again), folder)
        self.assertEqual(again.own("results"), first.own("results"))
        self.untouched()

    def test_another_object_under_the_name_is_not_touched(self):
        for kind in ("directory", "link"):
            with self.subTest(kind=kind):
                kit = self.new_kit()
                first, _, _, _ = self.go(kit=kit)
                folder = self.folder_of(first)
                folder.rename(folder.with_name(folder.name + " moved"))
                other = self.root / f"other-{kind}"
                fill(other, {"pv-trial.bin": b"a film", f"edit-{MAC}.kdbx": database(), "marker.txt": b"unrelated"})
                if kind == "link":
                    try:
                        folder.symlink_to(other, target_is_directory=True)
                    except OSError:
                        self.skipTest("links need a right that this computer does not give")
                else:
                    shutil.copytree(other, folder)
                before = tree(other), tree(folder)
                runner, owner = self.start(kit=kit)
                with patch.object(run, "KIT", kit):
                    runner.cleanup()
                    self.assertEqual((tree(other), tree(folder)), before)
                    runner.state["steps"].pop("drive:replace")
                    runner.state["left"].clear()
                    runner.step("drive:replace", runner.replace)
                self.assertEqual(runner.state["steps"]["drive:replace"]["status"], "failed")
                self.assertEqual((tree(other), tree(folder)), before)
                # The next step makes a folder of its own.
                with patch.object(run, "KIT", kit):
                    self.assertNotEqual(runner.folder(), folder)

    def test_a_folder_that_changes_at_the_restart_of_the_drive_is_left(self):
        replaced = []

        def restart(transcript):
            if not replaced and "запустите его снова" in transcript[-2]:
                folder = next(self.drive.glob("pv-device-*-*"))
                before = folder.with_name("before the restart")
                folder.rename(before)
                shutil.copytree(before, folder)
                shutil.rmtree(before)
                replaced.append((folder, tree(folder)))

        runner, owner, _, _ = self.go(Scripted(self.drive, on_prompt=restart))
        folder, content = replaced[0]
        self.assertEqual({step["status"] for step in runner.state["steps"].values()}, {"done"})
        self.assertNotEqual(self.folder_of(runner), folder)
        with patch.object(run, "KIT", self.kit):
            runner.cleanup()
        self.assertEqual(tree(folder), content)
        self.untouched()

    def test_cleanup_keeps_what_the_run_did_not_write(self):
        runner, owner, _, _ = self.go()
        folder = self.folder_of(runner)
        added = {"notes.txt": b"of the owner", f"edit-{MAC} (1).kdbx": database("pv-test")}
        fill(folder, added)
        # A file of the owner under a name that the run wrote.
        (folder / f"oldcopy-{MAC}.kdbx").write_bytes(b"passwords of the owner")
        with patch.object(run, "KIT", self.kit):
            runner.cleanup()
        self.assertEqual(sorted(path.name for path in folder.iterdir()),
                         sorted([*added, f"oldcopy-{MAC}.kdbx"]))
        self.assertEqual((folder / f"oldcopy-{MAC}.kdbx").read_bytes(), b"passwords of the owner")
        self.untouched()

    def test_a_link_under_a_written_name_is_not_followed(self):
        runner, _, _, _ = self.go()
        folder = self.folder_of(runner)
        target = self.root / "target.kdbx"
        target.write_bytes(database())
        name = folder / f"edit-{MAC}.kdbx"
        name.unlink()
        try:
            name.symlink_to(target)
        except OSError:
            self.skipTest("links need a right that this computer does not give")
        with patch.object(run, "KIT", self.kit):
            runner.cleanup()
            with self.assertRaisesRegex(RuntimeError, "не тот"):
                runner.restore(name, b"old", owned.digest(target))
        self.assertTrue(name.is_symlink())
        self.assertEqual(target.read_bytes(), database())

    def test_the_archive_holds_only_the_files_of_the_run(self):
        secret = database("another password")
        dropped = []

        def drop(transcript):
            # While the phone is offline the drive makes copies, and the owner saves files next to ours.
            if not dropped and "Номер ответа" in transcript[-1] and "ещё в самолёте" in transcript[-2]:
                folder = next(path for path in self.drive.glob("pv-device-*-*") if (path / f"offline-{MAC}.kdbx").exists())
                fill(folder, {f"offline-{MAC} notes.txt": b"a private note", f"offline-{MAC} (1).kdbx": secret,
                              "Copy of Ivan bank.kdbx": database()})
                dropped.append(folder)

        owner = Scripted(self.drive, on_prompt=drop)
        runner, owner = self.start(owner)
        with patch.object(run, "KIT", self.kit):
            runner.computer(None)
            results = runner.own("results")
            fill(results, {"private.txt": b"a private note", "other.kdbx": database()})
            (results / "edit-before.kdbx").write_bytes(b"passwords of the owner")
            self.assertEqual(len(list(results.glob("*.zip"))), 0)
            archive = runner.package()
        packed = self.packed(archive)
        listed = json.loads(packed["run.json"])
        self.assertEqual(set(packed), {"run.json", *listed["files"]})
        for name, data in packed.items():
            self.assertNotIn(b"private note", data, name)
            self.assertNotIn(b"passwords of the owner", data, name)
            self.assertNotEqual(data, secret, name)
            if name.startswith("files/"):
                self.assertIsNone(owned.database_problem(data), name)
        everything = b"".join(packed.values())
        for word in ("Ivan", "notes.txt", "private.txt", "(1)"):
            self.assertNotIn(word.encode(), everything)
        found = listed["steps"]["phone:offline"]
        # The copy under an unexpected name is taken, because it is a database of the run.
        self.assertEqual(len(found["found"]), 2)
        self.assertEqual(found["not_taken"], 2)
        # The owner sees the list before the archive is made.
        preview = next(text for text in owner.transcript if "Вот что будет в архиве" in text)
        for name in listed["files"]:
            self.assertIn(name, preview)
        self.assertIn("private.txt", preview.split("Не войдут:")[1])

    def test_names_and_addresses_do_not_reach_a_log(self):
        runner, _ = self.start()
        line = 'blocked conflict-copy "offline Ivan (1).kdbx" for someone@example.com'
        cleaned = runner.clean(line)
        for word in ("Ivan", "someone@"):
            self.assertNotIn(word, cleaned)

    # Whatever is skipped, the owner reaches the end.

    def questions(self):
        _, owner, _, _ = self.go()
        return owner.asked

    def test_skip_at_every_question(self):
        total = self.questions()
        self.assertGreater(total, 20)
        for at in range(1, total + 1):
            with self.subTest(at=at):
                runner, owner, archive, interrupted = self.go(Scripted(self.drive, at=at), self.new_kit(), True)
                self.assertFalse(interrupted)
                self.assertIn("run.json", self.packed(archive))
                self.assertIsNone(runner.state["offline"])
                self.taken_as_a_skip(owner.transcript, at)
                self.reconnected(owner.transcript)
                self.untouched()

    def test_skip_where_the_drive_folder_is_asked_for(self):
        second = self.root / "Second Drive"
        second.mkdir()
        with patch.object(run, "drive_folders", lambda: [self.drive, second]):
            runner, owner, archive, _ = self.go(Scripted(self.drive, at=1))
        self.taken_as_a_skip(owner.transcript, 1)
        self.assertIn("run.json", self.packed(archive))
        self.nothing_new()

    def test_interruption_at_every_question_then_resume(self):
        for at in range(1, self.questions() + 1):
            with self.subTest(at=at):
                kit = self.new_kit()
                runner, owner, archive, _ = self.go(Scripted(self.drive, at=at, answer=KeyboardInterrupt), kit)
                self.assertIn("run.json", self.packed(archive))
                self.reconnected(owner.transcript)
                again, owner, archive, interrupted = self.go(kit=kit, cleanup=True)
                self.assertFalse(interrupted)
                self.assertIsNone(again.state["offline"])
                self.reconnected(owner.transcript)
                self.untouched()

    def test_a_closed_window_is_told_to_reconnect_first(self):
        runner, _ = self.start()
        runner.go_offline("phone")
        again, owner = self.start()
        with patch.object(run, "KIT", self.kit):
            again.computer(False)
        self.assertIn(RECONNECT[1], owner.transcript[0])

    def test_no_folder_of_the_drive(self):
        with patch.object(run, "drive_folders", lambda: []):
            owner = Scripted(self.drive, at=1)
            runner, owner, archive, _ = self.go(owner)
        steps = json.loads(self.packed(archive)["run.json"])["steps"]
        for key in (*run.DRIVE_STEPS, *run.PHONE_STEPS):
            self.assertEqual(steps[key]["status"], "skipped", key)
        self.assertEqual(steps["auto:kdbx"]["status"], "done")
        self.nothing_new()

    # Only the KeePassXC that the kit checked.

    def test_keepassxc_of_the_computer_is_not_used(self):
        given = {"KEEPASSXC_CLI": "/somewhere/keepassxc-cli"}
        calls = []

        def version(command, **options):
            calls.append(command[0])
            return type("Done", (), {"stdout": b"2.8.0\n"})()

        with patch.object(run, "KIT", self.kit), patch.dict(os.environ, given), \
                patch.object(run, "unpack_keepassxc", lambda root: (str(root / "own-cli"), "2.8.0")), \
                patch.object(run.subprocess, "run", version):
            real = run.Run(Scripted(self.drive), MAC)
            self.assertTrue(real.keepassxc()[0].endswith("own-cli"))
            dry = self.new_kit()
            with patch.object(run, "KIT", dry):
                self.assertEqual(run.Run(Scripted(self.drive), "dry-x", True).keepassxc()[0], given["KEEPASSXC_CLI"])

    def test_variables_of_the_computer_do_not_steer_the_programs(self):
        names = ("KEEPASSXC_CLI", "PEPPER_VAULT_GUARD", "DURABLE_SMALL_DIR", "DURABLE_CHILD", "PV_CHAIN")
        with patch.object(run, "KIT", self.kit), patch.dict(os.environ, {name: "owner" for name in names}):
            runner = run.Run(Scripted(self.drive), MAC)
            _, text = runner.program("env", [sys.executable, "-c",
                                             "import os; print([n for n, v in os.environ.items() if v == 'owner'])"],
                                     cwd=self.kit)
        self.assertEqual(text.strip(), "[]")

    # The commands that the owner copies.

    def test_the_instruction_removes_nothing(self):
        text = (STORAGE / "device/instruction.ru.md").read_text(encoding="utf-8")
        blocks = re.findall(r"^```\w*\n(.*?)^```", text, re.M | re.S)
        self.assertGreater(len(blocks), 3)
        for block in blocks:
            for word in (r"\brm\b", r"Remove-Item", r"-Force\b", r"\brmdir\b", r"\bdel\b", r"\*"):
                self.assertIsNone(re.search(word, block), f"{word} in: {block}")


if __name__ == "__main__":
    unittest.main()
