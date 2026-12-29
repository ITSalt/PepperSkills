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
  the records) the stand asks again before it goes on.
- Whatever else is under a name stays as it is, the message says where it is, and the run is
  no success.

**What stays open.** The instant between that look and the call. No system that the stands run
on can replace or delete "this name, if it is still that object" in one call. Long work
between the two is not covered by this, and is followed by a new look.

**Programs that take names.** A compiler, `cargo`, `codesign`, the validator and the first
stand are other programs: they can only be told a path. They get a path in a directory that
the stand made and holds, or they start in a directory that the script entered and checked.
What they find there afterwards is compared again before it is used.

**For scripts and for the owner.** `python3 -B -m proof new` makes a temporary directory whose
name ends with its volume and number, and `python3 -B -m proof discard PATH` deletes it with
all that is in it only while the path still leads to that very directory. Otherwise it names
what is there, changes nothing and ends with 1.

[`test_proof.py`](test_proof.py) reads the code of the three stands, of their builds, of the CI
scripts and of the commands in the documents. It fails on any call that creates, writes,
replaces or deletes by a name outside `proof.py`. The few places where a system leaves no
other way are listed in that file, each with its reason: the layer of the installed Windows
stand, which has to give a new object its access list in the call that creates it and works
through handles for the same rule, the programs that take names, and the programs that the
stands measure. The first stand keeps its own module, [`access/owned.py`](access/owned.py):
one process holds every object open for as long as the stand lives and deletes a file only
while it has exactly the bytes that this process wrote. The other stands span several
processes and runs, and delete what a compiler or a child wrote, so they need the noted
volume and number as a second proof.
