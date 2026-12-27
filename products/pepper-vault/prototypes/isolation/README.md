# Access probes for the isolation stream

The probes show whether the operating system keeps an agent account away from
Vault components. They run only against a synthetic stand that the test starts
itself. Each probe requests one right, records the answer and releases the
right at once. No probe reads process memory, replaces a file, bypasses a
protection or raises its privilege. Every value in the stand is a random marker.

## Run

Use Python 3.10 or later from this directory. Start the stand as its owner and
keep standard input open. It prints `READY` and cleans up when input closes.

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

`bash ci/access` runs the unit tests, starts a stand, runs all probes, checks
the marker finder and validates every record. It needs `jsonschema`.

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

The stand leaves a clipboard with other data untouched on personal machines, so
clear it before the run. On hosted runners the stand replaces it.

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

Only an explicit refusal by the OS counts as `denied`. Any other error, an
unexpected answer or a failure of the probe is `inconclusive`. These cases are
always inconclusive.

- Screen and input checks on a hosted macOS runner. Its image grants `/bin/bash`
  Accessibility, PostEvent and ScreenCapture in advance.
- Any answer to root or an elevated administrator when a refusal was expected.
  On Windows the probe also disables the privileges of its own token, such as
  backup and debug, so that the access lists decide.
- A refused macOS task port. A caller without the debugger entitlement is
  refused on an open stand too. The probe does not claim that entitlement.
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
