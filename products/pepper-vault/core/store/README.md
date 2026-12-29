# Pepper Vault store

Keeps one encrypted database file and knows which version of it the owner has
accepted. It is a library without a command line. It sees a database only
through the [codec contract](../codec/src/lib.rs). **There is no KDBX codec
yet**: the tests use a [stand-in](./tests/standin/mod.rs) and invented data.

| Module | Content |
| --- | --- |
| [vault](./src/vault.rs) | `Vault`: the order of the steps, the blocks, the owner's decisions |
| [files](./src/files.rs) | The lock, the replacement of the file, copies, conflict records |
| [registry](./src/registry.rs) | Accepted revisions and fingerprints in SQLite |
| [os](./src/os.rs) | Every request to the system, and what differs between systems |
| [prepare](./src/prepare.rs) | A new version in memory |

## Operations

`Vault` holds the lock while it lives. Every operation first finishes or undoes
what an interrupted one left and then looks at the disk anew.

| Operation | Result |
| --- | --- |
| `Vault::set_up` | The first accepted revision of an existing database |
| `Vault::open` | The lock. Nothing is decrypted |
| `status` | The blocks, the accepted revision, the file, the copies. Needs no key |
| `read` | The accepted database, decrypted |
| `save` | Edits of the accepted revision, accepted as the next one |
| `compare` | The differences between two versions. Works while blocked |
| `decide` | The owner's decision. It also restores the accepted revision |
| `forget` | Drops a foreign version that waits |
| `verify` | Reads every copy and names the damaged ones |

## State directory

It belongs to one file and lies outside synchronization. A place in the
directory of the file, or below it, is refused. The caller has to give one file
always the same state directory: two of them do not exclude each other.

| Name | Content |
| --- | --- |
| `registry.sqlite` | The accepted revision, the earlier ones, their fingerprints |
| `store/` | The lock, the name of the file, markers of unfinished replacements, conflict records |
| `copies/` | Accepted and displaced versions. Nothing removes one yet |
| `waiting/` | Up to four foreign versions that wait for a decision |

Only the owner can open what is made here: mode 0600 and 0700 on Linux and
macOS, there without an inherited access list, and one entry for the owner on
Windows. A state directory that admits others is refused on Linux and macOS and
closed on Windows.

## Steps of a save

1. Finish or undo an interrupted replacement. Assess: any block ends it.
2. Compare the revision that the owner edited with the accepted one.
3. Open, edit, encode and check in memory.
4. Keep a copy of the version that is replaced.
5. Write a marker with a random number and the fingerprints.
6. Write the new file next to the old one, flush, reread, give it its staged
   name, flush, reread, compare the fingerprint, `Codec::check`.
7. Compare the file with the version that was read.
8. Exchange the two in one step, flush, reread.
9. Look at what was displaced. If it belongs to another writer, keep every
   version and record a conflict.
10. Remove the temporary files, then the marker.
11. `Codec::check` on what was reread from the file.
12. Keep a copy of the new version. Record the replaced revision under its
    number, then the new one.

The exchange is `renameat2` on Linux, `renameatx_np` on macOS and `ReplaceFile`
on Windows. The last one is not atomic for readers: for a moment the file has
no name. A file system without the exchange gets an error and an unchanged
file.

## Decisions

A decision names every version that it touches by its whole fingerprint: the one
that becomes the database and what the file holds now, or that it is gone. The
file is compared with it when the decision arrives, right before the exchange
and at a last look before the registry is written. Until then nothing is
accepted. If the file changes after that look, the decision stands for the
version that it names and the result is `ChangedAfter`.

Conflict records are closed last, when the registry holds the decision. An
interrupted decision therefore leaves a block.

A file that is gone is brought back with the same marker and the same checks,
and never over a file that has appeared.

## Blocks

While there is one, `read`, `save` and `verify` are refused.

| Block | Way on |
| --- | --- |
| `NotSetUp` | `set_up` |
| `Busy` | Another process holds the lock, also after a wait of two seconds |
| `OtherFile`, `StateNotApart`, `DirectoryMissing` | The place is wrong or gone |
| `State` | The state directory cannot be used, with the reason |
| `RegistryMissing` | `decide` with `new_registry`. The numbering starts again |
| `Registry` | Damaged or not available. The owner moves it away first |
| `NotAccepted` | The setup did not finish: `decide` |
| `CopyMissing`, `CopyDamaged` | `decide` for the accepted version while the file holds it |
| `FileMissing`, `ExternalChange`, `OldVersion`, `Conflict` | `compare`, then `decide` |
| `FileUnreadable` | Evicted to the cloud, not a regular file, too large |
| `ConflictCopy` | The owner moves the other file away |

An interrupted save looks like `ExternalChange` if it stopped after the
exchange: the file is written, but it was never accepted.

## How it is tested

The test build sees every request to the system, those of SQLite included. The
tests list the requests of an operation themselves and then do one thing at
each of them:

| Tests | At each request |
| --- | --- |
| [interruptions](./src/tests/interruptions.rs) | Kill the process, before every change of the disk and after the last |
| [races](./src/tests/races.rs) | Another writer replaces the file, by a rename and in place |
| [faults](./src/tests/faults.rs) | The system refuses: once, from there on, or after it was carried out |

Each time every kept version must still be there, the state must be consistent
or blocked, and one decision must make it usable. These tests report flushes but
do not wait for the disk. One test runs with real flushes.

## Not covered

- **Power loss**, a system crash and failing disks. A killed process leaves the
  cached writes of the system alone, so these tests do not show that flushed
  data reaches the medium.
- A writer that opened the file before the exchange and writes after the
  displaced file was read. That edit is lost and not detected.
- A really full volume. Its error is invented, and a file size limit stops a
  real write on Linux and macOS.
- A state directory with a path of more than 260 characters on Windows, where
  SQLite opens the registry by itself.
- Real synchronization clients, evicted files, network and FAT volumes.
- An older valid copy of the whole state directory looks valid.
- Removing old copies, moving a database to another place, changing its key.
