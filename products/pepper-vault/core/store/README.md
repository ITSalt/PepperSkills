# Pepper Vault store

Keeps one encrypted database file and knows which version of it the owner has
accepted. It is a library without a command line. It sees a database only
through the [codec contract](../codec/src/lib.rs). Most tests use a
[stand-in](./tests/standin/mod.rs) and invented data. The change of the phrase and
the backup are also tested with the [KDBX codec](./tests/kdbx.rs).

| Module | Content |
| --- | --- |
| [vault](./src/vault.rs) | `Vault`: the order of the steps, the blocks, the owner's decisions |
| [files](./src/files.rs) | The lock, the replacement of the file, copies, conflict records |
| [registry](./src/registry.rs) | Accepted revisions and fingerprints in SQLite |
| [os](./src/os.rs) | Every request to the system, and what differs between systems |
| [prepare](./src/prepare.rs) | A new version in memory |

## Operations

`Vault` holds the locks while it lives. It resolves both paths once, when it is
opened, against one look at the working directory. A path such as `C:name` on
Windows is refused. Every operation first finishes or undoes what an interrupted one left and
then looks at the disk anew.

| Operation | Result |
| --- | --- |
| `Vault::set_up` | The first accepted revision of an existing database |
| `Vault::open` | The lock. Nothing is decrypted |
| `status` | The blocks, the accepted revision, the file, the copies, the displaced files that are left. Needs no key |
| `read` | The accepted database, decrypted |
| `save` | Edits of the accepted revision, accepted as the next one |
| `change_key` | The accepted content under another phrase or key file, accepted as the next revision |
| `back_up` | The accepted revision as a new, verified file in a directory of the owner |
| `check_backup` | Whether a key opens a given file, and its differences from the accepted revision. Works while blocked |
| `compare` | The differences between two versions, and both decrypted. Works while blocked |
| `decide` | The owner's decision. It also restores the accepted revision |
| `forget` | Drops a foreign version that waits. A file that cannot be read as this version is only moved aside |
| `discard` | Drops a displaced file that is left, by its whole fingerprint |
| `verify` | Reads and opens every copy and names the damaged, the missing and those that the key does not open |

**`Ok` of a save or a decision means:** the new version is flushed, what it
displaced was read and is kept, no conflict was found, the registry holds the revision, and the last look
found our version in the file. A displaced file that is missing is a failure, not
a success. What is left can only be temporary files, and `unfinished` names them.
Any other answer says what is known: nothing happened, written but not accepted
(`Unaccepted`), perhaps accepted (`Uncertain`), accepted with a failed step after
it (`AfterAcceptance`, `ChangedAfter`). A flush that failed is not repeated into a
success, since a system may report a lost write only once.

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

On macOS this is the lock of one account. So a database that another account can
change is refused there, with the reason (`OthersCanChange`):

- the file or its directory belongs to somebody else;
- the mode of one of them lets the group or others write;
- an entry of an access list allows others to write, append, delete or change the
  rights. Entries that only deny do not count, nor do entries for the account
  itself;
- the volume ignores who owns a file, as external ones often do.

This is asked before the lock and at every operation. The system account can
change every file and is left out.

Two writers do not see each other on two computers and on Linux in containers with
separate networks.

## State directory

It belongs to one file and lies outside synchronization. A place in the
directory of the file, or below it, is refused. The caller has to give one file
always the same state directory: each of them knows only the revisions that were
accepted with it.

| Name | Content |
| --- | --- |
| `registry.sqlite` | The accepted revision, the earlier ones, their fingerprints, and the last verified backup |
| `store/` | A lock, the name of the file, markers of unfinished replacements, records of cleanups and of conflicts |
| `copies/` | Accepted and displaced versions. Nothing removes one yet |
| `waiting/` | Up to four foreign versions that wait for a decision |

A new copy, and a new record, never takes the place of another file. If the name of a
copy is taken after all, the file there is read again. A sound copy stays and is used:
it never loses its name, so a crash cannot hide a version. Only a copy that was read and
is damaged is moved aside, and stays as `*.damaged`. After any other answer the operation
fails and the file keeps its name. A waiting version that cannot be read is moved aside
when it is dropped, or when `copies/` holds it as well. Only a record of fingerprints is
written over, by one that holds more.

Only the owner can open what is made here: mode 0600 and 0700 on Linux and
macOS, there without an inherited access list, and one entry for the owner on
Windows. A state directory that admits others is refused on Linux and macOS and
closed on Windows.

The first backup adds its table to the registry and raises the schema from 1 to 2. A
registry without one stays as it was. A program from before that refuses schema 2 with
`UnknownSchema`.

## Steps of a save

1. Finish or undo an interrupted replacement. Assess: any block ends it.
2. Compare the revision that the owner edited with the accepted one.
3. Open, edit, encode and check in memory.
4. Keep a copy of the version that is replaced.
5. Write a marker with a random number and the fingerprints.
6. Write the new file next to the old one, flush, reread, give it its staged
   name, flush, reread, compare the fingerprint, `Codec::check`.
7. Compare the file with the version that was read.
8. Exchange the two in one step and flush.
9. Read the displaced file, then reread the file. If either is another writer's, or
   the file went back to the old version, keep every version and record a conflict.
   If the displaced file is missing, the marker stays and nothing is accepted.
10. Turn the marker into the record of a cleanup. Remove the displaced file with the
    proofs described below, or leave it. Remove the record with the last file.
11. Keep a copy of the new version. Reread the file and `Codec::check` it.
12. Record the replaced revision under its number, then the new one.
13. Look at the file once more.

The exchange is `renameat2` on Linux, `renameatx_np` on macOS and `ReplaceFile`
on Windows. The last one is not atomic for readers: for a moment the file has
no name. A file system without the exchange gets an error and an unchanged
file.

## Change of the phrase

`change_key` opens the accepted revision with the former key, encrypts the same
content with the new one and then takes the steps of a save from 4 on. A wrong former
phrase changes nothing. Nor does the present one: if the new key opens the database
already, the answer is `KeyError::SamePhrase`. The codec says so, since two different key
files can hold one key.

Any other failure is `KeyError::Failed`: its `cause` is that of a save, and `opens` says
which of the two phrases opens the file now. If the file cannot be read any more, this is
the phrase of the version that was last read from it or put there, so what the exchange
has shown is not lost. `None` means that neither opens it, or that nobody knows: it was
never read, or the exchange itself failed and nobody could look. After a
killed process, `compare` the file with each phrase: the one without a refusal opens
it. If the new version was written and not accepted, the block is `ExternalChange`, and
`decide` with the new phrase finishes the change.

**A decision can bring the former phrase back.** A version from another device that still
had it stays under it, and so does the whole database when `decide` takes that version.
`Opened::phrase_changed` is true then: the key of the decision does not open the revision
from before. Tell the owner, and call `change_key` with the key of the decision and the
new one to change it again.

**Nothing encrypts older files again.** Copies from before the change, backups and the
file on another device still open with the former phrase, and only with it. They are not
damaged: `verify` lists such a copy under `refused` and not under `damaged`, and
`compare` and `check_backup` refuse such a version. The reason is `Authentication`, while
a file damaged behind its header is `Damaged` for the right phrase. The format cannot tell
a wrong phrase from an altered header check. Every side of a comparison has its own key,
so the owner can enter the former phrase for it.

## Backups

`back_up` writes a new file such as `vault 2026-12-31 14-05-09 UTC.kdbx` into a
directory that is there already:

1. Assess: any block ends it. Open the accepted revision with the key.
2. Write a draft under a random name, `.pv-<number>.tmp`, flush it, reread it and
   `Codec::check` it.
3. Give it its name with a rename that never replaces a file.
4. Flush the name, reread the file and compare every byte.
5. Record the time and the fingerprint in the registry. `status` returns them as
   `backup`. If this fails, the backup is good all the same, and `unrecorded` says why.

**A file of another writer is never replaced and never removed**, also if it comes while
the backup runs. If the name is taken, the backup fails. Only the draft is ever removed,
before it gets its name. From then on nothing removes or renames the file, whatever
fails: another program may have opened it already and write to it.

So a failure can leave a file. The error is `FileError::BackupLeft` then, with its `name`
for the owner and the `cause`:

- a file under the name of the backup, if a later step failed or the content is not what
  was written. It may well be whole, but it was not verified;
- on a volume that cannot rename without replacing, such as some removable and network
  ones, also an incomplete one. There the draft goes first, and the backup is written
  straight under its own new name;
- the draft, if it could not be removed.

A killed process leaves the same without an answer. Nothing removes these files later.
None of them was reported as a success, and `check_backup` tells whether a file is whole.
The directory of the database and the state directory are
refused: there the backup would be a conflict copy, or a part of the state.

`status().backup` is an error, not `None`, if the record cannot be read. That blocks
nothing, and the next backup writes it anew. `phrase_changed` in it says that the phrase of
the database was changed after the backup, by `change_key` or by a decision. **The present
phrase may not open that backup.** It is time for another one.

On Linux and macOS the file has the mode 0600. On Windows it takes the rights of its
directory, so that another computer can open it. There, `set_up` with an empty state
directory adopts it.

`check_backup` does not change the recorded time and keeps nothing of the file.

## Displaced files

A program that opened the file before the exchange can still write to it
afterwards, when it has lost its name. That version must not disappear. So a
displaced file is removed only with the proof that it is that file and that nobody
can write to it, **never because time has passed**.

**Nor does it go before its exact content was read again from a sound copy in
`copies/`.** The record of a cleanup proves nothing about the copy. If that is missing
or damaged, it is made again from the file first. If this fails, the file stays.

Saves, decisions, recovery, `discard` and every later look use one way for all files
whose name begins with `.pv-<number>`, drafts included:

1. Claim the file, as in the table below.
2. If nobody can write to it, give it a new random name. Nobody reaches it by the old
   one any more, and what somebody has put in its place is moved, not removed. Without
   its new name the file stays, whatever a later answer is.
3. Read it and keep it: the copy is read back and compared with its fingerprint. A
   version that is not known yet is a conflict.
4. Ask again and in full who can write to it. This also finds a program that asked for
   the old name just before, or opened the new one.
5. Read the file again. If it is not what was kept, go back to 3.
6. Remove it. The removal itself asks once more and in full who can write. It compares
   the volume and the number of the file that was read in 5, which is still open, with
   those of the claimed file and of the name. On macOS it also sees by the times of the
   file whether it has changed since 4. Windows removes the file through the handle that
   was compared.

A step that fails leaves the file where it is. The cleanup goes on with the others, and
a conflict that it has found counts whatever fails later.

| System | How the store knows that nobody can write |
| --- | --- |
| Linux | A read lease. The system grants it only if nobody has the file open or mapped for writing. A program that waits in `open` breaks it, also right before the removal |
| Windows | A handle that shares no writing. If a program still has the file mapped, step 6 fails and the file stays |
| macOS | Every process of this account is asked for its open files and its mapped memory. One that does not answer counts as a writer |

**Without a full answer the file stays, for as long as that takes.** This happens:

- on Linux on volumes that others can write to unseen, such as network ones and
  those of a program or of the host of a virtual machine, and for a file of another
  user. Only the local file systems listed in `os` count;
- on macOS on every volume other than a local APFS one, for a file that other accounts
  can write to, and if a process of the account cannot be asked. **HFS+ does not count:**
  it keeps times in whole seconds, so a file does not always show that a program has just
  written to it and closed it. The reason says so. The processes are asked there too, and
  a file that one of them has open is not dropped by `discard` either;
- everywhere while a program has the file open, and if the file cannot be read, moved,
  copied or removed.

Such a file lies **in the synchronized directory** under its temporary name.
`unfinished` and `status` name it with its fingerprint and the reason, and it blocks
nothing. Every operation reads it again: a new version in it is kept and is a conflict.
It goes as soon as there is a proof. On a volume that never gives one, **each save
leaves one more file**, and every operation reads all of them. The owner can `discard`
one by its whole fingerprint. This takes the place of the proof about writers, not of
the copy, nor of the proof which file it is: another file that has taken the name stays.
What a program writes to the dropped file later is lost. A file that a program is known
to have open is not dropped. `open` says that, also if the reason why the file stays is
another one.

A file that **cannot be read** has no fingerprint: its rights are gone, its content is in
the cloud, or a link is in its place. It is named with the reason, it does not stop the
others, and it is never removed. If `discard` finds nothing with the given
fingerprint, it names such files, since one of them may hold it. A save or a decision
that has displaced it is `Unconfirmed`.

Drafts are no exception. A part of the new version, or an empty file, also gets its copy
before it goes, without a conflict.

**What remains, and is accepted:**

- between the last look in 6 and the removal another program can open or replace the
  file, but only under the random name that it got a moment ago;
- on macOS the store does not see a file that the system account has open, nor one that
  is on its way from one process to another at that moment;
- on HFS+, during a `discard`, the store does not see a program that opens the file after
  the question in 4 and, after the reading in 5, writes the same length within the same
  second and closes it before the last question;
- `ReplaceFile` on Windows writes over a file that has the name `.pv-<number>.old`.
  Right before each call, repeated ones included, the store needs the answer that nothing
  has this name. The instant between that answer and the call remains.

## Decisions

A decision names every version that it touches by its whole fingerprint: the one
that becomes the database and what the file holds now, or that it is gone. The
file is compared with it when the decision arrives, right before the exchange
and at a last look before the registry is written. Until then nothing is
accepted. If the file changes after that look, the decision stands for the
version that it names and the result is `ChangedAfter`.

It also names the conflicts that the owner has seen, each with all its versions, and
closes those alone. If another conflict is there when it arrives or right before the
exchange, or a known one has a version more, the decision is refused before anything
changes, and the block stays. The owner then compares again.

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
| `OthersCanChange` | macOS: the owner takes the rights of others away, or moves the file |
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

## Time

Each operation reads and checks the whole history of the registry, so it takes longer
with every accepted revision. On Linux, with the stand-in and a tiny file, the
median of a save without a disk was 4 ms after 10 saves, 8 ms after 100, 26 ms after 500 and
**56 ms after 1000**. On a disk with real flushes these took about 0.2 s of each save
and hid the growth: 227 ms after 10 saves and 243 ms after 1000. `status` alone went from
1 ms to about 50 ms.

`verify` opens every copy, and each takes one derivation of the key: with KDBX at
least 64 MiB and a noticeable part of a second.

## How it is tested

The test build sees every request to the system. Of SQLite it sees opening,
reading, writing, truncating, flushing, removing, asking
for a file or its size, and locking. The tests list the requests of an operation
themselves and then do one thing at each of them:

| Tests | At each request |
| --- | --- |
| [interruptions](./src/tests/interruptions.rs) | Kill the process, before every change of the disk and after the last |
| [races](./src/tests/races.rs) | Another writer replaces the file, by a rename and in place, writes through a handle from before, or puts a version in the place of a temporary file |
| [faults](./src/tests/faults.rs) | The system refuses: once, from there on, always for this file, or after it was carried out. Or it says "not found", once or always |

Each time every kept version must still be there, the state must be consistent
or blocked, and one decision must make it usable. After a refusal the next look
must also confirm what the operation answered. These tests report flushes but do
not wait for the disk. One test runs with real flushes.

[claims](./src/tests/claims.rs) asks the real system who can write to a file: open and
mapped, here and in another process, before and after a rename.
[cleanup](./src/tests/cleanup.rs) looks for the copy right before each removal, refuses
every request after a late write, and puts unreadable things in the place of a file.
On macOS the tests at each request ask only their own process, since a question to
all of them takes about 35 ms. `claims` and the single tests of a late writer ask all.

The tests do not refuse these calls of SQLite: closing, resolving a path, hints and
the properties of a volume, and what it does inside one call, such as the flush of
a directory after a removal.

## Not covered

- **Power loss**, a system crash and failing disks. A killed process leaves the
  cached writes of the system alone, so these tests do not show that flushed
  data reaches the medium.
- What remains under "Displaced files". Volumes without an answer are tested with an
  invented one.
- A second account on macOS. The tests change the rights, not the account.
- A really full volume. Its error is invented, and a file size limit stops a
  real write on Linux and macOS.
- A state directory with a path of more than 260 characters on Windows, where
  SQLite opens the registry by itself.
- Real synchronization clients, evicted files, network and FAT volumes.
- An older valid copy of the whole state directory looks valid.
- A displaced file that somebody removes or renames: the store says that nobody has
  seen it, and looks for it until the conflict is decided.
- Backups on real removable and network volumes. What is reread may come from the
  cache of the system and not from the medium.
- Removing old copies, moving a database to another place.
