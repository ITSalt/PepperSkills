#!/usr/bin/env python3
"""The kit as the owner gets it, beside files that are not ours.

The commands of instruction.ru.md unpack the artifact out of a Downloads folder
into new folders. From there the kit runs on a drive folder of foreign files,
some under names like its own: a complete run, an interrupted one, a second one
and two at the same time. Every foreign file has to stay byte for byte.

Usage: dry_runs.py linux|macos|windows KIT_ARCHIVE COMMIT. Linux follows the
macOS commands: the owner has no Linux computer.
"""
from hashlib import sha256
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import zipfile

from run import ONLINE, system_name

DEVICE = Path(__file__).resolve().parent
KIT_PATH = {"posix": r"/var/tmp/pv-kit\.\w{6}", "windows": r"C:\\pv-kit-[0-9a-f]{8}"}


def tree(folder):
    found = {}
    for root, directories, files in os.walk(folder):
        for name in directories + files:
            path = Path(root) / name
            found[path.relative_to(folder).as_posix()] = (
                sha256(path.read_bytes()).hexdigest() if path.is_file() else "directory")
    return found


def fill(folder, files):
    for name, content in files.items():
        path = folder / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(content)


def require(truth, message):
    if not truth:
        raise SystemExit(f"dry run of the owner's way: {message}")


class Harness:
    def __init__(self, platform, archive, commit, home):
        self.windows = platform == "windows"
        self.platform, self.commit, self.home = platform, commit, home
        self.name = f"dry-{system_name()}"
        self.unpacked = []
        self.downloads = home / "Downloads"
        self.drive = home / "My Drive"
        chain = f"pepper-vault-chain-{platform}-unsigned"
        # What a Downloads folder may already hold, under names like ours.
        fill(self.downloads, {
            "pv-download/film.mp4": b"a film", "pv-kit.deadbe/notes.txt": b"notes", "pv-device-kit/kit.json": b"{}",
            f"{chain} (1).zip": b"an older download", f"{chain} notes.txt": b"notes about the download",
            f"pv-results-{self.name}.zip": b"an older result", "паспорт.txt": b"personal",
        })
        with zipfile.ZipFile(self.downloads / f"{chain}.zip", "w") as packed:
            packed.write(archive, f"pepper-vault-device-{platform}/{archive.name}")
        fill(self.drive, {
            f"pv-device-{self.name}/pv-trial.bin": b"a film of the owner",
            f"pv-device-{self.name}/edit-{self.name}.kdbx": b"passwords of the owner",
            f"pv-device-{self.name}/offline-{self.name} notes.txt": b"notes of the owner",
            f"pv-device-{self.name}-0badcafe/marker.txt": b"unrelated",
            "pv-trial.bin": b"another file of the owner",
            "Документы/паспорт.txt": b"personal",
        })
        self.before = tree(self.downloads), tree(self.drive)
        self.environment = {name: value for name, value in os.environ.items() if name != "KDBX_PROBE"}
        self.environment |= {"HOME": str(home), "USERPROFILE": str(home), "PYTHONUTF8": "1"}

    def unchanged(self, after):
        require(tree(self.downloads) == self.before[0], f"Downloads changed after {after}")
        now = tree(self.drive)
        require({name: now.get(name) for name in self.before[1]} == self.before[1],
                f"a foreign file of the drive changed after {after}")

    def nothing_left(self, after):
        self.unchanged(after)
        left = sorted(set(tree(self.drive)) - set(self.before[1]))
        require(not left, f"files of the run stayed on the drive after {after}: {left}")

    def block(self):
        text = (DEVICE / "instruction.ru.md").read_text(encoding="utf-8")
        blocks = dict(re.findall(r"<!-- unpack:(\w+) -->\n```\w+\n(.*?)^```", text, re.M | re.S))
        if self.windows:
            return blocks["windows"], None
        # The line for an archive that Safari has already unpacked.
        unpacked = re.search(r"`(cp -R [^`]+)`", text)[1]
        return tuple(value.replace("macos", self.platform) for value in (blocks["macos"], unpacked))

    def unpack(self, safari=False):
        block, instead = self.block()
        if safari:
            lines = block.splitlines()
            lines[1] = instead
            block = "\n".join(lines)
            folder = self.downloads / f"pepper-vault-chain-{self.platform}-unsigned"
            with zipfile.ZipFile(f"{folder}.zip") as packed:
                packed.extractall(folder)
            self.before = tree(self.downloads), self.before[1]
        environment = self.environment
        if self.windows:
            script = self.home / "unpack.ps1"
            script.write_text("[Console]::OutputEncoding = [Text.Encoding]::UTF8\n" + block, encoding="utf-8-sig")
            system = os.environ["SystemRoot"]
            # As on the computer of the owner: Windows PowerShell and its tar.
            environment = {key: value for key, value in environment.items() if key.upper() != "PSMODULEPATH"}
            environment["PATH"] = os.pathsep.join(
                [rf"{system}\System32", system, rf"{system}\System32\WindowsPowerShell\v1.0"])
            command = ["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", str(script)]
        else:
            command = ["bash", "-c", block]
        done = subprocess.run(command, env=environment, capture_output=True, timeout=600)
        output = (done.stdout + done.stderr).decode("utf-8", "replace")
        print(output)
        found = re.search(KIT_PATH["windows" if self.windows else "posix"], output)
        require(done.returncode == 0 and found, "the commands of the instruction did not unpack the kit")
        folder = Path(found[0])
        require(folder not in self.unpacked, "the same folder came out twice")
        self.unpacked.append(folder)
        kit = folder / "pv-device-kit"
        require(json.loads((kit / "kit.json").read_text(encoding="utf-8"))["commit"] == self.commit,
                "the unpacked kit is not of this commit")
        self.unchanged("unpacking")
        return kit

    def command(self, kit, *arguments):
        """The launcher of the kit, as the owner starts it."""
        launcher = ["cmd", "/d", "/c", str(kit / "pv.cmd")] if self.windows else [str(kit / "pv.sh")]
        return [*launcher, "--self-test", *map(str, arguments)]

    def run(self, kit, *arguments, expected=0, without=()):
        environment = {name: value for name, value in self.environment.items() if name not in without}
        done = subprocess.run(self.command(kit, *arguments), env=environment, stdout=subprocess.PIPE,
                              stderr=subprocess.STDOUT, timeout=1800)
        output = done.stdout.decode("utf-8", "replace")
        print(output, flush=True)
        require(done.returncode == expected, f"{arguments} ended with {done.returncode}, expected {expected}")
        return output

    def packed(self, kit):
        """No archive holds a foreign file."""
        archives = sorted(kit.glob("results-*/pv-results-*.zip"))
        require(archives, "the run made no archive")
        foreign = set(self.before[1].values()) - {"directory"}
        for archive in archives:
            with zipfile.ZipFile(archive) as packed:
                for name in packed.namelist():
                    require(sha256(packed.read(name)).hexdigest() not in foreign, f"a foreign file in {name}")
                require("run.json" in packed.namelist(), "an archive without run.json")

    def cleanup(self, *kits, after):
        for kit in kits:
            self.run(kit, "--cleanup")
        self.nothing_left(after)

    def scenarios(self):
        drive = ("--drive", self.drive)
        print("### a complete run", flush=True)
        first = self.unpack()
        # As the owner runs it: the kit fetches its own KeePassXC.
        self.run(first, "--quick", *drive, without=("KEEPASSXC_CLI",))
        self.packed(first)
        self.unchanged("a complete run")
        require(set(tree(self.drive)) != set(self.before[1]), "the run wrote nothing on the drive")
        self.cleanup(first, after="a complete run")

        print("### a second run, ended and interrupted on the way", flush=True)
        second = self.unpack(safari=not self.windows)
        short = ("--no-automatic", *drive)
        self.run(second, *short, "--die-at", "phone:offline", expected=99)
        self.unchanged("a run that ended in the middle")
        output = self.run(second, *short, "--stop-at", "phone:evicted", expected=1)
        require(ONLINE["phone"] in output, "nobody said to switch the network of the phone on")
        self.packed(second)
        self.unchanged("an interrupted run")
        self.run(second, *short)
        self.packed(second)
        self.unchanged("a resumed run")
        self.cleanup(second, after="a resumed run")

        print("### two runs at the same time", flush=True)
        kits = self.unpack(), self.unpack()
        started = []
        for number, kit in enumerate(kits):
            log = open(self.home / f"together-{number}.log", "wb")
            started.append((subprocess.Popen(self.command(kit, *short), env=self.environment, stdout=log,
                                             stderr=subprocess.STDOUT), log))
        for process, log in started:
            code = process.wait(timeout=1800)
            log.close()
            print(Path(log.name).read_text(encoding="utf-8", errors="replace"))
            require(code == 0, f"a run beside another ended with {code}")
        for kit in kits:
            self.packed(kit)
        self.cleanup(*kits, after="two runs at once")

        print("### the tests of the runner, with the Python of the kit", flush=True)
        python = kits[0] / "python" / ("python.exe" if self.windows else "bin/python3")
        subprocess.run([python, "-B", "-m", "unittest", "test_run"], env=self.environment, check=True,
                       cwd=kits[0] / "prototypes/storage/device", timeout=1800)
        self.unchanged("the tests")


def main():
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")
    platform, archive, commit = sys.argv[1], Path(sys.argv[2]).resolve(), sys.argv[3]
    home = Path(tempfile.mkdtemp(prefix="pv-owner-"))
    harness = Harness(platform, archive, commit, home)
    try:
        harness.scenarios()
    finally:
        # Only what this harness made: its own home and the folders its commands made.
        for folder in (*harness.unpacked, home):
            shutil.rmtree(folder, ignore_errors=True)
    print("dry runs of the owner's way: every foreign file stayed as it was")


if __name__ == "__main__":
    main()
