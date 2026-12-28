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
| The results, which stay | The directory that you name, below `~/vault-mac-results` |

Nothing is installed if any of these names is already in use. The stand never touches
the clipboard of a personal Mac, the login keychain or files outside these places.

## What removal deletes

`remove` runs as root. It deletes an object only if it can prove that the stand made it. If in
doubt, the object stays, `remove` prints its full path and ends with code 1.

| Object | Proof |
| --- | --- |
| Programs, settings, launchd file | The digest in the journal of the stand. A changed file stays |
| Accounts | The GUID that the stand gave them |
| Files that the agent wrote | They belong to its account number. The stand takes only numbers that own nothing in the cleaned directories before the installation. A directory that could not be searched then is not cleaned |
| Anything else in these places | None, it stays |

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
- `DevToolsSecurity -status` should report that developer mode is enabled. If it is off, the
  memory checks are BLOCKED, because macOS would ask for a password in the middle of the run.
  `sudo DevToolsSecurity -enable` turns it on.

## Run

From `products/pepper-vault/prototypes/isolation`:

```bash
bash macos/run ~/vault-mac-results
```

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
remove their container again. The other 48 have to be complete.

| Record `removal` | Exit code | Meaning |
| --- | --- | --- |
| PASS | 0 | Everything was searched and nothing is left. Other results may still differ from a hosted runner, they are listed |
| BLOCKED | 1 | Nothing was found, but some directories could not be searched. Terminal names each as `Not searched`. Nothing is proven until they are searched |
| FAIL | 1 | Something is left, or changed during the run. Terminal names it |

- Without Full Disk Access expect BLOCKED.
- Data vaults are the one exception. macOS closes these directories to every program without an
  entitlement of Apple, with Full Disk Access as well. The stand cannot have written there either,
  so they are only noted.
- What had such a name or number before the installation is noted as older than the stand. It is
  not counted, and it stays.
- Another program that installs itself during the run shows up as a difference too.

## Install and remove by hand

The build contains a program with the debugger entitlement, and the snapshot lists the accounts
of the computer. Both go into a new private directory, which the last command deletes.

```bash
work=$(mktemp -d)
bash macos/build "$work/build"
sudo python3 -B -m macos.snapshot take "$work/before.json"
sudo python3 -B -m macos.stand install --build "$work/build"
service=$(id -u pvboundary_service)
agent=$(id -u pvboundary_agent)
sudo python3 -B -m macos.stand exec --directory / -- /usr/bin/id
sudo python3 -B -m macos.stand remove
sudo python3 -B -m macos.snapshot compare "$work/before.json" "$service" "$agent"
rm -rf "$work"
```

`exec` runs a command as the agent while the protected stand is installed. `compare` ends with
0 if nothing is left, with 1 if something is, and with 3 if the search was incomplete.

## After an interrupted run

```bash
sudo python3 -B -m macos.stand remove
```

It can be repeated. If it names a file of yours, move that file away and run it again. If it says
that there is no journal, look at what it lists and decide yourself. An empty
`/Library/PvBoundaryStand` can go with `sudo rmdir /Library/PvBoundaryStand`.

Then delete two things that a killed run cannot delete itself: the directory that it named
after `Building in`, and `before.json` in the result directory.

## Restore the Mac

1. `sudo python3 -B -m macos.stand remove` should answer `The stand is not installed`.
2. In Privacy & Security, take the rights Accessibility, Screen Recording and Full Disk Access
   from Terminal again, except those that it had before.
3. If macOS asked whether Terminal may administer the computer, and you do not want to keep that
   consent: `tccutil reset SystemPolicySysAdminFiles com.apple.Terminal`. macOS then asks again
   the next time.
4. If developer mode was off before: `sudo DevToolsSecurity -disable`.
5. Check that the private directories are gone: `$work` of the manual steps, and the one after
   `Building in`.
6. Quit Terminal, so that it loses these rights and the remembered `sudo` password.

What stays is the result directory, the build directory `target` in the checkout, whose programs
have no entitlement, and entries in the system log. macOS may keep an empty directory with a
two-letter name in `/private/var/folders`.
