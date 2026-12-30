"""The run on a computer of the owner: automatic trials, then Google Drive and a phone.

    pv.sh        on macOS, pv.cmd on Windows, from the kit that CI built

It records what happened and keeps the files. It does not decide: intake.py
reads the package that this writes and decides. Invented data only.

--self-test replaces the owner, Google Drive and the phone: a local folder is
the drive and KeePassXC is the phone. intake.py takes such a package only with
--dry-run, so it can never become evidence.
"""
import argparse
from hashlib import sha256
import json
import os
from pathlib import Path
import platform
import plistlib
import re
import shutil
import subprocess
import sys
import tempfile
from time import sleep, strftime
import zipfile

STORAGE = Path(__file__).resolve().parents[1]
# The kit mirrors the product: scripts/ next to prototypes/, as the tests expect.
KIT = STORAGE.parents[1]
sys.path.insert(0, str(STORAGE / "compat"))
EXE = ".exe" if os.name == "nt" else ""
BUILD = STORAGE / "target/debug"
TESTS = STORAGE / "target/tests"
# Before primitives.py and adapter.py are imported: they read it once.
os.environ["KDBX_PROBE"] = str(BUILD / f"pepper-vault-storage{EXE}")

PASSWORD = "pv-test"
ENTRY = "JHYQ9N7dSrckfQfb2hnIHA=="
# The unit tests of compat/ that each check of the registry runs.
PYTHON_TESTS = {
    "fixtures": ["test_corpus", "test_snapshot"],
    "kdbx": ["test_adapter", "test_release", "test_edit", "test_primitives", "test_client"],
    # They use /proc and process limits: Linux only, as check.sh runs them.
    "hostile-input": ["test_limits", "test_fuzz"] if sys.platform == "linux" else [],
}
# The one test of test_release that runs the Linux worker with its process limits.
LINUX_TEST = "test_worker_code"
AUTOMATIC = ("fixtures", "kdbx", "durable-write", "save-chain", "hostile-input", "keepassxc-roundtrip")
HOSTILE = ("file-over", "inflated-over", "M-over", "I-over", "P-over", "header-auth", "corrupt", "truncated",
           "wrong-key", "unknown-kdf", "unknown-cipher", "dtd", "external")


def digest(path):
    return sha256(Path(path).read_bytes()).hexdigest()


class Refusal(RuntimeError):
    """Our command said no. A result about the file or the drive, not a broken step."""


class Skip(Exception):
    """The owner cannot do this step. The reason becomes BLOCKED."""


class Owner:
    """The person at the keyboard."""

    def say(self, text):
        print("\n" + text, flush=True)

    def done(self, text, simulate):
        self.say(text)
        answer = input("Сделали? Нажмите Enter. Не получается: напишите «п» и Enter: ").strip().lower()
        if answer in ("п", "p"):
            raise Skip(input("Что именно не получается (одной строкой): ").strip() or "причина не названа")

    def choose(self, question, options, default):
        self.say(question)
        for number, (_, label) in enumerate(options, 1):
            print(f"  {number}. {label}")
        while True:
            answer = input("Номер ответа («п», если не получается): ").strip().lower()
            if answer in ("п", "p"):
                raise Skip(input("Что именно не получается (одной строкой): ").strip() or "причина не названа")
            if answer.isdigit() and 1 <= int(answer) <= len(options):
                return options[int(answer) - 1][0]

    def text(self, question, default, pattern=r"\S.*"):
        while True:
            answer = input(f"\n{question}: ").strip()
            if re.fullmatch(pattern, answer):
                return answer
            if answer.lower() in ("п", "p"):
                raise Skip("не названо")
            print("Не понял ответ. Повторите или напишите «п».")


class Simulated(Owner):
    """The dry run: every step happens by itself."""

    def done(self, text, simulate):
        self.say(text)
        simulate()

    def choose(self, question, options, default):
        self.say(f"{question} -> {default}")
        return default

    def text(self, question, default, pattern=r"\S.*"):
        self.say(f"{question} -> {default}")
        return default


def system_name():
    system, machine = platform.system(), platform.machine().lower()
    if system == "Darwin" and machine == "arm64":
        return "macos-arm64"
    if system == "Windows" and machine in ("amd64", "x86_64"):
        return "windows11-x64" if sys.getwindowsversion().build >= 22000 else "windows10-x64"
    return f"{system.lower()}-{machine}"


def os_version():
    if sys.platform == "darwin":
        return "macOS " + platform.mac_ver()[0]
    if os.name == "nt":
        return "Windows " + platform.version()
    return f"{platform.system()} {platform.release()}"


def drive_version():
    """The version of Google Drive for desktop, or None."""
    if sys.platform == "darwin":
        plist = Path("/Applications/Google Drive.app/Contents/Info.plist")
        return plistlib.loads(plist.read_bytes()).get("CFBundleShortVersionString") if plist.exists() else None
    if os.name == "nt":
        root = Path(os.environ.get("ProgramFiles", r"C:\Program Files")) / "Google/Drive File Stream"
        versions = [p.name for p in root.glob("*") if re.fullmatch(r"\d+(\.\d+)+", p.name)]
        return max(versions, key=lambda v: [int(x) for x in v.split(".")], default=None)
    return None


def drive_folders():
    names = ("My Drive", "Мой диск")
    home = Path.home()
    found = []
    if sys.platform == "darwin":
        for account in (home / "Library/CloudStorage").glob("GoogleDrive-*"):
            found += [account / name for name in names]
    elif os.name == "nt":
        found += [Path(f"{letter}:/") / name for letter in "DEFGHIJKLMNOPQRSTUVWXYZ" for name in names]
    found += [home / name for name in names]
    return [path for path in found if path.is_dir()]


def keepassxc():
    """The official build that ci/keepassxc pins, unpacked into the kit. Nothing is installed."""
    if found := os.environ.get("KEEPASSXC_CLI"):
        return found
    text = (STORAGE / "ci/keepassxc").read_text(encoding="utf-8")
    version = re.search(r"^version=(.+)$", text, re.M)[1]
    machine = platform.machine().lower().replace("amd64", "x86_64")
    system = {"darwin": "macos", "win32": "windows"}.get(sys.platform, "linux")
    name, total = re.search(rf"^    {system}-{machine}\)\n        name=(\S+)\n        sum=(\w+) ;;",
                            text, re.M).groups()
    name = name.replace("$version", version)
    root = KIT / "keepassxc"
    root.mkdir(exist_ok=True)
    archive = root / name
    if not archive.exists() or digest(archive) != total:
        url = f"https://github.com/keepassxreboot/keepassxc/releases/download/{version}/{name}"
        print(f"Скачиваю KeePassXC {version} с официальной страницы выпуска…", flush=True)
        subprocess.run(["curl", "-fsSL", "--retry", "3", "-o", str(archive), url], check=True)
        if digest(archive) != total:
            archive.unlink()
            raise RuntimeError(f"{name}: контрольная сумма не совпала, файл удалён")
    app = root / "app"
    shutil.rmtree(app, ignore_errors=True)
    app.mkdir()
    if system == "linux":
        archive.chmod(0o755)
        subprocess.run([str(archive), "--appimage-extract"], cwd=app, check=True, stdout=subprocess.DEVNULL)
        return str(app / "squashfs-root/usr/bin/keepassxc-cli")
    if system == "macos":
        volume = app / "volume"
        volume.mkdir()
        subprocess.run(["hdiutil", "attach", "-quiet", "-nobrowse", "-readonly", "-mountpoint",
                        str(volume), str(archive)], check=True)
        try:
            shutil.copytree(volume / "KeePassXC.app", app / "KeePassXC.app", symlinks=True)
        finally:
            subprocess.run(["hdiutil", "detach", "-quiet", str(volume)], check=True)
        return str(app / "KeePassXC.app/Contents/MacOS/keepassxc-cli")
    with zipfile.ZipFile(archive) as packed:
        packed.extractall(app)
    return str(app / f"KeePassXC-{version}-x64/keepassxc-cli.exe")


class Run:
    def __init__(self, owner, name, results, dry, quick):
        self.owner, self.platform, self.dry, self.quick = owner, name, dry, quick
        self.results = results
        for folder in ("files", "logs"):
            (results / folder).mkdir(parents=True, exist_ok=True)
        self.path = results / "state.json"
        kit = json.loads((KIT / "kit.json").read_text(encoding="utf-8"))
        self.state = (json.loads(self.path.read_text(encoding="utf-8")) if self.path.exists() else
                      {"format": 1, "platform": name, "dry_run": dry, "commit": kit["commit"], "steps": {}})
        if self.state["commit"] != kit["commit"]:
            raise SystemExit("Результаты в этой папке от другой сборки. Удалите папку results и начните заново.")
        self.secrets = [str(Path.home())]
        self.drive = None

    # Records.

    def clean(self, text):
        """Nothing of this person or computer leaves in a log."""
        for secret in sorted(self.secrets, key=len, reverse=True):
            for form in (secret, secret.replace("\\", "/"), secret.replace("\\", "\\\\")):
                text = text.replace(form, "<folder>")
        user = os.environ.get("USER") or os.environ.get("USERNAME") or ""
        if len(user) > 2:
            text = re.sub(rf"(?<![A-Za-z]){re.escape(user)}(?![A-Za-z])", "<user>", text)
        return re.sub(r"[\w.+-]+@[\w-]+\.[\w.-]+", "<email>", text)

    def log(self, name, text):
        with open(self.results / "logs" / f"{name}.txt", "a", encoding="utf-8") as output:
            output.write(self.clean(text).rstrip("\n") + "\n")

    def keep(self, name, source):
        shutil.copyfile(source, self.results / "files" / name)
        return name

    def save(self):
        self.path.write_text(self.clean(json.dumps(self.state, ensure_ascii=False, indent=1)), encoding="utf-8")

    def step(self, key, action):
        """Run a step once. A step that is done stays done when the run is started again."""
        if self.state["steps"].get(key, {}).get("status") == "done":
            print(f"Шаг {key} уже пройден.")
            return
        print(f"\n===== {key}  ({strftime('%H:%M')})", flush=True)
        try:
            record = {**action(), "status": "done"}
        except Skip as reason:
            record = {"status": "skipped", "reason": str(reason)}
        except KeyboardInterrupt:
            raise
        except Exception as error:
            status = "refused" if isinstance(error, Refusal) else "failed"
            record = {"status": status, "reason": f"{type(error).__name__}: {error}"[:400]}
            self.log(key.replace(":", "-"), record["reason"])
            print("Шаг не получился, записываю это и иду дальше:", record["reason"])
        self.state["steps"][key] = json.loads(self.clean(json.dumps(record, ensure_ascii=False)))
        self.save()

    # Programs.

    def program(self, log, command, *, cwd=STORAGE, env=None, data=b"", timeout=3600, show=False):
        environment = os.environ | {"PYTHON": sys.executable, "PYTHONUTF8": "1"} | (env or {})
        result = subprocess.run([str(part) for part in command], cwd=cwd, env=environment, input=data,
                                stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=timeout)
        text = result.stdout.decode("utf-8", errors="replace")
        self.log(log, f"$ {' '.join(map(str, command))}\n{text}\nexit {result.returncode}")
        if show:
            print(self.clean(text.strip()))
        return result.returncode, text

    def chain(self, log, file, command, *arguments, rest=b""):
        state = KIT / "work/state" / file.stem
        state.parent.mkdir(parents=True, exist_ok=True)
        return self.program(log, [BUILD / f"pepper-vault-chain{EXE}", command, "--state", state, "--file", file,
                                  *arguments], data=PASSWORD.encode() + b"\n" + rest,
                            env={"PEPPER_VAULT_GUARD": str(STORAGE / "compat/guard.py")}, timeout=600)

    def must(self, log, file, command, *arguments, rest=b""):
        code, text = self.chain(log, file, command, *arguments, rest=rest)
        if code:
            raise Refusal(f"{command}: {text.strip()[-300:]}")
        return text.splitlines()

    def set_field(self, log, file, field, value):
        self.must(log, file, "set", "--entry", ENTRY, "--field", field, rest=value.encode())

    def accept(self, log, file):
        """The way of the owner after a foreign edit: blocked, compared, accepted."""
        _, status = self.chain(log, file, "status")
        blocked = "blocked" in status
        self.must(log, file, "compare", "accepted", "live")
        self.must(log, file, "reconcile", "--accept", digest(file))
        return blocked

    def client_edit(self, file, *arguments):
        """KeePassXC as the other program of the dry run."""
        code, text = self.program("simulated-phone", [keepassxc(), "edit", "-q", *arguments, file, "marker-title"],
                                  env={"QT_QPA_PLATFORM": "offscreen"}, data=PASSWORD.encode() + b"\n")
        if code:
            raise RuntimeError(f"KeePassXC: {text[-300:]}")

    # Automatic trials.

    def automatic(self, name):
        probe = str(BUILD / f"pepper-vault-storage{EXE}")
        log = f"auto-{name}"
        (self.results / "logs" / f"{log}.txt").unlink(missing_ok=True)
        environment = {"KDBX_PROBE": probe}
        parts = {}
        if name in PYTHON_TESTS:
            # One process per module: one that cannot run on this system says so by name.
            for module in PYTHON_TESTS[name]:
                command = [sys.executable, "-B", "-m", "unittest", "-v", module]
                if module == "test_release" and sys.platform != "linux":
                    command = [sys.executable, "-B", STORAGE / "device/run.py", "--portable-release"]
                    self.log(log, f"NOT RUN: {module}.{LINUX_TEST}, it needs Linux")
                # The dry run of CI is short of time: its slowest module runs there only on request.
                if module == "test_edit" and self.quick:
                    self.log(log, f"NOT RUN: {module}, shortened dry run")
                    continue
                code, _ = self.program(log, command, cwd=STORAGE / "compat", env=environment)
                parts[module] = code
        if name == "hostile-input":
            code, _ = self.program(log, [sys.executable, "-B", STORAGE / "device/run.py", "--hostile"],
                                   env=environment)
            parts["guard-refusals"] = code
        if name == "durable-write":
            volume = self.small_volume(environment)
            try:
                code, text = self.program(log, [TESTS / f"durable{EXE}", "--nocapture"], cwd=STORAGE / "durable",
                                          env=environment)
                parts["durable"] = code
            finally:
                if volume:
                    subprocess.run(["hdiutil", "detach", "-quiet", volume])
        if name == "save-chain":
            for test in ("chain-unit", "chain"):
                code, _ = self.program(log, [TESTS / f"{test}{EXE}"], env=environment)
                parts[test] = code
        if name == "keepassxc-roundtrip":
            jobs = ["v41", "keepassxc", "merge"] if self.quick else []
            code, text = self.program(log, [sys.executable, "-B", STORAGE / "compat/client_trial.py", *jobs],
                                      env=environment | {"KEEPASSXC_CLI": keepassxc(), "STORAGE_BUILD": str(BUILD)})
            parts["client-trial"] = code
        text = (self.results / "logs" / f"{log}.txt").read_text(encoding="utf-8")
        print("Итог:", ", ".join(f"{part} {'пройдено' if not code else 'НЕ пройдено'}" for part, code in parts.items()))
        return {"parts": parts, "not_run": sorted(set(re.findall(r"NOT RUN: ([^\n]+)", text))),
                "quick": self.quick}

    def small_volume(self, environment):
        """A disk of 32 MiB for the full-disk tests. Only macOS makes one without administrator rights."""
        if sys.platform != "darwin":
            return None
        root = Path(tempfile.mkdtemp(prefix="pv-small-"))
        mount = root / "volume"
        mount.mkdir()
        made = subprocess.run(["hdiutil", "create", "-quiet", "-size", "32m", "-fs", "APFS", "-volname", "pvsmall",
                               str(root / "small.dmg")]).returncode == 0 and subprocess.run(
            ["hdiutil", "attach", "-quiet", "-nobrowse", "-mountpoint", str(mount), str(root / "small.dmg")]
        ).returncode == 0
        if not made:
            return None
        environment["DURABLE_SMALL_DIR"] = str(mount)
        return str(mount)

    # Google Drive on this computer.

    def find_drive(self):
        if self.dry:
            self.drive = KIT / "work/dry-drive"
        else:
            found = drive_folders()
            if len(found) == 1 and self.owner.choose(
                    f"Нашёл папку Google Drive:\n  {found[0]}\nЭто она?", [("yes", "да"), ("no", "нет")],
                    "yes") == "yes":
                self.drive = found[0]
            else:
                while self.drive is None:
                    text = self.owner.text("Откройте папку Google Drive в проводнике, перетащите её в это окно "
                                           "и нажмите Enter", "")
                    path = Path(text.strip().strip("\"'").replace("\\ ", " ") if os.name != "nt"
                                else text.strip().strip("\"'"))
                    if path.is_dir():
                        self.drive = path
                    else:
                        print("Такой папки нет.")
        self.secrets.append(str(self.drive))
        self.folder = self.drive / f"pv-device-{self.platform}"
        self.folder.mkdir(parents=True, exist_ok=True)

    def database(self, name):
        """A new synthetic database on the drive, accepted as revision 1."""
        import generate
        file = self.folder / f"{name}-{self.platform}.kdbx"
        if file.exists():
            file.unlink()
        shutil.rmtree(KIT / "work/state" / file.stem, ignore_errors=True)
        file.write_bytes(generate.create("v41", PASSWORD.encode()))
        self.must(name, file, "init")
        return file

    def replace(self):
        """device-check.md, steps 1 to 3."""
        file = self.folder / "pv-trial.bin"
        file.unlink(missing_ok=True)
        private = KIT / "work/private"
        shutil.rmtree(private, ignore_errors=True)
        code, text = self.program("drive-replace", [BUILD / f"pepper-vault-durable{EXE}", "trial", file, private],
                                  show=True)
        self.owner.done("Подождите, пока значок Google Drive покажет, что всё синхронизировано.", lambda: None)
        extra = sorted(p.name for p in self.folder.iterdir()
                       if p.name.startswith(".pv-") or p.name.startswith("pv-trial") and p.name != file.name)
        web = self.owner.choose(
            f"Откройте drive.google.com в браузере, папку pv-device-{self.platform}. Что там рядом с pv-trial.bin?",
            [("one", "только один pv-trial.bin, копий и лишних файлов нет"),
             ("copies", "есть копии, конфликтные или лишние файлы")], "one")
        return {"trial_exit": code, "passed": "PASS 20 replacements" in text, "extra": extra, "web": web}

    def inspect(self, log, file):
        code, text = self.program(log, [BUILD / f"pepper-vault-durable{EXE}", "inspect", file], show=True)
        found = re.search(r"evicted=(\w+) flags=(\w+)", text)
        return {"evicted": found[1], "flags": found[2]} if found else {"error": text.strip()[-200:]}

    def evicted(self):
        """device-check.md, steps 4 to 6, and our command on a file that is only in the cloud."""
        file = self.database("evicted")
        self.owner.done("Подождите синхронизацию (значок Google Drive).", lambda: None)
        before = self.inspect("drive-evicted", file)
        how = ("В Finder нажмите на файле правой кнопкой и выберите «Remove Download» / «Удалить загруженную копию»"
               if sys.platform == "darwin" else
               "В Проводнике нажмите на файле правой кнопкой: «Доступ офлайн» -> «Только онлайн» / «Освободить место»")
        choice = self.owner.choose(
            f"Выгрузите файл {file.name} из компьютера в облако:\n  {how}.\nПолучилось?",
            [("yes", "да, выгрузил"), ("no", "такой команды нет (напишите это, это тоже результат)")], "no")
        if choice == "no":
            return {"before": before, "can_evict": False}
        self.owner.done("Отключите интернет (выключите Wi-Fi). Не открывайте файл и не смотрите его в Finder.",
                        lambda: None)
        offline = self.inspect("drive-evicted", file)
        code, text = self.chain("drive-evicted", file, "verify")
        after = self.inspect("drive-evicted", file)
        self.owner.done("Включите интернет обратно.", lambda: None)
        return {"before": before, "can_evict": True, "offline": offline, "after_command": after,
                "command_exit": code, "command": text.strip().splitlines()[-1][:200] if text.strip() else ""}

    def edit(self):
        """A change on this computer, a restart of the drive program, a new reading."""
        file = self.database("edit")
        before = self.keep("edit-before.kdbx", file)
        self.set_field("drive-edit", file, "UserName", "computer-edit")
        self.owner.done("Подождите синхронизацию. Потом закройте Google Drive (значок -> Настройки -> Выйти) "
                        "и запустите его снова. Дождитесь, пока он синхронизируется.", lambda: None)
        ready = "state ready" in self.chain("drive-edit", file, "status")[1]
        value = self.chain("drive-edit", file, "read", "--entry", ENTRY, "--field", "UserName")[1]
        after = self.keep("edit-after.kdbx", file)
        code, _ = self.program("drive-edit", [keepassxc(), "export", "-q", "-f", "xml", file],
                               env={"QT_QPA_PLATFORM": "offscreen"}, data=PASSWORD.encode() + b"\n")
        return {"before": before, "after": after, "ready": ready, "value": value.strip(), "keepassxc_reads": code == 0}

    def old_copy(self):
        """An earlier true version comes back in place of the newer one."""
        file = self.database("oldcopy")
        old = file.read_bytes()
        self.set_field("drive-oldcopy", file, "UserName", "computer-edit")
        self.owner.done("Подождите синхронизацию.", lambda: None)
        file.write_bytes(old)
        code, status = self.chain("drive-oldcopy", file, "status")
        written, _ = self.chain("drive-oldcopy", file, "set", "--entry", ENTRY, "--field", "URL",
                                rest=b"urn:marker:late")
        return {"status_exit": code, "blocked": "blocked" in status, "write_refused": written != 0,
                "untouched": file.read_bytes() == old}

    # The phone.

    def phone_versions(self):
        return {
            "model": self.owner.text("Модель телефона (Настройки -> О телефоне), например Pixel 8", "dry-phone"),
            "android": self.owner.text("Версия Android (там же)", "0", r"[\d][\w. ]*"),
            "keepassdx": self.owner.text(
                "Версия KeePassDX (долгое нажатие на значок -> «О приложении», внизу «версия»)", "0", r"\d[\w.\- ]*"),
            "drive": self.owner.text(
                "Версия приложения Google Drive на телефоне (так же)", "0", r"\d[\w.\- ]*")}

    def wait_change(self, file, old, what, simulate):
        """The owner does something on the phone, and the change arrives here."""
        self.owner.done(what, simulate)
        while digest(file) == old:
            self.owner.done("Изменение ещё не пришло на компьютер. Откройте Google Drive на телефоне, дождитесь "
                            "загрузки, подождите минуту. Если так и не приходит, напишите «п».",
                            lambda: (_ for _ in ()).throw(RuntimeError("no change arrived")))

    def phone_edit(self):
        file = self.database("phone")
        before = self.keep("phone-before.kdbx", file)
        self.wait_change(
            file, digest(file),
            f"ТЕЛЕФОН. Приложение KeePassDX -> «Открыть существующую базу» -> Google Drive -> папка\n"
            f"pv-device-{self.platform} -> {file.name}. Пароль: {PASSWORD}\n"
            "Откройте запись marker-title, в поле «Имя пользователя» напишите  phone-edit  и сохраните.\n"
            "Затем закройте базу и смахните KeePassDX из списка запущенных приложений.",
            lambda: self.client_edit(file, "-u", "phone-edit"))
        after = self.keep("phone-after.kdbx", file)
        reread = self.owner.choose(
            "ТЕЛЕФОН. Снова запустите KeePassDX, откройте эту же базу. Что в «Имя пользователя»?",
            [("new", "phone-edit (моя правка на месте)"), ("old", "старое значение"),
             ("error", "база не открывается")], "new")
        try:
            blocked = self.accept("phone-edit", file)
            self.set_field("phone-edit", file, "URL", "urn:marker:from-computer")
        except Refusal as refusal:
            # The file of the phone is the result: keep it and say what was refused.
            return {"before": before, "after": after, "reread": reread, "computer_refused": str(refusal)[:300]}
        seen = self.owner.choose(
            "Подождите полминуты. ТЕЛЕФОН: закройте базу и откройте снова. Что в поле «URL» той же записи?",
            [("new", "urn:marker:from-computer (правка компьютера видна)"), ("old", "старое значение"),
             ("error", "база не открывается")], "new")
        return {"before": before, "after": after, "reread": reread, "computer_blocked": blocked,
                "phone_sees_computer": seen}

    def phone_offline(self):
        file = self.database("offline")
        self.owner.done(
            f"ТЕЛЕФОН. В приложении Google Drive найдите {file.name} (папка pv-device-{self.platform}), "
            "меню ⋮ -> «Открыть доступ офлайн».\nОткройте эту базу в KeePassDX (пароль тот же) и закройте. "
            "Затем включите на телефоне режим «В самолёте».", lambda: None)
        computer = "urn:marker:offline-computer"
        start = digest(file)
        offline = self.owner.choose(
            "ТЕЛЕФОН (всё ещё в самолёте). Откройте базу, в записи marker-title напишите в поле «Заметки» (в самое "
            "начало)  offline-phone  , сохраните и закройте KeePassDX. Что получилось?",
            [("saved", "сохранилось без ошибки"), ("error", "приложение показало ошибку и не сохранило")], "saved")
        self.set_field("phone-offline", file, "URL", computer)
        computer_copy = self.keep("offline-computer.kdbx", file)
        ours = digest(file)

        def online():
            if offline == "saved":
                self.client_edit(file, "--notes", "offline-phone")

        self.owner.done("Подождите полминуты, чтобы компьютер загрузил свою версию. Потом ТЕЛЕФОН: выключите режим "
                        "«В самолёте», откройте Google Drive и KeePassDX, подождите 2–3 минуты.", online)
        self.owner.done("Подождите, пока значок Google Drive на компьютере покажет, что всё синхронизировано.",
                        lambda: None)
        if offline == "saved" and digest(file) == ours:
            # A slow upload of the phone would look like a lost edit.
            self.owner.done("Файл на компьютере ещё не изменился. Убедитесь, что на телефоне Google Drive всё "
                            "загрузил, и подождите ещё 5 минут. Потом нажмите Enter в любом случае.", lambda: None)
        stem = file.stem
        found = sorted(p for p in self.folder.iterdir() if p.is_file() and p.name.startswith(stem))
        copies = [self.keep(f"offline-found-{index}.kdbx", p) for index, p in enumerate(found)]
        _, status = self.chain("phone-offline", file, "status")
        return {"phone_saved": offline == "saved", "computer": computer_copy, "found": copies,
                "found_names": [p.name for p in found], "changed": digest(file) != ours and digest(file) != start,
                "chain_status": status.strip().splitlines()[:6]}

    def phone_old_copy(self):
        file = self.database("phoneold")
        old = file.read_bytes()
        self.set_field("phone-oldcopy", file, "UserName", "computer-new")
        self.owner.done(f"Подождите синхронизацию. ТЕЛЕФОН: откройте {file.name} в KeePassDX. "
                        "В «Имя пользователя» должно быть computer-new. Закройте базу.", lambda: None)
        file.write_bytes(old)
        seen = self.owner.choose(
            "Компьютер вернул старую копию файла. Подождите полминуты и откройте базу на телефоне снова. "
            "Что в «Имя пользователя»? Заметил ли телефон, что вернулась старая версия?",
            [("old-silent", "старое значение, без предупреждения"), ("old-warned", "старое значение и предупреждение"),
             ("new", "computer-new (новое значение)"), ("error", "база не открывается")], "old-silent")
        code, status = self.chain("phone-oldcopy", file, "status")
        return {"phone": seen, "computer_blocked": "blocked" in status}

    def phone_evicted(self):
        file = self.database("phonecloud")
        self.owner.done(
            "Подождите синхронизацию. ТЕЛЕФОН: в Google Drive у этого файла НЕ включайте доступ офлайн. "
            "Затем в настройках Google Drive нажмите «Очистить кэш» и включите режим «В самолёте».\n"
            f"Файл: {file.name}", lambda: None)
        seen = self.owner.choose(
            "ТЕЛЕФОН. Откройте эту базу в KeePassDX (пароль тот же). Что произошло?",
            [("error", "ошибка: файл недоступен"), ("opened", "база открылась"),
             ("empty", "открылась пустая или повреждённая база")], "error")
        self.owner.done("ТЕЛЕФОН: выключите режим «В самолёте».", lambda: None)
        return {"phone": seen}

    def phone_open_time(self):
        file = self.database("phonetime")
        self.owner.done(
            f"ТЕЛЕФОН: в Google Drive откройте доступ офлайн для {file.name}. Возьмите секундомер (на другом "
            "устройстве). Три раза: закройте KeePassDX полностью, откройте базу, введите пароль и засеките время "
            "от нажатия «Открыть» до появления списка записей.", lambda: None)
        times = [float(self.owner.text(f"Секунды, попытка {number} из 3 (например 1.4)", "1",
                                       r"\d+([.,]\d+)?").replace(",", ".")) for number in (1, 2, 3)]
        return {"seconds": times, "profile": "Argon2id M=64 MiB I=3 P=4"}

    # The whole run.

    def computer(self, phone):
        self.step("env", lambda: {"os": os_version(), "python": platform.python_version(),
                                  "drive": drive_version() or ("dry-run" if self.dry else "not-found")})
        self.owner.say("Часть 1. Автоматические испытания. Ничего делать не нужно, не закрывайте окно.")
        for name in AUTOMATIC:
            self.step(f"auto:{name}", lambda name=name: self.automatic(name))
        self.owner.say("Часть 2. Google Drive на этом компьютере.")
        self.find_drive()
        for key, action in (("drive:replace", self.replace), ("drive:edit", self.edit),
                            ("drive:old-copy", self.old_copy), ("drive:evicted", self.evicted)):
            self.step(key, action)
        if phone is None:
            phone = self.owner.choose("Часть 3. Проходить шаги с телефоном Android на этом компьютере? (Достаточно "
                                      "один раз, на любом из двух компьютеров.)",
                                      [(True, "да"), (False, "нет")], True)
        if phone:
            self.step("phone:versions", self.phone_versions)
            for key, action in (("phone:edit", self.phone_edit), ("phone:offline", self.phone_offline),
                                ("phone:old-copy", self.phone_old_copy), ("phone:evicted", self.phone_evicted),
                                ("phone:open-time", self.phone_open_time)):
                self.step(key, action)
        return self.package()

    def package(self):
        archive = self.results.parent / f"pv-results-{self.platform}.zip"
        state = json.loads(self.path.read_text(encoding="utf-8"))
        files = {f"{folder}/{p.name}": digest(p) for folder in ("files", "logs")
                 for p in sorted((self.results / folder).iterdir())}
        state["files"] = files
        with zipfile.ZipFile(archive, "w", zipfile.ZIP_DEFLATED) as packed:
            packed.writestr("run.json", json.dumps(state, ensure_ascii=False, indent=1))
            for name in files:
                packed.write(self.results / name, name)
        return archive


def hostile():
    """The guard refuses every hostile or oversized fixture, and leaves the input alone."""
    from adapter import Adapter
    import corpus
    failed = 0
    for case in HOSTILE:
        data, password, keyfile = corpus.fixture(case)
        before = sha256(data).digest()
        guard = Adapter("openvireo")
        try:
            guard.open(data, password, keyfile)
            verdict = f"read-only {guard.read_only_reason}" if guard.read_only_reason else "ACCEPTED"
            guard.close()
        except ValueError as error:
            verdict = f"refused {error}"
        ok = verdict != "ACCEPTED" and sha256(data).digest() == before
        failed += not ok
        print(f"{case:16}{'ok' if ok else 'NOT REFUSED'}  {verdict}")
    return 1 if failed else 0


def portable_release():
    """test_release without the test of the Linux worker, which the module imports."""
    import types
    import unittest
    if sys.platform != "linux":
        # Windows lacks what worker.py imports. Only the left out test calls it.
        sys.modules.setdefault("worker", types.ModuleType("worker"))
    import test_release
    loader = unittest.TestLoader()
    suite = unittest.TestSuite(
        test_release.Release(name) for name in loader.getTestCaseNames(test_release.Release) if name != LINUX_TEST)
    return 0 if unittest.TextTestRunner(verbosity=2).run(suite).wasSuccessful() else 1


def cleanup(run):
    if run.owner.choose(f"Удалить тестовую папку pv-device-{run.platform} из Google Drive? "
                        "(Результаты уже сохранены на компьютере.)", [("yes", "да, удалить"), ("no", "нет")],
                        "yes") == "yes":
        shutil.rmtree(run.folder, ignore_errors=True)
    shutil.rmtree(KIT / "work", ignore_errors=True)
    shutil.rmtree(KIT / "keepassxc", ignore_errors=True)


def main():
    for stream in (sys.stdout, sys.stderr):
        stream.reconfigure(encoding="utf-8", errors="replace")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--self-test", action="store_true")
    parser.add_argument("--quick", action="store_true", help="shorter KeePassXC exchange, dry run only")
    parser.add_argument("--no-phone", action="store_true")
    parser.add_argument("--hostile", action="store_true", help=argparse.SUPPRESS)
    parser.add_argument("--portable-release", action="store_true", help=argparse.SUPPRESS)
    arguments = parser.parse_args()
    if arguments.hostile:
        return hostile()
    if arguments.portable_release:
        return portable_release()
    name = system_name()
    if arguments.self_test:
        name = f"dry-{name}"
    elif name not in ("macos-arm64", "windows11-x64"):
        raise SystemExit(f"Этот прогон рассчитан на Mac с Apple silicon и Windows 11 x64, а здесь {name}.")
    elif arguments.quick:
        parser.error("--quick is for the dry run")
    owner = Simulated() if arguments.self_test else Owner()
    run = Run(owner, name, KIT / "results" / name, arguments.self_test, arguments.quick)
    archive = run.computer(False if arguments.no_phone else None)
    cleanup(run)
    owner.say(f"ГОТОВО. Пришлите координатору этот файл:\n  {archive}")
    failed = {key: step["reason"] for key, step in run.state["steps"].items()
              if step["status"] in ("failed", "refused")}
    if failed:
        owner.say("Не получились шаги: " + ", ".join(failed) + ". Это тоже результат, присылайте файл как есть.")
    # A dry run must notice a step that broke. A real run records it and goes on.
    if arguments.self_test:
        automatic = {key: step["parts"] for key, step in run.state["steps"].items()
                     if key.startswith("auto:") and step["status"] == "done"}
        print("self-test:", json.dumps({"failed_steps": failed, "automatic": automatic}, ensure_ascii=False))
        # CI keeps only what is printed.
        for key, parts in automatic.items():
            if any(code not in (0, "unavailable") for code in parts.values()):
                log = run.results / "logs" / f"{key.replace(':', '-')}.txt"
                print(f"--- {key}\n" + log.read_text(encoding="utf-8")[-6000:])
        broken = [key for key, parts in automatic.items() if any(code not in (0, "unavailable")
                                                                  for code in parts.values())]
        return 1 if failed or broken else 0
    return 0


if __name__ == "__main__":
    sys.exit(main())
