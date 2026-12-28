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
| Written by commands of the agent | Its own files in `/tmp`, `/var/tmp` and the shared user directory. `remove` deletes them. The snapshot names files of the agent in any other place |

Nothing is installed if any of these names is already in use. The stand never touches
the clipboard of a personal Mac, the login keychain or files outside these places.

## Before the run

- Use Apple silicon, the Xcode command line tools, the Rust version from
  `rust-toolchain.toml` in `PATH`, and Python 3.10 or later with `jsonschema`.
- Work in Terminal inside your own login session, not over SSH.
- Give Terminal the rights Accessibility and Screen Recording in System Settings,
  Privacy & Security, and restart it. Only then does the unprotected control work. Without
  a working control the table says `not shown`, whatever the agent was refused.
- `DevToolsSecurity -status` should report that developer mode is enabled. If it is off, the
  memory checks are BLOCKED, because macOS would ask for a password in the middle of the run.
  `sudo DevToolsSecurity -enable` turns it on, `-disable` turns it off again.

## Run

From `products/pepper-vault/prototypes/isolation`:

```bash
bash macos/run ~/pv-boundary-results
```

This builds the programs, installs the unprotected and the protected stand in turn,
measures both and removes each. `sudo` asks for your password. macOS may also ask whether
Terminal may administer the computer. The access probe opens a small test window.

Several windows open and close by themselves. Do not touch them until Terminal asks you to.
It then tells you what to do in the window `Pepper Vault boundary stand`. A request
expires after two minutes.

1. Press Allow.
2. Press Deny.
3. Press nothing, lock the screen, wait five seconds and unlock it.
4. Press nothing. The window closes by itself.

`runs.json` and `table.md` in the result directory hold no account names and no paths of
yours. Read them before you share them. Remove the two rights of Terminal afterwards
if you do not need them.

## Install and remove by hand

```bash
bash macos/build /tmp/pv-build
sudo python3 -B -m macos.stand install --build /tmp/pv-build
sudo python3 -B -m macos.stand remove
```

`sudo python3 -B -m macos.stand exec -- COMMAND` runs a command as the agent while the
protected stand is installed. Delete `/tmp/pv-build` after the last installation. It holds a
program with the debugger entitlement.

If a run is interrupted, use the `remove` command. It can be repeated. It names
everything that it did not remove, for example a file that you put into the directory of
the stand, and then ends with code 1. Move that file away and run it again.

To check the result yourself, take a snapshot before the installation and note the numbers
of both accounts before you remove the stand.

```bash
sudo python3 -B -m macos.snapshot take /tmp/pv-before.json
id -u pvboundary_service; id -u pvboundary_agent     # While it is installed.
sudo python3 -B -m macos.snapshot compare /tmp/pv-before.json NUMBER NUMBER
```

`macos/run` does the same by itself. The snapshot lists the accounts of the computer, so
delete it afterwards.
