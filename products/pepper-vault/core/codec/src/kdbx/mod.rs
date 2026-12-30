//! The codec for KDBX 4: open, read and compare. Saving comes later.
//!
//! A file is read twice. First by the codec's own reader, which checks the
//! limits before it takes memory, authenticates before it decrypts and
//! shares no parsing with any KDBX library. Then by the library, and only
//! for a file that the own reader has read whole. `open` releases a snapshot
//! only if both hold the same, and it settles by a trial save whether the
//! database may be saved. What `read` and `compare` give comes from the own
//! reading. See ../../README.md.
mod cause;
mod compare;
mod library;
mod policy;
mod shape;
mod view;

pub use cause::{CAUSES, Cause, cause_of};

use crate::{Codec, Difference, Edit, Key, ReadOnly, Reason, Refusal, Secret, Uuid, ZeroizeOnDrop};
use cause::refusal;
use pepper_vault_kdbx_reader::{Document, read};
use std::collections::HashMap;
use std::fmt;

/// The largest passphrase and the largest key file.
pub const KEY_LIMIT: usize = 1 << 20;

/// KDBX 4.0 and 4.1 with AES-256-CBC, Argon2id and ChaCha20.
#[derive(Clone, Copy, Debug, Default)]
pub struct Kdbx;

/// A database as the own reader read it and as the library confirmed it.
/// Its values are erased when it is dropped. `Debug` shows nothing of it.
pub struct Snapshot {
    document: Document,
    entries: HashMap<Uuid, Vec<u32>>,
    cause: Option<&'static str>,
}

impl Snapshot {
    /// Why this database opens for reading only, with what the owner can do
    /// about it. `Codec::read_only` gives the same in the terms of the
    /// contract.
    pub fn cause(&self) -> Option<&'static Cause> {
        cause_of(self.cause?)
    }

    fn unwritable(&self) -> Refusal {
        match self.cause {
            Some(code) => cause::read_only(code).into(),
            None => Refusal::new(Reason::Failed, "this codec does not save yet"),
        }
    }
}

impl fmt::Debug for Snapshot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Snapshot(..)")
    }
}

// Every text, attribute value and attachment of the document is held in a
// buffer that is erased when dropped. Names of elements, the public part of
// the header and identities are not secret.
impl ZeroizeOnDrop for Snapshot {}

/// Read a file with both readers. `save` adds the trial save, which settles
/// whether the database may be saved.
fn open(file: &[u8], key: &Key, save: bool) -> Result<Snapshot, Refusal> {
    let passphrase = key.passphrase.expose();
    let key_file = key.key_file.as_ref().map(Secret::expose);
    if passphrase.len() > KEY_LIMIT || key_file.is_some_and(|file| file.len() > KEY_LIMIT) {
        return Err(refusal("key-limit"));
    }
    // The format takes any bytes, the library takes text.
    let text = std::str::from_utf8(passphrase).map_err(|_| refusal("passphrase"))?;
    let document = read(file, passphrase, key_file).map_err(|stop| refusal(stop.name()))?;
    let shape = shape::shape(&document.root).map_err(refusal)?;
    if library::early(&document.root) {
        return Err(refusal("time-range"));
    }
    let theirs = library::Key::new(text, key_file);
    let database = library::open(file, &theirs).map_err(refusal)?;
    if !library::agree(&document, &database) {
        return Err(refusal("reader-disagreement"));
    }
    let mut cause = policy::reason(&document, false);
    if save && cause.is_none() {
        match library::trial(&document, database, &theirs, passphrase, key_file) {
            Ok(()) => {}
            Err(library::Trial::ReadOnly(code)) => cause = Some(code),
            Err(library::Trial::Failed(code)) => return Err(refusal(code)),
        }
    }
    Ok(Snapshot {
        document,
        entries: shape.entries,
        cause,
    })
}

impl Codec for Kdbx {
    type Snapshot = Snapshot;

    fn open(&self, file: &[u8], key: &Key) -> Result<Snapshot, Refusal> {
        open(file, key, true)
    }

    fn read_only(&self, snapshot: &Snapshot) -> Option<ReadOnly> {
        snapshot.cause.map(cause::read_only)
    }

    fn read(&self, snapshot: &Snapshot, entry: Uuid, field: &str) -> Result<Secret, Refusal> {
        let missing = |detail| Refusal::new(Reason::NotFound, detail);
        let path = snapshot
            .entries
            .get(&entry)
            .ok_or(missing("no such entry"))?;
        let lost = Refusal::new(Reason::Failed, "an entry is not where it was found");
        let entry = shape::at(&snapshot.document.root, path).ok_or(lost)?;
        // `open` lets through one field of a name at most, with one key and
        // one value.
        let named = |item: &&_| shape::leaf(item, "Key").is_some_and(|key| *key.text == *field);
        let found = entry.children_named("String").find(named);
        let value = found.and_then(|item| shape::leaf(item, "Value"));
        let value = value.ok_or(missing("no such field"))?;
        Ok(Secret::from(value.text.as_bytes().to_vec()))
    }

    fn edit(&self, snapshot: &Snapshot, _: &[Edit], _: i64) -> Result<Snapshot, Refusal> {
        Err(snapshot.unwritable())
    }

    fn encode(&self, snapshot: &Snapshot, _: &Key) -> Result<Vec<u8>, Refusal> {
        Err(snapshot.unwritable())
    }

    fn check(&self, file: &[u8], key: &Key, expected: &Snapshot) -> Result<(), Refusal> {
        // Whether the file may be saved does not matter here.
        let found = open(file, key, false)?;
        match compare::compare(&expected.document, &found.document)?.is_empty() {
            true => Ok(()),
            false => Err(Refusal::new(
                Reason::Mismatch,
                "the file does not hold what was expected",
            )),
        }
    }

    fn compare(&self, before: &Snapshot, after: &Snapshot) -> Result<Vec<Difference>, Refusal> {
        compare::compare(&before.document, &after.document)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pepper_vault_kdbx_reader::Stop;

    #[test]
    fn every_cause_is_listed_once_and_every_stop_has_one() {
        for (index, cause) in CAUSES.iter().enumerate() {
            let earlier = &CAUSES[..index];
            assert!(
                earlier.iter().all(|other| other.code != cause.code),
                "{}",
                cause.code
            );
            assert!(
                earlier.iter().all(|other| other.detail != cause.detail),
                "{}",
                cause.code
            );
            // What is wrong, then what to do.
            assert!(cause.detail.contains(": "), "{}", cause.code);
        }
        for stop in Stop::ALL {
            let Some(cause) = cause_of(stop.name()) else {
                panic!("{}", stop.name());
            };
            assert_ne!(cause.reason, Reason::ReadOnly);
        }
    }
}
