# Durable replacement and local registry: trial report

**Power loss was not tested.** Every interruption here kills a process. The
operating system survives and keeps its cached writes, so these runs do not
show that flushed data reaches the medium. The code requests the flushes, and
the tests check the order of steps and the settings, nothing more.

All data is synthetic. The layer treats a database as opaque bytes. The caller
supplies the check that opens it.

## Decision

| System | Exchange | Atomic for readers | Displaced file kept |
|---|---|---|---|
| Linux | `renameat2` with `RENAME_EXCHANGE` | yes | yes, under the temporary name |
| macOS | `renameatx_np` with `RENAME_SWAP` | yes | yes, under the temporary name |
| Windows | `ReplaceFile`, always with a backup name | **no** | yes, under the backup name |

A plain rename (`MoveFileEx` on Windows) is not used on any system. It drops
whatever is under the name at that moment, including an edit made after the
comparison, and gives no sign of it. The exchange keeps the displaced file, so
the store compares it with the expected version afterwards. A file system
without the exchange gets an error and an unchanged file. There is no silent
fallback.

## Steps of a save

1. Take the lock in the private directory. The OS releases it when the process
   dies. The lock covers one private directory, so the caller must map each
   file to exactly one directory. It does not cover other devices.
2. Store a copy of the version that was read, reread it and run the check.
3. Write a marker with a random number and both fingerprints.
4. Write `.pv-<number>.tmp` next to the file, flush, reread, rename it to
   `.pv-<number>.new`, flush, reread and run the check.
5. Compare the file with the version that was read.
6. Exchange, flush, reread the file.
7. Compare the displaced file with the expected version. If any content belongs
   to somebody else, store every version and a conflict record.
8. Remove the temporary files, then the marker.

Opening the store finishes or undoes an interrupted save by the marker. It
touches only names with the recorded number. A conflict record blocks saving
until the caller acknowledges it, also after a restart. Copies are never
deleted; retention is a task for M1.

## Outcome of a save

The exchange in step 6 is the point of no return, so the result says on which
side of it a failure happened.

| Result | File | What is left to do |
|---|---|---|
| success | new, confirmed by rereading | nothing |
| `Unfinished`, with the fingerprint and the reason | new, confirmed by rereading | a flush or the removal of temporary files. The next save or opening repeats it. Do not write again |
| `Unconfirmed`, with the reason | replaced, but it could not be reread, or it changed again | reopen and read |
| `Conflict` | see the table of the window below | acknowledge after the owner has decided |
| `Rejected`, `Evicted`, `TooLarge`, `Io` with the reason and others | unchanged | temporary files may remain until the next save or opening |

A failure after the exchange used to be reported like one before it, without
its reason, and every later save was refused until the store was opened again.
Now the next save first finishes what the last one left. If that fails again,
it returns the reason and writes nothing. A second save at the same time in
the same process gets `Busy`.

On Windows the save waits up to half a second where another program holds a
file for a moment without sharing it: for the flush after the exchange, for
the removal of the temporary files and for the restore of the name after
error 1177. Scanners and synchronization clients do this with new files. If
the holder stays longer, the result is `Unfinished` after the exchange and an
unchanged file before it. The wait was tested with a file held by the test
itself, not with a real scanner.

## Interruption at each step

A child process stops at a step, and the parent kills it with SIGKILL or
TerminateProcess. The table was the same on Linux (ext4), macOS (APFS) and
Windows (NTFS) for all 32 steps. "Writing" covers five points of one file:
created, half written, written, flushed, renamed.

| Killed during | File | Verified copy of the old version | Left behind | After reopening |
|---|---|---|---|---|
| first use: writing the binding | old | not yet, the file is untouched | private `.tmp` | old |
| writing the copy | old | from the rename on | private `.tmp` | old |
| writing the marker | old | yes | private `.tmp` or marker | old |
| writing the new version | old | yes | `.pv-*.tmp` or `.pv-*.new`, marker | old |
| after the comparison | old | yes | `.pv-*.new`, marker | old |
| after the exchange | new | yes | displaced file, marker | new |
| after flush and confirmation | new | yes | displaced file, marker | new |
| during cleanup | new | yes | displaced file or marker | new |

After reopening, no temporary name was left and the next save succeeded in
every case. The test log prints the full table. A second run adds an edit by
another program after the comparison and kills at each of its 50 steps. The
edit happens at step 25. At the 24 steps before it nobody else has written:
the file was old after reopening, and there is no third version and no
conflict record to look for. At steps 25 to 50 all three versions and the
conflict record were there every time. A third run kills the recovery itself
at each step and recovers again.

Kills at arbitrary moments, 40 per system during continuous saving:

| System | Temporary names present | Name of the file absent | Content lost |
|---|---:|---:|---:|
| Linux | 30 | 0 | 0 |
| macOS | 27 | 0 | 0 |
| Windows, first run | 34 | **3** | 0 |
| Windows, second run | 33 | 0 | 0 |

## Windows: ReplaceFile or MoveFileEx

Measured on the hosted Windows Server 2025 runner. Counts vary between runs and
are from the first run unless stated.

| Condition | ReplaceFile with backup | MoveFileEx, replace and write-through |
|---|---|---|
| Edit after the comparison | kept under the backup name | lost without a sign |
| File missing | error 2, stays missing | success, brings a removed file back |
| File held without delete sharing | error 32, nothing changed | error 5, nothing changed |
| New file held without delete sharing | error 32, nothing changed | error 32, nothing changed |
| File read-only | error 5, nothing changed | error 5, nothing changed |
| Backup name taken by a directory | error 1175, nothing changed | not applicable |
| Reader during one second | 1,430 whole, 6,485 missing, 6,026 refused | 682 whole, none missing |
| 120 kills in a tight loop | name absent 16 and 18 times in two runs, both contents kept | not measured |

ReplaceFile is chosen because losing another writer's edit silently cannot be
repaired, and a missing name can. It is **not atomic**. The states are:

- **Between its two renames the file does not exist.** Other programs can see
  this in every save. If the process dies there, the old version is under the
  backup name and the new one under the temporary name. The next opening
  restores the old name. Until then a synchronization client may report a
  deletion to other devices.
- **Error 1177** leaves the same state without a crash. It appeared 2 times in
  103 calls while another program kept creating the file. The save restores
  the name at once, or reports a conflict if somebody has taken it. If another
  program holds the old file at that moment, the restore is repeated for half
  a second. After that the name stays absent until the next save or opening.
- **Error 1176** appeared 25 times in the same test. The new file kept its
  name and no backup existed, as documented for calls with a backup name.
- **Errors 32, 5 and 1175** changed no name. The save repeats the call for half
  a second, because scanners hold new files briefly, and then gives up.

A hard link to the old file followed by MoveFileEx would keep the name present,
but an edit by rename between those two calls would be lost. Decide again after
the device check if clients react badly to the gap.

## The window between comparison and exchange

| Other writer | Linux, macOS, Windows |
|---|---|
| Edits before the comparison | refused, their file stays in place |
| Replaces the file after the comparison | ours is in place, conflict reported, all versions kept |
| Writes in place after the comparison | the same |
| Removes the file after the comparison | not brought back, conflict reported, ours and the old one kept |
| Changes the file right after the exchange | conflict reported, all versions kept |
| Writes through a handle opened before the exchange, after step 7 | **lost, not detected** |

Remaining risk from S3:

- The last row. The writer has the displaced file open and writes after it was
  read. On Windows a handle without delete sharing prevents the exchange.
- The lock and the comparison cover this device only. If the provider has
  replaced a version before it reached this device, nothing here can see it.
- After a conflict in the window our version is live. The other version is in
  the private directory, and the owner has to merge.

## What the tests see of the flushes

A flush cannot be observed from a test without cutting the power. So the test
build records every flush request together with the steps of a save. One test
compares the whole sequence with the expected one: the content of each new
file before its rename, the directory entry after each rename, the file after
the exchange and both directories after the cleanup. With any one of the
seven requests removed from the store, that test fails. It does not show that
the system honours a request.

## Space, rights and access

- **No space.** Tested with a real volume of 32 to 48 MiB per system, once with
  the file on it and once with the private directory. The save failed with the
  matching error, the original was unchanged and no temporary file was left.
- **Failed write.** On Linux and macOS a file size limit stops the write in the
  middle, with the same result.
- **No right to create files** in either directory: the same result.
- **New files** are created with mode 0600, on macOS without inherited access
  entries, and on Windows with one entry for the owner. The rights are in
  place before the first byte.
- On Linux and macOS the saved file has mode 0600 afterwards, whatever it had
  before. Extended attributes of the old file are not copied.
- On Windows ReplaceFile gives the saved file the entries of the old file and,
  if that file allows inheritance, those of the directory. A file closed by its
  owner stayed closed in a directory that admits everyone.

## Second writer

A second process or a second store in the same process gets `Busy`. After the
first process was killed, the next one took the lock. A private directory that
belongs to another file is refused.

A program that starts other processes can find the lock taken for a moment
after releasing it. Between fork and exec the new process holds a copy of the
lock's descriptor. With four threads starting processes on Linux, 1,056 of
3,000 openings right after a release got `Busy`, for up to 4 ms, and none
without them. The product should try again for a short time before it reports
a second writer.

## Registry

SQLite 3.55.0, built in, with a rollback journal. Set on every connection and
read back on each system: `journal_mode=DELETE`, `synchronous=EXTRA`,
`fullfsync=1`, `checkpoint_fullfsync=1`. SQLite does not store them, and its
defaults are weaker. If a value does not match, the registry stays closed.
Reading a setting back does not prove what the disk does.

| Case | Result |
|---|---|
| 40 kills per system while accepting revisions | 100, 199 and 117 confirmed revisions on Linux, macOS and Windows, none lost |
| Kill before the commit | previous state |
| Each of the 8,192 bytes changed in turn | 421 changes block, the rest are in unused space and change no row |
| Truncated, empty or foreign file | blocked as damaged |
| Unknown schema version, older or newer | blocked, file unchanged |
| Extra table | blocked as damaged |
| Missing file | blocked, not recreated |
| Held by another process | blocked as unavailable |

SQLite has no page checksums, so each row carries a digest over its values. It
finds damage, not forgery. An older valid copy of the registry looks valid.
Access control for the registry belongs to the isolation work.

## Evicted files

`inspect` and every read look at the directory entry first and refuse with
`Evicted`.

- **macOS:** the flag `SF_DATALESS`, or the `.name.icloud` stub of systems
  before macOS 14. A thread policy also makes a late read fail instead of
  downloading ([TN3150](https://developer.apple.com/documentation/technotes/tn3150-getting-ready-for-data-less-files)).
- **Windows:** the attributes `OFFLINE`, `RECALL_ON_OPEN` and
  `RECALL_ON_DATA_ACCESS`. Windows can
  [disguise placeholders](https://learn.microsoft.com/windows-hardware/drivers/ddi/ntifs/nf-ntifs-rtlsetprocessplaceholdercompatibilitymode),
  so the thread asks to see them. If eviction happens between the check and
  the read, the read may download the file.
- **Linux:** no common mark exists, so nothing is detected.

CI has no synchronization client. The tests set `OFFLINE` on Windows, use a
stub on macOS and check the thread modes. **No real eviction was tested.** The
owner runs [device-check.md](device-check.md).

## For a caller

`Store::keep` is public: a caller that accepts a version keeps its copy
before it records the revision. The `steps` feature exposes the interruption
points of this crate to the tests of a caller, so that the save chain can
kill a process at every step of a save together with its own. No other build
has the hook. See `compat/chain-report.txt` for the chain.

## Not covered

- Power loss, a system crash and failing disks.
- Real synchronization clients, network and FAT volumes, Windows 11 x64.
- Creating a new database file. The store replaces existing files only.
- Symbolic links as the file are refused. A hard link keeps the old content.
- Files above 64 MiB are refused, also when recovery finds one from another
  writer. Its files then stay in place and the store does not open.
