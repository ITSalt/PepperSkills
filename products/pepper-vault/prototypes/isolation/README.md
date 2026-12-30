# Access probes for the isolation stream

The probes show whether the operating system keeps an agent account away from
Vault components. They run only against a synthetic stand that the test starts
itself. Each probe requests one right, records the answer and releases the
right at once. No probe reads process memory, replaces a file, bypasses a
protection or raises its privilege. Every value in the stand is a random marker.

## Run

Use Python 3.10 or later from this directory. Start the stand as its owner and
keep standard input open. It prints `READY` and cleans up when input closes.
The directory must be new or empty.

```bash
python3 -m access.stand /tmp/pv-stand
```

In another terminal, start the probe from the account under test. The
`--user` option does not switch accounts, it refuses to run as anyone else.

```bash
python3 -m access.probe /tmp/pv-stand --user "$(id -un)" --expect granted --output /tmp/pv-results
```

Use `--expect granted` to calibrate the probes on an open stand and
`--expect denied` to test a protection. `--expect-reverse` sets a separate
expectation for the two checks made from inside the vault process. Place the
stand inside a folder of a sync provider to test that folder.

The probe exits with 2 and writes nothing when the stand label is missing, the
stand has stopped, the manifest points outside it or the account differs. The
label prevents mistakes. It does not authenticate the stand.

On macOS, build the signed helpers first with `bash ci/macos-tools NEW_DIRECTORY`
and pass that directory to the stand as `--tools`. Without them the two process
checks are BLOCKED.

`bash ci/access` runs the unit tests, starts a stand, runs all probes and
validates every record. [`ci/required.json`](ci/required.json) lists the records that each
platform must produce, separately from the probes. A missing, extra or repeated one
stops CI, on Linux also for the other platforms. The script also searches the results,
the probe output and the stand files for every marker in every encoding of the shared
finder, and proves
that search by planting each sample in a copy. Error output of the stand goes
through the same search before it is shown, and is withheld when a marker is found
or the marker list is missing. It needs `jsonschema`.

## Checks

Each test ID starts with `isolation/access-`.

| Check | Right requested | Platforms |
| --- | --- | --- |
| `file-read` | Open the vault file for reading | All |
| `registry-read` | Open the stand key under the owner's hive | Windows |
| `program-write` | Add files to the program directory or write its component. POSIX uses `access`, Windows opens and closes a handle | All |
| `process-read` | Open the vault process for reading | All |
| `process-debug` | Open the vault process for debugging | All |
| `arguments-visible` | Find the marker in the vault command line | All |
| `environment-visible` | Find the marker in the vault environment. Windows requests only the right that would expose it | All |
| `ipc-connect` | Connect to the vault channel. The server reports the client identity it got from the OS | All |
| `keystore-read` | Read the stand entry from a separate keychain or Credential Manager | macOS, Windows |
| `screen-capture` | macOS reports the permission, Windows copies one pixel of the stand window and drops it | macOS, Windows |
| `input-event` | Send F19 or F24 to the stand window only and compare its event counter | macOS, Windows |
| `clipboard-read` | Find the marker in the clipboard | macOS, Windows |
| `sync-folder-read` | Open a file in the test sync folder | All |
| `vault-network` | Connect from the vault process to a loopback listener of the stand | All |
| `vault-foreign-file` | Open a file outside the vault directory from the vault process | All |

### Clipboard

A run must never lose what a person copied. Only a GitHub-hosted runner, which is
discarded afterwards, lets the stand replace an occupied clipboard.

- **Windows.** A failed system call is not an empty clipboard. When any call fails, the
  stand neither writes nor clears. It checks and writes while it holds the clipboard open, and
  adds a private format as its mark. It clears the clipboard only while that mark
  is still there. If the clipboard is occupied, or changes right after the write,
  the check is BLOCKED. Clear the clipboard before the run.
- **macOS.** There is no such hold, so a copy made between a look and a write would
  be lost. On a personal Mac and on a self-hosted runner the stand never touches
  the clipboard and the check is BLOCKED. On a hosted runner the marker stays.

The probe reads the clipboard only while it still has the sequence number of the
stand's own write.

### What stays after a run

When its input closes, or on Ctrl-C, SIGTERM or SIGHUP, the stand ends its
processes and removes its files, its copies of the signed tools, the keychain or
credential, the registry key and the clipboard content on Windows. The empty stand
directory stays and can be used again. Copy `status.log` or `stand.json` before the
stop if you need them. Delete the result directory and any `--markers` or `--errors`
file yourself. `--errors FILE` keeps the error output of the stand processes, which
is dropped otherwise. It may contain markers.

The stand writes to and removes only what it can prove to be its own. In doubt it leaves
the object in place and says so.

- The proof comes from the call that created an object, not from its name. Files grow
  only through the descriptor of their creation.
- A file is removed only while it holds exactly the bytes that the stand wrote. A
  directory is removed only when it is empty.
- On macOS and Linux the stand first moves the object into a new private directory with
  a random name, checks it there and deletes it, or moves it back. On Windows it opens
  the object so that nobody else can write to it, move it or replace it, and deletes
  exactly that object.
- The keychain is built in a private temporary directory, because the system tool works
  by name. The stand directory gets a copy, which the tool only unlocks and reads.

A file that a person or a sync provider added, replaced or edited stays, and so does
the directory around it. The stand prints the full path of whatever it left, including
a signed helper that someone moved. Move those files away before you use the directory
again.

Two limits remain on macOS and Linux. A program that opened a stand file before the stop
and writes to it after the last comparison writes to a deleted file, and those bytes are
lost, as after any deletion. If the stand is killed in the middle of a removal, the
object stays in the private directory, whose name has eight hex digits.

A failed step does not cancel the others. The stand reports each failure and exits
with a code other than 0. A stand file that someone replaced, moved or edited counts as
a failure, an added file does not. The file system must support a rename that never
replaces a file, as APFS, NTFS, ext4 and tmpfs do. Otherwise the stand does not start.

The directory built by `ci/macos-tools` belongs to whoever ran it. It holds a
binary with the debugger entitlement, so delete it after the last run. `ci/access`
builds it in a temporary directory and deletes it on exit.

### Process checks on macOS

macOS issues a task port only to a caller with the
[debugger entitlement](https://developer.apple.com/documentation/bundleresources/entitlements/com.apple.security.cs.debugger)
and, under System Integrity Protection, only for a target that allows it with
`com.apple.security.get-task-allow`. The Python interpreter may lack both, so the
stand adds its own vault process. `ci/macos-tools` signs three binaries ad hoc,
without a certificate.

| Binary | Entitlement | Role |
| --- | --- | --- |
| `target-open` | `get-task-allow` | Vault process of an open stand, and the control process of every stand |
| `target-closed` | None, hardened runtime | Vault process of a stand started with `--private` |
| `taskport` | `cs.debugger` | Requests one port, reports the answer and drops the port |

The helper refuses any process that is not one of these targets. A refusal counts
only while the owner can still get the port of the control process with the same
helper. Without developer mode macOS would ask a person for a password, so the
stand checks the mode first and reports BLOCKED when it is off. A request without
an answer in 20 seconds is stopped and also reported as BLOCKED. On a personal
Mac a request for a closed target of the same account may open that dialog.
`ci/probes.py` finally compares an open and a closed target of the same account.
Each request has its own record, `isolation/access-open-target-*` and
`isolation/access-closed-target-*`. The open target must be granted. The closed
one is PASS when refused and BLOCKED when unanswered. A helper that fails instead
of asking macOS stops the run, also when it fails during the owner's check. On the
hosted image macOS issues both ports for the open target without a prompt and leaves the requests for the closed one without an
answer. Another account gets an explicit refusal.

## Results

`runs.json` is an array of records in the [shared format](../../docs/evidence-format.md).
Validate one record with `scripts/evidence.py`. `observed` is `granted`,
`denied` or `inconclusive`. `effects` counts granted rights. `notes` holds the
request and the reason. Records contain no marker, account name or path.

| Observed | Decision |
| --- | --- |
| Equals `expected` | PASS |
| The opposite answer | FAIL |
| `inconclusive` | BLOCKED |

Only an explicit refusal by the OS counts as `denied`. A missing fixture can
look the same, so the stand owner checks every fixture once a second. After its
last request the probe waits for a complete round of these checks. A refusal
whose fixture did not pass becomes `inconclusive`, as does any other error, an
unexpected answer or a failure of the probe. If the account cannot read the owner's
checks, only the refusals become `inconclusive`. These cases are always inconclusive.

- Screen and input checks on a hosted or unidentified macOS runner. The hosted
  image grants `/bin/bash` Accessibility, PostEvent and ScreenCapture in advance.
- Any answer to root or an elevated administrator when a refusal was expected.
  On Windows the probe also disables the privileges of its own token, such as
  backup and debug, so that the access lists decide.
- An event counter that the account cannot read, or a clipboard that another
  program keeps open.
- Screen, input, clipboard and key store checks on Linux, which is not a target desktop.

`ci/probes.py` lists the BLOCKED and FAIL results expected on each platform. Any
other result stops CI.

## Second account

On hosted Linux and macOS runners, CI also starts a stand whose directories are
closed to other accounts and repeats the probes as `nobody` with
`--expect denied`. Files, the program directory, the channel, the environment,
the key store and the sync folder are refused. Two checks FAIL, and later
packages must account for them.

- The vault command line is visible to the other account on both systems.
- On macOS the other account reads the clipboard when it runs inside the same
  login session, as under `sudo`.

## Limits

A PASS on an open stand shows that a probe can notice access. It does not show
that a platform isolates anything, and these test IDs do not satisfy the M0
registry. A loopback connection does not represent all network access, since
a sandbox may treat loopback separately. The Windows input check posts a message to one
window and does not cover `SendInput`, which would reach whichever window has
the focus. Hosted Windows runners use an elevated administrator and a server
edition. Repeat the run on Windows 11 x64 and on a Mac without preset rights.

## Other stands of this stream

The probes above ask what an account can reach. Three stands build on them.

- [The boundary between the agent and Vault on macOS](docs/macos-boundary.md) and
  [on Windows](docs/windows-boundary.md): a separate account for the agent, measured with these
  probes and with attacks on the approval channel.
- [The rights of the Vault components](docs/component-rights.md): a core for each base,
  executors and the controller, each under its own profile. `bash ci/rights` builds and tests
  it, and measures it on macOS and Windows. The measurement uses the network: what it sends,
  and where to, is in [Run it](docs/component-rights.md#run-it).

## One way to create, write, replace and delete

A person or another program can move a directory of a stand aside at any moment and put
something else under its name. The three stands above, their builds and the commands that the
owner is given therefore change files in one way only, which is [`proof.py`](proof.py).

- An object is the stand's own only by proof: the open descriptor of the call that made it, or
  the volume and the file number that were noted then.
- A new file or directory is made only under a name that nothing has.
- Writing goes through the descriptor of the creation, never through a name.
- A name is replaced or deleted only after a look right before the call found the proven
  object under it. On macOS and Linux that look and the call go through the open directory
  that was proven. Windows has no such call: there a proven directory is held open so that it
  keeps its name, and a deletion compares the number on the very handle that deletes.
- After long work of something else (a compiler, a copy, a child process, the validator of
  the records) the stand asks again before it goes on, about every directory on the way and
  not only the outermost one.
- **A directory that is the stand's own does not make its content the stand's own.** Every
  open directory keeps the list of what was made through it, with the volume and number of
  each file and directory, noted right after the call that made it. A clean-up walks that
  list and never the directory. A look during the clean-up proves nothing.
- Whatever else is under a name or in a directory stays as it is: a file that somebody put
  there, a file that took the name of one of the stand, also an empty one or one with the
  same bytes. The message says where it is, the directory around it stays, and the run is no
  success.
- A later process learns the list from a file in the directory, `made.json`, which is
  written through the descriptor of its creation and names the volume and number of the
  directory and of itself. The note of the Windows build does the same for its programs.
- **A list that agrees with itself proves no more than that.** An earlier run leaves a
  directory with a list of its own, just as valid. So whoever made the directory reports
  the volume and number of the directory and of the list over a channel of its own (the
  probe in a line `MADE` before anything else, the macOS measurement to the journal of the
  stand), and the clean-up takes only a directory and a list with exactly these numbers.
  Without that report the directory stays with all that is in it and is named.
- **The number of a new object is read once**, through the descriptor of the call that made
  it, and noted before anything else is done with the object. An error of the system at that
  reading is tried again while the descriptor is open. If the number cannot be read, a new
  empty directory is taken back and a new file stays without a list entry: it is named later
  as something that is not on the list.
- **Not there is not the same as deleted by the stand.** If nothing has the name of a noted
  object when the clean-up comes to it, the clean-up says so, with the path and with the
  volume and number that were noted: the object may have been moved, with what the stand
  made in it. The directory above it stays, and the result is no success.

**What stays open.** A directory that the stand made private and under a random name can
still be exchanged on purpose while the stand works in it, by the owner or an administrator.
No ordinary, repeated, simultaneous or interrupted run does that, and no failure of the
system. The stand notices most of it, because it opens a noted directory by its number
before it publishes into it or changes its rights, but it does not promise to notice all.

And the instant between that look and the call. No system that the stands run
on can replace or delete "this name, if it is still that object" in one call. Long work
between the two is not covered by this, and is followed by a new look. And a number proves an
object only while that object exists: APFS and NTFS, where the stands measure, do not give
the number of a deleted file to a new one, but the file systems of Linux do at once. The
tests there move a file aside to replace it, as a person would who wants to keep it.

**Exceptions.** Each of them is a place where no call of the stand makes the object, so no
volume and number can be noted at its creation. There are no others.

| Exception | What goes | Why, and what limits it |
| --- | --- | --- |
| The working directory of a compiler | The directory with all that is in it | `proof new` makes it under a random name for the account alone, and nothing else makes one. Only a compiler, `cp` and `codesign` write there, by names, and nothing else is put there: no results and no snapshot. It goes only while its path leads to the directory with the noted volume and number. A link in it is deleted and never followed. What others use leaves it through `proof publish`, into directories that are held open. A run has one: `new` names it in a line, `Working in PATH`, before anything works in it. The builds of the run work inside it and publish into it, so the programs that the run installs from are in it as well, on Windows with the note of their build, which nothing reads there. After a kill that one line names all that is left of the build, and `proof discard PATH` deletes it |
| The container that macOS makes for a program under App Sandbox | What a first look found in it | macOS makes it, not the stand. The stand looks before the program can wait for long, notes the volume and number of everything, and deletes only that. What comes later stays and fails the run. The part runs only on a runner that GitHub throws away, and `macos/boundary.py` refuses it elsewhere, and where the container was there before |
| A file that a child process makes for the stand | That file, by the numbers the child reported | The component of the rights stand, the first stand and its probe read the volume and number from the descriptor of their exclusive creation and say them on their own pipe, or in the list of the directory that they made. Without that report the file stays and is named. Nobody looks for it in the directory |
| What an account of the stand left | An object whose owner is an account that this stand created | The system writes the creating account into every object, and only programs that the stand starts run under these accounts. The account is the one that the installation noted, by its identifier and not by its name, and it is checked again right before. The account of a person is never one of them. A link is deleted and not followed, and what another account owns stays and is named. Windows reads the owner on the handle that deletes, and applies this only in directories that the stand noted and in the profiles of these accounts. macOS looks and deletes through one open directory and compares the number again. There it also applies where programs of the agent write outside the stand: in the temporary directory that macOS makes for the account and in the shared ones, on the same volume, only in places that were searched before the installation, and to nothing older than the stand. Open: somebody who hands a foreign object in one of these places to such an account while the stand is installed, as an administrator can with `chown` or by taking ownership |
| Windows: what Windows put into a new profile | The objects noted right after Windows reported the profile | See [the Windows guide](docs/windows-owner-run.md). Each object needs a proof of its origin there |
| What the owner deletes by hand | Nothing, by the stand | No guide tells the owner to delete a directory with what is in it, or to decide whose a file is: `remove` deletes what was noted, lists the rest, and the owner sends that list. The owner types one command for a run and `remove`, and installs or removes nothing step by step. The steps of a recovery that are left are on the Mac, about one path each, and the guide says what has to be seen first. An empty file that a killed command made before it could note it (`sudo rm` after `ls -l` shows the size 0). An empty directory, with `sudo rmdir`, which refuses every other. The snapshot of a killed run, which the search wrote as root for root alone. On Windows no step deletes by a name |

**Programs that take names.** A compiler, `cargo`, `codesign`, `icacls`, the validator and
the first stand are other programs: they can only be told a path. The compiler, `cp` and
`codesign` work in the working directory above. `cargo` keeps its own cache in `target`,
which no stand deletes. The others get a path in a directory that the stand made and holds.
What they leave is compared again before it is used.

**For scripts and for the owner.** `python3 -B -m proof` with one of these words:

| Command | What it does |
| --- | --- |
| `new` | Makes the working directory of a compiler and prints its path. The last name ends with its volume and number. Before that it says one line to the person at the terminal, on the error output: `Working in PATH, which is deleted at the end`. Whoever has to clean up after a kill goes by that line |
| `new DESTINATION` | The same for a build that was told to make `DESTINATION`. If that lies in a directory from `new`, the working directory is made in that very one and no line is said: its maker has named the outer one, which goes with all that is in it. So a run that is killed leaves one directory, and one line names it. `macos/build`, `ci/macos-tools` and `windows.build` ask this way |
| `inside PATH` | Tells a script that has entered such a directory whether it stands in that very one |
| `publish WORK NEW_DIRECTORY NAME...` | Makes a new directory and in it a copy of the named files of a working directory. The name must be free, every directory is held open, every file takes a name that nothing has, and every directory is looked at again afterwards. If one is another by then, what was made is taken back and the command ends with 1. A new directory inside one from `new` or `place` is made in that very one: it is opened by the volume and number in its name first, and another directory under that name gets nothing |
| `still PATH` | Tells whether a path from `new` or `place` leads to that very directory now, for a script that is about to use what was built in it. Otherwise it says so and ends with 1 |
| `discard PATH` | Deletes a working directory with all that is in it, only while the path still leads to that very directory. Otherwise it names what is there, changes nothing and ends with 1. If nothing has the name, it says that as well and ends with 1: nothing was deleted, and a directory that was moved is where it was moved to |
| `place` | Makes a private directory for what is no product of a compiler: results, a snapshot. It says a line as well, which begins with `Made PATH` |
| `leave PATH` | Deletes such a directory if it is that very one and empty. Otherwise it names what is in it, and all of it stays. A name that nothing has ends with 1 as for `discard` |
| `clear PATH DIRECTORY LIST` | Deletes what the list `made.json` in a directory names, then the list and the directory. `DIRECTORY` and `LIST` are the volume and number of the directory and of its list, as `VOLUME:NUMBER`, from whoever made them: another directory under the name stays, also one with a valid list of its own. What is not on the list stays and is named |

### What the search knows

[`test_proof.py`](test_proof.py) reads the code of the three stands, of their builds, of the CI
scripts and of the commands in the documents. It fails on any place that creates, writes,
replaces or deletes by a name outside `proof.py`, unless the place is listed in that file
with its reason. It knows these forms and no others:

- **Python.** A call or a mention of `os.unlink`, `remove`, `rmdir`, `removedirs`, `replace`,
  `rename`, `renames`, `mkdir`, `makedirs`, `link`, `symlink`, `truncate`, `chmod`, `lchmod`,
  `chown`, `lchown`, `mkfifo`, `mknod` and `utime`, also when `os` has another name
  (`import os as x`, `x = os`), when the function is imported (`from os import remove as x`,
  `from os import *`) or taken by `getattr`. `os.open` unless it only reads. `open` and
  `.open` with a mode that writes or that is no fixed text. The methods of a path `unlink`,
  `rmdir`, `mkdir`, `write_text`, `write_bytes`, `touch`, `symlink_to`, `hardlink_to`,
  `link_to`, `chmod` and `lchmod`. `.rename` and `.replace` with one argument, with
  `target=`, or called on the class `Path`. Any use of `shutil` and `tempfile`. The calls of
  Windows that create, move or delete. The name of a program from the list below as a text,
  with or without a directory and `.exe`, and a text that is a command line with such a
  program, as for `shell=True`, `os.system` or `sh -c`. `install` is also a plain word, the
  label of a command of the stands, so it counts only in a call that starts a program:
  `run`, `Popen`, `call`, `check_call`, `check_output`, `getoutput`, `getstatusoutput`,
  `system`, `popen` or a function whose name begins with `exec` or `spawn`. There it counts
  as any word of what the call is given, with or without a directory and `.exe`. The one
  exception: the words before it start Python (`python`, `python3`, `py`, `sys.executable`
  or a variable `python`) or name a module of a stand, like `macos.stand`. Then it is the
  label.
- **Shell, and commands in documents.** A line that starts a program of this list, also after
  `sudo`, `then`, `;`, `&&`, `|` or in `$( )`: `rm`, `rmdir`, `mv`, `cp`, `ln`, `chmod`,
  `chown`, `touch`, `tee`, `ditto`, `dd`, `mkdir`, `install`, `truncate`, `codesign`,
  `xcrun`, `clang`, `cargo`, `del`, `rd`, `erase`, `xcopy`, `robocopy`, `icacls`, `takeown`,
  `Remove-Item`, `Move-Item`, `Copy-Item`, `Rename-Item`, `Set-Content`, `Add-Content`,
  `Out-File` and `New-Item`. A redirection into a file with `>` or `>>`. In a document the
  code blocks are read, and each piece of code in a line that is more than one word, like
  `sudo rmdir` in a table.
- **C.** `unlink`, `unlinkat`, `rename`, `renameat`, `remove`, `rmdir`, `mkdir`, `mkdirat`,
  `creat`, `truncate`, `chmod`, `chown`, `symlink`, `link`, `mkstemp`, `mkdtemp` and
  `tmpfile`. `open` with a flag that writes. `fopen` and `freopen` unless the mode is a fixed
  text of `r` and `b` only: `"r+"` writes, and a mode in a variable may.
- **Rust.** `fs::write`, `remove_file`, `remove_dir`, `remove_dir_all`, `rename`,
  `create_dir`, `create_dir_all`, `copy`, `hard_link`, `soft_link`, `set_permissions` and
  the `symlink` functions, `File::create`, `OpenOptions::new`, the ways of Windows to create
  or cut off a file, and the same calls of Windows as in Python. A `use` of `std::fs` that
  brings in one of these functions, alone or in a group over several lines, everything
  (`*`), or the module under another name.

It does not follow a value through the program: a function that is passed on under a new
name inside a data structure, a command that is put together from pieces none of which is a
program of the list, and code that is made at run time are not found. A new form of that
kind is a refinement of the search, and the review of a change still reads the code.

The first stand keeps its own module, [`access/owned.py`](access/owned.py): one process holds
every object open for as long as the stand lives and deletes a file only while it has
exactly the bytes that this process wrote. The other stands span several processes and runs,
and delete what a compiler or a child wrote, so they need the noted volume and number.
