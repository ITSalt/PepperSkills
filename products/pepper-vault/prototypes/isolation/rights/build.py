"""Build the programs of the component rights stand into a new directory.

`python3 -B -m rights.build NEW_DIRECTORY`
"""
import os
from pathlib import Path
import shutil
import subprocess
import sys

STREAM = Path(__file__).resolve().parents[1]
SUFFIX = ".exe" if sys.platform == "win32" else ""
LIBRARY = {"darwin": "lib{}.dylib", "win32": "{}.dll"}.get(sys.platform, "lib{}.so")
# Name in the build directory: where Cargo puts the file.
PROGRAMS = {
    f"part{SUFFIX}": f"rights-part{SUFFIX}",
    f"core{SUFFIX}": f"rights-core{SUFFIX}",
    f"other{SUFFIX}": f"rights-other{SUFFIX}",
    LIBRARY.format("pv_rights_library"): LIBRARY.format("pv_rights_library"),
    LIBRARY.format("pv_rights_other"): "examples/" + LIBRARY.format("pv_rights_other"),
    **({"start.exe": "rights-start.exe"} if sys.platform == "win32" else {}),
}


def build(destination):
    destination.mkdir()  # Fails if it exists: nothing of somebody else is overwritten.
    subprocess.run(["cargo", "build", "--locked", "-p", "pv-rights", "--bins", "--lib",
                    "--examples"], cwd=STREAM, check=True)
    made = Path(os.environ.get("CARGO_TARGET_DIR", STREAM / "target")) / "debug"
    for name, source in PROGRAMS.items():
        shutil.copyfile(made / source, destination / name)
        (destination / name).chmod(0o755)


if __name__ == "__main__":
    if len(sys.argv) != 2:
        raise SystemExit(__doc__)
    build(Path(sys.argv[1]))
