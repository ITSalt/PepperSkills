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
| Programs, settings, launchd file | The digest in the journal of the stand. A changed file stays |
| Directories of the stand, `/Library/PvBoundaryStand` itself included | The volume and the file number that the directory had right after the stand made it. `remove` compares them on the open directory. Another directory under the same name stays as it is, with its rights, its owner and what is in it |
| Accounts | The GUID and the number that the stand gave them |
| Processes and files of the agent | Its account number, if the account still has it and no other account does. The stand takes only numbers that own nothing in the cleaned directories before the installation. A directory that could not be searched then, another volume and a file older than the stand are not cleaned |
| Jobs of launchd | The file that defines the job, with its digest in the journal. Another job with the same label keeps running |
| Data of an interrupted measurement | None is needed, `remove` only names it |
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
there. If another directory has its name by then, the line deletes nothing, says so and ends
with an error: look at both before you delete anything by hand.

`place` makes the directory of the snapshot, with its volume and number in its name as well.
Nothing in it is deleted because it lies there. `take` opens that very directory before its
search, makes the snapshot in it and prints the volume and the number of the file. `compare
--made` reads only that very file, and `--delete` deletes it afterwards. `leave` deletes the
directory if it is empty then. If another file has the name of the snapshot by then, or
anything else lies in the directory, all of it stays, the line names it and ends with an
error: look at it before you delete anything by hand.

`exec` runs a command as the agent while the protected stand is installed. `compare` ends with
0 if nothing is left, with 1 if something is, and with 3 if the search was incomplete.

## After an interrupted run

```bash
sudo python3 -B -m macos.stand remove
```

It can be repeated. What to do depends on what it says:

| Message | What to do |
| --- | --- |
| A file of yours | Move it away and run `remove` again |
| `data of an interrupted measurement` | Look into the directory that it names. It holds synthetic data, some of it under the agent account. Delete it with `sudo rm -rf` and its full path, then run `remove` again |
| `has the number`, `no longer the only account` | The files may be of another account. Find out whose they are. Once they are gone or have another owner, and the account has its number for itself again, run `remove` again |
| `another volume` | It may hold files of yours. Eject it, or quit the program that macOS started from it, and run `remove` again |
| `was not searched before the installation`, `is older than the stand` | It has the number of the agent, but may be of an account that you once removed. Look at it, move it away or delete it, then run `remove` again |
| `from another version of the stand`, `from an early version` | Nothing was changed. `git reflog` shows what was checked out when you installed. Check for other volumes [as before a run](#before-the-run), because earlier versions do not. Then check that version out, run `remove` there and return |
| `is not the job of this stand` | Something else uses this label. Find out what it is before you stop it |
| `is not the directory that the stand made` | Somebody put another directory or a link where the stand had its own. Nothing in it was changed. Every command says this, not only `remove`: `exec` writes and deletes nothing there either. Find the directory of the stand and put it back under this name, or move the other one away, then run the command again. If that message is about `/Library/PvBoundaryStand` itself, `remove` did nothing at all |
| `The journal announced it, but does not show that the stand made it` | The installation was killed while it made this directory, or somebody else made it. Look at it. If it is empty and yours to delete, `sudo rmdir` with its full path, then run `remove` again |
| `is not what the stand made any more. The job wrote nothing` | `exec` found another directory under the name `io`, or another file under the name of an output file, when the command was about to start. The command did not run, and nothing was written. Look at `/Library/PvBoundaryStand/io` as for the row above |
| `was replaced while the stand looked at it`, `was replaced while the stand made it`, `is not the directory that was emptied`, `is not the journal of this stand` | The name led to another object than the one that the stand had just read or made. What is under the name now stays as it is. Look at it, move it away if it is yours, then run the command again |
| `was changed`, `incomplete` | An interrupted installation can leave a part of a file. Delete it if it is not yours, then run `remove` again |
| `no journal` | Look at what it lists and decide yourself. An empty `/Library/PvBoundaryStand` can go with `sudo rmdir /Library/PvBoundaryStand` |

Two things are left that a killed run cannot delete itself. The working directory that it named
after `Building in`: `python3 -B -m proof discard` with that path deletes it, if the path still
leads to that very directory. And `before.json` in the result directory, which lists the
accounts of this computer: look at it, and delete it yourself.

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
