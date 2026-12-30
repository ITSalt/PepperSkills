"""The one way to create, write, replace and delete, and the search for calls that go around it.

`Sources` reads the code of the macOS, Windows and rights stands, of their builds and of the
commands that the owner is given. It fails on every call that creates, writes, replaces or
deletes by a name outside `proof.py`, unless the call is in the list of exceptions below with
its reason. The other classes try the module itself.
"""
import ast
import contextlib
import itertools
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
from tempfile import TemporaryDirectory
import unittest
from unittest import mock

import proof

STREAM = Path(__file__).resolve().parent
WINDOWS = sys.platform == "win32"

# Code of the stands. Tests are left out: they play the other program that takes a name.
PYTHON = sorted(path.relative_to(STREAM).as_posix()
                for folder in ("macos", "windows", "rights", "ci")
                for path in (STREAM / folder).glob("*.py")
                if not path.name.startswith("test_"))
SHELL = ["macos/build", "macos/run", "ci/access", "ci/linux", "ci/macos", "ci/macos-tools",
         "ci/rights", "ci/windows"]
DOCUMENTS = ["README.md"] + sorted(
    path.relative_to(STREAM).as_posix() for path in (STREAM / "docs").glob("*.md"))
NATIVE = sorted(path.relative_to(STREAM).as_posix()
                for pattern in ("macos/native/*.[chm]", "rights/native/src/**/*.rs",
                                "windows/native/src/**/*.rs")
                for path in STREAM.glob(pattern))

# Calls of `os` that take a name and create, change or delete what it leads to.
BY_NAME = {"unlink", "remove", "rmdir", "removedirs", "replace", "rename", "renames", "mkdir",
           "makedirs", "link", "symlink", "truncate", "chmod", "lchmod", "chown", "lchown",
           "mkfifo", "mknod", "utime"}
# Methods of a path that do the same. `proof` has functions of two of these names.
OF_A_PATH = {"unlink", "rmdir", "mkdir", "write_text", "write_bytes", "touch", "symlink_to",
             "hardlink_to", "link_to", "chmod", "lchmod"}
WRITING = ("O_WRONLY", "O_RDWR", "O_CREAT", "O_TRUNC", "O_APPEND")
# Calls of Windows that create, replace or delete by a name, or delete through a handle.
WIN32 = {"CreateFileW", "CreateDirectoryW", "DeleteFileW", "RemoveDirectoryW", "MoveFileW",
         "MoveFileExW", "ReplaceFileW", "CopyFileW", "CopyFileExW", "CreateHardLinkW",
         "CreateSymbolicLinkW", "SetFileInformationByHandle", "DeleteProfileW",
         "SHFileOperationW"}
# Programs that create, replace or delete under the names they are given.
TOOLS = {"rm", "rmdir", "mv", "cp", "ln", "chmod", "chown", "touch", "tee", "ditto", "dd",
         "mkdir", "install", "truncate", "codesign", "xcrun", "clang", "cargo", "del", "rd",
         "erase",
         "xcopy", "robocopy", "icacls", "takeown", "Remove-Item", "Move-Item", "Copy-Item",
         "Rename-Item", "Set-Content", "Add-Content", "Out-File", "New-Item"}
# Calls that start a program. `install` is also the usual label of a sub-command, so that one
# word counts only in what such a call is given.
RUNNERS = {"system", "run", "Popen", "call", "check_call", "check_output", "popen", "getoutput",
           "getstatusoutput"}
# Python, or a module of a stand of ours: after one of these `install` is the label.
OURS = re.compile(r"^(?:python[\d.]*|py|executable|(?:macos|windows|rights|access)\.\w+)$",
                  re.IGNORECASE)
COMMAND = re.compile(
    r"(?:^|[;&|({'\"]|\b(?:sudo|then|do|else|if|while|exec|command)\s)\s*(?:\S*/)?("
    + "|".join(sorted(map(re.escape, TOOLS), key=len, reverse=True)) + r")(?:\.exe)?(?=\s|$)",
    re.IGNORECASE)
REDIRECT = re.compile(r"(?<![0-9&<>])>>?\s*(?!&|>|/dev/null)\S")
# In C: the calls by a name, the flags of `open` that write, and every `fopen` or `freopen`
# whose mode is not a text that only reads. "r+" writes, and a mode in a variable may.
IN_C = re.compile(r"\b(?:(?:unlink|unlinkat|rename|renameat|remove|rmdir|mkdir|mkdirat|creat|"
                  r"truncate|chmod|chown|symlink|link|mkstemp|mkdtemp|tmpfile)\s*\(|"
                  r"f(?:re)?open\s*\((?![^;]*,\s*\"[rb]+\"\s*(?:,[^;]*)?\)\s*;)|"
                  r"O_CREAT\b|O_TRUNC\b|O_WRONLY\b|O_RDWR\b)")
# What `std::fs` and its system extensions have to create, change or delete by a name.
OF_FS = ("write", "remove_file", "remove_dir", "remove_dir_all", "rename", "create_dir",
         "create_dir_all", "copy", "hard_link", "soft_link", "set_permissions", "symlink",
         "symlink_file", "symlink_dir")
IN_RUST = re.compile(r"\b(fs::(?:" + "|".join(OF_FS) + r")|File::create\w*|OpenOptions::new|"
                     r"CREATE_ALWAYS|CREATE_NEW|OPEN_ALWAYS|TRUNCATE_EXISTING|"
                     + "|".join(sorted(WIN32 - {"CreateFileW"})) + r")\b")
# A `use` of `std::fs`, of one line or of several, with what it brings in.
USE_FS = re.compile(r"\buse\s+std::(?:os::\w+::)?fs(?:\s+as\s+\w+|::(\*|\w+(?:\s+as\s+\w+)?|"
                    r"\{[^}]*\}))?\s*;")

# The exceptions: a reason, and the places it holds for. A place is a file, then for Python the
# function and the call, and for everything else the line. A place that is listed and no
# longer found fails the test as well, so the list cannot outlive the code.
EXCEPTIONS = (
    ("Windows gives a new file or directory its access list only in the call that creates it, "
     "and Python has no such call. So the installed Windows stand has its own layer for the "
     "same rule: a new object is made under a free name with its list, and is read, written "
     "and deleted through the handle that proves it, never through its name.",
     [("windows/system.py", "File.__init__", "CreateFileW"),
      ("windows/system.py", "File.remove", "SetFileInformationByHandle"),
      ("windows/system.py", "File.stream", "open for writing"),
      ("windows/system.py", "Host.make_directory", "CreateDirectoryW")]),
    ("It opens what is there to ask whether somebody else holds it, and asks for no right to "
     "write. Nothing is created: the call is told to open only what exists.",
     [("windows/system.py", "Host.in_use", "CreateFileW")]),
    ("A file without a name: nothing can take its place.",
     [("macos/boundary.py", "", "uses tempfile")]),
    ("It reads the signature of a program (`-d`) and writes nothing.",
     [("macos/stand.py", "Host.requirement", "tool codesign")]),
    ("The compiler, cp and codesign take names and nothing else. They work only inside the "
     "working directory of a compiler: `proof new` makes it under a random name for this "
     "account alone, the script enters it, `proof inside` sees that it stands in that very "
     "one, and nothing else is put there. What others use leaves it through `proof publish`, "
     "which makes every directory and file itself under a name that nothing has.",
     [("macos/build", "mkdir open closed common"),
      ("macos/build", "xcrun clang -Wall -Wextra -Werror -Wno-unused-parameter "
       "-Wno-error=deprecated-declarations -O1 -fblocks \\"),
      ("macos/build", 'codesign --force --sign - --identifier "local.pv-boundary.$identifier" '
       '"$@" "$file"'),
      ("macos/build", 'cp "closed/$name" "open/$name"'),
      ("macos/build", 'cp common/probe "common/forged-$name"'),
      ("macos/build", "cp common/core common/core-sandboxed"),
      ("ci/macos-tools", 'cp "$built/access-target" target-open'),
      ("ci/macos-tools", 'cp "$built/access-target" target-closed'),
      ("ci/macos-tools", 'cp "$built/access-taskport" taskport'),
      ("ci/macos-tools", 'sign() { codesign --force --sign - "$@"; }')]),
    ("The compiler of Rust keeps a cache of its own, which it makes and fills by names: the "
     "directory `target` of the checkout, or the one it is given. No stand deletes anything "
     "there or takes anything from it by a name that it did not look at again: the Windows "
     "build gives it a working directory from `proof`, and the others copy what was built "
     "into a directory that `proof` made and holds, after a new look at that directory.",
     [("rights/build.py", "build", "tool cargo"),
      ("windows/build.py", "fill", "tool cargo"),
      ("ci/macos-tools", "cargo build --locked --bins"),
      ("ci/windows", "cargo clippy --locked -p pvb-windows --all-targets --features robot "
       "-- -D warnings")]),
    ("Windows adds an entry to the access list of a directory only by its name, and the "
     "container of a component needs that entry. The stand holds every directory of its own "
     "open from the creation on, which keeps its name on Windows, and looks at all of them "
     "right before (`Stand.intact`). The entry names a container that only this run has.",
     [("rights/dispatcher.py", "Container.prepare", "tool icacls")]),
    ("The steps of a person after a kill. Nothing proves to the stand that it made these "
     "objects, so no command of the stand may take them. Each step is about one path, and the "
     "guide says what has to be seen first: a file of the size 0 that a killed command made "
     "before it could note it, the snapshot that the search wrote as root, or a directory "
     "that `rmdir` takes only if it is empty. None deletes a directory with what is in it, "
     "and none asks whose a file is.",
     [("docs/macos-owner-run.md", "sudo rm /Library/PvBoundaryStand/journal.new"),
      ("docs/macos-owner-run.md", "sudo rm"),
      ("docs/macos-owner-run.md", "sudo rmdir"),
      ("docs/macos-owner-run.md", "sudo rmdir /Library/PvBoundaryStand"),
       # The guide names the commands where it lists the exceptions.
      ("README.md", "sudo rm"), ("README.md", "sudo rmdir")]),
    ("It makes the directory of the owner for results if it is missing, and changes nothing "
     "that is there.",
     [("docs/macos-owner-run.md", "mkdir -p ~/vault-mac-results")]),
    ("A program that the stand measures, and no part of the stand: it runs under App Sandbox, "
     "where no code of the stand runs with it. It keeps the same rule: its file is made under "
     "a name that nothing has, and deleted after its number was compared.",
     [("macos/native/core.c", "int own = open(path, O_WRONLY | O_CREAT | O_EXCL | O_NOFOLLOW, "
       "0600);"),
      ("macos/native/core.c", "unlink(path);")]),
    ("The job of the macOS stand runs as the account of the service, without Python. It keeps "
     "the same rule: it opens the files in a directory that it proved by volume and number, "
     "compares each of them the same way, and creates and cuts off nothing.",
     [("macos/native/job.c", "O_WRONLY | O_APPEND | O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC);")]),
    ("The attempt itself: a component tries to create a file where it must not. It takes a "
     "name that nothing has.",
     [("rights/native/src/part.rs", "let made = OpenOptions::new().write(true)"
       ".create_new(true).open(path);")]),
)


def calls(source):
    """Every place in Python code that creates, changes or deletes by a name: where, and what.

    The guide lists the forms that this knows, see "What the search knows" in README.md.
    """
    found, tree = [], ast.parse(source)
    # The names that the module `os` has in this file, and the calls as opposed to mentions.
    modules, called, documents = {"os"}, set(), set()
    for node in ast.walk(tree):
        if isinstance(node, ast.Import):
            modules |= {alias.asname for alias in node.names
                        if alias.name == "os" and alias.asname}
        elif isinstance(node, ast.Assign) and ast.unparse(node.value) in modules:
            modules |= {target.id for target in node.targets if isinstance(target, ast.Name)}
        elif isinstance(node, ast.Call):
            called.add(id(node.func))
        elif isinstance(node, ast.Expr) and isinstance(node.value, ast.Constant):
            documents.add(id(node.value))  # A text that stands alone, like a docstring.

    def mode_writes(node, position):
        given = [word.value for word in node.keywords if word.arg == "mode"] + node.args[
            position:position + 1]
        return any(not isinstance(mode, ast.Constant) or not isinstance(mode.value, str)
                   or set(mode.value) & set("wax+") for mode in given)

    def installs(node):
        """`install` as a word of what a call that starts a program is given.

        Any word counts: an argument, an element of a list, a word of a command line, with or
        without a directory and `.exe`. The one exception is a command that starts Python or
        a stand of ours before that word, where it is the label of a sub-command.
        """
        name = getattr(node.func, "id", None) or getattr(node.func, "attr", "")
        if name not in RUNNERS and not name.startswith(("exec", "spawn")):
            return
        parts = [part for given in (*node.args, *(word.value for word in node.keywords))
                 for part in ast.walk(given) if hasattr(part, "col_offset")]
        label = False
        for part in sorted(parts, key=lambda part: (part.lineno, part.col_offset)):
            if isinstance(part, (ast.Name, ast.Attribute)):
                label = label or bool(OURS.search(ast.unparse(part).rsplit(".", 1)[-1]))
            elif isinstance(part, ast.Constant) and isinstance(part.value, str):
                line = len(part.value.split()) > 1
                for word in re.split(r"[\s;&|()'\"]+", part.value):
                    word = re.split(r"[/\\]", word)[-1].lower().removesuffix(".exe")
                    label = label or bool(OURS.search(word))
                    if word == "install" and not label:
                        yield "command line with install" if line else "tool install"
                        return  # Once for a call, however often the word stands in it.

    def visit(node, where):
        if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef)):
            where = f"{where}.{node.name}".lstrip(".")
        if isinstance(node, ast.Import):
            found.extend((where, f"uses {alias.name}") for alias in node.names
                         if alias.name.split(".")[0] in ("shutil", "tempfile"))
        if isinstance(node, ast.ImportFrom):
            if node.module in ("shutil", "tempfile"):
                found.append((where, f"uses {node.module}"))
            if node.module == "os":
                # Under whatever name: `from os import remove as delete`.
                found.extend((where, f"os.{alias.name}") for alias in node.names
                             if alias.name in BY_NAME | {"open", "*"})
        if isinstance(node, ast.Constant) and isinstance(node.value, str) \
                and id(node) not in documents:
            # The name of a program alone, as an element of a command: with or without its
            # directory, and with the ending that Windows gives a program.
            program = re.split(r"[/\\]", node.value)[-1]
            program = program[:-4] if program.lower().endswith(".exe") else program
            if program in TOOLS - {"install"} and " " not in node.value and (
                    node.value[:1] in ("/", "\\") or node.value[1:3] == ":\\"
                    or not re.search(r"[/\\]", node.value)):
                found.append((where, f"tool {program}"))
            elif " " in node.value.strip():
                # A command line for a shell, whole or the fixed part of one.
                tool = COMMAND.search(node.value.strip())
                if tool and tool[1] != "install":
                    found.append((where, f"command line with {tool[1]}"))
        if isinstance(node, ast.Attribute) and ast.unparse(node.value) in modules:
            # Called or only mentioned: `delete = os.remove` calls it later under another name.
            if node.attr in BY_NAME:
                found.append((where, f"os.{node.attr}"))
            elif node.attr == "open" and id(node) not in called:
                found.append((where, "os.open for writing"))
        if isinstance(node, ast.Call):
            call = node.func
            found.extend((where, what) for what in installs(node))
            if isinstance(call, ast.Name) and call.id == "open" and mode_writes(node, 1):
                found.append((where, "open for writing"))
            if isinstance(call, ast.Name) and call.id == "getattr" and node.args and (
                    ast.unparse(node.args[0]) in modules):
                name = node.args[1].value if len(node.args) > 1 and isinstance(
                    node.args[1], ast.Constant) else None
                if not isinstance(name, str) or name in BY_NAME | {"open"}:
                    found.append((where, f"os.{name}" if isinstance(name, str)
                                  else "os by a computed name"))
            if isinstance(call, ast.Attribute):
                of = ast.unparse(call.value)
                if call.attr in WIN32:
                    found.append((where, call.attr))
                elif of in modules and call.attr == "open":
                    flags = ast.unparse(node.args[1]) if len(node.args) > 1 else ""
                    if "O_RDONLY" not in flags or any(flag in flags for flag in WRITING):
                        found.append((where, "os.open for writing"))
                elif of in modules:
                    pass  # Named above, as a mention.
                elif of != "proof" and call.attr in OF_A_PATH:
                    found.append((where, f".{call.attr}"))
                elif of != "proof" and call.attr in ("rename", "replace") and (
                        # Of a path: one target, by position or by its name, or the class
                        # itself with the path first. Of a text it takes two and no `target`.
                        (len(node.args) == 1 and not node.keywords)
                        or any(word.arg == "target" for word in node.keywords)
                        or of.rsplit(".", 1)[-1] in ("Path", "PosixPath", "WindowsPath")):
                    found.append((where, f".{call.attr}"))
                elif call.attr == "open" and mode_writes(node, 0):
                    found.append((where, "open for writing"))
        for child in ast.iter_child_nodes(node):
            visit(child, where)
    visit(tree, "")
    return found


def commands(text):
    """Every line of a shell text that names a program which writes or deletes by a name."""
    for line in text.splitlines():
        line = line.strip()
        # Inside [[ ]] the sign compares and writes nothing.
        if not line.startswith("#") and (COMMAND.search(line) or REDIRECT.search(
                re.sub(r"\[\[.*?\]\]", "", line))):
            yield line


def blocks(text):
    """The commands of a document: the lines of its code blocks, and the code in its lines.

    A piece of code in a line counts if it is more than one word: `sudo rm -rf` is a command
    that the reader is told to type, `rm` alone is the name of a program.
    """
    inside, lines = False, []
    for line in text.splitlines():
        if line.lstrip().startswith("```"):
            inside = not inside
        elif inside:
            lines.append(line)
        else:
            lines += [piece.strip() for piece in re.findall(r"`([^`\n]+)`", line)
                      if " " in piece.strip()]
    return "\n".join(lines)


def native(text, pattern):
    """The lines of C or Rust code that create, change or delete by a name."""
    said = set()
    if pattern is IN_RUST:
        # What a `use` brings in is called without `fs::` afterwards, so the `use` is the
        # place: a function of the list, everything (`*`), or the module under another name.
        for use in USE_FS.finditer(text):
            statement = " ".join(use[0].split())
            names = re.findall(r"\w+", use[1] or "")
            if " as " in statement.split("::")[-1] and not names or "*" in (use[1] or "") or (
                    set(names) & set(OF_FS)) or re.search(r"\bself\s+as\b", statement):
                said.add(statement)
                yield statement
    for line in text.splitlines():
        line = line.strip()
        if not line.startswith("//") and line not in said and pattern.search(line):
            yield line


def places():
    """Every place in the stands that creates, writes, replaces or deletes outside `proof`."""
    found = set()
    for name in PYTHON:
        text = (STREAM / name).read_text(encoding="utf-8")
        found |= {(name, *call) for call in calls(text)}
    for name in SHELL + DOCUMENTS:
        text = (STREAM / name).read_text(encoding="utf-8")
        found |= {(name, line) for line in commands(blocks(text) if name.endswith(".md")
                                                    else text)}
    for name in NATIVE:
        text = (STREAM / name).read_text(encoding="utf-8")
        found |= {(name, line) for line in native(
            text, IN_RUST if name.endswith(".rs") else IN_C)}
    return found


class Sources(unittest.TestCase):
    """AC-2. Each place that creates, writes, replaces or deletes goes through `proof`."""

    def test_the_search_covers_the_stands(self):
        for name in ("macos/stand.py", "macos/boundary.py", "macos/snapshot.py",
                     "windows/stand.py", "windows/boundary.py", "windows/build.py",
                     "windows/system.py", "windows/leftovers.py", "rights/stand.py",
                     "rights/dispatcher.py", "rights/build.py", "ci/probes.py"):
            self.assertIn(name, PYTHON)
        for name in SHELL:
            self.assertTrue((STREAM / name).is_file(), name)
        self.assertIn("docs/macos-owner-run.md", DOCUMENTS)
        self.assertIn("docs/windows-owner-run.md", DOCUMENTS)
        self.assertIn("macos/native/core.c", NATIVE)
        self.assertIn("rights/native/src/part.rs", NATIVE)
        self.assertIn("windows/native/src/sys.rs", NATIVE)

    def test_every_place_goes_through_the_one_way_or_is_an_exception_with_its_reason(self):
        allowed = {place for _, listed in EXCEPTIONS for place in listed}
        found = places()
        self.assertEqual(sorted(found - allowed, key=str), [],
                         "These calls create, write, replace or delete by a name. Use proof.py, "
                         "or add the place to EXCEPTIONS with the reason why the system does "
                         "not allow it")
        self.assertEqual(sorted(allowed - found, key=str), [],
                         "These exceptions name nothing that is in the code any more")
        for reason, listed in EXCEPTIONS:
            self.assertGreater(len(reason), 40)
            self.assertTrue(listed)

    def test_a_new_direct_call_is_found(self):
        direct = {
            "os.unlink(path)": "os.unlink", "os.remove(path)": "os.remove",
            "os.rmdir(path)": "os.rmdir", "os.replace(draft, path)": "os.replace",
            "os.rename(a, b, src_dir_fd=at)": "os.rename", "os.mkdir(path)": "os.mkdir",
            "os.makedirs(path, exist_ok=True)": "os.makedirs", "os.chmod(path, 0o700)": "os.chmod",
            "os.open(path, os.O_WRONLY | os.O_CREAT)": "os.open for writing",
            "os.open(path, flags)": "os.open for writing",
            "os.open(path, os.O_RDONLY | os.O_TRUNC)": "os.open for writing",
            "open(path, 'w')": "open for writing", "open(path, mode='ab')": "open for writing",
            "open(path, how)": "open for writing", "path.open('wb')": "open for writing",
            "path.write_text('x')": ".write_text", "path.write_bytes(b'x')": ".write_bytes",
            "path.unlink()": ".unlink", "(root / 'a').rmdir()": ".rmdir",
            "path.mkdir(parents=True)": ".mkdir", "path.touch()": ".touch",
            "path.rename(target)": ".rename", "draft.replace(path)": ".replace",
            "path.chmod(0o755)": ".chmod", "import shutil": "uses shutil",
            "from shutil import rmtree": "uses shutil", "import tempfile": "uses tempfile",
            "from tempfile import TemporaryDirectory": "uses tempfile",
            "from os import unlink": "os.unlink",
            # F-8 of the review of the one way: five forms that the search did not know.
            "delete = os.remove": "os.remove", "from os import remove as delete": "os.remove",
            "draft.replace(target=path)": ".replace", "path.rename(target=other)": ".rename",
            "Path.replace(draft, path)": ".replace", "pathlib.Path.rename(a, b)": ".rename",
            "subprocess.run('rm -rf ' + path, shell=True)": "command line with rm",
            "subprocess.run(f'rm -rf {path}', shell=True)": "command line with rm",
            "os.system('mv a b')": "command line with mv",
            "run(['sh', '-c', 'cd x && rm -r y'])": "command line with rm",
            "run('sudo', 'sh', '-c', 'cp a b')": "command line with cp",
            # And what is next to them.
            "getattr(os, 'unlink')(path)": "os.unlink",
            "getattr(os, name)(path)": "os by a computed name",
            "from os import *": "os.*", "opener = os.open": "os.open for writing",
            "subprocess.run(['rm', '-rf', path])": "tool rm",
            "run('/bin/cp', a, b)": "tool cp",
            # Found by hand after F-8: the ending that Windows gives a program.
            "run([system / 'icacls.exe', path, '/grant', who])": "tool icacls",
            "run('C:\\\\Windows\\\\System32\\\\takeown.exe', path)": "tool takeown",
            "run(['cargo', 'build'])": "tool cargo",
            # F-8 of the second review: `install`, where a call starts it as a program.
            "subprocess.run(['install', src, dst])": "tool install",
            "os.system('install file target')": "command line with install",
            "subprocess.check_call(('sudo', '-n', 'install', '-m', '755', a, b))": "tool install",
            "run('/usr/bin/install', a, b)": "tool install",
            "subprocess.Popen(['sh', '-c', 'cd x && install a b'])": "command line with install",
            "os.execv(path, ['install', a, b])": "tool install",
            # F-8 of the third review: any word of the command, whatever stands before it.
            "subprocess.run(['install.exe', src, dst])": "tool install",
            "os.spawnlp(os.P_WAIT, 'install', 'install', src, dst)": "tool install",
            "os.system('sudo -n install file target')": "command line with install",
            "subprocess.run(['sudo', '-u', 'root', 'install', src, dst])": "tool install",
            "subprocess.run(['C:\\\\Tools\\\\Install.EXE', src, dst])": "tool install",
            "subprocess.run(['env', 'A=1', 'install', sys.executable, dst])": "tool install",
            "kernel32.DeleteFileW(path)": "DeleteFileW",
            "kernel32.MoveFileExW(a, b, 1)": "MoveFileExW",
            "kernel32.CreateFileW(path, 0, 0, None, 2, 0, None)": "CreateFileW",
        }
        for text, what in direct.items():
            with self.subTest(text=text):
                self.assertEqual(calls(f"def work():\n    {text}\n"), [("work", what)])
        # The module under another name, wherever that name was given.
        for text in ("import os as system\ndef work():\n    system.remove(path)\n",
                     "import os\nsystem = os\ndef work():\n    system.remove(path)\n",
                     "import os as system\ndef work():\n    delete = system.remove\n"):
            with self.subTest(text=text):
                self.assertEqual(calls(text), [("work", "os.remove")])
        self.assertEqual(calls("import os as system\ndef work():\n"
                               "    system.open(path, system.O_WRONLY)\n"),
                         [("work", "os.open for writing")])
        through = (
            "proof.unlink(name, at, known)", "proof.rmdir(name, at, known)",
            "proof.create(name, data)", "place.replace(name, data)", "place.remove(name)",
            "place.copy(name, source)", "above.move(old, new, known)", "place.create(name)",
            "os.open(path, os.O_RDONLY | NOFOLLOW)", "open(path, 'rb')", "open(path)",
            "path.open()", "path.read_bytes()", "os.fchmod(descriptor, 0o700)",
            "os.fchown(descriptor, 0, 0)", "os.write(descriptor, data)",
            "os.ftruncate(descriptor, 0)", "name.replace('/', '-')", "os.fdopen(number, 'wb')",
            "actions.add_parser('install')", "os.close(descriptor)",
            "text.replace('a', 'b', 1)", "name.replace(old, new)", "getattr(os, 'getpid')()",
            "print('the build uses cp and codesign')", "raise SystemExit('install it first')",
            "parser.add_argument('--remove', help='delete what an earlier build made')",
            '"rm -rf x"', "os.path.join(a, b)", "os.fstat(descriptor)",
            # The label of a sub-command, in a parser, in a comparison and in what a call
            # that starts the stand itself is given.
            "manage('install', '--build', build)", "options.action == 'install'",
            "run([sys.executable, '-m', 'macos.stand', 'install', '--build', build])",
            "run(python, '-m', 'pip', 'install', 'jsonschema')", "choices=('install', 'remove')",
            "run(*SUDO, 'macos.stand', 'install', '--build', build)",
            "os.system('sudo python3 -B -m macos.stand install')",
            "subprocess.run(['py.exe', '-3', '-m', 'windows.stand', 'install'])",
        )
        for text in through:
            with self.subTest(text=text):
                self.assertEqual(calls(f"def work():\n    {text}\n"), [])
        shell = ('rm -rf "$work"', 'trap \'rm -rf "$work"\' EXIT', "sudo rm /tmp/x",
                 'mv "$a" "$b"', "if ok; then rm x; fi", 'cp a "$b"', "echo text > file",
                 "echo text >> file", '/bin/rm -f "$x"', "Remove-Item -Recurse $build",
                 "a && rmdir b", 'made=$(rm x)', "mkdir -p results", "codesign --force x",
                 "icacls.exe $path /grant x", "cargo build --locked --bins")
        for line in shell:
            with self.subTest(line=line):
                self.assertEqual(list(commands(line)), [line])
        harmless = ('work=$(python3 -B -m proof new)', 'python3 -B -m proof discard "$work"',
                    "echo 'usage' >&2", "command -v cargo >/dev/null", "# rm -rf /",
                    'grep -q performClick "$builds/robot/closed/window"', "build=$(mktemp -d)",
                    'if [[ $a > $b ]]; then', "cd \"$destination\"", "2>/dev/null || true")
        for line in harmless:
            with self.subTest(line=line):
                self.assertEqual(list(commands(line)), [])
        self.assertEqual(list(commands(blocks("text rm x\n```bash\nrm y\n```\nmv z\n"))),
                         ["rm y"])
        # F-8: a command in a line of a document, as the guide of the owner has them. One
        # word alone is the name of a program and no command.
        self.assertEqual(list(commands(blocks(
            "Delete it with `sudo rm -rf` and its full path. `rm` and `cp` take names, "
            "`proof.py` does not, and `python3 -B -m proof discard` asks first.\n"
            "| `no journal` | It can go with `sudo rmdir /Library/Stand` |\n"))),
            ["sudo rm -rf", "sudo rmdir /Library/Stand"])
        self.assertEqual(list(native("int a = open(p, O_WRONLY | O_CREAT);\n// unlink(p)\n"
                                     "unlink(p);\nread(a);", IN_C)),
                         ["int a = open(p, O_WRONLY | O_CREAT);", "unlink(p);"])
        # F-8: a mode that reads and writes, and a mode that nobody can read here.
        writing = ('FILE *a = fopen(path, "r+");', 'FILE *a = fopen(path, "rb+");',
                   'a = fopen("data.txt", "w");', 'a = fopen(path, "a");', "a = fopen(path, mode);",
                   'a = freopen(path, "w", stdout);', "int a = mkstemp(name);")
        reading = ('FILE *a = fopen(path, "r");', 'FILE *file = fopen(ROOT "/a.plist", "rb");',
                   'a = fopen("wall.txt", "r");', "fclose(a);", "fread(data, 1, 4, a);")
        self.assertEqual(list(native("\n".join(writing + reading), IN_C)), list(writing))
        self.assertEqual(list(native("fs::remove_file(path)?;\nlet a = File::open(p);\n"
                                     "DeleteFileW(name);", IN_RUST)),
                         ["fs::remove_file(path)?;", "DeleteFileW(name);"])
        # F-8: what a `use` brings in is called without `fs::`, so the `use` is found.
        brought = {
            "use std::fs::{remove_file, File};\nremove_file(path)?;":
                ["use std::fs::{remove_file, File};"],
            "use std::fs::{\n    self,\n    File,\n    rename as mv,\n};\nmv(a, b)?;":
                ["use std::fs::{ self, File, rename as mv, };"],
            "use std::fs::write;": ["use std::fs::write;"],
            "use std::fs::*;": ["use std::fs::*;"],
            "use std::fs as files;\nfiles::read(p);": ["use std::fs as files;"],
            "use std::fs::{self as files};": ["use std::fs::{self as files};"],
            "use std::os::unix::fs::symlink;": ["use std::os::unix::fs::symlink;"],
            "std::fs::create_dir_all(path)?;": ["std::fs::create_dir_all(path)?;"],
            "use std::fs::{self, File, OpenOptions};\nlet a = File::open(p);": [],
            "use std::os::unix::fs::{FileTypeExt, MetadataExt};": [],
            "use std::fs::File;\nstd::fs::read_link(p);\nio::copy(&mut a, &mut b);": [],
        }
        for text, found in brought.items():
            with self.subTest(text=text):
                self.assertEqual(list(native(text, IN_RUST)), found)


class Way(unittest.TestCase):
    """The module itself: what is not proven to be the stand's own stays as it is."""

    def setUp(self):
        temporary = TemporaryDirectory(prefix="pv-")
        self.addCleanup(temporary.cleanup)
        self.root = Path(os.path.realpath(temporary.name))
        self.place = proof.Directory.new(self.root / "own")
        self.addCleanup(self.place.close)
        self.path = self.place.path

    def taken(self, name, data=b"foreign"):
        """Another program moves the file of the stand aside and puts its own under the name."""
        os.rename(self.path / name, self.path / f"{name}.aside")
        (self.path / name).write_bytes(data)

    def test_a_new_file_takes_only_a_free_name(self):
        (self.path / "theirs").write_bytes(b"foreign")
        with self.assertRaises(FileExistsError):
            self.place.create("theirs", b"own")
        self.assertEqual((self.path / "theirs").read_bytes(), b"foreign")
        self.assertNotIn("theirs", self.place.files)
        with self.assertRaises(FileExistsError):
            proof.Directory.new(self.path)
        with self.assertRaises(ValueError):
            self.place.create("../outside", b"own")
        self.assertEqual(self.place.names(), ["theirs"])

    @unittest.skipIf(WINDOWS, "A link needs a right of its own there")
    def test_a_link_under_the_name_is_not_written_through(self):
        (self.root / "target").write_bytes(b"foreign")
        os.symlink(self.root / "target", self.path / "linked")
        with self.assertRaises(FileExistsError):
            self.place.create("linked", b"own")
        os.symlink(self.root, self.root / "to-a-directory")
        with self.assertRaises(proof.NotOurs):
            proof.Directory.known(self.root / "to-a-directory", proof.mark(os.stat(self.root)))
        self.assertEqual((self.root / "target").read_bytes(), b"foreign")

    def test_only_the_file_that_was_made_is_deleted(self):
        self.place.create("data", b"own")
        self.taken("data")
        with self.assertRaises(proof.NotOurs) as refused:
            self.place.remove("data")
        self.assertIn(str(self.path / "data"), str(refused.exception))
        self.assertEqual((self.path / "data").read_bytes(), b"foreign")
        self.assertEqual((self.path / "data.aside").read_bytes(), b"own")
        made = self.place.create("more", b"own")
        self.assertIs(self.place.remove("more"), True)
        self.assertIs(proof.unlink(*self.place.at("more"), made), False)

    def test_only_the_file_that_was_written_before_is_replaced(self):
        self.place.replace("note", b"first")
        self.place.replace("note", b"second")
        self.assertEqual((self.path / "note").read_bytes(), b"second")
        self.taken("note")
        with self.assertRaises(proof.NotOurs) as refused:
            self.place.replace("note", b"third")
        self.assertIn(str(self.path), str(refused.exception))
        self.assertEqual((self.path / "note").read_bytes(), b"foreign")
        # The draft is gone again, and what the stand wrote before is where it was moved to.
        self.assertEqual(self.place.names(), ["note", "note.aside"])
        self.assertEqual((self.path / "note.aside").read_bytes(), b"second")

    def test_a_first_version_takes_only_a_free_name(self):
        (self.path / "note").write_bytes(b"foreign")
        with self.assertRaises(proof.NotOurs):
            self.place.replace("note", b"own")
        self.assertEqual((self.path / "note").read_bytes(), b"foreign")
        self.assertEqual(self.place.names(), ["note"])

    def test_a_draft_that_was_replaced_takes_no_name(self):
        real = proof.replace

        def late(draft, name, at, new, old):
            # Between the writing of the draft and the call that gives it the name.
            os.rename(self.path / "note.new", self.path / "draft.aside")
            (self.path / "note.new").write_bytes(b"foreign")
            return real(draft, name, at, new, old)
        self.place.replace("note", b"first")
        with mock.patch.object(proof, "replace", late), \
                self.assertRaises(proof.NotOurs):
            self.place.replace("note", b"second")
        self.assertEqual((self.path / "note").read_bytes(), b"first")
        self.assertEqual((self.path / "note.new").read_bytes(), b"foreign")

    def test_writing_goes_to_the_file_that_was_made_whatever_has_its_name(self):
        self.place.rewrite("run.json", b"first")
        self.assertTrue(self.place.holds("run.json"))
        try:
            self.taken("run.json")
        except PermissionError:
            # Windows renames no file that is held open for writing: nothing can take its name.
            self.assertTrue(WINDOWS)
            self.place.rewrite("run.json", b"second")
            self.assertTrue(self.place.holds("run.json"))
            self.assertEqual((self.path / "run.json").read_bytes(), b"second")
            return
        self.assertFalse(self.place.holds("run.json"))
        self.place.rewrite("run.json", b"second")
        self.assertEqual((self.path / "run.json").read_bytes(), b"foreign")
        self.assertEqual((self.path / "run.json.aside").read_bytes(), b"second")
        with self.assertRaises(proof.NotOurs):
            self.place.read("run.json")

    def replaced(self):
        """Another program moves the directory aside and puts its own under the name."""
        aside = self.root / "aside"
        try:
            os.rename(self.path, aside)
        except PermissionError:
            # Windows keeps the name of a directory that is held open: nothing can take it.
            self.assertTrue(WINDOWS)
            self.assertTrue(self.place.here())
            return None
        self.path.mkdir()
        (self.path / "theirs").write_bytes(b"foreign")
        return aside

    def test_a_directory_that_was_replaced_is_noticed_after_long_work(self):
        self.place.create("data", b"own")
        self.place.check()
        aside = self.replaced()
        if aside is None:
            return
        self.assertFalse(self.place.here())
        with self.assertRaises(proof.NotOurs) as refused:
            self.place.check()
        self.assertIn(str(self.path), str(refused.exception))
        # What is made through the object lands in the directory of the stand, wherever it is.
        self.place.create("later", b"own")
        self.assertEqual(sorted(os.listdir(aside)), ["data", "later"])
        self.assertEqual(os.listdir(self.path), ["theirs"])

    def test_a_directory_that_was_replaced_is_not_cleared(self):
        self.place.create("data", b"own")
        aside = self.replaced()
        if aside is None:
            return
        kept = self.place.clear()
        self.assertEqual(len(kept), 1)
        self.assertIn(str(self.path), kept[0])
        self.assertEqual((self.path / "theirs").read_bytes(), b"foreign")
        self.assertEqual((aside / "data").read_bytes(), b"own")

    def test_what_was_made_through_a_directory_goes_with_it(self):
        self.place.create("data", b"own")
        with self.place.directory("below") as below:
            below.create("deeper", b"own")
            below.directory("deepest").close()
        self.place.rewrite("run.json", b"own")
        self.assertEqual(self.place.clear(), [])
        self.assertEqual(os.listdir(self.root), [])

    def test_a_directory_of_the_stand_does_not_make_its_content_the_stands_own(self):
        """F-1, F-2. The clean-up walks the list of what was made, not the directory."""
        self.place.create("data", b"own")
        self.place.create("replaced", b"own")
        self.taken("replaced")
        with self.place.directory("below") as below:
            below.create("deeper", b"own")
        (self.path / "below" / "by-a-child").write_bytes(b"made by a child process")
        (self.path / "theirs").write_bytes(b"foreign")
        kept = self.place.clear()
        self.assertEqual(kept, [
            f"{self.path / 'below' / 'by-a-child'} is not on the list of what the stand made "
            "here. It stays",
            f"{self.path / 'replaced'} is not the file that the stand made. It stays",
            f"{self.path / 'replaced.aside'} is not on the list of what the stand made here. "
            "It stays",
            f"{self.path / 'theirs'} is not on the list of what the stand made here. It stays"])
        self.assertEqual(sorted(path.relative_to(self.path).as_posix()
                                for path in self.path.rglob("*")),
                         ["below", "below/by-a-child", "replaced", "replaced.aside", "theirs"])
        self.assertEqual((self.path / "replaced").read_bytes(), b"foreign")
        self.assertEqual((self.path / "theirs").read_bytes(), b"foreign")
        # Once the others are gone and the file of the stand has its name again, the rest
        # of the list goes, and the directory with it.
        for name in ("below/by-a-child", "replaced", "theirs"):
            os.unlink(self.path / name)
        os.rename(self.path / "replaced.aside", self.path / "replaced")
        self.assertEqual(self.place.clear(), [])
        self.assertEqual(os.listdir(self.root), [])

    def test_what_is_not_at_its_name_was_not_deleted_by_the_stand(self):
        """F-13. A file or a directory that was moved away is named, with its number."""
        known = self.place.create("data", b"own")
        with self.place.directory("below") as below:
            below.create("deeper", b"own")
            inner = below.mark
        outside = self.root / "outside"
        outside.mkdir()
        os.rename(self.path / "data", outside / "data")
        os.rename(self.path / "below", outside / "below")
        kept = self.place.clear()
        self.assertEqual(kept, [
            f"{self.path / 'below'} (volume {inner[0]}, number {inner[1]}) is not at its name "
            "any more. This clean-up did not delete it: it may have been moved, with what "
            "the stand made in it",
            f"{self.path / 'data'} (volume {known[0]}, number {known[1]}) is not at its name "
            "any more. This clean-up did not delete it"])
        self.assertEqual((outside / "below" / "deeper").read_bytes(), b"own")
        self.assertEqual(os.listdir(self.path), [])
        # The same for the directory itself, and nothing is said twice about what did go.
        outer = self.place.mark
        os.rename(self.path, outside / "own")
        self.assertEqual(self.place.clear(), [
            f"{self.path} (volume {outer[0]}, number {outer[1]}) is not at its name any more. "
            "This clean-up did not delete it: it may have been moved, with what the stand "
            "made in it"])
        os.rename(outside / "own", self.path)
        os.rename(outside / "data", self.path / "data")
        os.rename(outside / "below", self.path / "below")
        self.assertEqual(self.place.clear(), [])
        self.assertEqual(self.place.clear(), [])  # Deleted by the stand: nothing to say.
        self.assertEqual(os.listdir(self.root), ["outside"])

    def test_a_directory_on_the_list_that_was_replaced_stays(self):
        with self.place.directory("below") as below:
            below.create("deeper", b"own")
        os.rename(self.path / "below", self.path / "aside")
        (self.path / "below").mkdir()
        (self.path / "below" / "deeper").write_bytes(b"foreign")
        kept = self.place.clear()
        self.assertRegex(kept[0], re.escape(
            f"{self.path / 'below'} is not the directory that the stand made. It stays with "
            "all that is in it. What the stand made there had volume ") + r"\d+ and number \d+$")
        self.assertEqual((self.path / "below" / "deeper").read_bytes(), b"foreign")
        self.assertEqual((self.path / "aside" / "deeper").read_bytes(), b"own")

    def test_a_new_directory_is_on_the_list_before_anything_else_can_go_wrong(self):
        """F-7. An error right after the creation leaves no directory that nobody knows."""
        real = os.listdir

        def broken(path):
            if os.path.basename(str(path)) == "below" or (
                    isinstance(path, int) and "below" in self.place.directories):
                raise OSError(5, "Input/output error")
            return real(path)
        with mock.patch.object(os, "listdir", broken), self.assertRaises(OSError):
            self.place.directory("below")
        # Taken back: it was still the new directory, and empty.
        self.assertEqual(self.place.names(), [])
        self.assertEqual(self.place.directories, {})
        # If it cannot be taken back either, the list has it, and the clean-up finds it.
        with mock.patch.object(os, "listdir", broken), \
                mock.patch.object(proof, "rmdir", side_effect=OSError(5, "Input/output error")), \
                self.assertRaises(OSError):
            self.place.directory("below")
        self.assertEqual(self.place.names(), ["below"])
        self.assertEqual(list(self.place.directories), ["below"])
        self.assertEqual(self.place.clear(), [])
        self.assertEqual(os.listdir(self.root), [])

    def test_the_number_of_a_new_object_is_read_once_and_an_error_may_pass(self):
        """F-7. One error of the system while the number is read loses no object.

        The number is asked for again while the descriptor is open, and whoever made the
        object uses the number of that one reading from then on.
        """
        real = os.fstat
        for make in (lambda: self.place.directory("made").close(),
                     lambda: self.place.create("made", b"own"),
                     lambda: os.close(self.place.writer("made", b"own")),
                     lambda: self.place.replace("made", b"own"),
                     lambda: self.place.listed()):
            for failing in range(1, 9):
                self.setUp()
                calls = [0]

                def broken(descriptor, calls=calls, failing=failing):
                    calls[0] += 1
                    if calls[0] == failing:
                        raise OSError(5, "Input/output error")
                    return real(descriptor)
                with self.subTest(failing=failing):
                    with mock.patch.object(os, "fstat", broken):
                        try:
                            make()
                        except OSError:
                            pass  # Then it was taken back, or it is on the list.
                    self.assertEqual(self.place.clear(), [])
                    self.assertEqual(os.listdir(self.root), [])
                self.doCleanups()

    def test_a_directory_whose_number_the_system_does_not_tell_is_taken_back(self):
        """F-7. Without a number nothing can be noted, so the empty directory goes at once."""
        with mock.patch.object(proof, "mark", side_effect=OSError(5, "Input/output error")), \
                self.assertRaises(OSError):
            self.place.directory("below")
        self.assertEqual(self.place.names(), [])
        self.assertEqual(self.place.directories, {})

    def test_a_directory_that_took_the_name_of_a_new_one_is_not_on_the_list(self):
        real = proof.opened

        def late(name, at=None):
            # In the instant between the creation and the first look at the new directory.
            (self.path / "below" / "theirs").write_bytes(b"foreign")
            return real(name, at)
        with mock.patch.object(proof, "opened", late), self.assertRaises(proof.NotOurs):
            self.place.directory("below")
        self.assertEqual(self.place.directories, {})
        self.assertEqual(len(self.place.clear()), 1)
        self.assertEqual((self.path / "below" / "theirs").read_bytes(), b"foreign")

    def test_a_working_directory_of_a_compiler_goes_with_all_that_is_in_it(self):
        where = proof.new()
        (where / "target" / "deep").mkdir(parents=True)
        (where / "target" / "deep" / "program").write_bytes(b"built")
        self.assertEqual(proof.discard(where), [])
        self.assertFalse(where.exists())

    @unittest.skipIf(WINDOWS, "A link needs a right of its own there")
    def test_a_link_in_a_working_directory_is_deleted_and_never_followed(self):
        outside = self.root / "outside"
        outside.mkdir()
        (outside / "theirs").write_bytes(b"foreign")
        where = proof.new()
        os.symlink(outside, where / "leads-out")
        os.symlink(outside / "theirs", where / "to-a-file")
        self.assertEqual(proof.discard(where), [])
        self.assertFalse(where.exists())
        self.assertEqual((outside / "theirs").read_bytes(), b"foreign")
        # In any other directory a link that the stand did not make stays like all the rest.
        os.symlink(outside, self.path / "leads-out")
        self.assertEqual(len(self.place.clear()), 1)
        self.assertTrue(os.path.islink(self.path / "leads-out"))

    def test_a_later_process_gets_the_list_from_the_directory(self):
        self.place.listed()
        self.place.create("data", b"own")
        with self.place.directory("below") as below:
            below.create("deeper", b"own")
        self.place.create("replaced", b"own")
        known = self.place.mark, self.place.files[proof.LIST]
        self.place.release()
        self.taken("replaced")
        later = proof.Directory.recorded(self.path, known)
        self.assertEqual(sorted(later.files), ["data", proof.LIST, "replaced"])
        self.assertEqual(later.clear(), [
            f"{self.path / 'replaced'} is not the file that the stand made. It stays",
            f"{self.path / 'replaced.aside'} is not on the list of what the stand made here. "
            "It stays"])
        # The list stays with what it could not delete, for the next try.
        self.assertEqual(sorted(os.listdir(self.path)),
                         [proof.LIST, "replaced", "replaced.aside"])
        os.unlink(self.path / "replaced")
        os.rename(self.path / "replaced.aside", self.path / "replaced")
        self.assertEqual(proof.Directory.recorded(self.path, known).clear(), [])
        self.assertEqual(os.listdir(self.root), [])

    def test_a_directory_with_a_list_of_another_run_is_not_this_one(self):
        """F-4. A list that is whole and right proves its own directory, and no other.

        Two runs at the same time each have results with a list. Whoever clears goes by the
        volume and number that its own probe reported, so neither can take those of the other.
        """
        runs = {}
        for name in ("first", "second"):
            with proof.Directory.new(self.root / name) as place:
                place.listed().create("runs.json", name.encode())
                runs[name] = place.mark, place.files[proof.LIST]
        os.rename(self.root / "first", self.root / "aside")
        os.rename(self.root / "second", self.root / "first")
        os.rename(self.root / "aside", self.root / "second")
        for name, other in (("first", "second"), ("second", "first")):
            with self.subTest(name=name):
                with self.assertRaises(proof.NotOurs) as refused:
                    proof.Directory.recorded(self.root / name, runs[name])
                self.assertIn("is not the directory that was reported", str(refused.exception))
                # Half a report, or the report about the list alone, opens nothing either.
                for known in ((runs[name][0], runs[other][1]), (runs[other][0], runs[name][1]),
                              (runs[name][0],), None, ("x", "y")):
                    with self.assertRaises(proof.NotOurs):
                        proof.Directory.recorded(self.root / name, known)
                self.assertEqual((self.root / name / "runs.json").read_bytes(), other.encode())
        # Each under the name of the other is still its own, and goes by its own report.
        for name, other in (("first", "second"), ("second", "first")):
            self.assertEqual(proof.Directory.recorded(self.root / other, runs[name]).clear(), [])
        self.assertEqual(os.listdir(self.root), ["own"])

    def test_a_list_is_about_one_directory_and_one_file(self):
        self.place.listed()
        self.place.create("data", b"own")
        self.place.release()
        # Another directory with a copy of the list, and the same directory with a copy of
        # its list under the name of the list.
        other = self.root / "other"
        other.mkdir()
        (other / "data").write_bytes(b"foreign")
        shutil.copy(self.path / proof.LIST, other / proof.LIST)
        (self.root / "plain").mkdir()
        known = self.place.mark, self.place.files[proof.LIST]
        for path in (other, self.root / "plain", self.root / "missing"):
            with self.subTest(path=path.name), self.assertRaises(proof.NotOurs):
                proof.Directory.recorded(path, known)
        self.assertEqual((other / "data").read_bytes(), b"foreign")
        shutil.copy(self.path / proof.LIST, self.path / "copy")
        os.rename(self.path / proof.LIST, self.root / "aside.json")
        os.rename(self.path / "copy", self.path / proof.LIST)
        with self.assertRaises(proof.NotOurs):
            proof.Directory.recorded(self.path, known)
        self.assertEqual((self.path / "data").read_bytes(), b"own")

    def test_a_file_of_another_process_goes_only_if_that_process_reported_it(self):
        made = os.open(self.path / "reported", os.O_WRONLY | os.O_CREAT | os.O_EXCL)
        try:
            # What the child reads from the descriptor of its creation, and reports.
            known = proof.mark(made)
        finally:
            os.close(made)  # Windows deletes no file that another descriptor holds open.
        (self.path / "unreported").write_bytes(b"made by a child process")
        self.place.adopt("reported", known)
        self.assertEqual(self.place.clear(), [
            f"{self.path / 'unreported'} is not on the list of what the stand made here. "
            "It stays"])
        self.assertEqual(os.listdir(self.path), ["unreported"])

    def test_a_move_takes_along_what_the_list_says(self):
        self.place.create("data", b"own")
        with self.place.directory("below") as below:
            with below.directory("deeper") as deeper:
                deeper.create("file", b"own")
            known = below.mark
        self.place.move("below", "moved", known)
        self.place.move("data", "more", self.place.files["data"])
        self.assertEqual(self.place.directories["moved"].directories["deeper"].path,
                         self.path / "moved" / "deeper")
        with self.place.enter("moved", known) as moved:
            self.assertIs(moved, self.place.directories["moved"])
        self.assertEqual(self.place.clear(), [])
        self.assertEqual(os.listdir(self.root), [])

    def test_a_first_look_notes_what_the_system_made_and_nothing_later(self):
        made = self.root / "by-the-system"
        (made / "Data" / "tmp").mkdir(parents=True)
        (made / "metadata.plist").write_bytes(b"synthetic")
        with proof.Directory.known(made, proof.mark(os.lstat(made))) as place:
            place.survey()
            (made / "Data" / "later").write_bytes(b"foreign")
            kept = place.clear()
        self.assertEqual(kept, [f"{made / 'Data' / 'later'} is not on the list of what the "
                                "stand made here. It stays"])
        self.assertEqual(sorted(path.relative_to(made).as_posix() for path in made.rglob("*")),
                         ["Data", "Data/later"])

    def test_what_a_first_look_found_and_its_maker_deleted_is_nothing_to_name(self):
        """The component under App Sandbox deletes its own file before it ends.

        The stand made nothing of what such a look notes. Only an object that the stand made
        is named when it is not at its name any more.
        """
        made = self.root / "by-the-system"
        (made / "Data" / "tmp").mkdir(parents=True)
        (made / "Data" / "tmp" / "own.bin").write_bytes(b"synthetic")
        (made / "Data" / "cache").mkdir()
        with proof.Directory.known(made, proof.mark(os.lstat(made))) as place:
            place.survey()
            os.unlink(made / "Data" / "tmp" / "own.bin")
            os.rmdir(made / "Data" / "cache")
            self.assertEqual(place.clear(), [])
        self.assertEqual(os.listdir(self.root), ["own"])

    def test_a_copy_of_a_tree(self):
        source = self.root / "source"
        (source / "inner" / "__pycache__").mkdir(parents=True)
        (source / "a").write_bytes(b"1")
        (source / "inner" / "b").write_bytes(b"2")
        (source / "inner" / "__pycache__" / "c").write_bytes(b"3")
        with self.place.tree("copy", source, ("__pycache__",)) as copy:
            self.assertEqual(list(copy.files), ["a"])
        self.assertEqual(sorted(path.relative_to(self.path).as_posix()
                                for path in self.path.rglob("*")),
                         ["copy", "copy/a", "copy/inner", "copy/inner/b"])
        (self.path / "taken").mkdir()
        with self.assertRaises(FileExistsError):
            self.place.tree("taken", source)

    def test_a_temporary_directory_that_was_replaced_stays_and_is_named(self):
        with proof.temporary("pv-test-") as place:
            place.create("data", b"own")
            where = place.path
        self.assertFalse(where.exists())
        if WINDOWS:
            return
        with self.assertRaises(proof.NotOurs) as refused, proof.temporary("pv-test-") as place:
            where = place.path
            os.rename(where, self.root / "moved")
            where.mkdir()
            (where / "theirs").write_bytes(b"foreign")
        self.addCleanup(shutil.rmtree, where)
        self.assertIn(str(where), str(refused.exception))
        self.assertEqual((where / "theirs").read_bytes(), b"foreign")
        self.assertTrue((self.root / "moved").is_dir())


def command(*arguments, cwd=None):
    return subprocess.run([sys.executable, "-B", str(STREAM / "proof.py"), *arguments],
                          cwd=cwd, capture_output=True, text=True)


class Shell(unittest.TestCase):
    """The commands for scripts and for the owner: a temporary directory that proves itself."""

    def made(self):
        answer = command("new")
        self.assertEqual(answer.returncode, 0, answer.stderr)
        self.assertNotIn("\r", answer.stdout)
        work = Path(answer.stdout.rstrip("\n"))
        self.assertTrue(work.is_dir())
        found = proof.mark(proof.look(str(work)))
        self.assertEqual(proof.carried(work, "work"), found)
        return work

    def test_the_directory_goes_with_all_that_is_in_it(self):
        work = self.made()
        (work / "build" / "deep").mkdir(parents=True)
        (work / "build" / "deep" / "program").write_bytes(b"built")
        answer = command("discard", str(work))
        self.assertEqual((answer.returncode, answer.stderr.strip()), (0, ""))
        self.assertFalse(work.exists())
        # F-13. Not there is not the same as deleted by this command.
        answer = command("discard", str(work))
        self.assertEqual(answer.returncode, 1)
        self.assertIn("is not at its name. Nothing was deleted", answer.stderr)

    def test_another_directory_under_the_name_stays_and_is_named(self):
        """RB-106. Whatever took the name of the temporary directory is not deleted."""
        work = self.made()
        aside = work.with_name(work.name + "-aside")
        os.rename(work, aside)
        work.mkdir()
        (work / "theirs").write_bytes(b"foreign")
        self.addCleanup(shutil.rmtree, work)
        self.addCleanup(shutil.rmtree, aside)
        answer = command("discard", str(work))
        self.assertEqual(answer.returncode, 1)
        self.assertIn(work.as_posix(), answer.stderr.replace("\\", "/"))
        self.assertEqual((work / "theirs").read_bytes(), b"foreign")
        self.assertTrue(aside.is_dir())

    def test_a_path_without_a_mark_is_never_deleted(self):
        with TemporaryDirectory(prefix="pv-") as temporary:
            for name in ("plain", "pv-work-1-x", "pv-work-0-0"):
                target = Path(temporary) / name
                target.mkdir()
                (target / "theirs").write_bytes(b"foreign")
                with self.subTest(name=name):
                    self.assertEqual(command("discard", str(target)).returncode, 1)
                    self.assertEqual((target / "theirs").read_bytes(), b"foreign")

    def test_a_script_learns_whether_it_stands_in_the_directory(self):
        work = self.made()
        try:
            self.assertEqual(command("inside", str(work), cwd=work).returncode, 0)
            answer = command("inside", str(work), cwd=work.parent)
            self.assertEqual(answer.returncode, 1)
            self.assertIn("not the directory", answer.stderr)
        finally:
            self.assertEqual(command("discard", str(work)).returncode, 0)

    def test_a_new_directory_is_named_before_anything_works_in_it(self):
        """F-15. One line with the path, where a person reads it, from the command itself.

        So no script that makes a directory can leave the line out, and a run that is killed
        an instant later has said where its directory is.
        """
        for verb, kind, remove in (("new", "work", "discard"), ("place", "place", "leave")):
            with self.subTest(verb=verb):
                answer = command(verb)
                made = Path(answer.stdout.rstrip("\n"))
                self.assertEqual(answer.stderr.rstrip("\r\n"), proof.NAMED[kind].format(made))
                self.assertEqual(answer.stderr.count("\n"), 1)
                self.assertIn(("Working in ", "Made ")[kind == "place"], answer.stderr)
                # The command that the line stands for takes that very path.
                answer = command(remove, str(made))
                self.assertEqual((answer.returncode, answer.stderr), (0, ""))
                self.assertFalse(made.exists())

    def test_a_build_works_inside_the_directory_of_its_caller(self):
        """F-15. A build that is told to build in a directory from `new` leaves nothing else.

        Its working directory is made in that very directory, which was named and goes with
        all that is in it. Elsewhere it is made where temporary files are, and named.
        """
        outer = self.made()
        answer = command("new", str(outer / "build"))
        inner = Path(answer.stdout.rstrip("\n"))
        self.assertEqual((answer.returncode, answer.stderr), (0, ""))
        self.assertEqual(inner.parent, outer)
        self.assertEqual(proof.carried(inner, "work"), proof.mark(proof.look(str(inner))))
        (inner / "closed").mkdir()
        (inner / "closed" / "service").write_bytes(b"built")
        self.assertEqual(command("inside", str(inner), cwd=inner).returncode, 0)
        answer = command("discard", str(outer))
        self.assertEqual((answer.returncode, answer.stderr), (0, ""))
        self.assertFalse(outer.exists())
        # Another directory under the name of the outer one gets nothing.
        outer = self.made()
        aside = outer.with_name(outer.name + "-aside")
        os.rename(outer, aside)
        outer.mkdir()
        self.addCleanup(shutil.rmtree, aside)
        self.addCleanup(shutil.rmtree, outer)
        answer = command("new", str(outer / "build"))
        self.assertEqual((answer.returncode, answer.stdout), (1, ""))
        self.assertIn("does not lead to the directory that its name carries", answer.stderr)
        self.assertEqual((os.listdir(outer), os.listdir(aside)), ([], []))
        # A destination anywhere else: the working directory is not made beside it.
        with TemporaryDirectory(prefix="pv-") as plain:
            for near in (Path(plain) / "build", aside.with_name("pv-place-x-1-2") / "build"):
                answer = command("new", str(near))
                made = Path(answer.stdout.rstrip("\n"))
                self.assertEqual(answer.stderr.rstrip("\r\n"),
                                 proof.NAMED["work"].format(made))
                self.assertNotEqual(made.parent, near.parent)
                self.assertEqual(command("discard", str(made)).returncode, 0)
                self.assertEqual(os.listdir(plain), [])

    def test_anything_else_is_a_usage_error(self):
        for arguments in ((), ("remove", "x"), ("discard",), ("new", "a", "b"), ("place", "a"),
                          ("leave",), ("clear",), ("clear", "a"), ("clear", "a", "1:2"),
                          ("clear", "a", "1:2", "x"), ("still",), ("publish", "a", "b")):
            self.assertEqual(command(*arguments).returncode, 2, arguments)

    def test_a_place_is_left_only_when_it_is_empty(self):
        """F-1. What lies in a directory that is no working directory never goes with it."""
        answer = command("place")
        self.assertEqual(answer.returncode, 0, answer.stderr)
        place = Path(answer.stdout.rstrip("\n"))
        self.assertEqual(proof.carried(place, "place"), proof.mark(proof.look(str(place))))
        (place / "before.json").write_bytes(b"foreign")
        for verb in ("leave", "discard"):
            answer = command(verb, str(place))
            self.assertEqual(answer.returncode, 1, verb)
            self.assertIn("It stays", answer.stderr)
            self.assertEqual((place / "before.json").read_bytes(), b"foreign")
        self.assertIn("before.json", command("leave", str(place)).stderr)
        os.unlink(place / "before.json")
        self.assertEqual(command("leave", str(place)).returncode, 0)
        self.assertFalse(place.exists())
        # F-13. Not there is not the same as left by this command.
        answer = command("leave", str(place))
        self.assertEqual(answer.returncode, 1)
        self.assertIn("is not at its name. Nothing was deleted", answer.stderr)
        # A working directory is not left, it is discarded.
        work = self.made()
        self.assertEqual(command("leave", str(work)).returncode, 1)
        self.assertEqual(command("discard", str(work)).returncode, 0)

    def built(self):
        work = self.made()
        self.addCleanup(command, "discard", str(work))
        for name, mode in (("closed/service", 0o755), ("common/core", 0o755),
                           ("note.txt", 0o644)):
            (work / name).parent.mkdir(exist_ok=True)
            (work / name).write_bytes(name.encode())
            (work / name).chmod(mode)
        (work / "left-out").write_bytes(b"not named")
        return work

    def test_publishing_makes_a_new_directory_with_the_named_files(self):
        work = self.built()
        made = work.parent / f"{work.name}.made"
        self.addCleanup(shutil.rmtree, made, True)
        names = ("closed/service", "common/core", "note.txt")
        answer = command("publish", str(work), str(made), *names)
        self.assertEqual((answer.returncode, answer.stderr), (0, ""))
        self.assertEqual(sorted(path.relative_to(made).as_posix() for path in made.rglob("*")),
                         ["closed", "closed/service", "common", "common/core", "note.txt"])
        for name in names:
            self.assertEqual((made / name).read_bytes(), name.encode())
        if not WINDOWS:
            self.assertEqual([(made / name).stat().st_mode & 0o777 for name in names],
                             [0o755, 0o755, 0o644])
        # F-5. A name that is taken gets nothing, whether the directory is empty or not.
        before = sorted(made.rglob("*"))
        empty = work.parent / f"{work.name}.empty"
        empty.mkdir()
        self.addCleanup(shutil.rmtree, empty, True)
        for taken in (made, empty):
            answer = command("publish", str(work), str(taken), *names)
            self.assertEqual(answer.returncode, 1)
            self.assertIn("exists already", answer.stderr)
        self.assertEqual(sorted(made.rglob("*")), before)
        self.assertEqual(os.listdir(empty), [])

    def test_publishing_takes_only_from_a_working_directory_and_leaves_no_part(self):
        work = self.built()
        made = work.parent / f"{work.name}.made"
        self.addCleanup(shutil.rmtree, made, True)
        answer = command("publish", str(work), str(made), "closed/service", "missing")
        self.assertEqual(answer.returncode, 1)
        self.assertIn("Nothing was published", answer.stderr)
        self.assertFalse(made.exists())
        answer = command("publish", str(work.parent), str(made), "closed/service")
        self.assertEqual(answer.returncode, 1)
        self.assertFalse(made.exists())
        answer = command("publish", str(work), str(made), "../outside")
        self.assertEqual(answer.returncode, 1)
        self.assertFalse(made.exists())

    @unittest.skipIf(WINDOWS, "Windows keeps the name of a directory that is held open")
    def test_a_directory_that_is_replaced_during_publishing_is_named_and_gets_nothing(self):
        """F-3. Every directory on the way is held, and looked at again after the copying."""
        work = self.built()
        made = work.parent / f"{work.name}.made"
        self.addCleanup(shutil.rmtree, made, True)
        real = proof.Directory.create

        def during(place, name, data=b"", mode=None):
            if name == "service":
                # Another program moves the new directory aside and puts its own there.
                os.rename(made / "closed", made / "aside")
                (made / "closed").mkdir()
                (made / "closed" / "service").write_bytes(b"foreign")
            return real(place, name, data, mode)
        with mock.patch.object(proof.Directory, "create", during), \
                self.assertRaises(proof.NotOurs) as refused:
            proof.publish(work, made, ["closed/service", "common/core"])
        self.assertIn(f"{made / 'closed'} is not the directory that the stand made",
                      str(refused.exception))
        self.assertEqual((made / "closed" / "service").read_bytes(), b"foreign")
        # What was published is where the directory was moved to. Nothing else is left of it.
        self.assertEqual(sorted(path.relative_to(made).as_posix() for path in made.rglob("*")),
                         ["aside", "aside/service", "closed", "closed/service"])
        self.assertEqual((made / "aside" / "service").read_bytes(), b"closed/service")

    @unittest.skipIf(WINDOWS, "Windows keeps the name of a directory that is held open")
    def test_publishing_into_a_directory_from_new_goes_into_that_very_one(self):
        """F-11. The directory around the destination is opened by the mark in its name."""
        work, outer = self.built(), self.made()
        aside = Path(f"{outer}.aside")
        self.addCleanup(shutil.rmtree, aside, True)
        self.addCleanup(shutil.rmtree, outer, True)
        # Another directory has the name before anything is published.
        os.rename(outer, aside)
        outer.mkdir()
        with self.assertRaises(proof.NotOurs) as refused:
            proof.publish(work, outer / "build", ["closed/service"])
        self.assertIn(f"{outer} is not the directory that the stand made", str(refused.exception))
        self.assertEqual((os.listdir(outer), os.listdir(aside)), ([], []))
        os.rmdir(outer)
        os.rename(aside, outer)
        # It takes the name while the files are made. They went into the one that is held
        # open. That one was moved away, so what was made in it stays where it is now, and
        # is named.
        real = proof.Directory.create

        def during(place, name, data=b"", mode=None):
            made = real(place, name, data, mode)
            if not aside.exists():
                os.rename(outer, aside)
                outer.mkdir()
            return made
        with mock.patch.object(proof.Directory, "create", during), \
                self.assertRaises(proof.NotOurs) as refused:
            proof.publish(work, outer / "build", ["closed/service", "common/core"])
        self.assertIn(f"{outer} is not the directory that the stand made", str(refused.exception))
        self.assertIn(f"Not removed: {outer / 'build'} is not the directory that the stand made",
                      str(refused.exception))
        self.assertEqual(os.listdir(outer), [])
        self.assertEqual(sorted(path.relative_to(aside).as_posix() for path in aside.rglob("*")),
                         ["build", "build/closed", "build/closed/service", "build/common",
                          "build/common/core"])
        shutil.rmtree(aside / "build")
        os.rmdir(outer)
        os.rename(aside, outer)
        proof.publish(work, outer / "build", ["closed/service"])
        self.assertEqual((outer / "build" / "closed" / "service").read_bytes(), b"closed/service")
        self.assertTrue(proof.still(outer))

    def test_a_listed_directory_is_cleared_by_its_list(self):
        """F-4. Another account removes only what it noted itself."""
        with TemporaryDirectory(prefix="pv-") as temporary:
            results = Path(os.path.realpath(temporary)) / "results"
            with proof.Directory.new(results) as place:
                place.listed()
                place.create("runs.json", b"[]")
                known = [":".join(map(str, part))
                         for part in (place.mark, place.files[proof.LIST])]
            aside = results.with_name("aside")
            os.rename(results, aside)
            results.mkdir()
            (results / "papers.txt").write_bytes(b"foreign")
            answer = command("clear", "results", *known, cwd=results.parent)
            self.assertEqual(answer.returncode, 1)
            self.assertIn("has no list of what was made in it", answer.stderr)
            self.assertEqual((results / "papers.txt").read_bytes(), b"foreign")
            self.assertEqual(sorted(os.listdir(aside)), [proof.LIST, "runs.json"])
            os.unlink(results / "papers.txt")
            os.rmdir(results)
            # The results of an earlier run, with a list of their own that is whole.
            with proof.Directory.new(results) as earlier:
                earlier.listed().create("runs.json", b"of an earlier run")
            answer = command("clear", "results", *known, cwd=results.parent)
            self.assertEqual(answer.returncode, 1)
            self.assertIn("is not the directory that was reported", answer.stderr)
            self.assertEqual((results / "runs.json").read_bytes(), b"of an earlier run")
            os.rename(results, results.with_name("earlier"))
            os.rename(aside, results)
            answer = command("clear", "results", *known, cwd=results.parent)
            self.assertEqual((answer.returncode, answer.stderr.strip()), (0, ""))
            self.assertFalse(results.exists())
            # F-13. Not there is not the same as cleared by this command.
            answer = command("clear", "results", *known, cwd=results.parent)
            self.assertEqual(answer.returncode, 1)
            self.assertIn("is not at its name. Nothing was deleted", answer.stderr)

    def listed_results(self, root):
        """Results as a probe leaves them, and the marks that it reports."""
        with proof.Directory.new(root / "results") as place:
            place.listed()
            place.create("a.json", b"{}")
            place.create("runs.json", b"[]")
            with place.directory("errors") as errors:
                errors.create("stand.err", b"")
            place.directory("tmp").close()
            return [":".join(map(str, part)) for part in (place.mark, place.files[proof.LIST])]

    def test_a_clean_up_that_was_killed_is_finished_by_the_next_one(self):
        """F-16. The process ends right before or right after any one of its deletions.

        The next clean-up is the same command again, and nothing is deleted by hand in
        between. Not a list of places written by hand: the deletions are counted until a
        clean-up gets through without reaching the next one.
        """
        for when in ("after", "before"):
            reached = 0
            for wanted in itertools.count(1):
                with self.subTest(when=when, deletion=wanted), \
                        TemporaryDirectory(prefix="pv-") as temporary:
                    root = Path(os.path.realpath(temporary))
                    known = self.listed_results(root)
                    killed = subprocess.run(
                        [sys.executable, "-B", "-c", KILLED, str(STREAM), when, str(wanted),
                         str(root / "results"), *known], capture_output=True, text=True)
                    if killed.returncode == 0:
                        self.assertEqual(os.listdir(root), [], killed.stdout)
                        break
                    self.assertEqual(killed.returncode, 9, killed.stderr)
                    reached = wanted
                    if os.listdir(root):
                        answer = command("clear", "results", *known, cwd=root)
                        self.assertEqual((answer.returncode, answer.stderr.strip()), (0, ""))
                    else:
                        # Only the last deletion leaves nothing: the directory itself.
                        self.assertEqual((when, wanted), ("after", 7))
                    self.assertEqual(os.listdir(root), [])
            # The file in the directory below, that directory, the empty one, two files, the
            # list and the directory.
            self.assertEqual(reached, 7)

    def test_what_is_missing_without_a_note_of_a_clean_up_is_named(self):
        """F-16. A note is about one object. Another one that is not at its name is named."""
        with TemporaryDirectory(prefix="pv-") as temporary:
            root = Path(os.path.realpath(temporary))
            known = self.listed_results(root)
            # Killed after `errors/stand.err` and `errors` went. Then somebody moves a file.
            killed = subprocess.run(
                [sys.executable, "-B", "-c", KILLED, str(STREAM), "after", "2",
                 str(root / "results"), *known], capture_output=True, text=True)
            self.assertEqual(killed.returncode, 9, killed.stderr)
            os.rename(root / "results" / "runs.json", root / "moved.json")
            for _ in range(2):  # Every time, not only the first.
                answer = command("clear", "results", *known, cwd=root)
                self.assertEqual(answer.returncode, 1)
                self.assertEqual(answer.stderr.count("is not at its name any more"), 1)
                self.assertIn(f"{Path('results', 'runs.json')} (volume", answer.stderr)
                self.assertEqual(os.listdir(root / "results"), [proof.LIST])
            self.assertEqual((root / "moved.json").read_bytes(), b"[]")


    def test_a_file_that_its_maker_deleted_right_before_a_kill_is_no_leftover(self):
        """F-16. Not only a clean-up deletes: the process that made a file may delete it."""
        with TemporaryDirectory(prefix="pv-") as temporary:
            root = Path(os.path.realpath(temporary))
            killed = subprocess.run([sys.executable, "-B", "-c", REMOVED, str(STREAM),
                                     str(root / "results")], capture_output=True, text=True)
            self.assertEqual(killed.returncode, 9, killed.stderr)
            self.assertEqual(sorted(os.listdir(root / "results")), ["kept.json", proof.LIST])
            answer = command("clear", "results", *killed.stdout.split(), cwd=root)
            self.assertEqual((answer.returncode, answer.stderr.strip()), (0, ""))
            self.assertEqual(os.listdir(root), [])


# The maker of a listed directory deletes one of its files and ends right after, as by a kill.
REMOVED = """
import os, sys
sys.path.insert(0, sys.argv[1])
import proof
place = proof.Directory.new(sys.argv[2]).listed()
place.create("kept.json", b"{}")
place.create("gone.json", b"{}")
print(*(":".join(map(str, part)) for part in (place.mark, place.files[proof.LIST])), flush=True)
real = proof.unlink
def unlink(*arguments):
    real(*arguments)
    os._exit(9)
proof.unlink = unlink
place.remove("gone.json")
"""

# A clean-up by a list in a process that ends at one of its deletions, as by a kill.
KILLED = """
import os, sys
sys.path.insert(0, sys.argv[1])
import proof
when, wanted, count = sys.argv[2], int(sys.argv[3]), 0
def counted(real):
    def call(*arguments):
        global count
        if when == "before" and count + 1 == wanted:
            os._exit(9)
        done = real(*arguments)
        count += bool(done)
        if when == "after" and count == wanted:
            os._exit(9)
        return done
    return call
proof.unlink, proof.rmdir = counted(proof.unlink), counted(proof.rmdir)
known = [[int(number) for number in part.split(":")] for part in sys.argv[5:7]]
print(proof.Directory.recorded(sys.argv[4], known).clear())
"""


# At the end of a program that stands in for a tool: count the call, and at the wanted one
# kill the whole run at once, with every script of it. No `trap` of a script runs then.
COUNTED = """
if [ -n "${PV_TEST_KILL:-}" ]; then
    count=$(($(cat "$PV_TEST_COUNT" 2>/dev/null || echo 0) + 1))
    echo "$count" > "$PV_TEST_COUNT"
    if [ "$count" = "$PV_TEST_KILL" ]; then
        kill -9 0
    fi
fi
"""
FAKE_COMPILER = """#!/bin/sh
# In the place of `xcrun clang`: write the file that -o names, then do what the test wants.
while [ $# -gt 0 ]; do
    if [ "$1" = -o ]; then
        printf built > "$2"
        chmod +x "$2"
    fi
    shift
done
if [ -n "${PV_TEST_DURING:-}" ] && [ ! -e "$PV_TEST_DURING.done" ]; then
    : > "$PV_TEST_DURING.done"
    sh "$PV_TEST_DURING"
fi
""" + COUNTED


@unittest.skipIf(WINDOWS, "The scripts of the macOS stand")
class Scripts(unittest.TestCase):
    """`macos/build` and `macos/run`, with programs of the test in the place of the tools."""

    def setUp(self):
        temporary = TemporaryDirectory(prefix="pv-")
        self.addCleanup(temporary.cleanup)
        self.root = Path(os.path.realpath(temporary.name))
        self.tools, self.temporary = self.root / "tools", self.root / "tmp"
        self.tools.mkdir()
        self.temporary.mkdir()  # Where the scripts make their working directories.
        self.tool("xcrun", FAKE_COMPILER)
        self.tool("codesign", "#!/bin/sh\n" + COUNTED)
        # In the place of cargo: the two programs that `ci/macos-tools` signs.
        self.tool("cargo", "#!/bin/sh\nmkdir -p target/debug\nfor name in target taskport; do\n"
                           "    printf built > target/debug/access-$name\ndone\n" + COUNTED)

    def tool(self, name, text):
        (self.tools / name).write_text(text)
        (self.tools / name).chmod(0o755)

    def run_script(self, script, *arguments, during=None, kill=None, **variables):
        environment = {**os.environ, "PATH": f"{self.tools}{os.pathsep}{os.environ['PATH']}",
                       "PYTHON": sys.executable, "TMPDIR": str(self.temporary),
                       **{name: str(value) for name, value in variables.items()}}
        if during:
            (self.root / "during").write_text(during)
            environment["PV_TEST_DURING"] = str(self.root / "during")
        if kill:
            with contextlib.suppress(FileNotFoundError):
                os.unlink(self.root / "count")
            environment.update(PV_TEST_KILL=str(kill), PV_TEST_COUNT=str(self.root / "count"))
        # A group of its own, so that a kill of the whole run does not reach the test.
        return subprocess.run(["bash", str(script), *map(str, arguments)], cwd=self.root,
                              env=environment, capture_output=True, text=True,
                              start_new_session=True)

    def test_the_build_fills_a_new_directory(self):
        answer = self.run_script(STREAM / "macos" / "build", "made")
        self.assertEqual(answer.returncode, 0, answer.stderr)
        self.assertEqual(sorted(path.relative_to(self.root / "made").as_posix()
                                for path in (self.root / "made").rglob("*") if path.is_file()),
                         ["closed/service", "closed/window", "common/client", "common/core",
                          "common/core-sandboxed", "common/forged-client",
                          "common/forged-window", "common/job", "common/probe",
                          "common/target", "open/service", "open/window"])
        self.assertTrue(os.access(self.root / "made" / "closed" / "service", os.X_OK))
        # The working directory of the compiler is gone.
        self.assertEqual(os.listdir(self.temporary), [])

    def test_the_build_takes_only_a_free_name(self):
        (self.root / "made").mkdir()
        (self.root / "made" / "theirs").write_bytes(b"foreign")
        answer = self.run_script(STREAM / "macos" / "build", "made")
        self.assertEqual(answer.returncode, 1, answer.stderr)
        self.assertIn("exists already", answer.stderr)
        self.assertEqual(os.listdir(self.root / "made"), ["theirs"])
        self.assertEqual(os.listdir(self.temporary), [])

    def test_a_directory_that_took_the_name_during_the_compiler_gets_nothing(self):
        """F-3. A file under the name of a program, in a directory of the name of the build."""
        made = self.root / "made"
        cases = {"with a file under the name of a program":
                 f"/bin/mkdir -p '{made}/open' && printf foreign > '{made}/open/service'\n",
                 "empty": f"/bin/mkdir '{made}'\n"}
        for case, during in cases.items():
            with self.subTest(case=case):
                answer = self.run_script(STREAM / "macos" / "build", "made", during=during)
                self.assertEqual(answer.returncode, 1, answer.stderr)
                self.assertIn(f"{made} exists already. Nothing of it was changed", answer.stderr)
                self.assertEqual(sorted(path.relative_to(made).as_posix()
                                        for path in made.rglob("*")),
                                 [] if case == "empty" else ["open", "open/service"])
                if case != "empty":
                    self.assertEqual((made / "open" / "service").read_bytes(), b"foreign")
                self.assertEqual(os.listdir(self.temporary), [])
                shutil.rmtree(made)
                os.unlink(f"{self.root / 'during'}.done")

    def test_a_working_directory_that_was_replaced_during_the_compiler_stays(self):
        """The compiler works for long. Another directory under the name of its own stays."""
        answer = self.run_script(
            STREAM / "macos" / "build", "made",
            during="work=$(pwd -P)\nmv \"$work\" \"$work.aside\" && /bin/mkdir \"$work\" && "
                   "printf foreign > \"$work/theirs\"\n")
        self.assertEqual(answer.returncode, 1, answer.stderr)
        self.assertFalse((self.root / "made").exists())
        work, aside = sorted(os.listdir(self.temporary))
        self.assertEqual(aside, work + ".aside")
        self.assertIn(f"{self.temporary / work} is not the directory that the stand made",
                      answer.stderr)
        self.assertEqual(os.listdir(self.temporary / work), ["theirs"])
        self.assertEqual((self.temporary / work / "theirs").read_bytes(), b"foreign")

    def test_a_directory_that_took_the_name_of_the_outer_one_gets_no_build(self):
        """F-11. `macos/run` builds into `build` in a directory from `proof new`.

        The name of that directory carries its volume and number. Another one that took the
        name during the compiler gets nothing, and neither is anything made by a name in the
        one that was moved away.
        """
        with mock.patch.object(proof.tempfile, "tempdir", str(self.temporary)):
            outer = proof.new()
        aside = Path(f"{outer}.aside")
        answer = self.run_script(
            STREAM / "macos" / "build", outer / "build",
            during=f"mv '{outer}' '{aside}' && /bin/mkdir '{outer}'\n")
        self.assertEqual(answer.returncode, 1, answer.stderr)
        self.assertRegex(answer.stderr, rf"Nothing was published: {re.escape(str(outer))}\S* is "
                                        "not the directory that the stand made")
        # The build works inside the outer directory, and went with it. The one under the
        # name got nothing, and nothing was made anywhere else.
        self.assertEqual(os.listdir(outer), [])
        (inner,) = os.listdir(aside)
        self.assertTrue(proof.carried(inner, "work"))
        self.assertEqual(sorted(os.listdir(self.temporary)), [outer.name, aside.name])
        # Without that, the build is in the directory that the name carries.
        os.rmdir(outer)
        os.rename(aside, outer)
        os.unlink(f"{self.root / 'during'}.done")
        answer = self.run_script(STREAM / "macos" / "build", outer / "build")
        self.assertEqual(answer.returncode, 0, answer.stderr)
        self.assertTrue((outer / "build" / "closed" / "service").is_file())
        self.assertEqual(proof.discard(outer), [])

    def stream(self, boundary, tools="", real=False):
        """A copy of `macos/run` beside programs of the test in the place of what it starts.

        With `real`, the two build scripts are the real ones, and only the compilers and
        `codesign` are programs of the test. The stand and the measurement always are.
        """
        copy = self.root / "stream"
        for name in ("macos", "ci"):
            (copy / name).mkdir(parents=True)
        shutil.copy(STREAM / "macos" / "run", copy / "macos" / "run")
        shutil.copy(STREAM / "proof.py", copy / "proof.py")
        (copy / "macos" / "__init__.py").write_bytes(b"")
        # What `macos.stand absent` answers: nothing, or what it found.
        (copy / "macos" / "stand.py").write_text(
            "import os, sys\nfound = os.environ.get('PV_TEST_STAND')\n"
            "assert sys.argv[1:] == ['absent'], sys.argv\n"
            "if found:\n    print(found, file=sys.stderr)\nsys.exit(70 if found else 0)\n")
        if real:
            shutil.copy(STREAM / "macos" / "build", copy / "macos" / "build")
            shutil.copy(STREAM / "ci" / "macos-tools", copy / "ci" / "macos-tools")
        else:
            (copy / "macos" / "build").write_text('mkdir "$1" && printf built > "$1/program"\n')
            (copy / "ci" / "macos-tools").write_text('mkdir "$1"\n' + tools)
        (copy / "macos" / "boundary.py").write_text(
            "import os, pathlib, sys\n"
            "work = pathlib.Path(sys.argv[sys.argv.index('--build') + 1]).parent\n"
            "pathlib.Path(os.environ['PV_TEST_SEEN']).write_text(str(work))\n" + boundary)
        return copy / "macos" / "run"

    def test_the_run_deletes_its_temporary_directory(self):
        answer = self.run_script(self.stream(""), "results", PV_TEST_SEEN=self.root / "seen")
        self.assertEqual(answer.returncode, 0, answer.stderr)
        work = Path((self.root / "seen").read_text())
        self.assertTrue(proof.carried(work, "work"))
        self.assertFalse(work.exists())

    def test_a_run_that_finds_a_stand_builds_nothing(self):
        """F-14. The first thing that `macos/run` does: before `new`, the build and `sudo`."""
        said = "A stand is installed already: /Library/PvBoundaryStand"
        answer = self.run_script(self.stream("", real=True), "results",
                                 PV_TEST_SEEN=self.root / "seen", PV_TEST_STAND=said)
        self.assertEqual((answer.returncode, answer.stdout, answer.stderr.strip()),
                         (70, "", said))
        self.assertEqual(os.listdir(self.temporary), [])  # Not even a working directory.
        self.assertFalse((self.root / "count").exists())  # No compiler was started.
        self.assertFalse((self.root / "seen").exists())  # And no measurement.
        self.assertFalse((self.root / "results").exists())

    def guide(self, name, path):
        """The command of a guide for the line `Working in PATH`, with this path."""
        text = (STREAM / "docs" / name).read_text("utf-8")
        part = text.partition("## After an interrupted run")[2]
        self.assertIn("`Working in PATH, which is deleted at the end`", " ".join(part.split()))
        (line,) = re.findall(r"^ *(python3? -B -m proof discard PATH)$", part, re.M)
        return [str(path) if word == "PATH" else word for word in line.split()[4:]]

    def test_a_killed_build_leaves_one_named_directory_and_the_guide_deletes_it(self):
        """F-15. The whole run is killed at each call of a compiler or of `codesign` in turn.

        The scripts are the real ones. Every working directory was named before the first
        program worked in it, and by one line: the builds work inside the directory of the
        run. The owner types the one command of the guide with the path of that line, and
        nothing is left. Not a list of places written by hand: the calls are counted until
        a run gets through.
        """
        run, killed = self.stream("", real=True), 0
        for call in itertools.count(1):
            with self.subTest(call=call):
                answer = self.run_script(run, "results", kill=call,
                                         PV_TEST_SEEN=self.root / "seen")
                if answer.returncode == 0:
                    break
                self.assertEqual(answer.returncode, -9, answer.stderr)
                killed = call
                # One line, and it names the one directory that is left.
                (work,) = re.findall(r"^Working in (\S+), which is deleted at the end$",
                                     answer.stderr, re.M)
                self.assertEqual(os.listdir(self.temporary), [Path(work).name])
                self.assertTrue(os.listdir(work))  # The kill came while it was in use.
                self.assertFalse((self.root / "seen").exists())
                done = command(*self.guide("macos-owner-run.md", work), cwd=self.root)
                self.assertEqual((done.returncode, done.stdout, done.stderr), (0, "", ""))
                self.assertEqual(os.listdir(self.temporary), [])
        # Seven programs and twelve signatures in `macos/build`, cargo and three signatures in
        # `ci/macos-tools`. The run that got through deleted its directory itself.
        self.assertEqual(killed, 23)
        self.assertEqual(os.listdir(self.temporary), [])
        self.assertTrue((self.root / "seen").exists())

    def test_every_script_looks_again_before_it_uses_what_was_published(self):
        """F-11. The builds take long. The first line after them compares the outer directory."""
        for name, variable in (("macos/run", "work"), ("ci/macos", "builds"),
                               ("ci/access", "tools")):
            lines = [line.strip() for line in (STREAM / name).read_text("utf-8").splitlines()]
            lines = [line for line in lines if line and not line.startswith("#")]
            last = max(index for index, line in enumerate(lines)
                       if re.match(r"bash (macos/build|ci/macos-tools) ", line))
            self.assertRegex(lines[last + 1], rf'-B -m proof still "\${variable}"$', name)

    def test_the_run_uses_no_build_from_a_directory_that_took_the_name(self):
        """F-11. The check is repeated before the build is used."""
        answer = self.run_script(
            self.stream("", 'work=$(dirname "$1")\nmv "$work" "$work.aside" && mkdir "$work" '
                            '&& mkdir "$work/build" && printf foreign > "$work/build/program"\n'),
            "results", PV_TEST_SEEN=self.root / "seen")
        self.assertEqual(answer.returncode, 1, answer.stderr)
        self.assertIn("does not lead to the directory that its name carries. Nothing of it is "
                      "used", answer.stderr)
        self.assertFalse((self.root / "seen").exists())  # The measurement did not start.
        work, aside = sorted(os.listdir(self.temporary))
        self.assertEqual(aside, work + ".aside")
        self.assertEqual((self.temporary / work / "build" / "program").read_bytes(), b"foreign")

    def test_the_run_deletes_it_after_a_failure_as_well(self):
        answer = self.run_script(self.stream("sys.exit(3)\n"), "results",
                                 PV_TEST_SEEN=self.root / "seen")
        self.assertEqual(answer.returncode, 3)
        self.assertFalse(Path((self.root / "seen").read_text()).exists())

    def test_the_run_leaves_another_directory_under_the_name_of_its_own(self):
        """RB-106. The measurement takes long, and the name can lead elsewhere after it."""
        answer = self.run_script(
            self.stream("aside = str(work) + '.aside'\nos.rename(work, aside)\n"
                        "os.mkdir(work)\n(work / 'theirs').write_bytes(b'foreign')\n"),
            "results", PV_TEST_SEEN=self.root / "seen")
        work = Path((self.root / "seen").read_text())
        self.addCleanup(shutil.rmtree, work)
        self.addCleanup(shutil.rmtree, f"{work}.aside")
        self.assertEqual(answer.returncode, 1, answer.stderr)
        self.assertIn(f"{work} is not the directory that the stand made", answer.stderr)
        self.assertEqual(os.listdir(work), ["theirs"])
        self.assertEqual((work / "theirs").read_bytes(), b"foreign")
        self.assertEqual((Path(f"{work}.aside") / "build" / "program").read_bytes(), b"built")
