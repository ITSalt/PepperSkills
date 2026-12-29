# Pepper Vault codec

Three things live here, under GPL-3.0-only like the rest of Pepper Vault. Use
synthetic data only.

| Part | Content |
| --- | --- |
| [src](./src/lib.rs) | The contract between the store and a codec. Without features this crate is the contract alone |
| [src/kdbx](./src/kdbx/mod.rs) | The KDBX codec, behind the feature `kdbx`: open, read, read-only cause, compare and check. It does not edit or save yet: `edit` and `encode` refuse |
| [reader](./reader/src/lib.rs) | The crate `pepper-vault-kdbx-reader`: an independent reading of KDBX 4 that shares no parsing with any KDBX library |

## How a file is opened

`Kdbx.open(file, key)` does these steps in this order and stops at the first
that fails. Nothing of the database is released before the last one.

1. The own reader looks at the header without the key: size of the file,
   signature, version, every field and its length, cipher, compression, the
   parameters of the key derivation and their limits, the lengths of all
   blocks, the checksum of the header. No memory is taken for the content yet.
2. It derives the key and checks the HMAC of the header and of every block.
   Only then it decrypts.
3. It counts the unpacked size through a window of 64 KiB, and only a size
   within the limit gets a buffer. It reads the inner header and the XML with
   its own parser, which has no document type declarations, no external
   entities and no namespaces, and decrypts the protected values.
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

`read` and `compare` answer from the own reading, which the library has
confirmed. The model of the library is dropped at the end of `open`.

`check` does steps 1 to 6 and compares the result with the expected snapshot.

## Limits

| Limit | Value | Beyond it |
| --- | --- | --- |
| File | 64 MiB | `file-limit`, by the length alone |
| Content after decompression, inner header and attachments included | 256 MiB | `inflated-limit`, counted before a buffer is taken |
| Memory of the key derivation | 512 MiB, and at least 8 KiB for each lane | `kdf-limit`, from the header alone |
| Passes of the key derivation | 1 to 10 | `kdf-limit` |
| Lanes of the key derivation | 1 to 8 | `kdf-limit` |
| Nesting of elements | 128 | `depth-limit` |
| Elements and attributes | 2 097 152 | `node-limit` |
| Passphrase, key file | 1 MiB each | `key-limit` |

[tests/limits.rs](./tests/limits.rs) opens a file at each threshold and refuses
one a step beyond, and measures that the refusal took no memory for what was
refused. One open of a file of the corpus takes at most the memory of its key
derivation plus a few copies of the content. [tests/judge.rs](./tests/judge.rs)
holds every file of the corpus to 1 GiB and 90 seconds.

## Read-only

A database that opens may still be one that must not be saved. The first cause
in this order wins:

| Code | `ReadOnly` | Meaning |
| --- | --- | --- |
| `public` | `PublicData` | public data in the header |
| `outer-extension` | `UnknownContent` | unknown fields in the header |
| `profile` | `Profile` | not GZip with Argon2id at 64 MiB, 3 passes, 4 lanes |
| `inner-extension` | `UnknownContent` | unknown fields or flags in the inner header |
| `xml-extension` | `UnknownContent` | elements, attributes or text that the codec does not know, comments, processing instructions |
| `loss` and the other codes of the trial save | `Loss` | see below |

If none of these holds, the codec saves the database once through the library
with the profile above and a new salt, reads the result with the own reader and
drops it. The database is writable only if the result is a whole KDBX 4.1 file
within the limits and the profile, with a new salt, seed, IV and inner key, and
holds either exactly what the source holds or what a save is foretold to make
of it. Foretold are only: the version 4.1, `True` and `False` in lower case for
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
| `authentication` | `Authentication` | the passphrase or the key file is wrong, or the file was changed: check both, then take an earlier copy of the file |
| `file-limit` | `Limit` | the file is larger than 64 MiB: move large attachments out of the database in the program that wrote it |
| `inflated-limit` | `Limit` | the content is larger than 256 MiB when unpacked: move large attachments out of the database in the program that wrote it |
| `kdf-limit` | `Limit` | the key derivation asks for more than 512 MiB, 10 passes or 8 lanes, or for less than Argon2 takes: lower its cost in the program that wrote the file |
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
| `duplicate-entry` | `Unsupported` | two entries have one identity: remove one of them in the program that wrote the file |
| `duplicate-identity` | `Unsupported` | two groups, or a group and an entry, have one identity: save the file anew in the program that wrote it |
| `identity` | `Unsupported` | a group or an entry has no identity, or more than one: save the file anew in the program that wrote it |
| `structure` | `Unsupported` | the content is not one settings part and one root group with entries inside groups: save the file anew in the program that wrote it |
| `time-range` | `Unsupported` | a time lies before the year 1: correct it in the program that wrote the file |
| `truncated` | `Damaged` | the file ends too early: copy it again from its source, or take an earlier copy |
| `header` | `Damaged` | a header field is missing, repeated or has a wrong size: take an earlier copy of the file |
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
| `public` | `ReadOnly` | the header holds public data of another program, which a save here would not keep: edit the database in that program |
| `outer-extension` | `ReadOnly` | the header holds fields that this program does not know: edit the database in the program that wrote it |
| `inner-extension` | `ReadOnly` | the inner header holds fields or flags that this program does not know: edit the database in the program that wrote it |
| `xml-extension` | `ReadOnly` | the content holds elements that this program does not know: edit the database in the program that wrote it |
| `profile` | `ReadOnly` | the file is not compressed with GZip, or its key derivation is not Argon2id with 64 MiB, 3 passes and 4 lanes: set these in the program that wrote it |
| `loss` | `ReadOnly` | a trial save changed the content: edit the database in the program that wrote it |
| `recycle-bin` | `ReadOnly` | the settings name a recycle bin that is not there, or that is there twice: repair it in the program that wrote the file |
| `save` | `ReadOnly` | a trial save failed: edit the database in the program that wrote it |
| `saved-size` | `ReadOnly` | a trial save gave a file larger than 64 MiB, or 256 MiB when unpacked: move large attachments out of the database in the program that wrote it |
| `saved-file` | `ReadOnly` | a trial save gave a file that does not open or is not in the profile: edit the database in the program that wrote it |
| `reused-randomness` | `ReadOnly` | a trial save reused a salt, a seed or a key: nothing was written, report this to the developers |

## Compare

`compare` puts both documents under keys: fields, attachments and custom data
by name, groups, entries, icons and deletion marks by identity, everything else
by its position among the elements of the same name. Indentation is left out.
Both sides are taken as a save would write them, so that defaults which a save
only spells out are no differences. If a save would damage either side, both
are compared as they are.

- A group or an entry that is there on both sides is listed as `Changed` if
  and only if its `from` differs from its `to`: another parent group, or a
  parent that came into the recycle bin or out of it. So recycling a group
  lists the group and all that it holds, and an edit of an entry inside can be
  told from an edit of an entry outside.
- The recycle bin is the group that `Meta/RecycleBinUUID` names, whether or not
  `RecycleBinEnabled` is set. A database whose settings name it twice or with
  a wrong identity has none.
- A field lists its value (`Field`) and its protection (`Protection`) apart. An
  attachment lists its content. Its flag, the order of fields that both sides
  have, and everything else of an entry is `Metadata`. Earlier versions are
  `History`.
- An attachment that no entry names is not compared.
- Version, cipher, key derivation, compression and keys are not compared.
  Public data and unknown fields of either header are `Database`.
- Known limit: defaults are spelled out for the recycle bin only. If a sparse
  group, one that lacks elements which every known program writes, becomes the
  recycle bin or stops being it, its `Metadata` is listed too.

[tests/enumeration.rs](./tests/enumeration.rs) changes, marks and removes every
element of the richest reference, one at a time, and requires the one place
that holds it.

## The library and the own reader

The library is `openvireo-kdbx`, pinned to 1.2.2. It is used in
[library.rs](./src/kdbx/library.rs) only, never before the own reader has read
the whole file, and nothing that it returns is released unless the own reader
read the same. What is known about it:

- It reads more than the profile and with fewer checks: it inflates without a
  limit, derives keys at any cost before it authenticates, drops namespace
  prefixes, takes the last of repeated elements and gives defaults for missing
  ones. The own reader refuses such files first, or the comparison finds the
  difference.
- It subtracts the epoch from a time without a check. A time before the year 1
  is refused as `time-range` before the library sees it.
- It can panic. `open` catches the panic and refuses with `panic`. The panic
  hook of the process still runs, so an application must install a hook that
  prints no payload, and must not build with `panic = "abort"`.
- It frees plain values and attachments without erasing them. Measured by
  [tests/traces.rs](./tests/traces.rs) on Linux x86-64, for one read and one
  save of a file with one plain value, one protected value and one attachment:
  3 freed blocks still held the plain value and 5 the attachment, none held
  the passphrase or the protected value. The own reader and the codec leave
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
checks this in the dependency tree. The key file must be an XML key file of
version 2.0.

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
