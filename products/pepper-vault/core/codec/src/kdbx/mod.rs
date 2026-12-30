//! The codec for KDBX 4: open, read, compare, edit and save.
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
mod edit;
mod library;
mod policy;
mod shape;
mod view;

pub use cause::{CAUSES, Cause, cause_of};

use crate::{
    Browse, Codec, Difference, Edit, EntryInfo, FieldInfo, GroupInfo, Key, Outline, ReadOnly,
    Reason, Refusal, Secret, Uuid, ZeroizeOnDrop,
};
use cause::refusal;
use pepper_vault_kdbx_reader::{Document, Element, Place, read};
use std::collections::HashMap;
use std::fmt;
use std::sync::{Mutex, MutexGuard, PoisonError};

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
    /// The model that the library writes, for a database that may be saved
    /// and for no other. It holds what `document` holds: `open` and `edit`
    /// have compared the two. `encode` sets the salt in it.
    library: Option<Mutex<library::Database>>,
    /// The salt, the seed, the IV and the inner key of the file that this
    /// database was opened from, as digests: a save must not repeat them.
    origin: [[u8; 32]; 4],
}

impl Snapshot {
    /// Why this database opens for reading only, with what the owner can do
    /// about it. `Codec::read_only` gives the same in the terms of the
    /// contract.
    pub fn cause(&self) -> Option<&'static Cause> {
        cause_of(self.cause?)
    }

    /// The model to save from, or why this database is not saved.
    fn writable(&self) -> Result<MutexGuard<'_, library::Database>, Refusal> {
        if let Some(code) = self.cause {
            return Err(cause::read_only(code).into());
        }
        // A model is never left half changed: `encode` sets the header as a
        // whole before every use, and `edit` works on a copy.
        let library = self.library.as_ref().ok_or(refusal("not-opened"))?;
        Ok(library.lock().unwrap_or_else(PoisonError::into_inner))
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

/// The passphrase as the format takes it and as the library takes it, and
/// the key file.
type Parts<'a> = (&'a [u8], &'a str, Option<&'a [u8]>);

fn parts(key: &Key) -> Result<Parts<'_>, Refusal> {
    let passphrase = key.passphrase.expose();
    let key_file = key.key_file.as_ref().map(Secret::expose);
    if passphrase.len() > KEY_LIMIT || key_file.is_some_and(|file| file.len() > KEY_LIMIT) {
        return Err(refusal("key-limit"));
    }
    // The format takes any bytes, the library takes text.
    let text = std::str::from_utf8(passphrase).map_err(|_| refusal("passphrase"))?;
    Ok((passphrase, text, key_file))
}

/// Read a file with both readers. `save` adds the trial save, which settles
/// whether the database may be saved.
fn open(file: &[u8], key: &Key, save: bool) -> Result<Snapshot, Refusal> {
    let (passphrase, text, key_file) = parts(key)?;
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
    let mut model = None;
    if save && cause.is_none() {
        match library::trial(&document, database, &theirs, passphrase, key_file) {
            Ok(database) => model = Some(Mutex::new(database)),
            Err(library::Trial::ReadOnly(code)) => cause = Some(code),
            Err(library::Trial::Failed(code)) => return Err(refusal(code)),
        }
    }
    Ok(Snapshot {
        origin: document.randoms,
        document,
        entries: shape.entries,
        cause,
        library: model,
    })
}

/// The text of the only child of this name, or none.
fn said<'a>(element: &'a Element, name: &'a str) -> &'a str {
    shape::leaf(element, name).map_or("", |child| child.text.as_str())
}

fn secret(text: &str) -> Secret {
    Secret::from(text.as_bytes().to_vec())
}

/// One group with the entries and the groups in it, a parent first.
fn outline(
    group: &Element,
    parent: Option<(Uuid, bool)>,
    bin: Option<Uuid>,
    found: &mut Outline,
) -> Result<(), Refusal> {
    let lost = |_| refusal("outline");
    let id = shape::own(group).map_err(lost)?;
    let is_bin = Some(id) == bin;
    let recycled = is_bin || parent.is_some_and(|(_, recycled)| recycled);
    found.groups.push(GroupInfo {
        id,
        parent: parent.map(|(parent, _)| parent),
        name: secret(said(group, "Name")),
        bin: is_bin,
    });
    for entry in group.placed(Place::Group, Place::Entry) {
        let mut info = EntryInfo {
            id: shape::own(entry).map_err(lost)?,
            group: id,
            title: secret(""),
            username: secret(""),
            url: secret(""),
            modified: 0,
            in_bin: recycled,
            fields: Vec::new(),
            attachments: Vec::new(),
        };
        for field in entry.children_named("String") {
            let name = said(field, "Key");
            let value = shape::leaf(field, "Value");
            match name {
                "Title" => info.title = secret(said(field, "Value")),
                "UserName" => info.username = secret(said(field, "Value")),
                "URL" => info.url = secret(said(field, "Value")),
                _ => {}
            }
            info.fields.push(FieldInfo {
                name: name.to_owned(),
                protected: value.is_some_and(Element::protected),
            });
        }
        for attachment in entry.placed(Place::Entry, Place::Attachment) {
            info.attachments.push(said(attachment, "Key").to_owned());
        }
        let times = entry.children_named("Times").next();
        let changed = times.map_or("", |times| said(times, "LastModificationTime"));
        let changed = library::seconds(changed).and_then(|raw| raw.checked_sub(library::EPOCH));
        info.modified = changed.unwrap_or(0);
        found.entries.push(info);
    }
    for inner in group.placed(Place::Group, Place::Group) {
        outline(inner, Some((id, recycled)), bin, found)?;
    }
    Ok(())
}

impl Browse for Kdbx {
    fn outline(&self, snapshot: &Snapshot) -> Result<Outline, Refusal> {
        let file = &snapshot.document.root;
        let root = file.child("Root").and_then(|root| root.child("Group"));
        let root = root.ok_or(refusal("outline"))?;
        let mut found = Outline {
            root: shape::own(root).map_err(|_| refusal("outline"))?,
            groups: Vec::new(),
            entries: Vec::new(),
        };
        outline(root, None, shape::bin(file), &mut found)?;
        Ok(found)
    }
}

impl Kdbx {
    /// A new, empty database as a complete file that `key` opens: its root
    /// group, named as the database, and the recycle bin in it. `now` is the
    /// time in Unix seconds. The file is in the profile that the codec
    /// writes, Argon2id at 64 MiB, so it opens for writing.
    pub fn create(&self, key: &Key, name: &str, now: i64) -> Result<Vec<u8>, Refusal> {
        let (passphrase, text, key_file) = parts(key)?;
        let mut drawn = [0u8; 32];
        getrandom::fill(&mut drawn).map_err(|_| refusal("entropy"))?;
        let (mut root, mut bin) = ([0u8; 16], [0u8; 16]);
        root.copy_from_slice(&drawn[..16]);
        bin.copy_from_slice(&drawn[16..]);
        if root == bin || root == [0; 16] || bin == [0; 16] {
            return Err(refusal("entropy"));
        }
        let mut model = edit::fresh(name, now, root, bin).ok_or(refusal("edit-time"))?;
        let theirs = library::Key::new(text, key_file);
        let (file, saved) = library::save(&mut model, &theirs, passphrase, key_file)
            .map_err(|stopped| refusal(stopped.written()))?;
        // What the own reader reads in the file is what was to be written.
        let whole = shape::shape(&saved.root).is_ok() && !library::early(&saved.root);
        if !whole || !library::agree(&saved, &model) {
            return Err(refusal("written-mismatch"));
        }
        Ok(file)
    }
}

/// The snapshot of a changed model, or a refusal. The model is read back
/// through a file by the own reader, and that reading is held to the model
/// and to the snapshot before: it must hold what the model holds, and it may
/// differ from the snapshot before only at the places that the edits
/// changed.
fn derive(
    before: &Snapshot,
    mut model: library::Database,
    touched: &edit::Touched,
) -> Result<Snapshot, Refusal> {
    let document = library::render(&mut model).map_err(refusal)?;
    let shape = shape::shape(&document.root).map_err(|_| refusal("edit-lost"))?;
    let extended = policy::scratch(&document).is_some();
    if extended || library::early(&document.root) || !library::agree(&document, &model) {
        return Err(refusal("edit-lost"));
    }
    let differences = compare::compare(&before.document, &document)?;
    if !differences.iter().all(|found| touched.allows(found)) {
        return Err(refusal("edit-mismatch"));
    }
    Ok(Snapshot {
        document,
        entries: shape.entries,
        cause: None,
        library: Some(Mutex::new(model)),
        origin: before.origin,
    })
}

/// The file that `encode` gives out, or a refusal: what the own reader read
/// in it, `saved`, must have a salt, a seed, an IV and an inner key of its
/// own and must hold exactly the snapshot.
fn accept(snapshot: &Snapshot, file: Vec<u8>, saved: &Document) -> Result<Vec<u8>, Refusal> {
    let randoms = [&snapshot.origin, &snapshot.document.randoms];
    if randoms.iter().any(|known| library::reused(known, saved)) {
        return Err(refusal("written-randomness"));
    }
    match compare::compare(&snapshot.document, saved)?.is_empty() {
        true => Ok(file),
        false => Err(refusal("written-mismatch")),
    }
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

    fn edit(&self, snapshot: &Snapshot, edits: &[Edit], now: i64) -> Result<Snapshot, Refusal> {
        // A copy: the snapshot before stays as it is, whatever happens.
        let mut model = snapshot.writable()?.clone();
        let touched = edit::apply(&mut model, edits, now).map_err(refusal)?;
        derive(snapshot, model, &touched)
    }

    fn encode(&self, snapshot: &Snapshot, key: &Key) -> Result<Vec<u8>, Refusal> {
        let mut model = snapshot.writable()?;
        let (passphrase, text, key_file) = parts(key)?;
        let theirs = library::Key::new(text, key_file);
        let written = library::save(&mut model, &theirs, passphrase, key_file);
        drop(model);
        let (file, saved) = written.map_err(|stopped| refusal(stopped.written()))?;
        accept(snapshot, file, &saved)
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
