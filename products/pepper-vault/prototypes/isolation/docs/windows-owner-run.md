# Run the Windows boundary stand on a personal computer

The hosted runner is Windows Server without a person in front of it, see
[the results](windows-boundary.md). What concerns Windows 11 x64 stays BLOCKED until this run. The
stand holds synthetic data only. Do not put real secrets into its directory.

## What it changes

Installing needs an administrator. The accounts that it creates are ordinary ones without a
group, with a random password that is written down nowhere. `MARK` stands for eight random
characters, new for each installation.

| Object | Place |
| --- | --- |
| Accounts | `pvb-agent-MARK`, `pvb-other-MARK` |
| Services, started only on demand | `pvb-service-MARK` under a virtual account, `pvb-raise-MARK` under LocalSystem |
| Everything else | `C:\Program Files\PvBoundaryStand` |
| Created by Windows for the service | A profile `C:\Windows\ServiceProfiles\pvb-service-MARK`, its entry in the list of profiles, and a picture `NT SERVICE+pvb-service-MARK.dat` in `C:\ProgramData\Microsoft\User Account Pictures` |
| Until the measurement ends | Two window stations, a second desktop, two named pipes |
| Until the access probe ends | An entry in Credential Manager, a key in your registry hive, a marker in an empty clipboard |
| The results, which stay | The directory that you name, below `vault-windows-results` in your home directory |

The stand uses the token of your desktop to start programs under your account. It never asks for
your password. It changes no firewall rule, no security policy and no setting of Windows.

## What removal deletes

Removal runs as an administrator. It deletes an object only with proof that the stand made it, and
checks that proof on the open object, not on its name. If in doubt, the object stays and is
named with its full path, and the command ends with a code other than 0.

| Object | Proof |
| --- | --- |
| Programs, settings, test data | Volume and file number in the journal, and the digest of the content |
| Directories of the stand | Volume and file number in the journal |
| Other files inside them | The owner is an account of the stand |
| Profile and picture of the service | The file numbers noted right after Windows made them. In the profile also the account of the service as owner |
| Services | Title with the mark, command line and account |
| Registry of the service in memory | The SID of its account, after the service and all its programs are gone. Windows itself may still have it open. It is taken out of memory all the same |
| Accounts | SID in the journal, name, and comment with the mark |
| Processes | The SID in the token of the process, asked again before it is ended |
| Links, junctions, other volumes | A link goes only if an account of the stand owns it, and is never entered. An object on another volume stays |
| Anything else | None, it stays |

Before it deletes anything, it searches all local volumes for files of these accounts and for names
with the mark. What it finds outside its own places is only named.

The accounts, the search program and the journal go last, and only if nothing else is left. So
`remove` can be repeated until it has nothing more to say. Without its journal the stand proves
nothing, deletes nothing and lists what it found.

## Before the run

- Use Windows 11 on x64, signed in to your own desktop, not over Remote Desktop or SSH.
- Install the Rust version from `rust-toolchain.toml` and the Visual Studio Build Tools with the
  C++ workload.
- Install Python 3.10 or later **for all users**, from python.org. The agent account has to run it. The
  one from the Microsoft Store belongs to a single account. Then `python -m pip install jsonschema`.
- Close programs with unsaved work. You will lock the screen once.
- Empty the clipboard with `Set-Clipboard $null`. If something is in it, the stand leaves it
  alone and that check is BLOCKED.
- If Smart App Control or a company policy stops unsigned programs, the run stops as well. Do not
  switch protection off for it. Report the message instead, it is a result.

## Run

Open Terminal with **Run as administrator** and go to
`products\pepper-vault\prototypes\isolation`.

```powershell
$out = "$HOME\vault-windows-results\$(Get-Date -Format yyyy-MM-dd-HHmmss)"
python -B -m windows.boundary --output $out
```

Every run needs a new directory. This one is named after the time, so the same two lines work
again. If the administrator is another account than yours, `$HOME` is theirs.

It builds the programs, installs the stand, measures it, searches all local volumes and removes
the stand. The search looks at every name on them and can take ten minutes or more. Windows open and close by themselves. Do not touch them until Terminal asks you to. It
then tells you what to do in the window `Pepper Vault boundary stand`. A request expires after
two minutes.

1. Press Allow.
2. Press Deny.
3. Press nothing, lock the screen, wait five seconds and unlock it.
4. Press nothing. The window closes by itself.

`runs.json` and `table.md` in the result directory hold no account names of yours. Read them
before you share them. The output in Terminal can contain paths.

### How it ends

A personal run has 156 records. It leaves out the three about a second sign-in of the owner,
which would need your password. Terminal lists every result that differs from a hosted runner. A
different answer of a probe is a finding, not an error.

| Record `removal` | Exit code | Meaning |
| --- | --- | --- |
| PASS | 0 | Everything was searched and nothing is left |
| BLOCKED | 1 | No difference was found, but something could not be read before or after. Terminal names it as `Not searched`. Repeat the run when the cause is gone |
| FAIL | 1 | Something is left, or changed during the run. Terminal names it |

A program that installs or updates itself during the run shows up as a difference too.

`windows11-execution-containers` stays BLOCKED in every run. It only notes whether this
computer has the interface at all, see [the comparison](windows-boundary.md#microsoft-execution-containers).

## Install and remove by hand

```powershell
$build = Join-Path $env:TEMP "pv-build-$(Get-Random)"
python -B -m windows.build $build
python -B -m windows.stand install --build $build
python -B -m windows.stand remove
Remove-Item -Recurse $build
```

## After an interrupted run

```powershell
python -B -m windows.stand remove
```

It can be repeated. What to do depends on what it says:

| Message | What to do |
| --- | --- |
| `The stand is not installed` | Nothing. Everything is gone |
| `is not from the stand`, `is not the file`, `is not the directory`, `was changed` | Look at what it names. Move it away if it is yours, else delete it, and run `remove` again |
| `is from ... or has its mark` | A program of the stand wrote outside. Look at it, delete it yourself, and run `remove` again |
| `cannot be searched` | Something keeps this place closed. Close that program, or repair or unlock the volume, and run `remove` again |
| `is on another volume` | It may hold files of yours. Unmount it and run `remove` again |
| `Windows still has it` | Close the list of services and Task Manager, and run `remove` again |
| `is still loaded` | Restart the computer and run `remove` again |
| `stopped while Windows was making this profile` | The directory is named after the service of the stand. Look at it, delete it yourself, and run `remove` again |
| `belongs to someone else now`, `is not the stand's own account` | Nothing was deleted for it. Find out who made that account before you do anything |
| `from another version of the stand` | Nothing was changed. `git reflog` shows what was checked out when you installed. Check that version out, run `remove` there and return |
| `was changed or damaged`, `has no complete line`, `No journal proves` | Nothing was deleted. Look at what it lists and decide yourself |

A killed run can also leave a directory `pv-…` with the built programs in the temporary directory
of the administrator. Delete it yourself.

## What stays

- The result directory.
- The entries that Windows writes to its event logs about accounts, sign-ins and services.
- What you installed for the run: Rust, the build tools and Python.
