"""Build the programs of the boundary stand: `python -m windows.build NEW_DIRECTORY [--robot]`.

Nothing is signed. `--robot` adds the window that presses its own buttons, only for runners.
"""
import argparse
import os
from pathlib import Path
import shutil
import subprocess

from windows.stand import PROGRAMS

STREAM = Path(__file__).resolve().parents[1]


def build(destination, robot=False):
    destination.mkdir()
    target = destination / "target"
    # The programs run under accounts that may lack the runtime library of Visual C++.
    environment = {**os.environ, "RUSTFLAGS": "-C target-feature=+crt-static"}
    subprocess.run(["cargo", "build", "--locked", "--release", "-p", "pvb-windows", "--target-dir",
                    str(target), *(["--features", "robot"] if robot else [])], cwd=STREAM,
                   env=environment, check=True)
    for name in PROGRAMS:
        shutil.copyfile(target / "release" / f"pvb-{name}.exe", destination / f"pvb-{name}.exe")
    shutil.rmtree(target)


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("destination", type=Path)
    parser.add_argument("--robot", action="store_true")
    options = parser.parse_args()
    build(options.destination.absolute(), options.robot)


if __name__ == "__main__":
    main()
