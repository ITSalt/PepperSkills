"""The run on a computer of the owner: automatic trials, then Google Drive and a phone.

    pv.sh        on macOS, pv.cmd on Windows, from the kit that CI built
    pv.sh --cleanup    afterwards: remove what the run wrote on the drive

It records what happened and keeps the files. It does not decide: intake.py
reads the package that this writes and decides. Invented data only, and only
what this run made is ever changed or removed: see owned.py.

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
import subprocess
import sys
from time import strftime
import zipfile

STORAGE = Path(__file__).resolve().parents[1]
# The kit mirrors the product: scripts/ next to prototypes/, as the tests expect.
KIT = STORAGE.parents[1]
sys.path.insert(0, str(STORAGE / "compat"))
sys.path.insert(0, str(STORAGE / "device"))
EXE = ".exe" if os.name == "nt" else ""
BUILD = STORAGE / "target/debug"
TESTS = STORAGE / "target/tests"
PROBE = BUILD / f"pepper-vault-storage{EXE}"
# Before primitives.py and adapter.py are imported: they read it once. The probe
# of the kit replaces whatever the computer had set.
if PROBE.exists():
    os.environ["KDBX_PROBE"] = str(PROBE)
else:
    os.environ.setdefault("KDBX_PROBE", str(PROBE))

import owned
from owned import ENTRY, HOSTILE, PASSWORD, digest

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
DRIVE_STEPS = ("drive:replace", "drive:edit", "drive:old-copy", "drive:evicted")
PHONE_STEPS = ("phone:versions", "phone:edit", "phone:offline", "phone:old-copy", "phone:evicted",
               "phone:open-time")
# Set on the computer of the owner for other reasons, they would change what the
# kit runs. The dry run of CI keeps the volume and KeePassXC that CI prepared.
DROPPED = ("KEEPASSXC_CLI", "KDBX_PROBE", "PEPPER_VAULT_GUARD", "DURABLE_SMALL_DIR", "DURABLE_CHILD",
           "DURABLE_DIR", "DURABLE_STEP", "PYTHONPATH", "PYTHONHOME", "PYTHONSTARTUP", "STORAGE_BUILD",
           "CLIENT_WORKERS", "PV_STORAGE_DIR", "PV_CHAIN", "PV_PROBE")
ONLINE = {"computer": "Включите на этом компьютере интернет обратно (Wi-Fi).",
          "phone": "ТЕЛЕФОН: выключите режим «В самолёте»."}


class Refusal(RuntimeError):
    """Our command said no. A result about the file or the drive, not a broken step."""


class Skip(Exception):
    """The owner cannot do this step. The reason becomes BLOCKED."""


class Owner:
    """The person at the keyboard. «п» is an answer to every question."""

    def ask(self, prompt):
        try:
            return input(prompt).strip()
        except EOFError:
            raise KeyboardInterrupt from None

    def say(self, text):
        print("\n" + text, flush=True)

    def refusal(self, answer):
        if answer.lower() in ("п", "p"):
            raise Skip(self.ask("Что именно не получается (одной строкой): ") or "причина не названа")

    def done(self, text, simulate):
        self.say(text)
        self.refusal(self.ask("Сделали? Нажмите Enter. Не получается: напишите «п» и Enter: "))

    def wait(self, text, simulate=None):
        """Something that has to happen in any case. Every answer goes on."""
        self.say(text)
        self.ask("Нажмите Enter, когда сделаете: ")

    def choose(self, question, options, default):
        self.say(question)
        for number, (_, label) in enumerate(options, 1):
            print(f"  {number}. {label}")
        while True:
            answer = self.ask("Номер ответа («п», если не получается): ")
            self.refusal(answer)
            if answer.isdigit() and 1 <= int(answer) <= len(options):
                return options[int(answer) - 1][0]

    def text(self, question, default, pattern=r"\S.*"):
        while True:
            answer = self.ask(f"\n{question} («п», если не получается): ")
            self.refusal(answer)
            if re.fullmatch(pattern, answer):
                return answer
            print("Не понял ответ. Повторите или напишите «п».")


class Simulated(Owner):
    """The dry run: every step happens by itself."""

    def done(self, text, simulate):
        self.say(text)
        simulate()

    def wait(self, text, simulate=None):
        self.say(text)
        if simulate:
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
    try:
        if sys.platform == "darwin":
            plist = Path("/Applications/Google Drive.app/Contents/Info.plist")
            return plistlib.loads(plist.read_bytes()).get("CFBundleShortVersionString")
        if os.name == "nt":
            root = Path(os.environ.get("ProgramFiles", r"C:\Program Files")) / "Google/Drive File Stream"
            versions = [p.name for p in root.glob("*") if re.fullmatch(r"\d+(\.\d+)+", p.name)]
            return max(versions, key=lambda v: [int(x) for x in v.split(".")], default=None)
    except (OSError, ValueError, plistlib.InvalidFileException):
        pass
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


def unpack_keepassxc(root):
    """Fetch the build that ci/keepassxc pins into root and unpack it anew. Nothing is installed."""
    text = (STORAGE / "ci/keepassxc").read_text(encoding="utf-8")
    version = re.search(r"^version=(.+)$", text, re.M)[1]
    machine = platform.machine().lower().replace("amd64", "x86_64")
    system = {"darwin": "macos", "win32": "windows"}.get(sys.platform, "linux")
    name, total = re.search(rf"^    {system}-{machine}\)\n        name=(\S+)\n        sum=(\w+) ;;",
                            text, re.M).groups()
    name = name.replace("$version", version)
    archive = next((path for path in sorted(root.iterdir()) if owned.plain(path) and digest(path) == total), None)
    if archive is None:
        archive = owned.free_name(root, name)
        url = f"https://github.com/keepassxreboot/keepassxc/releases/download/{version}/{name}"
        print(f"Скачиваю KeePassXC {version} с официальной страницы выпуска…", flush=True)
        subprocess.run(["curl", "-fsSL", "--retry", "3", "-o", str(archive), url], check=True)
        if digest(archive) != total:
            archive.unlink()
            raise RuntimeError(f"{name}: контрольная сумма не совпала, скачанный файл удалён")
    app = Path(owned.new_directory(root, "app")["path"])
    if system == "linux":
        archive.chmod(0o755)
        subprocess.run([str(archive), "--appimage-extract"], cwd=app, check=True, stdout=subprocess.DEVNULL)
        return str(app / "squashfs-root/usr/bin/keepassxc-cli"), version
    if system == "macos":
        volume = app / "volume"
        volume.mkdir()
        subprocess.run(["hdiutil", "attach", "-quiet", "-nobrowse", "-readonly", "-mountpoint",
                        str(volume), str(archive)], check=True)
        try:
            subprocess.run(["cp", "-R", str(volume / "KeePassXC.app"), str(app)], check=True)
        finally:
            subprocess.run(["hdiutil", "detach", "-quiet", str(volume)], check=True)
        return str(app / "KeePassXC.app/Contents/MacOS/keepassxc-cli"), version
    with zipfile.ZipFile(archive) as packed:
        packed.extractall(app)
    return str(app / f"KeePassXC-{version}-x64/keepassxc-cli.exe"), version


def counted(part, text):
    """How much of a part ran, from what it printed."""
    ran = sum(map(int, re.findall(r"^Ran (\d+) tests? in", text, re.M)))
    ran += sum(map(int, re.findall(r"^test result: ok\. (\d+) passed", text, re.M)))
    if part == "guard-refusals":
        ran = len(re.findall(r"^\S+ +ok  ", text, re.M))
    if part == "client-trial":
        ran = len(re.findall(r"^\S+ +(?:writable|read-only|refused)\b", text, re.M))
    return {"ran": ran, "skipped": sum(map(int, re.findall(r"^OK \(.*skipped=(\d+)", text, re.M)))}


class Run:
    def __init__(self, owner, name, dry=False, quick=False, drive=None, die_at=None, stop_at=None):
        self.owner, self.platform, self.dry, self.quick = owner, name, dry, quick
        self.dry_drive, self.die_at, self.stop_at = drive, die_at, stop_at
        kit = json.loads((KIT / "kit.json").read_text(encoding="utf-8"))
        same = {"platform": name, "dry_run": dry, "commit": kit["commit"]}
        self.journal = owned.Journal(KIT / "journal.json", {
            "format": 1, **same, "steps": {}, "folders": {}, "left": [], "written": {}, "kept": {},
            "offline": None})
        self.state = self.journal.data
        if any(self.state[key] != value for key, value in same.items()):
            raise SystemExit("В этой папке лежит прогон другой сборки. Распакуйте комплект заново, в новую папку, "
                             "по инструкции. Ничего не удаляйте.")
        self.secrets = [str(Path.home())]
        self.no_drive = None
        self.kpx = None
        self.states = {}

    # Directories of this run.

    def own(self, key, parent=None):
        """The directory that this run made under this key, or a new one."""
        record = self.state["folders"].get(key)
        if record:
            found = owned.state_of(record)
            if found == "ours":
                return Path(record["path"])
            if found == "foreign":
                raise owned.Foreign(f"Под именем {Path(record['path']).name} теперь ссылка или другой объект. "
                                    "Программа его не трогает. Напишите координатору.")
        record = owned.new_directory(parent or KIT, key)
        self.state["folders"][key] = record
        self.journal.save()
        return Path(record["path"])

    @property
    def results(self):
        return self.own("results")

    @property
    def work(self):
        return self.own("work")

    @property
    def temporary(self):
        return self.own("tmp", self.work)

    def private_directory(self, prefix):
        return Path(owned.new_directory(self.work, prefix)["path"])

    # Records.

    def clean(self, text):
        """Nothing of this person or computer leaves in a log."""
        for secret in sorted(self.secrets, key=len, reverse=True):
            for form in (secret, secret.replace("\\", "/"), secret.replace("\\", "\\\\")):
                text = text.replace(form, "<folder>")
        user = os.environ.get("USER") or os.environ.get("USERNAME") or ""
        if len(user) > 2:
            text = re.sub(rf"(?<![A-Za-z]){re.escape(user)}(?![A-Za-z])", "<user>", text)
        # The name of a conflict copy is whatever stands in the folder.
        text = re.sub(r'conflict-copy "(?:[^"\\]|\\.)*"', "conflict-copy <name>", text)
        return owned.PRIVATE.sub("<private>", text)

    def cleaned(self, value):
        if isinstance(value, str):
            return self.clean(value)
        if isinstance(value, list):
            return [self.cleaned(item) for item in value]
        if isinstance(value, dict):
            return {key: self.cleaned(item) for key, item in value.items()}
        return value

    def fresh_log(self, base):
        for name in owned.free_names(base):
            if f"logs/{name}.txt" not in self.state["kept"] and not os.path.lexists(self.results / f"{name}.txt"):
                return name

    def log(self, name, text):
        """Append to a log that this run wrote itself. Returns the name it has."""
        entry, path = f"logs/{name}.txt", self.results / f"{name}.txt"
        known = self.state["kept"].get(entry)
        if known and owned.plain(path) and digest(path) == known:
            mode = "ab"
        elif not known and not os.path.lexists(path):
            mode = "xb"
        else:
            return self.log(self.fresh_log(name), text)
        with open(path, mode) as output:
            output.write((self.clean(text).rstrip("\n") + "\n").encode("utf-8", errors="replace"))
        self.state["kept"][entry] = digest(path)
        self.journal.save()
        return name

    def keep(self, name, source):
        """Copy a database of the run into the results, if it is one.

        Returns the name of the copy, or why the file is not taken.
        """
        if not owned.plain(source):
            return {"unreadable": "not-a-file"}
        if source.stat().st_size > owned.FILE_LIMIT:
            return {"unreadable": "file-limit"}
        data = source.read_bytes()
        if problem := owned.database_problem(data):
            return {"unreadable": problem}
        path = owned.new_file(self.results, name, data)
        self.state["kept"][f"files/{path.name}"] = sha256(data).hexdigest()
        self.journal.save()
        return path.name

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
        except Exception as error:
            status = "refused" if isinstance(error, Refusal) else "failed"
            record = {"status": status, "reason": f"{type(error).__name__}: {error}"[:400]}
            print("Шаг не получился, записываю это и иду дальше:", record["reason"])
            self.log(key.replace(":", "-"), record["reason"])
        finally:
            # Also after a skipped, broken or interrupted step.
            self.back_online()
        self.state["steps"][key] = self.cleaned(record)
        self.journal.save()

    def skip_steps(self, keys, reason):
        for key in keys:
            if self.state["steps"].get(key, {}).get("status") != "done":
                self.state["steps"][key] = self.cleaned({"status": "skipped", "reason": reason})
        self.journal.save()

    # The network.

    def go_offline(self, device):
        """Noted before the owner is asked: an interrupted run knows that it has to say «switch on»."""
        self.state["offline"] = device
        self.journal.save()

    def back_online(self, more="", simulate=None):
        device = self.state["offline"]
        if not device:
            return
        self.owner.wait(f"{ONLINE[device]}{more}", simulate)
        self.state["offline"] = None
        self.journal.save()

    def interrupt_point(self, key):
        """For the dry run: the window is closed, or Ctrl+C is pressed, at this point."""
        if key == self.die_at:
            print(f"dry run: the process ends inside {key}", flush=True)
            os._exit(99)
        if key == self.stop_at:
            raise KeyboardInterrupt

    # Programs.

    def program(self, log, command, *, cwd=STORAGE, env=None, data=b"", timeout=3600, show=False):
        dropped = [name for name in DROPPED
                   if not (self.dry and name in ("DURABLE_SMALL_DIR", "KEEPASSXC_CLI"))]
        temporary = str(self.temporary)
        environment = {name: value for name, value in os.environ.items() if name not in dropped}
        environment |= {"PYTHON": sys.executable, "PYTHONUTF8": "1", "KDBX_PROBE": os.environ["KDBX_PROBE"],
                        "TMPDIR": temporary, "TEMP": temporary, "TMP": temporary} | (env or {})
        result = subprocess.run([str(part) for part in command], cwd=cwd, env=environment, input=data,
                                stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=timeout)
        text = result.stdout.decode("utf-8", errors="replace")
        self.log(log, f"$ {' '.join(map(str, command))}\n{text}\nexit {result.returncode}")
        if show:
            print(self.clean(text.strip()))
        return result.returncode, text

    def chain(self, log, file, command, *arguments, rest=b""):
        return self.program(log, [BUILD / f"pepper-vault-chain{EXE}", command, "--state", self.states[file],
                                  "--file", file, *arguments], data=PASSWORD.encode() + b"\n" + rest,
                            env={"PEPPER_VAULT_GUARD": str(STORAGE / "compat/guard.py")}, timeout=600)

    def must(self, log, file, command, *arguments, rest=b""):
        code, text = self.chain(log, file, command, *arguments, rest=rest)
        if code:
            raise Refusal(f"{command}: {text.strip()[-300:]}")
        return text.splitlines()

    def status_lines(self, log, file):
        return self.chain(log, file, "status")[1].strip().splitlines()[:8]

    def set_field(self, log, file, field, value):
        self.must(log, file, "set", "--entry", ENTRY, "--field", field, rest=value.encode())

    def accept(self, log, file):
        """The way of the owner after a foreign edit: blocked, compared, accepted."""
        status = self.status_lines(log, file)
        self.must(log, file, "compare", "accepted", "live")
        self.must(log, file, "reconcile", "--accept", digest(file))
        return status

    def keepassxc(self):
        """The command line program of the pinned KeePassXC, checked by this run, and its version."""
        if self.kpx:
            return self.kpx
        given = os.environ.get("KEEPASSXC_CLI") if self.dry else None
        cli, wanted = (given, None) if given else unpack_keepassxc(self.own("keepassxc"))
        found = subprocess.run([cli, "--version"], capture_output=True, check=True,
                               env=os.environ | {"QT_QPA_PLATFORM": "offscreen"}).stdout.decode().strip()
        if wanted and wanted not in found:
            raise RuntimeError(f"ожидался KeePassXC {wanted}, а это {found}")
        self.kpx = cli, found
        return self.kpx

    def client_edit(self, file, *arguments):
        """KeePassXC as the other program of the dry run."""
        code, text = self.program("simulated-phone",
                                  [self.keepassxc()[0], "edit", "-q", *arguments, file, "marker-title"],
                                  env={"QT_QPA_PLATFORM": "offscreen"}, data=PASSWORD.encode() + b"\n")
        if code:
            raise RuntimeError(f"KeePassXC: {text[-300:]}")

    # Automatic trials.

    def automatic(self, name):
        log = self.fresh_log(f"auto-{name}")
        parts, record = {}, {"parts": {}, "quick": self.quick}

        def part(label, command, cwd=STORAGE, **environment):
            code, text = self.program(log, command, cwd=cwd, env=environment)
            parts[label] = {"code": code, **counted(label, text)}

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
                part(module, command, STORAGE / "compat")
        if name == "hostile-input":
            part("guard-refusals", [sys.executable, "-B", STORAGE / "device/run.py", "--hostile"])
        if name == "durable-write":
            environment, volume = self.small_volume()
            try:
                part("durable", [TESTS / f"durable{EXE}", "--nocapture"], STORAGE / "durable", **environment)
            finally:
                if volume:
                    subprocess.run(["hdiutil", "detach", "-quiet", volume])
        if name == "save-chain":
            # The tests were built elsewhere: they are told where the kit is now.
            placed = {"PV_STORAGE_DIR": str(STORAGE), "PV_CHAIN": str(BUILD / f"pepper-vault-chain{EXE}"),
                      "PV_PROBE": str(PROBE)}
            for test in ("chain-unit", "chain"):
                part(test, [TESTS / f"{test}{EXE}"], **placed)
        if name == "keepassxc-roundtrip":
            cli, record["keepassxc"] = self.keepassxc()
            jobs = ["v41", "keepassxc", "merge"] if self.quick else []
            part("client-trial", [sys.executable, "-B", STORAGE / "compat/client_trial.py", *jobs],
                 KEEPASSXC_CLI=cli, STORAGE_BUILD=str(BUILD))
        print("Итог:", ", ".join(f"{label} {'пройдено' if not found['code'] else 'НЕ пройдено'}"
                                 for label, found in parts.items()))
        return record | {"log": log, "parts": parts}

    def small_volume(self):
        """A disk of 32 MiB for the full-disk tests. Only macOS makes one without administrator rights."""
        if sys.platform != "darwin":
            return {}, None
        root = self.private_directory("small")
        mount = root / "volume"
        mount.mkdir()
        image = root / "small.dmg"
        made = subprocess.run(["hdiutil", "create", "-quiet", "-size", "32m", "-fs", "APFS", "-volname", "pvsmall",
                               str(image)]).returncode == 0 and subprocess.run(
            ["hdiutil", "attach", "-quiet", "-nobrowse", "-mountpoint", str(mount), str(image)]).returncode == 0
        return ({"DURABLE_SMALL_DIR": str(mount)}, str(mount)) if made else ({}, None)

    # Google Drive on this computer.

    def find_drive(self):
        if self.dry:
            if self.dry_drive:
                return Path(self.dry_drive)
            return self.own("dry-drive", self.work)
        found = drive_folders()
        if len(found) == 1 and self.owner.choose(f"Нашёл папку Google Drive:\n  {found[0]}\nЭто она?",
                                                 [("yes", "да"), ("no", "нет")], "yes") == "yes":
            return found[0]
        while True:
            text = self.owner.text("Откройте папку Google Drive в проводнике, перетащите её в это окно "
                                   "и нажмите Enter", "").strip().strip("\"'")
            path = Path(text if os.name == "nt" else text.replace("\\ ", " "))
            if path.is_dir():
                return path
            print("Такой папки нет.")

    def leave(self, record):
        """A folder that the run no longer uses. Cleanup still looks at it."""
        self.state["left"].append(record)
        del self.state["folders"]["drive"]
        self.journal.save()

    def folder(self):
        """The folder of this run on the drive."""
        if self.no_drive:
            raise Skip(self.no_drive)
        record = self.state["folders"].get("drive")
        if record:
            self.secrets.append(str(Path(record["path"]).parent))
            found = owned.state_of(record)
            if found == "ours":
                return Path(record["path"])
            self.leave(record)
            if found == "foreign":
                raise owned.Foreign(
                    f"Под именем {Path(record['path']).name} на диске теперь ссылка или другой объект. Программа его "
                    "не трогает и этот шаг останавливает. Запустите программу снова: она сделает новую папку.")
            self.owner.say("Папки прогона на диске больше нет, делаю новую.")
        try:
            drive = self.find_drive()
        except Skip as reason:
            self.no_drive = f"папка Google Drive не названа: {reason}"
            raise Skip(self.no_drive) from None
        self.secrets.append(str(drive))
        record = owned.new_directory(drive, f"pv-device-{self.platform}")
        self.state["folders"]["drive"] = record
        self.state["written"][record["path"]] = []
        self.journal.save()
        self.owner.say(f"Сделал на диске новую папку {Path(record['path']).name}.")
        return Path(record["path"])

    def wrote(self, file):
        """Noted so that cleanup may remove this file, and no other."""
        self.state["written"].setdefault(str(file.parent), []).append(file.name)
        self.journal.save()

    def database(self, name):
        """A new synthetic database on the drive, accepted as revision 1."""
        import generate
        file = owned.new_file(self.folder(), f"{name}-{self.platform}.kdbx",
                              generate.create("v41", PASSWORD.encode()))
        self.wrote(file)
        self.states[file] = self.private_directory(f"state-{name}") / "chain"
        self.must(name, file, "init")
        return file

    def restore(self, file, old, expected):
        """Put an earlier version of a file of this run in the place of the version that the run left."""
        if not owned.plain(file) or digest(file) != expected:
            raise RuntimeError("файл уже не тот, что записала программа: старую копию не кладу")
        file.write_bytes(old)

    def replace(self):
        """device-check.md, steps 1 to 3."""
        folder = self.folder()
        file = owned.free_name(folder, "pv-trial.bin")
        self.wrote(file)
        code, text = self.program("drive-replace", [BUILD / f"pepper-vault-durable{EXE}", "trial", file,
                                                    self.private_directory("private") / "store"], show=True)
        self.owner.done("Подождите, пока значок Google Drive покажет, что всё синхронизировано.", lambda: None)
        known = set(self.state["written"][str(folder)])
        extra = [p for p in folder.iterdir()
                 if p.name.startswith(".pv-") or p.name.startswith("pv-trial") and p.name not in known]
        web = self.owner.choose(
            f"Откройте drive.google.com в браузере, папку {folder.name}. Что там рядом с {file.name}?",
            [("one", f"только один {file.name}, копий и лишних файлов нет"),
             ("copies", "есть копии, конфликтные или лишние файлы")], "one")
        return {"trial_exit": code, "passed": "PASS 20 replacements" in text, "extra": len(extra), "web": web}

    def inspect(self, log, file):
        code, text = self.program(log, [BUILD / f"pepper-vault-durable{EXE}", "inspect", file], show=True)
        found = re.search(r"evicted=(\w+) flags=(\w+)", text)
        return {"evicted": found[1], "flags": found[2]} if found and not code else {"error": text.strip()[-200:]}

    def evicted(self):
        """device-check.md, steps 4 to 6, and our command on a file that is only in the cloud."""
        file = self.database("evicted")
        self.owner.done("Подождите синхронизацию (значок Google Drive).", lambda: None)
        before = self.inspect("drive-evicted", file)
        how = ("В Finder нажмите на файле правой кнопкой и выберите «Remove Download» / «Удалить загруженную копию»"
               if sys.platform == "darwin" else
               "В Проводнике нажмите на файле правой кнопкой: «Доступ офлайн» -> «Только онлайн» / «Освободить место»")
        choice = self.owner.choose(
            f"Выгрузите файл {file.name} (папка {file.parent.name}) из компьютера в облако:\n  {how}.\nПолучилось?",
            [("yes", "да, выгрузил"), ("no", "такой команды нет (напишите это, это тоже результат)")], "no")
        if choice == "no":
            return {"before": before, "can_evict": False}
        self.go_offline("computer")
        self.owner.done("Отключите интернет (выключите Wi-Fi). Не открывайте файл и не смотрите его в Finder.",
                        lambda: None)
        self.interrupt_point("drive:evicted")
        offline = self.inspect("drive-evicted", file)
        code, text = self.chain("drive-evicted", file, "verify")
        after = self.inspect("drive-evicted", file)
        self.back_online()
        return {"before": before, "can_evict": True, "offline": offline, "after_command": after,
                "command_exit": code, "command": text.strip().splitlines()[:6]}

    def edit(self):
        """A change on this computer, a restart of the drive program, a new reading."""
        file = self.database("edit")
        before = self.keep("edit-before.kdbx", file)
        self.set_field("drive-edit", file, "UserName", "computer-edit")
        self.owner.done("Подождите синхронизацию. Потом закройте Google Drive (значок -> Настройки -> Выйти) "
                        "и запустите его снова. Дождитесь, пока он синхронизируется.", lambda: None)
        # A restarted drive program may show the same folder under another file
        # number. The run then writes no more into it and makes a new one.
        record = self.state["folders"].get("drive")
        if record and owned.state_of(record) != "ours":
            self.leave(record)
            self.owner.say("После перезапуска папка прогона выглядит для программы другой. Дальше она делает "
                           "новую, а эту больше не трогает.")
        ready = "state ready" in self.status_lines("drive-edit", file)
        value = self.chain("drive-edit", file, "read", "--entry", ENTRY, "--field", "UserName")[1]
        after = self.keep("edit-after.kdbx", file)
        cli, version = self.keepassxc()
        code, _ = self.program("drive-edit", [cli, "export", "-q", "-f", "xml", file],
                               env={"QT_QPA_PLATFORM": "offscreen"}, data=PASSWORD.encode() + b"\n")
        return {"before": before, "after": after, "ready": ready, "value": value.strip(),
                "keepassxc_reads": code == 0, "keepassxc": version}

    def old_copy(self):
        """An earlier true version comes back in place of the newer one."""
        file = self.database("oldcopy")
        old = file.read_bytes()
        self.set_field("drive-oldcopy", file, "UserName", "computer-edit")
        new = digest(file)
        self.owner.done("Подождите синхронизацию.", lambda: None)
        self.restore(file, old, new)
        status = self.status_lines("drive-oldcopy", file)
        written, text = self.chain("drive-oldcopy", file, "set", "--entry", ENTRY, "--field", "URL",
                                   rest=b"urn:marker:late")
        return {"chain_status": status, "write_exit": written, "write": text.strip().splitlines()[:6],
                "untouched": file.read_bytes() == old}

    # The phone.

    def phone_versions(self):
        self.owner.say("Без этих версий результаты телефона не засчитаются.")
        return {
            "model": self.owner.text("Модель телефона (Настройки -> О телефоне), например Pixel 8", "dry-phone"),
            "android": self.owner.text("Версия Android (там же)", "0", r"\d[\w. ]*"),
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
            f"{file.parent.name} -> {file.name}. Пароль: {PASSWORD}\n"
            "Откройте запись marker-title, в поле «Имя пользователя» напишите  phone-edit  и сохраните.\n"
            "Затем закройте базу и смахните KeePassDX из списка запущенных приложений.",
            lambda: self.client_edit(file, "-u", "phone-edit"))
        after = self.keep("phone-after.kdbx", file)
        reread = self.owner.choose(
            "ТЕЛЕФОН. Снова запустите KeePassDX, откройте эту же базу. Что в «Имя пользователя»?",
            [("new", "phone-edit (моя правка на месте)"), ("old", "старое значение"),
             ("error", "база не открывается")], "new")
        record = {"before": before, "after": after, "reread": reread}
        try:
            record["chain_status"] = self.accept("phone-edit", file)
            self.set_field("phone-edit", file, "URL", "urn:marker:from-computer")
        except Refusal as refusal:
            # The file of the phone is the result: keep it and say what was refused.
            return record | {"computer_refused": str(refusal)[:300]}
        record["phone_sees_computer"] = self.owner.choose(
            "Подождите полминуты. ТЕЛЕФОН: закройте базу и откройте снова. Что в поле «URL» той же записи?",
            [("new", "urn:marker:from-computer (правка компьютера видна)"), ("old", "старое значение"),
             ("error", "база не открывается")], "new")
        return record

    def phone_offline(self):
        file = self.database("offline")
        before = self.keep("offline-before.kdbx", file)
        self.go_offline("phone")
        self.owner.done(
            f"ТЕЛЕФОН. В приложении Google Drive найдите {file.name} (папка {file.parent.name}), "
            "меню ⋮ -> «Открыть доступ офлайн».\nОткройте эту базу в KeePassDX (пароль тот же) и закройте. "
            "Затем включите на телефоне режим «В самолёте».", lambda: None)
        self.interrupt_point("phone:offline")
        answer = self.owner.choose(
            "ТЕЛЕФОН (всё ещё в самолёте). Откройте базу, в записи marker-title напишите в поле «Заметки» (в самое "
            "начало)  offline-phone  , сохраните и закройте KeePassDX. Что получилось?",
            [("saved", "сохранилось без ошибки"), ("error", "приложение показало ошибку и не сохранило")], "saved")
        self.set_field("phone-offline", file, "URL", "urn:marker:offline-computer")
        computer = self.keep("offline-computer.kdbx", file)
        ours = digest(file)

        def online():
            if answer == "saved":
                self.client_edit(file, "--notes", "offline-phone")

        self.owner.say("Подождите полминуты, чтобы компьютер загрузил свою версию.")
        self.back_online(" Потом откройте на нём Google Drive и KeePassDX и подождите 2–3 минуты.", online)
        self.owner.done("Подождите, пока значок Google Drive на компьютере покажет, что всё синхронизировано.",
                        lambda: None)
        if answer == "saved" and digest(file) == ours:
            # A slow upload of the phone would look like a lost edit.
            self.owner.done("Файл на компьютере ещё не изменился. Убедитесь, что на телефоне Google Drive всё "
                            "загрузил, и подождите ещё 5 минут. Потом нажмите Enter в любом случае.", lambda: None)
        record = {"phone_saved": answer == "saved", "before": before, "computer": computer, "found": [],
                  "not_taken": 0}
        # This database and what stands in the folder that the run did not write:
        # conflict copies of the drive. Each is taken only if it is one of ours.
        folder = self.folder()
        others = set(self.state["written"][str(folder)]) - {file.name}
        for path in sorted(folder.iterdir()):
            if path.name in others or not owned.plain(path):
                continue
            kept = self.keep(f"offline-found-{len(record['found'])}.kdbx", path)
            if isinstance(kept, str):
                record["found"].append({"name": kept, "live": path.name == file.name})
            elif path.name == file.name:
                record["live_problem"] = kept["unreadable"]
            else:
                record["not_taken"] += 1
        return record | {"chain_status": self.status_lines("phone-offline", file)}

    def phone_old_copy(self):
        file = self.database("phoneold")
        old = file.read_bytes()
        self.set_field("phone-oldcopy", file, "UserName", "computer-new")
        new = digest(file)
        self.owner.done(f"Подождите синхронизацию. ТЕЛЕФОН: откройте {file.name} (папка {file.parent.name}) в "
                        "KeePassDX. В «Имя пользователя» должно быть computer-new. Закройте базу.", lambda: None)
        self.restore(file, old, new)
        seen = self.owner.choose(
            "Компьютер вернул старую копию файла. Подождите полминуты и откройте базу на телефоне снова. "
            "Что в «Имя пользователя»? Заметил ли телефон, что вернулась старая версия?",
            [("old-silent", "старое значение, без предупреждения"), ("old-warned", "старое значение и предупреждение"),
             ("new", "computer-new (новое значение)"), ("error", "база не открывается")], "old-silent")
        return {"phone": seen, "chain_status": self.status_lines("phone-oldcopy", file)}

    def phone_evicted(self):
        file = self.database("phonecloud")
        self.go_offline("phone")
        self.owner.done(
            "Подождите синхронизацию. ТЕЛЕФОН: в Google Drive у этого файла НЕ включайте доступ офлайн. "
            "Затем в настройках Google Drive нажмите «Очистить кэш» и включите режим «В самолёте».\n"
            f"Файл: {file.name} (папка {file.parent.name})", lambda: None)
        self.interrupt_point("phone:evicted")
        seen = self.owner.choose(
            "ТЕЛЕФОН. Откройте эту базу в KeePassDX (пароль тот же). Что произошло?",
            [("error", "ошибка: файл недоступен"), ("opened", "база открылась"),
             ("empty", "открылась пустая или повреждённая база")], "error")
        self.back_online()
        return {"phone": seen}

    def phone_open_time(self):
        file = self.database("phonetime")
        kept = self.keep("opentime.kdbx", file)
        self.owner.done(
            f"ТЕЛЕФОН: в Google Drive откройте доступ офлайн для {file.name} (папка {file.parent.name}). Возьмите "
            "секундомер (на другом устройстве). Три раза: закройте KeePassDX полностью, откройте базу, введите пароль "
            "и засеките время от нажатия «Открыть» до появления списка записей.", lambda: None)
        times = [float(self.owner.text(f"Секунды, попытка {number} из 3 (например 1.4)", "1",
                                       r"(?=.*[1-9])\d{1,4}([.,]\d+)?").replace(",", ".")) for number in (1, 2, 3)]
        return {"seconds": times, "file": kept, "profile": "Argon2id M=64 MiB I=3 P=4"}

    # The whole run.

    def computer(self, phone, automatic=True):
        # An interrupted run may have left a device offline.
        self.back_online()
        self.step("env", lambda: {"os": os_version(), "python": platform.python_version()})
        if automatic:
            self.owner.say("Часть 1. Автоматические испытания. Ничего делать не нужно, не закрывайте окно.")
            for name in AUTOMATIC:
                self.step(f"auto:{name}", lambda name=name: self.automatic(name))
        self.owner.say("Часть 2. Google Drive на этом компьютере.")

        def version():
            self.folder()
            found = drive_version() or ("dry-run" if self.dry else None)
            return {"drive": found or self.owner.text(
                "Версия Google Drive на этом компьютере (значок Google Drive -> Настройки -> О программе)",
                "0", r"\d[\w.\- ]*")}

        self.step("drive:version", version)
        for key, action in zip(DRIVE_STEPS, (self.replace, self.edit, self.old_copy, self.evicted)):
            self.step(key, action)
        if self.no_drive:
            self.skip_steps(PHONE_STEPS, self.no_drive)
            return
        if phone is None:
            try:
                phone = self.owner.choose("Часть 3. Проходить шаги с телефоном Android на этом компьютере? "
                                          "(Достаточно один раз, на любом из двух компьютеров.)",
                                          [(True, "да"), (False, "нет")], True)
            except Skip as reason:
                self.skip_steps(PHONE_STEPS, f"шаги с телефоном не проходились: {reason}")
                return
        if phone:
            actions = (self.phone_versions, self.phone_edit, self.phone_offline, self.phone_old_copy,
                       self.phone_evicted, self.phone_open_time)
            for key, action in zip(PHONE_STEPS, actions):
                self.step(key, action)

    # What goes out.

    def package(self, pause=True):
        """Pack the files on the list of this run, each checked again, and show the list first."""
        results = self.results
        send, held = {}, []
        for entry, total in sorted(self.state["kept"].items()):
            path = results / entry.split("/")[1]
            if not owned.plain(path) or digest(path) != total:
                held.append(f"{path.name}: пропал, изменён или заменён")
                continue
            data = path.read_bytes()
            if entry.startswith("files/") and owned.database_problem(data):
                held.append(f"{path.name}: это не база прогона")
                continue
            send[entry] = data
        listed = {entry.split("/")[1] for entry in self.state["kept"]}
        held += [f"{p.name}: программа этот файл не писала" for p in sorted(results.iterdir())
                 if p.name not in listed and not p.name.startswith("pv-results-")]
        lines = ["Вот что будет в архиве с результатами, и только это:",
                 "  run.json: версии программ, ваши ответы и причины пропусков"]
        lines += [f"  {entry}  ({'выдуманная база' if entry.startswith('files/') else 'журнал программы'}, "
                  f"{len(data)} байт)" for entry, data in send.items()]
        said = [f"  {key}: {step['reason']}" for key, step in self.state["steps"].items() if "reason" in step]
        told = self.state["steps"].get("phone:versions", {})
        said += [f"  телефон, {name}: {told[name]}" for name in ("model", "android", "keepassdx", "drive")
                 if name in told]
        lines += ["Ваши ответы и причины в run.json:", *said] if said else []
        lines += ["Не войдут:", *(f"  {line}" for line in held)] if held else []
        self.owner.say("\n".join(lines))
        if pause:
            try:
                self.owner.wait("Дальше эти файлы складываются в один архив на этом компьютере.")
            except KeyboardInterrupt:
                self.owner.say("Прерывание: архив всё равно складывается. Отправлять его или нет, решаете вы.")
        run = {key: self.state[key] for key in ("format", "platform", "dry_run", "commit", "steps")}
        run["files"] = {entry: sha256(data).hexdigest() for entry, data in send.items()}
        archive = owned.free_name(results, f"pv-results-{self.platform}.zip")
        with zipfile.ZipFile(archive, "x", zipfile.ZIP_DEFLATED) as packed:
            packed.writestr("run.json", json.dumps(run, ensure_ascii=False, indent=1))
            for entry, data in send.items():
                packed.writestr(entry, data)
        return archive

    # Afterwards.

    def cleanup(self):
        """Remove the files that the run wrote on the drive, then each folder if it is empty."""
        records = self.state["left"] + [r for key, r in self.state["folders"].items() if key == "drive"]
        if not records:
            self.owner.say("Программа ничего не записывала на Google Drive.")
        for record in records:
            folder = Path(record["path"])
            found = owned.state_of(record)
            if found == "gone":
                self.owner.say(f"Папки {folder.name} уже нет.")
                continue
            if found == "foreign":
                self.owner.say(f"Под именем {folder.name} теперь ссылка или другой объект. Программа его не трогает, "
                               "и удалять его вам не нужно.")
                continue
            for name in self.state["written"].get(record["path"], []):
                self.remove(folder / name)
            rest = sorted(path.name for path in folder.iterdir())
            if rest:
                self.owner.say(f"В папке {folder.name} остались файлы, которых программа не писала, которые "
                               "изменились после неё или сейчас не читаются. Она их не трогает, и удалять их вам "
                               "не нужно:\n  " + "\n  ".join(rest))
                continue
            try:
                folder.rmdir()
            except OSError as error:
                self.owner.say(self.clean(f"Пустую папку {folder.name} убрать не получилось: {error}"))
            else:
                self.owner.say(f"Папка {folder.name} на Google Drive убрана.")

    def remove(self, file):
        """One file that the run noted, and only while it still holds what the run or its phone wrote."""
        if not owned.plain(file):
            return
        try:
            if file.stat().st_size > owned.FILE_LIMIT:
                return
            data = file.read_bytes()
            ours = (owned.database_problem(data) is None if file.suffix == ".kdbx" else owned.trial_content(data))
            if ours:
                file.unlink()
        except OSError as error:
            self.owner.say(self.clean(f"Файл {file.name} сейчас не убрать: {error}"))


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


def launcher():
    path = str(KIT / ("pv.cmd" if os.name == "nt" else "pv.sh"))
    return f'& "{path}"' if os.name == "nt" else f'"{path}"'


def session(run, phone, automatic=True):
    """The run up to its package. Whatever is skipped or stops it, what there is gets packed."""
    interrupted = False
    try:
        run.computer(phone, automatic)
    except KeyboardInterrupt:
        interrupted = True
        run.owner.say("Прогон прерван. Упаковываю то, что уже есть. Чтобы продолжить, запустите программу снова.")
    except Exception as error:
        run.owner.say(run.clean(f"Прогон остановился: {type(error).__name__}: {error}\n"
                                "Упаковываю то, что уже есть. Пришлите это координатору вместе со снимком окна."))
    try:
        run.back_online()
    except KeyboardInterrupt:
        print("\n" + ONLINE[run.state["offline"]])
    return run.package(pause=not interrupted), interrupted


def main():
    for stream in (sys.stdout, sys.stderr):
        stream.reconfigure(encoding="utf-8", errors="replace")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cleanup", action="store_true", help="remove what the run wrote on the drive")
    parser.add_argument("--no-phone", action="store_true")
    parser.add_argument("--self-test", action="store_true")
    for name in ("--quick", "--no-automatic"):
        parser.add_argument(name, action="store_true", help="dry run only")
    for name in ("--drive", "--die-at", "--stop-at"):
        parser.add_argument(name, help="dry run only")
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
    elif (arguments.quick or arguments.no_automatic or arguments.drive or arguments.die_at or arguments.stop_at):
        parser.error("this flag is for the dry run")
    held = owned.lock(KIT / "journal.lock")
    if held is None:
        print("Программа из этой папки уже запущена в другом окне.")
        return 1
    owner = Simulated() if arguments.self_test else Owner()
    run = Run(owner, name, arguments.self_test, arguments.quick, arguments.drive, arguments.die_at,
              arguments.stop_at)
    if arguments.cleanup:
        run.cleanup()
        where, system = ("Finder", "macos") if sys.platform == "darwin" else ("Проводнике", "windows")
        owner.say(f"Теперь в {where} удалите руками две вещи, по их полным именам, и больше ничего:\n"
                  f"  папку {KIT.parent}\n"
                  f"  в «Загрузках» скачанный архив pepper-vault-chain-{system}-unsigned.zip")
        return 0
    owner.say(f"Если окно закроется, запустите снова этой командой:\n  {launcher()}\n"
              f"Когда отправите результаты, уберите за собой этой командой:\n  {launcher()} --cleanup")
    archive, interrupted = session(run, False if arguments.no_phone else None, not arguments.no_automatic)
    owner.say(f"ГОТОВО. Пришлите координатору этот файл:\n  {archive}\n"
              f"Когда отправите, уберите за собой:\n  {launcher()} --cleanup")
    failed = {key: step["reason"] for key, step in run.state["steps"].items()
              if step["status"] in ("failed", "refused")}
    if failed:
        owner.say("Не получились шаги: " + ", ".join(failed) + ". Это тоже результат, присылайте файл как есть.")
    # A dry run must notice a step that broke. A real run records it and goes on.
    if arguments.self_test:
        parts = {key: step["parts"] for key, step in run.state["steps"].items()
                 if key.startswith("auto:") and step["status"] == "done"}
        broken = [key for key, found in parts.items() if any(part["code"] for part in found.values())]
        print("self-test:", json.dumps({"failed_steps": failed, "automatic": parts}, ensure_ascii=False))
        # CI keeps only what is printed.
        for key in broken:
            log = run.results / f"{run.state['steps'][key]['log']}.txt"
            print(f"--- {key}\n" + log.read_text(encoding="utf-8")[-6000:])
        return 1 if failed or broken or interrupted else 0
    return 0


if __name__ == "__main__":
    sys.exit(main())
