"""Remove only the disposable installation after stopping its sshd."""
import os
import pwd
import shutil

from install import ACCOUNT, PRIVATE, ROOT, SHELL, SSHD_DIR, require_runner, run


def remove():
    require_runner()
    if ROOT.is_symlink() or not (ROOT / "fixture").is_file():
        raise ValueError("no owned fixture")
    if (PRIVATE / "sshd.pid").exists():
        raise RuntimeError("stop the fixture daemon first")
    try:
        user = pwd.getpwnam(ACCOUNT)
    except KeyError:
        pass
    else:
        if user.pw_dir != str(ROOT) or user.pw_shell != str(SHELL):
            raise ValueError("unrelated account")
        run("userdel", ACCOUNT)
    if os.path.ismount(ROOT / "volume"):
        run("umount", ROOT / "volume")
    if (ROOT / "created-sshd-dir").exists():
        SSHD_DIR.rmdir()
    shutil.rmtree(ROOT)


if __name__ == "__main__":
    remove()
