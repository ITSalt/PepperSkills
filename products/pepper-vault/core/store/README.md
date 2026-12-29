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

`Vault` holds the locks while it lives. It resolves both paths once, when it is
opened. Every operation first finishes or undoes what an interrupted one left and
then looks at the disk anew.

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
| `verify` | Reads every copy and names the damaged and the missing ones |

**`Ok` of a save or a decision means:** the new version is flushed, what it
displaced was read and is kept, the registry holds the revision, and the last look
found our version in the file. What is left can only be temporary files, and
`unfinished` names the reason. Any other answer says what is known: nothing
happened, written but not accepted (`Unaccepted`), perhaps accepted (`Uncertain`),
accepted with a failed step after it (`AfterAcceptance`, `ChangedAfter`). A flush
that failed is not repeated into a success, since a system may report a lost write
only once.

## One writer

The lock belongs to the database, whatever state directory the caller names. It
leaves nothing next to the file, and the system releases it when the process dies.

| System | Lock |
| --- | --- |
| Linux | Sockets with abstract names |
| Windows | A named object in the global namespace |
| macOS | Locked files in the cache directory that the system keeps for the user |

The name is a fingerprint of the resolved path. On Linux and macOS there is a
second one, of the number of the directory and the name of the file, so another
mount point is the same database. Case does not count in it: two files in one
directory whose names differ only in case exclude each other. A second lock in the
state directory protects that directory.

Two writers do not see each other on two computers, on Linux in containers with
separate networks, and on macOS as two users.

## State directory

It belongs to one file and lies outside synchronization. A place in the
directory of the file, or below it, is refused. The caller has to give one file
always the same state directory: each of them knows only the revisions that were
accepted with it.

| Name | Content |
| --- | --- |
| `registry.sqlite` | The accepted revision, the earlier ones, their fingerprints |
| `store/` | A lock, the name of the file, markers of unfinished replacements, records of resting files and of conflicts |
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
9. Ask who can still write to the displaced file, read it, then reread the
   file. If either is another writer's, or the file went back to the old version,
   keep every version and record a conflict.
10. Remove the displaced file if nobody can write to it, otherwise let it rest.
    Remove the marker.
11. Keep a copy of the new version. Reread the file and `Codec::check` it.
12. Record the replaced revision under its number, then the new one.
13. Look at the file once more.

The exchange is `renameat2` on Linux, `renameatx_np` on macOS and `ReplaceFile`
on Windows. The last one is not atomic for readers: for a moment the file has
no name. A file system without the exchange gets an error and an unchanged
file.

## Displaced files

A program that opened the file before the exchange can still write to it
afterwards, when it has lost its name. That version must not disappear.

| System | How the store knows that nobody can write |
| --- | --- |
| Linux | A read lease. The system grants it only if nobody has the file open or mapped for writing |
| Windows | A handle that shares no writing, and a probe for memory that is still mapped |
| macOS, and Linux volumes without leases, such as network ones, or a file of another user | It cannot know |

If somebody has the file open, it stays under its temporary name
`.pv-<number>.new` or `.old`, and `unfinished` says so. Every operation reads it
again: a new version in it is kept and is a conflict. It goes when the program has
closed it.

Where the system cannot tell, the file rests: every operation reads it again, and
the first one after 30 seconds removes it.

**The window that remains there:** a program that opened the file before the
exchange and writes to it after the resting file was removed. That edit is lost and
not detected. A test shows it. On all systems, a request to open the file that began
before the exchange and is still not answered when the displaced file is removed
belongs to the same window; there it lasts milliseconds and is not tested.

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
| `Registry` | Damaged, incomplete or not available. The owner moves it away first |
| `NotAccepted` | The setup did not finish: `decide` |
| `CopyMissing`, `CopyDamaged` | `decide` for the accepted version while the file holds it |
| `FileMissing`, `ExternalChange`, `OldVersion`, `Conflict` | `compare`, then `decide` |
| `FileUnreadable` | Evicted to the cloud, not a regular file, too large |
| `ConflictCopy` | The owner moves the other file away |

An interrupted save looks like `ExternalChange` if it stopped after the
exchange: the file is written, but it was never accepted.

## How it is tested

The test build sees every request to the system. Of SQLite it sees opening,
reading, writing, truncating, flushing, removing, asking
for a file or its size, and locking. The tests list the requests of an operation
themselves and then do one thing at each of them:

| Tests | At each request |
| --- | --- |
| [interruptions](./src/tests/interruptions.rs) | Kill the process, before every change of the disk and after the last |
| [races](./src/tests/races.rs) | Another writer replaces the file, by a rename and in place, or writes through a handle from before |
| [faults](./src/tests/faults.rs) | The system refuses: once, from there on, always for this file, or after it was carried out |

Each time every kept version must still be there, the state must be consistent
or blocked, and one decision must make it usable. After a refusal the next look
must also confirm what the operation answered. These tests report flushes but do
not wait for the disk. One test runs with real flushes. Displaced files rest for no
time in the tests, except in the one about the rest.

The tests do not refuse these calls of SQLite: closing, resolving a path, hints and
the properties of a volume, and what it does inside one call, such as the flush of
a directory after a removal.

## Not covered

- **Power loss**, a system crash and failing disks. A killed process leaves the
  cached writes of the system alone, so these tests do not show that flushed
  data reaches the medium.
- The window described under "Displaced files".
- A really full volume. Its error is invented, and a file size limit stops a
  real write on Linux and macOS.
- A state directory with a path of more than 260 characters on Windows, where
  SQLite opens the registry by itself.
- Real synchronization clients, evicted files, network and FAT volumes.
- An older valid copy of the whole state directory looks valid.
- Removing old copies, moving a database to another place, changing its key.
