# Pepper Vault codec

Three things live here, under GPL-3.0-only like the rest of Pepper Vault. Use
synthetic data only.

| Part | Content |
| --- | --- |
| [src](./src/lib.rs) | The contract between the store and a codec. Without features this crate is the contract alone |
| [src/kdbx](./src/kdbx/mod.rs) | The KDBX codec, behind the feature `kdbx`: open, read, read-only cause, compare, check, edit, encode, the outline of a database and a new, empty database |
| [reader](./reader/src/lib.rs) | The crate `pepper-vault-kdbx-reader`: an independent reading of KDBX 4 that shares no parsing with any KDBX library |

## How a file is opened

`Kdbx.open(file, key)` does these steps in this order and stops at the first
that fails. Nothing of the database is released before the last one.

1. The own reader looks at the header without the key, in the order of the
   advice. First the size of the file, the signature and the version: whether
   this is a file for this reader at all. Then it finds the end of the header
   by the lengths of its fields and holds the header to its checksum. Only a
   header that matches is judged field by field: cipher, compression, the
   parameters of the key derivation and their limits, then the lengths of all
   blocks. So a header that was altered is called altered (`digest`), whatever
   the alteration made of a field, and a cause that names a field is said of
   what the writer wrote. No memory is taken for the content yet.
2. It derives the key and checks the HMAC of the header and of every block.
   Only then it decrypts. A header that fails is `authentication`: the key
   does not fit. A block that fails under a header that held is `block`: the
   key fits and the content is damaged. So the owner can tell a wrong
   passphrase from a damaged file.
3. It counts the unpacked size through a window of 64 KiB, and only a size
   within the limit gets a buffer. It reads the inner header and the XML with
   its own parser, which has no document type declarations, no external
   entities and no namespaces. It refuses a `Key` that is encrypted, which no
   known program writes, and two fields of one name in an entry or in an
   earlier version of one. Because no name is encrypted, the names that it
   compares are the names that are read. Then it decrypts the protected
   values.
4. The codec checks the shape: one `Meta`, one `Root`, one root group, entries
   only inside groups, exactly one 16-byte identity in every group and entry,
   no identity twice.
5. Only now the KDBX library reads the same bytes. A panic of the library is
   caught and refused.
6. Both readings are compared: the tree of groups and entries with their
   identities, every field of every entry and of its earlier versions by
   name, value and protection, every attachment by name, content and flag,
   and every value that the library keeps under a name: times, icons, tags,
   settings, custom data, deletion marks. A value that the file does not state
   in the one plain way (absent, repeated, or not spelled as the format spells
   it) cannot be held against the library and is left to the trial save. Any
   disagreement refuses the file as `Mismatch`.
7. The codec settles whether the database may be saved, see below.

`read`, `compare` and `outline` answer from the own reading, which the
library has confirmed. The snapshot of a database that may be saved keeps the
model of the library, for `edit` and `encode`. For any other database the
model is dropped at the end of `open`.

`check` does steps 1 to 6 and compares the result with the expected snapshot
as `compare` does. It accepts the file only if the list is empty.

One open derives the key twice: the own reader and the library each read the
file. The derivations are not shared. The trial save takes none at the cost
of the file, see below.

## How a database is edited and saved

`Kdbx.edit(snapshot, edits, now)` never changes the snapshot that it is given
and gives either a new snapshot or a refusal:

1. A snapshot that opened for reading only is refused with its cause.
2. The edits are made in order on a copy of the model that the library
   writes ([edit.rs](./src/kdbx/edit.rs)). The first edit that cannot be made
   refuses the whole list.
3. The first guard: the changed model is judged for what it became. The
   model before and the edits say what each entry and each group that an
   edit names, the settings, the deletion marks and the attachments have to
   be, and anything else refuses the edit as `edit-mismatch`.
4. The library writes the changed model into a file in memory, as it writes
   any file but under a key that is drawn for this one file and at the least
   cost of the key derivation. The own reader reads that file. The owner's
   key is not needed, and no second is spent on its derivation.
5. The own reading must hold what the changed model holds, by the same
   agreement of the two readings that `open` requires.
6. The second guard: `compare` between the snapshot before and the own
   reading may list only places that the edits changed. Anything else, in
   another entry, in a group that no edit named, in the settings, or in the
   edited entry at a field or an attachment that no edit named, refuses the
   edit as `edit-mismatch`. Both guards are described below.

`Kdbx.encode(snapshot, key)` saves the model through the library in the
profile, Argon2id with 64 MiB, 3 passes and 4 lanes, with a new salt, and
gives the file out only if all of this holds for what the own reader reads in
it under the owner's key: it is a whole KDBX 4.1 file within the limits and
the profile, its salt, seed, IV and inner key are not those of the file that
the database was opened from, `compare` finds no difference between the
snapshot and the file, and the attachments of the file are those of the
snapshot one by one. So every file that leaves the codec has been read by
the own reader and held to the snapshot, and the snapshot of an edit has been
held to the snapshot before it.

`Kdbx.create(key, name, now)` gives the file of a new, empty database in the
same profile, by the same way: the root group, named as the database, and
the recycle bin in it. `Kdbx.outline(snapshot)` lists the groups and the
entries of any snapshot, a read-only one too. `Kdbx.former_groups(snapshot)`
tells where the entries in the recycle bin came from, see below.

What an edit changes besides the place that it names:

- The first edit of an entry in one call keeps the state that the entry had
  before the call as its latest earlier version and sets the times of its
  last change and last access. More edits of the same entry in the same call
  add no further version. An entry that the same call added keeps none. A
  call that moves an entry into the recycle bin and changes it keeps the
  state before both, in either order.
- The limits of the settings, `HistoryMaxItems` and `HistoryMaxSize`, are
  held for the edited entry alone, the oldest versions first. An entry that
  no edit names keeps every earlier version that it has, more than the limit
  too.
- `RemoveEntry` moves the entry into the recycle bin and sets
  `LocationChanged` and `PreviousParentGroup`. An entry that lies in the bin
  already, at any depth, or in a database whose settings switch the bin off,
  is removed for good and leaves a deletion mark, which is a difference of
  the `Database`. If the settings keep a bin and no group is one yet, the
  edit is refused as `no-recycle-bin`: the codec does not make a group that
  no edit names.
- A removal for good takes out of the file the attachments that the entry
  named before the call, itself or in an earlier version, and that nothing
  names when the call ends: no entry and no earlier version of one. An
  attachment that another entry or an earlier version of one names too
  stays, and so does one that nothing named before the call. Those that stay
  keep their order. Only the file that is written from the new snapshot is
  without the content: files that were written before, and what a store
  keeps of them, hold it as they did.
- `MoveEntry` moves an entry behind the entries of another group, as
  KeePassXC moves one. The entry gets `PreviousParentGroup`, the group that
  it left, and `LocationChanged`, the time of the call. Nothing else of it
  changes: its content is the same, so no earlier version is kept and the
  time of its last change stays. After several moves in one call it names
  the group that it left last. A move into the group that holds the entry
  already changes nothing, those two included. A call that moves an entry
  and changes it keeps the state before both as the earlier version, in
  either order.
- Moving an entry out of the recycle bin is how it is returned. Afterwards
  its `PreviousParentGroup` names the recycle bin, as after a return in
  KeePassXC. `former_groups` lists, for the entries in the bin at any depth,
  the group that each names as the one it came from, if that group is in the
  database and lies outside the bin. An entry that is not listed has no such
  group: the file names none, or one that is gone or lies in the bin itself.
  Then the owner has to choose a group.
- `AddGroup` adds an empty group behind the groups of its parent, as
  KeePassXC makes one: every time of it is the time of the call, its icon is
  the folder, and it inherits searching and auto-type. The caller draws its
  identity, and the codec refuses the same identities as for a new entry
  (`identity-in-use`). A group can be added in any group. In the recycle bin
  it lies in the bin, and an entry that is removed from it is removed for
  good.
- `RenameGroup` sets the name of a group and the times of its last change
  and access, also when the name is the one that it has. Any group can be
  named. The name of the root group is not the name of the database: a new
  database has the two alike, and a new name for the root group changes the
  group alone. The recycle bin stays the bin under any name, since the
  settings name it by its identity.
- The name of a group is text in UTF-8 and not empty (`value-text`,
  `edit-name`). It stands in the XML as plain text, like a value that is
  not protected, so a control character in it is refused as `edit-lost`.
  Spaces at its ends and characters outside ASCII come back as they were
  entered ([groups.rs](./tests/groups.rs)).
- Not among the edits: removing or moving a group, and its notes, icon and
  other settings.
- A new attachment gets the flag for memory protection, as KeePassXC writes
  it. Content that the database holds already is named again, where it
  stands first, and not stored twice. Content that a call brings in and that
  nothing names when the call ends, an attachment that was set and then set
  again or removed, is not stored.
- A value has to be text in UTF-8, and a name must not be empty. An edit
  whose result does not read back as it was entered is refused as
  `edit-lost`: a control character in a value that is not protected, which
  XML cannot hold. Line ends of every kind, tabs, spaces at the ends and
  characters outside ASCII come back as they were entered, and so does any
  text in a protected value ([save.rs](./tests/save.rs)).

Known and left as it is: an attachment that no entry names and that the
database held before the call. The library writes it back, `compare` leaves
it out, and a save keeps it ([save.rs](./tests/save.rs)): `edit` refuses a
result without it, and `encode` gives out no file whose attachments are not
those of the snapshot one by one, in number, in content and in whether each is
protected. Removing it would be a change that no edit asked for. Replacing or
removing an attachment whose earlier versions fall to the history limit can
leave such content behind: only a removal for good takes content out of the
file, and only what the removed entry named. `check` goes by `compare` and
does not see an attachment that no entry names.

### What holds an edit to what was asked

Two guards stand between an edit and a snapshot, and both take what the
result has to be from the snapshot before and from the edits, never from the
code that made the change:

1. A judgment of what each place became, `held` in
   [edit.rs](./src/kdbx/edit.rs). An entry that an edit names has the fields
   and attachments that the edits say, with the last value said, and every
   other one as it was. They stand in the order that follows from the entry
   before and the edits in theirs: one that is set keeps its place, a new
   one stands at the end, a removed one is gone. Where a name stands more
   than once among the attachments, a set changes the first and a removal
   takes all. Its earlier versions are those before and the state
   before the call as the latest, less the oldest that the limits of the
   settings take away and not one more. Of the rest of it only the times of
   the last change and access change, and for a moved entry the time of the
   move and the group that it left last. An entry that was only moved has
   the earlier versions that it had. It lies in the group that the edits
   say. A group that an edit added is a new, empty group with the name that
   was said last, in the group that was said, and holds the entries and the
   groups that the edits put there and nothing else. Of a group that was
   there and got a name only the name and the times of its last change and
   access differ, and it lies where it lay. No setting changes. The deletion
   marks are those before and one for each entry that was removed for good,
   with its identity and the time of the call. The attachments before the
   call stay in their order, and each new one is named. Gone are only those
   that an entry which was removed for good named before the call and that
   nothing names after it. Which those are follows from the database before
   and from the edits too: an entry that no edit names keeps what it names,
   and an entry that an edit names has to name what the edits say, in its
   earlier versions as far as the limits of the settings leave them. The
   entries that an edit names have their attachments at the places that
   follow from this.
2. A comparison of the two readings by place: the changed model is read
   back through a file by the own reader, and it may differ from the
   snapshot before only at the places of the edits. A group may come only
   whole and only if an edit added it, and of a group that was there only
   one that an edit named may differ. Where an entry was removed for good,
   the rest of the file may differ by its deletion marks and by nothing
   else. This comparison goes by the content of an attachment and not by its
   place, so it also holds every entry that no edit names to the attachments
   that it had, wherever they stand after a removal.

Both refuse as `edit-mismatch`. They are tested with saves that go wrong, in
[mod.rs](./src/kdbx/mod.rs): the result of an edit is damaged in 18 ways
outside what the edit named and in 12 ways inside it, a lost or changed
earlier version and another value, protection, place or time of the edited
field among them, and the
result of a removal for good in 7 ways in the settings and the deletion marks.
A new group, a move into it and a new name of another group in one call are
damaged in 48 ways: the entry in another group, a lost or added earlier
version, another former group or time of the move, a new group that is not
empty or not where it was said, another group changed along. The return of an
entry from the recycle bin is damaged in 22 ways, and the attachments after a
removal for good in 11: one of the removed entry stays, a shared one or one
that nothing named goes, those that stay change places. Each is refused by
`edit`, and where the damage lies at what an edit named, by the first guard
alone. A file that differs from its snapshot in any of the first 30 is
refused by `encode`, and so is a file with a salt, a seed, an IV or an inner
key that was used before.

### The trial save

Whether a database may be saved is settled while it opens, by saving it once
and reading the result. That save goes the way of step 4: under a key of its
own and at the least cost. It shows that a save keeps the content. It does
not show that a file for the owner has a new salt and opens with the owner's
key: `encode` shows that of every file that it gives out.

### Key derivations and time

One save through the store derives the key ten times at the cost of the
file: two in `open`, none in `edit`, two in `encode`, the write and the own
reading of it, and two in each of the three checks that the store makes: of
the file as `encode` gave it, of the draft that was written to disk and read
again, and of the file in its place. With the trial save under the owner's
key it was twelve.

Measured in release on Linux x86-64 by `one_save_takes_this_long` in
[tests/scale.rs](./tests/scale.rs), for one changed field in a database of 50
entries, 85 797 bytes, and in the database of 2000 entries of the section on
memory and time. The host was busy with other work, at a load of 18 to 21 on
16 cores, so the table gives the two runs that were made:

| Step | 50 entries | 2000 entries |
| --- | --- | --- |
| `open` | 1.0 and 1.1 s | 6.4 and 6.7 s |
| `edit` | 0.06 and 0.07 s | 3.1 and 3.2 s |
| `encode` | 0.9 and 1.1 s | 3.7 and 4.1 s |
| `check` | 1.0 and 1.0 s | 4.3 and 4.4 s |
| `check` of the draft | 0.9 and 1.1 s | 3.9 and 4.5 s |
| `check` of the file in place | 1.0 and 1.0 s | 4.2 and 4.4 s |
| One save | 4.8 and 5.4 s | 26.4 and 26.4 s |

The gain of the trial save under a key of its own, two derivations of twelve,
is stated by their count alone: four earlier runs of one and the same code on
this host differed by more than two derivations take. A small database spends
its time in the key derivation, 0.35 to 0.4 s each on a quiet host. Fewer of
them need a new mechanism: one derivation that the own reader and the library
share inside a call, which the library does not offer, since it takes a
passphrase and never a derived key. A large database spends its time reading
and writing: one save reads the content seven times with the own reader and
four times with the library, and writes it three times.

## Limits

| Limit | Value | Beyond it |
| --- | --- | --- |
| File | 64 MiB | `file-limit`, by the length alone |
| Content after decompression, inner header and attachments included | 256 MiB | `inflated-limit`, counted before a buffer is taken |
| Memory of the key derivation | 512 MiB | `kdf-limit`, from the header alone |
| Passes of the key derivation | 10 | `kdf-limit` |
| Lanes of the key derivation | 8 | `kdf-limit` |
| The least that Argon2 runs with | one pass, one lane, 8 KiB for each lane | `kdf-floor`, from the header alone |
| Nesting of elements | 128 | `depth-limit` |
| Elements, attributes, comments and processing instructions | 2 097 152 | `node-limit` |
| Attributes of one element | 16 | `attribute-limit`, by the count, before the names are compared |
| Fields of one entry, or of one earlier version | 1024 | `field-limit`, before the library sees the file |
| Passphrase, key file | 1 MiB each | `key-limit` |

The limits of attributes and fields bound time, not memory. A parser looks
for a repeated name among the attributes that an element has so far, and a
hundred thousand attributes on one element, in a file of a quarter of a
megabyte, took the own reader and the library more than half a minute each.
KDBX 4 has one attribute on an element at most, `Protected` or `Ref`. An entry
of a KeePass program has five fields and those that its owner adds, a few
dozen at the outside. Both limits stand far above that, and whatever reads an
entry afterwards, the library included, has a bounded number of fields to
search. Attachments and custom data have no limit of their own: `compare`
sorts them and passes over both sides once, and it goes through the content
of an attachment once for each document, however many places name it.

[tests/limits.rs](./tests/limits.rs) opens a file at each threshold and refuses
one a step beyond, and measures that the refusal took no memory for what was
refused. It states the numbers of the storage specification as numbers of its
own and requires them of the code, so a limit that is changed in the code
alone fails. [tests/judge.rs](./tests/judge.rs) holds every file of the corpus
to 1 GiB and 90 seconds.

## Memory and time

[tests/scale.rs](./tests/scale.rs) makes a database of 2000 entries in 20
groups, each entry with ten earlier versions, text that does not compress, the
profile that the codec writes: a file of 3 152 593 bytes. It opens for
writing. Measured in release on Linux x86-64, on a host that was busy with
other work. Memory is the most that a call held above what its caller holds.

| Call | Before this representation | Now |
| --- | --- | --- |
| `open` | 1174 MiB, 14.3 s | 257 MiB, 6.0 to 8.7 s |
| `compare`, one field changed | 880 MiB, 2.5 s | less than 1 MiB, 0.5 to 0.7 s |
| `check` | 1027 MiB, 7.4 s | 222 MiB, 3.3 to 5.8 s |
| `edit`, one field changed | | 150 MiB, 3.1 to 4.2 s |
| `encode` | | 132 MiB, 4.2 to 5.0 s |

The own reading alone holds 130 MiB at its most and takes 1.8 s. One key
derivation holds 64 MiB and takes 0.4 s, so the two of one open take 0.8 s.
`open` held 235 MiB before a writable snapshot kept the model of the library.
The test requires less than 320 MiB of `open` and `check` and less than 8 MiB
of `compare`. `edit` and `encode` are measured by `one_save_takes_this_long`
and not held to a limit.

What changed: an element holds its name as one of the known names of the
format without memory of its own, and no room that its children do not fill.
`compare` and the trial save view one group or one entry of each side at a
time and drop it, instead of a keyed copy of both documents. Not measured:
memory that the allocator keeps beyond what was asked of it, and other
systems than Linux x86-64.

## Read-only

A database that opens may still be one that must not be saved. The first cause
in this order wins:

| Code | `ReadOnly` | Meaning |
| --- | --- | --- |
| `public` | `PublicData` | public data in the header |
| `outer-extension` | `UnknownContent` | unknown fields in the header |
| `profile` | `Profile` | not GZip with Argon2id at 64 MiB, 3 passes, 4 lanes |
| `inner-extension` | `UnknownContent` | unknown fields or flags in the inner header |
| `xml-extension` | `UnknownContent` | elements, attributes or text that the codec does not know, a value of `Protected` other than `True`, comments, processing instructions |
| `loss` and the other codes of the trial save | `Loss` | see below |

If none of these holds, the codec saves the database once through the library
as it saves any file, but under a key of its own and at the least cost of the
key derivation, reads the result with the own reader and drops it. The
database is writable only if the result is a whole KDBX 4.1 file within the
limits, with a new salt, seed, IV and inner key, and holds either exactly what
the source holds or what a save is foretold to make of it. Foretold are only: the version 4.1, `True` and `False` in lower case for
the two flags of a group that can also be `null`, semicolons for commas between
plain tags of an entry, an empty `History` where an entry has none, and the
defaults of a sparse recycle bin and of the entries directly in it. Everything
else that a save changes is a `loss`.

`Snapshot::cause` gives the code and the advice. `Codec::read_only` gives the
cause in the terms of the contract.

## Refusals and advice

Every refusal of `open` and every read-only cause is one line of the table
`CAUSES` in [cause.rs](./src/kdbx/cause.rs): a code, the `Reason` of the
contract, and fixed text that says what is wrong and what the owner can do.
Nothing read from a file is ever put into a message.

| Code | Reason | What is wrong, and what to do |
| --- | --- | --- |
| `authentication` | `Authentication` | the passphrase or the key file does not fit this file: check both, and if both are right, the header of the file was altered, so take an earlier copy |
| `block` | `Damaged` | the key fits, but the content of the file is damaged or was changed: the passphrase is right, take an earlier copy of the file |
| `file-limit` | `Limit` | the file is larger than 64 MiB: move large attachments out of the database in the program that wrote it |
| `inflated-limit` | `Limit` | the content is larger than 256 MiB when unpacked: move large attachments out of the database in the program that wrote it |
| `kdf-limit` | `Limit` | the key derivation asks for more than 512 MiB, 10 passes or 8 lanes: lower its cost in the program that wrote the file |
| `attribute-limit` | `Limit` | an element has more than 16 attributes, where a database has one at most: do not trust this file, take an earlier copy |
| `field-limit` | `Limit` | an entry has more than 1024 fields: move fields to other entries in the program that wrote the file |
| `depth-limit` | `Limit` | groups are nested deeper than this program reads: flatten them in the program that wrote the file |
| `node-limit` | `Limit` | the database holds more elements than this program reads: split it in the program that wrote it |
| `key-limit` | `Limit` | the passphrase or the key file is larger than 1 MiB: check that the right file was chosen as the key file |
| `signature` | `Unsupported` | this is not a KDBX file: check that the right file was chosen |
| `version` | `Unsupported` | the file is not KDBX 4.0 or 4.1: save it as KDBX 4 in the program that wrote it |
| `compression` | `Unsupported` | the file uses a compression that this program does not read: save it as KDBX 4 with GZip in the program that wrote it |
| `cipher` | `Unsupported` | the file is encrypted with another cipher than AES-256: choose AES-256 in the program that wrote it |
| `kdf` | `Unsupported` | the key is derived with another function than Argon2id 1.3: choose Argon2id in the program that wrote the file |
| `inner-stream` | `Unsupported` | protected values are encrypted with another cipher than ChaCha20: save the file as KDBX 4 in the program that wrote it |
| `keyfile` | `Unsupported` | the key file is not an XML key file of version 2.0 with a valid checksum: check that the right file was chosen |
| `passphrase` | `Unsupported` | the passphrase is not valid UTF-8: enter it as text |
| `doctype` | `Unsupported` | the content declares a document type, which no KDBX file needs: do not trust this file, take an earlier copy |
| `namespace` | `Unsupported` | the content uses XML namespaces, which readers take in different ways: save the file anew in the program that wrote it |
| `duplicate-field` | `Unsupported` | an entry has two fields of one name: rename one of them in the program that wrote the file |
| `protected-name` | `Unsupported` | the name of a field, an attachment or a custom item is encrypted, which no known program writes: save the file anew in the program that wrote it |
| `duplicate-entry` | `Unsupported` | two entries have one identity: remove one of them in the program that wrote the file |
| `duplicate-identity` | `Unsupported` | two groups, or a group and an entry, have one identity: save the file anew in the program that wrote it |
| `identity` | `Unsupported` | a group or an entry has no identity, or more than one: save the file anew in the program that wrote it |
| `structure` | `Unsupported` | the content is not one settings part and one root group with entries inside groups: save the file anew in the program that wrote it |
| `time-range` | `Unsupported` | a time lies before the year 1: correct it in the program that wrote the file |
| `truncated` | `Damaged` | the file ends too early: copy it again from its source, or take an earlier copy |
| `header` | `Damaged` | a header field is missing, repeated or has a wrong size: take an earlier copy of the file |
| `kdf-floor` | `Damaged` | the key derivation asks for no pass, no lane or less than 8 KiB of memory for each lane, and no key is derived with that: take an earlier copy of the file, or raise the cost in the program that wrote it |
| `dictionary` | `Damaged` | the parameters of the key derivation cannot be read: take an earlier copy of the file |
| `trailing-data` | `Damaged` | there are bytes after the end of the database: take an earlier copy of the file |
| `digest` | `Damaged` | the header does not match its checksum: copy the file again from its source, or take an earlier copy |
| `inner-header` | `Damaged` | the inner header lacks the cipher of protected values or its key, or repeats them: take an earlier copy of the file |
| `invalid` | `Damaged` | the content is damaged although the key fits: take an earlier copy of the file |
| `open` | `Mismatch` | the second reading of the file failed where the first succeeded: nothing was released, report the file to the developers |
| `reader-disagreement` | `Mismatch` | two independent readings of the file differ: nothing was released, open the file in the program that wrote it and save it anew |
| `memory` | `Failed` | the system gave no memory for this file: close other programs and try again |
| `entropy` | `Failed` | the system gave no random numbers: try again |
| `panic` | `Failed` | the KDBX library stopped on this file: nothing was released, report the file to the developers |
| `no-edit` | `InvalidEdit` | there is no change to make: change something first, then save |
| `edit-time` | `InvalidEdit` | the time of the change lies outside what a database holds: set the clock of this computer and try again |
| `value-text` | `InvalidEdit` | a value is not text in UTF-8, and a field holds text only: enter it as text, or keep it as an attachment |
| `edit-name` | `InvalidEdit` | a field, an attachment or a group has no name: give it one |
| `identity-in-use` | `InvalidEdit` | the new entry or group has no identity of its own, or one that the database knows already: nothing was changed, add it again |
| `no-recycle-bin` | `InvalidEdit` | the database keeps a recycle bin but has none yet, so the entry has nowhere to go: remove any entry once in the program that wrote the database, which makes the recycle bin, then remove this one again |
| `edit-lost` | `InvalidEdit` | the database would not hold the change as it was entered, as with a control character in a value that is not protected: remove such characters or protect the field, and if there are none, report this to the developers |
| `no-entry` | `NotFound` | the entry is not in the database any more: open the database again and repeat the change |
| `no-group` | `NotFound` | the group is not in the database any more: open the database again and choose another group |
| `no-field` | `NotFound` | the entry has no field of this name: open the entry again |
| `no-attachment` | `NotFound` | the entry has no attachment of this name: open the entry again |
| `edit-limit` | `Limit` | the change makes the database larger than this program reads: use fewer or smaller fields and attachments |
| `written-size` | `Limit` | the saved file would be larger than 64 MiB, or 256 MiB when unpacked: nothing was written, move large attachments out of the database |
| `edit-mismatch` | `Mismatch` | the change altered more than it was asked to: nothing was written, report this to the developers |
| `written-mismatch` | `Mismatch` | the saved file does not hold what was to be saved: nothing was written, try again, and report this to the developers if it repeats |
| `edit-write` | `Failed` | the changed database could not be written for reading it back: nothing was changed, report this to the developers |
| `edit-unreadable` | `Failed` | the changed database does not read back: nothing was changed, report this to the developers |
| `not-opened` | `Failed` | this copy of the database was not opened for saving: open the file again |
| `write` | `Failed` | the database could not be written: nothing was written, try again, and report this to the developers if it repeats |
| `written-file` | `Failed` | the saved file does not open or is not in the profile: nothing was written, report this to the developers |
| `written-randomness` | `Failed` | the saved file reused a salt, a seed or a key: nothing was written, report this to the developers |
| `outline` | `Failed` | a group or an entry was not where it was found: open the file again |
| `public` | `ReadOnly` | the header holds public data of another program, which a save here would not keep: edit the database in that program |
| `outer-extension` | `ReadOnly` | the header holds fields that this program does not know: edit the database in the program that wrote it |
| `inner-extension` | `ReadOnly` | the inner header holds fields or flags that this program does not know: edit the database in the program that wrote it |
| `xml-extension` | `ReadOnly` | the content holds elements, attributes, text, comments or instructions that this program does not know: edit the database in the program that wrote it |
| `profile` | `ReadOnly` | the file is not compressed with GZip, or its key derivation is not Argon2id with 64 MiB, 3 passes and 4 lanes: set these in the program that wrote it |
| `loss` | `ReadOnly` | a trial save changed the content: edit the database in the program that wrote it |
| `recycle-bin` | `ReadOnly` | the settings name a recycle bin that is not there, or that is there twice: repair it in the program that wrote the file |
| `save` | `ReadOnly` | a trial save failed: edit the database in the program that wrote it |
| `saved-size` | `ReadOnly` | a trial save gave a file larger than 64 MiB, or 256 MiB when unpacked: move large attachments out of the database in the program that wrote it |
| `saved-file` | `ReadOnly` | a trial save gave a file that does not open or is not what this program writes: edit the database in the program that wrote it |
| `reused-randomness` | `ReadOnly` | a trial save reused a salt, a seed or a key: nothing was written, report this to the developers |

## Compare

One rule: an empty list means that nothing in the two documents differs, apart
from what this section names as left out. Every part of a document is compared
for itself. What has no place of its own is `Metadata` of its group or entry,
or `Database`. A difference never hides another one at the same place.

A document is taken in parts: each group without the groups and entries in
it, each entry with its earlier versions, and the rest of the file. One part
of each side is viewed, compared and dropped, so a comparison holds no second
copy of a database. In a part, the fields and attachments of an entry and
custom data go by their name, icons and deletion marks by their identity,
everything else by its position among the elements of the same name. A name
means this only at the place that the format gives it, from the root of the
document down: a `String` outside an entry, or anything inside an element
that no program knows, is an element like any other. Both sides are taken as a save would
write them, so that defaults which a save only spells out are no differences.
If a save would damage either side, both are compared as they are.

- A group or an entry that is there on both sides is listed as `Changed` if
  and only if its `from` differs from its `to`: another parent group, or a
  parent that came into the recycle bin or out of it. So recycling a group
  lists the group and all that it holds, and an edit of an entry inside can be
  told from an edit of an entry outside.
- The recycle bin is the group that `Meta/RecycleBinUUID` names, whether or not
  `RecycleBinEnabled` is set. A database whose settings name it twice or with
  a wrong identity has none.
- A field lists its value (`Field`) and its protection (`Protection`) apart,
  and both if both changed. Protected is a value with exactly
  `Protected="True"`, the one spelling that the reader decrypts. Any other
  value of that attribute stays in the view as it is written, and a change of
  it is `Metadata` of the entry.
- An attachment lists its content (`Attachment`). Its flags are `Metadata` of
  the entry, whether or not the content changed too. Attachments that share a
  name are matched as whole items, content, flags and the rest together.
  Those that are the same in everything are taken out first. Of the others,
  two with the same content are one attachment whose flags or other parts
  changed. What is left then has a content that came, went or was replaced.
  So a content that is replaced never hides what changed at an attachment
  that stayed.
- A `Ref` means an attachment only at the `Value` of a `Binary` that stands
  directly in an entry or in an earlier version of one. The reader holds it
  to the pool only there, and the agreement with the library and the
  comparison go by the same rule (`Place` in the reader). There the
  content and the flags behind it are compared, by length and SHA-256, taken
  once for each attachment however many places name it. On any other element
  a `Ref` is an attribute like any other and stays as it is written.
- `Metadata` of an entry is also the order of the fields that both sides
  have, and everything else of the entry. Earlier versions are `History`.
- A comment or a processing instruction belongs to the element in whose text
  or behind which it stands, with its content and with how far into that text
  it stands. Inside an entry it is `Metadata` of the entry, inside an earlier
  version `History`, in a group outside its entries `Metadata` of the group,
  anywhere else `Database`, also before and behind the root element.
- Public data and unknown fields of either header are `Database`.
- Known limit: defaults are spelled out for the recycle bin only. If a sparse
  group, one that lacks elements which every known program writes, becomes the
  recycle bin or stops being it, its `Metadata` is listed too.

Left out on purpose, so two files that differ only in these compare as equal:

- The encryption of the file: version, cipher, key derivation and its costs,
  compression, salt, seed, IV, the inner key and its length, the content of
  the end field of either header, and whether a field for public data is
  there when it is empty. Some of these decide whether a database may be
  saved, so two snapshots with an empty list can differ in `read_only`.
- The spelling of the XML where it does not change what is read: the XML
  declaration, quotes, character and entity references, CDATA sections, the
  two ways to write an empty element, the order of the attributes of an
  element.
- Indentation: text between elements that is only spaces, tabs and line
  breaks. The place of a comment counts such text before it, so a file that
  is indented anew lists the places of its comments.
- The order of groups and of entries inside their group: the contract says
  that it is no difference. Two files that differ only in it compare as
  equal, and `check` takes one for the other.
- The order of elements of different names under one parent, and the order of
  custom data, icons, deletion marks and attachments, which go by a name or
  an identity. The order of the fields of an entry is compared.
- The number in the `Ref` of an attachment. The content and the flags behind
  it are compared.
- An attachment that no entry names.
- Spaces and line breaks inside an empty `History` or `DeletedObjects`.

[tests/enumeration.rs](./tests/enumeration.rs) takes every element of the
richest reference and, one at a time, changes it, removes it, marks it with an
unknown attribute, puts a comment and a processing instruction into it, puts
text behind it, gives a value another spelling of `Protected`, and makes two
changes at once. It requires the place of each: 1950 changes are found, 39 are
refused by `open` and 11 are changes of an identity or of the recycle bin,
which [tests/compare.rs](./tests/compare.rs) covers with the cases of each
rule above. It also gives the live entry three attachments of one name and
changes their contents and flags, one change and two at once, 45 cases, each
compared in both directions.

## The library and the own reader

The library is `openvireo-kdbx`, pinned to 1.2.2. It reads and writes in
[library.rs](./src/kdbx/library.rs) only, never before the own reader has read
the whole file, and nothing that it returns is released unless the own reader
read the same. [edit.rs](./src/kdbx/edit.rs) changes the model that it writes
and calls none of its functions for entries: the one that edits an entry trims
the history of every entry of the database. What is known about it:

- It reads more than the profile and with fewer checks: it inflates without a
  limit, derives keys at any cost before it authenticates, drops namespace
  prefixes, takes the last of repeated elements and gives defaults for missing
  ones. The own reader refuses such files first, or the comparison finds the
  difference.
- It takes `Protected` in any case of the letters, the own reader only
  `True`. A value that only the library decrypts is a disagreement.
- It subtracts the epoch from a time without a check. A time before the year 1
  is refused as `time-range` before the library sees it.
- It can panic. `open` catches the panic and refuses with `panic`. The panic
  hook of the process still runs, so an application must install a hook that
  prints no payload, and must not build with `panic = "abort"`.
- It frees plain values and attachments without erasing them. Measured by
  [tests/traces.rs](./tests/traces.rs) on Linux x86-64, for one read and one
  save of a file with one plain value, one protected value and one attachment:
  3 freed blocks still held the plain value and 5 the attachment, none held
  the passphrase or the protected value. The model that a writable snapshot
  keeps erases the values of fields and the attachments when it is dropped,
  and not the names of groups, notes of groups, tags, custom data and other
  text that the library holds in ordinary strings. The own reader and the codec leave
  none: the test requires that. Not measured, so unknown: the stack, registers,
  memory that the system swapped or copied, and what the allocator does with
  freed blocks.

The own reader depends on these crates and on nothing else, each in the one
version that the library uses too: `aes` 0.8.4, `cbc` 0.1.2, `chacha20` 0.9.1,
`hmac` 0.12.1, `sha2` 0.10.9, `argon2` 0.5.3, the DEFLATE decoder of
`miniz_oxide` 0.9.1, and `zeroize`. These primitives are shared, so a defect in
one of them is seen by neither reading. The container, the gzip frame with its
checksum, the inner header, the XML parser, base64 and the key file are read by
code of the reader itself. [tests/independence.rs](./tests/independence.rs)
checks this in the dependency tree. The key file must be an XML key file whose
version is exactly `2.0`, without attributes and without space around it.

The comparison of step 6 is tested with a library that reads wrongly. The
test in [library.rs](./src/kdbx/library.rs) takes the model that the library
made of the reference written by KeePassXC, which has every kind of data, and
alters one value at a time: 106 values, and each must be refused. Then it
switches off each of the 92 checks in turn and requires that one of the
altered values gets through. So every check is reached, none repeats another,
and none can be taken out without the test failing.

## The second judge

[tests/judge/judge.py](./tests/judge/judge.py) asks the Python guard of the
storage prototype about every file of the corpus: the references, the inputs
that the fuzz targets of the prototype start from, mutations of them from fixed
seeds, the minimal inputs of every known defect of the library, and damaged
files. It writes the files and the answers to `tests/corpus`. It needs Linux,
the libraries that the prototype names and its codec probe:

    KDBX_PROBE=.../pepper-vault-storage python3 -B tests/judge/judge.py tests/corpus

[tests/judge.rs](./tests/judge.rs) requires the same answer from the codec for
each file, and for each file that opens the same content, by a digest of every
name, attribute, text and attachment. Where the codec answers otherwise, the
difference stands in that test with its reason, and a listed difference that
is gone fails the test too. The two files of the prototype that are too large
for the corpus, at the limits of the file and of the unpacked size, are made by
[tests/limits.rs](./tests/limits.rs).
