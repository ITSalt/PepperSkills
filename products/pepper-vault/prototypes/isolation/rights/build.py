"""Build the programs of the component rights stand into a new directory.

`python3 -B -m rights.build NEW_DIRECTORY`
"""
import os
from pathlib import Path
import subprocess
import sys

import proof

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
    f"start{SUFFIX}": f"rights-start{SUFFIX}",
}


def build(destination):
    """The directory is made here and held open: every program goes into that very one.

    Cargo works for long, and by names of its own. So the name of the directory is looked at
    again after it, and once more after the copying. Another directory that took the name
    gets nothing and is named.
    """
    # Fails if it exists: nothing of somebody else is overwritten.
    with proof.Directory.new(destination) as place:
        subprocess.run(["cargo", "build", "--locked", "-p", "pv-rights", "--bins", "--lib",
                        "--examples"], cwd=STREAM, check=True)
        made = Path(os.environ.get("CARGO_TARGET_DIR", STREAM / "target")) / "debug"
        place.check()
        for name, source in PROGRAMS.items():
            place.copy(name, made / source, 0o755)
        place.check()


if __name__ == "__main__":
    if len(sys.argv) != 2:
        raise SystemExit(__doc__)
    try:
        build(Path(sys.argv[1]))
    except proof.NotOurs as error:
        raise SystemExit(f"Nothing was built there: {error}") from None
