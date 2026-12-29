# Pepper Vault core

The product code, licensed under GPL-3.0-only like the rest of Pepper Vault.
**There is no KDBX codec and no file storage here yet.** This is the workspace
and the contract that both will meet. Use synthetic data only.

| Directory | Content |
| --- | --- |
| [codec](./codec/src/lib.rs) | The contract: the trait `Codec`, the edits, the differences, the key, `Secret` and the refusals. The KDBX codec will join it |
| [store](./store/src/lib.rs) | Prepares a new version through the contract. Replacing the file, accepted revisions and copies will join it |
| `ci` | One script per platform, as in the prototypes |

## The contract

The codec knows the format and never touches the file system. The store knows
files and never the format. A save goes through these steps in memory:

| Step | Call | Result |
| --- | --- | --- |
| Open | `Codec::open(file, key)` | a decrypted snapshot |
| Edit | `Codec::edit(snapshot, edits, now)` | a new snapshot, the old one is unchanged |
| Encode | `Codec::encode(snapshot, key)` | the bytes of a complete encrypted file |
| Check | `Codec::check(file, key, snapshot)` | the bytes, read anew, hold exactly the snapshot |

`store::prepare` runs all four and returns the bytes to write. The store repeats
the check on what it rereads from disk. Three calls are not steps of their own:

| Call | Result |
| --- | --- |
| `Codec::read_only(snapshot)` | why this database can be read but must not be saved: public data in the header, unknown content, another profile, or a loss. `None` if it can. `prepare` asks right after opening and stops there, and `edit` and `encode` refuse with the same cause |
| `Codec::compare(before, after)` | which group, entry, field, attachment, history or metadata was added, removed or changed. A moved group or entry comes with the group it left and the group it is in now, and each says whether it belongs to the recycle bin. The protection of a field is told apart from its value. Identities and names, never a value. An empty list means no difference |
| `Codec::read(snapshot, entry, field)` | the value of one field |

The caller chooses the identity of a new entry at random and passes it in
`Edit::AddEntry`. Later edits in the same list and later saves use it. The codec
refuses an identity that the database knows already. The comments of the trait
say what each call refuses and what counts as a difference.

A refusal has a `Reason` that a caller can act on and a short detail. The
detail is a `&'static str`, so it cannot carry anything read from a database.
`prepare` adds the step. There is never a partial result.

`Secret` hides its content from `Debug`, has no `Display` and erases its buffer
when dropped. The key and every value in an edit are secrets. Names of fields
and attachments and identities are not, and `Debug` prints them. A snapshot has
to promise the same erasure. This covers the buffers of these types only, not
copies made by a library or by the system.

## Rules that the checks hold

- `codec` does not depend on `store`, and `store` gets the contract only. Without
  features, the `codec` crate is the contract and depends on `zeroize` alone. An
  implementation and its libraries therefore belong behind a feature that is
  off by default, and `store` never turns it on. See
  [boundaries.rs](./store/tests/boundaries.rs).
- Code in `codec` must not use the file and path API of the standard library.
  [clippy.toml](./codec/clippy.toml) lists them, and the crate forbids lifting
  the lint. It is a list and not a sandbox: it does not see other APIs of `std`,
  build scripts or dependencies. Tests in `codec/tests` can take their files with
  `include_bytes!`.
- The Rust version, the license gate, the advisory gate and the lints are those
  of the prototypes. An advisory exception goes to `core/advisory-exceptions.json`
  in the [described format](../docs/evidence-format.md). For `core`, the gates
  see optional dependencies too: they get the same feature selection as the
  commands that compile.

## Checks

Run `bash scripts/check.sh core` from the product directory. It turns on all
features, so that optional code is checked too.

| Change | Jobs in the Pepper Vault workflow |
| --- | --- |
| Only `core` | `core` |
| Only one prototype | That prototype |
| Shared scripts, the workflow, other product files | All |
| Only the specifications in `docs/pepper-vault` | The contract examples |

Linux runs for a draft and for a push to `main`, all three systems for a ready
pull request. The final job `vault` fails if a planned `core` job did not run or
did not pass.
