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
| For the account of the service | Windows makes a profile `C:\Windows\ServiceProfiles\pvb-service-MARK` and its entry in the list of profiles. The stand puts a file in the place of the picture that Windows would draw, `NT SERVICE+pvb-service-MARK.dat` in `C:\ProgramData\Microsoft\User Account Pictures` |
| Until the measurement ends | Two window stations, a second desktop, two named pipes |
| Until the access probe ends | An entry in Credential Manager, a key `Software\PepperVaultStand-…` in your registry, a synthetic text in an empty clipboard |
| The results, which stay | The directory that you name, below `vault-windows-results` in your home directory |

The stand uses the token of your desktop to start programs under your account. It never asks for
your password. It changes no firewall rule, no security policy and no setting of Windows.

## What removal deletes

Removal runs as an administrator. It deletes an object only with proof that the stand made it, and
checks that proof on the open object, not on its name. That the journal announced an object is no
proof. The journal also has to confirm that the stand made it, and it does so only after the creation
itself reported success. After one that failed, whatever is there stays. If in doubt, the object
stays and is named with its full path, and the command ends with a code other than 0.
Removal changes no rights and no owner of anything. It only deletes.

| Object | Proof |
| --- | --- |
| Programs, settings, test data | Volume and file number in the journal, and the digest of the content |
| Directories of the stand | Volume and file number in the journal |
| Other files inside them | The owner is an account of the stand |
| Profile of the service | One of the proofs [below](#the-profile-of-the-service). The owner alone is none, except for the account of the service itself |
| Picture of the service | The file number and the content of a file that the stand put there itself, before Windows could draw one. The stand holds it open until the service runs, so nobody can replace it meanwhile. Another file in its place stays |
| Services | The journal confirms the creation. Title with the mark, command line and account |
| Registry of the service in memory | The SID of its account, after the service and all its programs are gone. If Windows itself still has it open, it stays until you restart |
| Entry of the service account in the list of profiles | The SID of that account, and a path in the entry that leads to the profile of the stand. An entry without a path stays. After the removal a look has to show that it is gone |
| Accounts | SID in the journal, name, and comment with the mark |
| Processes | The SID in the token of the process, asked again before it is ended |
| Links, junctions, other volumes | A link goes only if an account of the stand owns it or if it is one of the links of a new profile, and it is never entered. An object on another volume stays |
| What the access probe put under your account | None, it is only named. The probe removes it itself |
| Anything else | None, it stays |

### The profile of the service

Any program with enough rights can write into this profile, also while Windows makes it. An owner such as
the administrators or the system therefore proves nothing. Removal deletes only:

- what belongs to the account of the service itself, which the stand made,
- what Windows copied from the default profile, the directory `Default` next to yours: the same path is there,
  with the same content, the same kind and, for a link, the matching target,
- the registry of the account, `NTUSER.DAT` and `AppData\Local\Microsoft\Windows\UsrClass.dat`, if
  Windows had loaded it from exactly there, and its logs: `.LOG1`, `.LOG2`, and the three files whose
  number stands in the head of the registry file. That head counts only if its whole first block of
  4096 bytes is there, its checksum fits and it has such a number. Otherwise these three files stay,
- two things that Windows makes in every new profile: the directory `AppData\LocalLow`, and `ntuser.ini`
  with a content that is always the same.

The names of these three logs are exact: `NTUSER.DAT` or `UsrClass.dat` in its own directory, the number, and
`.TM.blf` or `.TMContainer0000000000000000000` with `1` or `2` and `.regtrans-ms`. A file with any other
number stays. Such a name proves that the file belongs to a registry that the stand itself saw loaded
for this account. It does not prove what is in it: Windows writes into the registry and its logs all the
time, so their content is not compared. An administrator who writes into one of these very files is not noticed.

The stand looks for these proofs right after the first start of the service and notes the file number, for a
file outside the registry also the content. Both have to be the same at the removal. **Everything else
in the profile stays and is named, and so are the directories above it.** That includes files of Windows
that it changed or added later. The list is from Windows Server, and Windows 11 may make more. So this
step can need you, see [After an interrupted run](#after-an-interrupted-run).

### The search

**Before it deletes anything, every removal searches** the fixed volumes that have a letter or a
folder, for files of these accounts and for names with the mark. What it finds outside its own places is
only named. The search for names is complete. **The search for files of the accounts is not:** it reads
the owner only of objects that changed since the day before the installation. A program that sets
this time back on purpose would escape it.

The accounts go after the files, then the programs with the search program, and the journal is the
very last. A problem stops this order where it happens. The last line of the report looks again and
names what is still there under a name of the stand. As long as the journal is there, `remove` can be
repeated until it has nothing more to say. Without its journal the stand proves nothing, deletes
nothing and lists what it found.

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

Do not close the window yourself, and do nothing else in between. A step counts only if the window
reported exactly this order: the request, then your decision or the lock, and nothing more. If the
computer went to sleep or another user took over before you locked the screen, that already ended
the request, and the step is BLOCKED. Repeat the run then.

The service also has to confirm that your action ended the request. If the two minutes were over first,
even by a moment, the step is BLOCKED, whatever the window showed.

`runs.json` and `table.md` in the result directory hold no account names of yours. Read them
before you share them. The output in Terminal can contain paths.

### How it ends

A personal run has 156 records. It leaves out the three about a second sign-in of the owner,
which would need your password. Terminal lists every result that differs from a hosted runner. A
different answer of a probe is a finding, not an error.

| Record `removal` | Exit code | Meaning |
| --- | --- | --- |
| PASS | 0 | The installation was complete, the access probe cleaned up, everything was read, and nothing is left |
| BLOCKED | 1 | Nothing was found, but it is not proven. The installation failed, something could not be read, or nobody saw the access probe clean up. The record names the reason. Repeat the run when the cause is gone |
| FAIL | 1 | Something is left, or changed during the run. Terminal names it |

- **Expect one restart.** Windows can keep the registry of the service account open after the service
  is gone. Then `removal` is FAIL with `is still loaded`, and the last line names what is still
  there. Restart the computer and run `remove`, see [below](#after-an-interrupted-run). Keep its last
  line together with the results: the record itself does not change any more.
- A program that installs or updates itself during the run shows up as a difference too.

The records `windows11-*` sum up the run. Each needs the complete run: the installation, all 156
records, and no broken part. For the approval and the lock screen the window must have reported
your decisions and the lock, and the service that they came in time. If anything is missing, they are BLOCKED and name what is missing.

`windows11-boundary` needs every attack to be answered. `access-clipboard-read` gives no clear
answer from the window station of the agent, so expect this summary to stay BLOCKED for that
reason alone, see [the results](windows-boundary.md#a-separate-account-for-the-agent).

`windows11-execution-containers` stays BLOCKED in every run. It only notes whether this
computer has the interface at all, see [the comparison](windows-boundary.md#microsoft-execution-containers).

## Install and remove by hand

```powershell
$build = Join-Path $env:TEMP "pv-build-$(Get-Random)"
python -B -m windows.build $build
if ($LASTEXITCODE -eq 0) {
    python -B -m windows.stand install --build $build
    python -B -m windows.stand remove
    python -B -m windows.build --remove $build
}
```

The build makes its directory itself and fails if that name is taken. Then it has changed nothing,
and nothing is installed or removed: the lines in the braces run only after the build of this very
block has succeeded. A build that fails later, for example in the compiler, removes what it made
itself and says so.

`--remove` never deletes by name: the build leaves a note in its directory, and `--remove` deletes
only the programs and the directory that this note proves. The note names the volume and the file
number of the directory, of itself and of every program that the build made. A file that took the
name of a program has another number: it stays, also if it is empty or has the same bytes, the
command names it and ends with 1. A program that is not at its name any more is named with its
volume and number: the command did not delete it, and if it was moved it is where it was moved
to. Delete and move nothing yourself then: send what the command printed to whoever asked you to
run the stand. The note proves that a
build made the directory, not which one. **Do not run `--remove` after `exists already`**: what is under that
name is not from this build, and it may be an earlier build that you still need. For a directory
without a note it says `has no note of a build` and touches nothing in it.

If you stopped the build yourself, its directory stays with a note. Then, and only then, run the
last line of the braces by hand.

## After an interrupted run

```powershell
python -B -m windows.stand remove
```

It can be repeated. It is done when it says `The volumes were searched`, how many objects that were, and
`the stand is removed`. It says so only after a complete search in this very call. Until then it
lists what stays and why, and its last line names what is still there under a name of the stand.

**Everything that it lists may be yours or that of another program. Delete, move and rename none of
it yourself.** No line asks you to decide whose an object is. Where the table says *send the lines*,
copy all that `remove` printed and send it to whoever asked you to run the stand. The lines hold
paths, names of accounts and numbers, and no content of a file. Run `remove` again when you are
told to.

| Message | What to do |
| --- | --- |
| `The stand is not installed` | Nothing. There is no directory of the stand |
| `is not from the stand`, `is not the file`, `is not the directory`, `was changed` | Somebody else made or changed it, or nothing proves that the stand made it. It stays. Send the lines |
| `stays with what is in it` | Nothing to do for this directory itself. It goes once the objects named above it are gone |
| `The journal announced it, but does not show that the stand made it` | The installation stopped at this very object, or somebody else had it there before. Send the lines |
| `but is outside the stand` | It belongs to an account of the stand, so a program of the stand probably wrote it. Send the lines |
| `has the mark of the stand in its name` | The name proves nothing, and the message says whom it belongs to. Leave it where it is and send the lines |
| `cannot be searched` | Something keeps this place closed. Close the programs that you started since the run and run `remove` again. If it says the same, send the lines |
| `is on another volume` | It may hold files of yours. Unmount that volume and run `remove` again |
| `Windows still has it` | Close the list of services and Task Manager, and run `remove` again |
| `is still loaded` | Restart the computer and run `remove` again |
| `Credential Manager of`, `is not loaded`, `Nothing shows that it is from the access probe`, `Its value is the one that the access probe wrote` | See [the access probe](#the-access-probe) |
| `Still there under a name of the stand` | What this removal left, with the journal. Nothing to do for this line itself, the lines above say why |
| `Could not be looked at` | Windows gave no answer about these, so they may be there or not. Run `remove` again |
| `The volumes were not searched` | A problem in the lines above came first. Follow the row of that line, then run `remove` again |
| `is missing or was changed, so nothing shows what is left` | The search program of the stand is not there, or the installation stopped before it was. Build it again as in [Install and remove by hand](#install-and-remove-by-hand), then run `python -B -m windows.stand remove --build $build` |
| `has no path any more` | The entry of the service account in the list of profiles lost its value `ProfileImagePath`, so somebody changed it. Change nothing there. Send the lines |
| `is still there` after `The entry` | Windows did not drop the entry in the list of profiles. Run `remove` again. If it says the same, send the lines |
| `The head of`, `is incomplete or was changed` | The registry file of the service account does not show which transaction logs are its own, so they stay. Send the lines |
| `belongs to someone else now`, `is not the stand's own account` | Nothing was done to it. Leave the account alone and send the lines |
| `from another version of the stand` | Nothing was changed. Send the line: the version that installed the stand removes it |
| `was changed or damaged`, `has no complete line`, `No journal proves` | Nothing was done, and no command can do more. Send the lines |

The rest of the stand can wait for the answer: accounts that are still there have passwords that
nobody knows, and nothing of it starts by itself.

### Where is it from?

This part is for whoever gets the lines. It is no step of the run.

A name, even one with the mark, proves nothing. An object is from the stand only if **all** of this fits:

1. **Time.** It was made during the run. Compare with the journal:
   `Get-Item 'C:\Program Files\PvBoundaryStand\journal.txt' | Format-List CreationTime, LastWriteTime`
2. **Owner.** It belongs to an account of the stand or to the administrators. `(Get-Acl PATH).Owner`
   shows it. What belongs to the person at the computer may be that person's own.
3. **Content.** A file of the stand is a program `pvb-….exe`, a settings file, or a line that starts with
   `synthetic`. An account has the description `Pepper Vault boundary stand MARK`, a service has it as
   display name, and its command line leads to `C:\Program Files\PvBoundaryStand\bin`.
4. **Nobody else.** No other program and no other user of this computer uses it.

Only if all four fit can the object go by hand: one object with its full path at a time, never a
directory with what is in it, and `remove` runs again afterwards. **If one does not fit or is not
sure, the object stays.**

- The entry of the service account in the list of profiles is a key below
  `HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList`, named by the SID
  that the message prints. Its value `ProfileImagePath` names the directory.
- The transaction logs of the registry file are the files in the profile whose names end in
  `.TM.blf` or `.regtrans-ms`.
- For another version, `git reflog` shows what was checked out at the installation. That version
  is checked out, its `remove` is run, and the checkout returns.

### The access probe

The access probe puts three things under your account and removes them itself, also when it fails. Only if
the run is killed can they stay. `remove` names them, but does not touch them.

| Object | What to do |
| --- | --- |
| Entry `PepperVaultStand-…` in Credential Manager | Windows drops it when you sign out |
| Synthetic text in the clipboard | The same |
| Key `HKEY_CURRENT_USER\Software\PepperVaultStand-…` | It stays. If the message says `Its value is the one that the access probe wrote`, its random content matches the journal, so it is from the probe: remove this one key, with the full name that the message prints, in the Registry Editor. If the message says `Nothing shows that it is from the access probe`, keep it and send the line |

Sign out of Windows, sign in with the same account and run `remove` again. `is not loaded` means that
the account which took part in the run is not signed in.

### Temporary files

A killed run can also leave a directory `pv-…` with the built programs in the temporary directory
of the administrator, and beside it the working directory of the compiler, `pv-build-…`. Other
programs may use such names too. The first is from the run if it holds nothing but a directory
`build`. Do not delete either by name. Let the build remove what it made, with the full path of
that directory:

```powershell
python -B -m windows.build --remove PATH\build
```

It deletes the programs, the working directory of the compiler, which its note names with path,
volume and number, and its own note, and says what else it found. The directory of the compiler
goes with all that the compiler put below it, once it is proven to be the directory that the
build made. Nothing below it is compared one by one. A build that was killed in the instant
between the creation of an empty program file and the note about it leaves that empty file: the
command names it with its full path and does not delete it. `(Get-Item PATH).Length` with that path
has to print `0`. Only then delete this one file, `Remove-Item PATH` without `-Recurse`, and run
the command again. If it prints another number, or the command names anything else, delete
nothing and send what it printed. The directory `pv-…` around it is empty then, and `Remove-Item`
without `-Recurse` deletes it. If it asks whether to delete what is in the directory, answer No.

## What stays

- The result directory.
- The entries that Windows writes to its event logs about accounts, sign-ins and services.
- What you installed for the run: Rust, the build tools and Python.
