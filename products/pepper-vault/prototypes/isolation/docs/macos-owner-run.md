# Run the macOS boundary stand on a personal Mac

The hosted runner cannot decide the three interface checks, see
[the results](macos-boundary.md). They need a Mac whose programs did not get their
interface rights in advance. The stand holds synthetic data only. Do not put real
secrets into its directory.

## What it changes

Installing needs an administrator. The accounts that it creates are ordinary ones
without administrator rights, and nobody can log in to them.

| Object | Place |
| --- | --- |
| Hidden users and groups | `pvboundary_service`, `pvboundary_agent` |
| Service | `/Library/LaunchDaemons/local.pv-boundary.service.plist` |
| Everything else | `/Library/PvBoundaryStand` |
| Created by macOS for the accounts | Their directories in `/private/var/folders` |
| Written by commands of the agent | Its own files in `/tmp`, `/var/tmp` and the shared user directory |
| Data of the measurement | A directory `/private/tmp/pv-…` at a time. The measurement deletes it |
| The results, which stay | The directory that you name, below `~/vault-mac-results` |

Nothing is installed if any of these names is already in use. The stand never touches
the clipboard of a personal Mac, the login keychain or files outside these places.

## What removal deletes

`remove` runs as root. It deletes an object only if it can prove that the stand made it. If in
doubt, the object stays, `remove` prints its full path and ends with code 1.

| Object | Proof |
| --- | --- |
| Programs, settings, launchd file | The volume and the file number that the stand noted in its journal when it made the file, and the digest. A changed file stays, and so does another file under the name, a copy with the same bytes as well |
| The journal | It names the volume and the number of its own file. A copy of it proves nothing, and `remove` then does nothing at all |
| Directories of the stand, `/Library/PvBoundaryStand` itself included | The volume and the file number that the directory had right after the stand made it. `remove` compares them on the open directory. Another directory under the same name stays as it is, with its rights, its owner and what is in it |
| Accounts | The GUID and the number that the stand gave them |
| Processes and files of the agent | Its account number, if the account still has it and no other account does. The stand takes only numbers that own nothing in the cleaned directories before the installation. A directory that could not be searched then, another volume and a file older than the stand are not cleaned |
| Jobs of launchd | The file that defines the job, with its volume, number and digest in the journal. Another job with the same label keeps running |
| Data of an interrupted measurement | The volume and the number of its directory and of the list in it, which the measurement told the journal right after it made them. `remove` deletes what that list names. Whatever else is in the directory stays with it, and each is named |
| Anything else in these places | None, it stays |

**`remove` also changes rights, and only of directories that passed this check.**

| Directory | While `remove` empties it | If something has to stay in it |
| --- | --- | --- |
| A directory of the stand | Mode 0700 and owner root, so that nobody can put anything in or change a name meanwhile | It gets its former mode and its former owner back |
| A directory that a stand account made inside its own one | Mode 0700. Its owner stays | It gets its former mode back |
| Any other directory, also one under a name of the stand | Nothing | Nothing was changed |

The accounts and the journal go last, and only if nothing else is left. So `remove` can be
repeated until it has nothing more to say.

Without its journal the stand proves nothing. `remove` then deletes nothing at all, not even
its settings, and lists what it found.

## Before the run

- Use Apple silicon, the Xcode command line tools, the Rust version from
  `rust-toolchain.toml` in `PATH`, and Python 3.10 or later with `jsonschema`.
- Work in Terminal inside your own login session, not over SSH.
- **Note the present state** of the settings below. You restore it at the end.
- In System Settings, Privacy & Security, give Terminal these three rights and restart it.
  - Accessibility and Screen Recording. Only then does the unprotected control work. Without
    a working control the table says `not shown`, whatever the agent was refused.
  - Full Disk Access. Without it macOS keeps some directories even from root, and the search for
    leftovers stays incomplete.
- No other volume may be mounted in the directories that are cleaned later. This should print
  nothing: `mount | grep -E ' on /(private/(tmp|var/(tmp|folders))|Users/Shared)'`. Otherwise eject
  the volumes that it lists. macOS also starts some downloaded programs from such a volume, which
  goes when you quit the program.
- `DevToolsSecurity -status` should report that developer mode is enabled. If it is off, the
  memory checks are BLOCKED, because macOS would ask for a password in the middle of the run.
  `sudo DevToolsSecurity -enable` turns it on.

## Run

From `products/pepper-vault/prototypes/isolation`:

```bash
mkdir -p ~/vault-mac-results
bash macos/run ~/vault-mac-results/$(date +%Y-%m-%d-%H%M%S)
```

Every run needs a new directory. This one is named after the time. So the same two lines work
again after a failed or BLOCKED run, and the results of the earlier runs stay next to it.

This builds the programs, installs the unprotected and the protected stand in turn,
measures both and removes each. `sudo` asks for your password. macOS may also ask whether
Terminal may administer the computer. The access probe opens a small test window. Before and
after, the whole data volume is searched, which can take many minutes.

Several windows open and close by themselves. Do not touch them until Terminal asks you to.
It then tells you what to do in the window `Pepper Vault boundary stand`. A request
expires after two minutes.

1. Press Allow.
2. Press Deny.
3. Press nothing, lock the screen, wait five seconds and unlock it.
4. Press nothing. The window closes by itself.

`runs.json` and `table.md` in the result directory hold no account names and no paths of
yours. Read them before you share them. The output in Terminal can contain paths.

### How it ends

A personal Mac leaves out the six App Sandbox records, because macOS would not let every program
remove their container again. The other 50 have to be complete.

| Record `removal` | Exit code | Meaning |
| --- | --- | --- |
| PASS | 0 | Everything was searched and nothing is left. Other results may still differ from a hosted runner, they are listed |
| BLOCKED | 1 | Nothing was found, but something could not be searched, before the installation or after the removal. Terminal names each as `Not searched`, with the time and the reason. That proves nothing, so repeat the run when the cause is gone |
| FAIL | 1 | Something is left, or changed during the run. Terminal names it |

- Without Full Disk Access expect BLOCKED. If macOS also closes a part of `/private/var/folders`,
  or another volume is mounted in a cleaned directory, the run stops earlier, because `remove`
  names what it cannot search and keeps the accounts. Follow
  [the table below](#after-an-interrupted-run), then repeat the run.
- The search covers the data volume of macOS. Other volumes are not searched.
- Data vaults are the one exception. macOS closes these directories to every program without an
  entitlement of Apple, with Full Disk Access as well. The stand cannot have written there either,
  so they are only noted.
- What had such a name or number before the installation is noted as older than the stand. It is
  not counted, and it stays. If you replace or move such a file during the run, it counts as left.
- Another program that installs itself during the run shows up as a difference too.

## Install and remove by hand

The build contains a program with the debugger entitlement, and the snapshot lists the accounts
of the computer. Each goes into a new private directory of its own.

```bash
if work=$(python3 -B -m proof new); then
    if bash macos/build "$work/build" && shots=$(python3 -B -m proof place); then
        made=$(sudo python3 -B -m macos.snapshot take "$shots/before.json")
        sudo python3 -B -m macos.stand install --build "$work/build"
        service=$(id -u pvboundary_service)
        agent=$(id -u pvboundary_agent)
        sudo python3 -B -m macos.stand exec --directory / -- /usr/bin/id
        sudo python3 -B -m macos.stand remove
        sudo python3 -B -m macos.snapshot compare --made "$made" --delete "$shots/before.json" "$service" "$agent"
        python3 -B -m proof leave "$shots"
    fi
    python3 -B -m proof discard "$work"
fi
```

If the build fails, nothing is installed and nothing is asked of `sudo`. If the first line fails,
nothing below it runs, whatever `work` was before.

`new` makes the working directory of the build and prints its path. The last name of that path
ends with the volume and the number of the directory. `discard` deletes it with all that is in
it, but only while the path still leads to that very directory. Only the build is ever put
there. If another directory has its name by then, or nothing has, the line deletes nothing,
says so and ends with an error. Delete nothing by hand then: send what the line printed to
whoever asked you to run the stand.

`place` makes the directory of the snapshot, with its volume and number in its name as well.
Nothing in it is deleted because it lies there. `take` opens that very directory before its
search, makes the snapshot in it and prints the volume and the number of the file. `compare
--made` reads only that very file, and `--delete` deletes it afterwards. `leave` deletes the
directory if it is empty then. If another file has the name of the snapshot by then, or
anything else lies in the directory, all of it stays, the line names it and ends with an
error. Delete nothing by hand then either: send what the line printed.

`exec` runs a command as the agent while the protected stand is installed. `compare` ends with
0 if nothing is left, with 1 if something is, and with 3 if the search was incomplete.

## After an interrupted run

```bash
sudo python3 -B -m macos.stand remove
```

It can be repeated. It deletes what the stand noted when it made it, and nothing else: also the
data of a measurement that was killed, by the list that the measurement kept. Whatever it
cannot prove stays, and it prints one line for each such object, with the full path.

| It prints | What to do |
| --- | --- |
| Nothing, or `The stand is not installed` | Nothing of the stand is left. Go on with [Restore the Mac](#restore-the-mac) |
| Lines that begin with `Not removed:` | Look for the line in the second table. If it is not there: **delete, move and rename nothing yourself.** Copy all that `remove` printed and send it to whoever asked you to run the stand. Run `remove` again when you are told to |
| One line that ends with `Nothing was done, everything stays` or `stays` | The same: nothing was changed, send the line |

None of these lines asks you to decide whose a file is. They hold paths and numbers, and no
content of a file.

Only these lines have a step of your own. Each step is about one path, and says what you have
to see before it:

| Line | What you have to see first | Step |
| --- | --- | --- |
| `is incomplete or not from the stand, it stays` or `no journal proves that it is from the stand`, about **/Library/PvBoundaryStand/journal.new** | `sudo ls -l /Library/PvBoundaryStand/journal.new` shows the size `0`. A command of the stand was killed right after it made this file and before it wrote the first byte | `sudo rm /Library/PvBoundaryStand/journal.new`, then `remove` again. With any other size send the lines |
| `no journal proves that it is from the stand`, about **/Library/PvBoundaryStand** and as the only line | Nothing: the step deletes an empty directory only and refuses every other | `sudo rmdir /Library/PvBoundaryStand`, then `remove` again. If `rmdir` refuses, send the lines and its answer |
| `The journal announced it, but does not show that the stand made it` | `sudo ls -ld` with the path that stands right before `stays. The journal announced it`. The installation was killed while it made this object. Either the answer begins with `d`, or it shows the size `0` | For `d`: `sudo rmdir` with that path, which deletes an empty directory only. For the size `0`: `sudo rm` with that path. Then `remove` again. In every other case, and if `rmdir` refuses, send the lines |
| `is on another volume, it stays` | `mount` shows a volume at the path that the line names | Eject that volume in Finder, or quit the program that macOS started from it. Then `remove` again |
| `Another command of the agent is running`, `launchd still has`, `do not end`, `launchd did not tell` | Nothing | Wait a minute, then `remove` again. Send the lines if it says the same the third time |

What the other lines mean, for whoever gets them:

| Line | Meaning |
| --- | --- |
| `Send these lines` | Data of a measurement that was killed. `remove` deleted what the measurement had noted. What the line names is not on that list, or the directory is not the one that was noted |
| `is not at its name any more` | The stand made this object, and its volume and number are in the line. Nothing has its name now, and this command did not delete it. If it was moved, it is where it was moved to |
| `has the number`, `no longer the only account` | A file with the number of a stand account that the rule for accounts does not cover, or another account with that number |
| `was not searched before the installation`, `is older than the stand` | It has the number of the agent, but may be of an account that was removed once |
| `from another version of the stand`, `from an early version` | Nothing was changed. The version that installed the stand removes it. Earlier versions do not check for other volumes, see [before the run](#before-the-run) |
| `is not the file that the stand wrote: it names the volume and number of another file` | A copy of the journal has its name. Nothing was changed |
| `is not the job of this stand` | Something else uses this label. It keeps running |
| `is not the directory that the stand made` | Another directory or a link is where the stand had its own. Nothing in it was changed. Every command says this, not only `remove`: `exec` writes and deletes nothing there either. If the line is about `/Library/PvBoundaryStand` itself, `remove` did nothing at all |
| `is not the file that the stand made`, `is not from the stand` | Another file has a name of the stand, a copy with the same bytes too. It stays |
| `is not what the stand made any more. The job wrote nothing` | `exec` found another directory under the name `io`, or another file under the name of an output file, when the command was about to start. The command did not run, and nothing was written |
| `was replaced while the stand looked at it`, `was replaced while the stand made it`, `is not the directory that was emptied`, `is not the journal of this stand` | The name led to another object than the one that the stand had just read or made. What is under the name now stays as it is |
| `was changed` | A file of the stand has other bytes than the stand wrote. It stays |

Two things are left that a killed run cannot delete itself.

- The working directory that it named after `Building in`. `python3 -B -m proof discard` with
  that path deletes it, if the path still leads to that very directory. Otherwise it deletes
  nothing and says why: send that line.
- `before.json` in the result directory that you named for this run. It lists the accounts of
  this computer. `sudo ls -l` with its path has to show `-rw-------` and the owner `root`:
  the search wrote it so, and nothing else in your result directory looks like that. Then
  `sudo rm` with that one path. If the answer differs, leave the file and send the answer.

**What the stand does not guard against.** Every directory that the stand makes for its own
work is private and has a random name. Someone who is the owner or an administrator can still
exchange such a directory for another one on purpose while the stand works in it. An ordinary,
repeated, simultaneous or interrupted run never does that, and neither does a failure of the
system. The stand notices most of it and stops, but it does not promise to.

## Restore the Mac

1. `sudo python3 -B -m macos.stand remove` should answer `The stand is not installed`.
2. In Privacy & Security, take the rights Accessibility, Screen Recording and Full Disk Access
   from Terminal again, except those that it had before.
3. If macOS asked whether Terminal may administer the computer, and you do not want to keep that
   consent: `tccutil reset SystemPolicySysAdminFiles com.apple.Terminal`. macOS then asks again
   the next time.
4. If developer mode was off before: `sudo DevToolsSecurity -disable`.
5. Check that the private directories are gone: `$work` and `$shots` of the manual steps, and
   the one after `Building in`.
6. Quit Terminal, so that it loses these rights and the remembered `sudo` password.

What stays is the result directory, the build directory `target` in the checkout, whose programs
have no entitlement, and entries in the system log. macOS may keep an empty directory with a
two-letter name in `/private/var/folders`.
