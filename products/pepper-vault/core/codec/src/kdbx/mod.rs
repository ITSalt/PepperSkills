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
    Browse, Codec, Difference, Edit, EntryInfo, FieldInfo, FormerGroup, GroupInfo, Key, Outline,
    ReadOnly, Reason, Refusal, Secret, Uuid, ZeroizeOnDrop,
};
use cause::refusal;
use pepper_vault_kdbx_reader::{Document, Element, Place, read};
use std::collections::{HashMap, HashSet};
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
        match library::trial(&document, database) {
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

    fn former_groups(&self, snapshot: &Snapshot) -> Result<Vec<FormerGroup>, Refusal> {
        let file = &snapshot.document.root;
        let root = file.child("Root").and_then(|root| root.child("Group"));
        let root = root.ok_or(refusal("outline"))?;
        let mut found = Former::default();
        former(root, false, shape::bin(file), &mut found)?;
        let Former { live, came } = found;
        let known = came
            .into_iter()
            .filter(|former| live.contains(&former.group));
        Ok(known.collect())
    }
}

/// What the groups and the recycled entries of a document say about where
/// those entries came from.
#[derive(Default)]
struct Former {
    /// The groups outside the recycle bin.
    live: HashSet<Uuid>,
    /// For each entry in the recycle bin the group that it names as the one
    /// it came from, whether or not there is such a group.
    came: Vec<FormerGroup>,
}

/// One group with the entries and the groups in it. `recycled` says that
/// the group lies in the recycle bin.
fn former(
    group: &Element,
    recycled: bool,
    bin: Option<Uuid>,
    found: &mut Former,
) -> Result<(), Refusal> {
    let lost = |_| refusal("outline");
    let id = shape::own(group).map_err(lost)?;
    let recycled = recycled || Some(id) == bin;
    if !recycled {
        found.live.insert(id);
    }
    for entry in group.placed(Place::Group, Place::Entry) {
        let entry_id = shape::own(entry).map_err(lost)?;
        // Stated once and as an identity, or not known.
        let named = shape::leaf(entry, "PreviousParentGroup");
        let named = named.and_then(|named| shape::identity(&named.text));
        if let Some(group) = named.filter(|_| recycled) {
            found.came.push(FormerGroup {
                entry: entry_id,
                group,
            });
        }
    }
    for inner in group.placed(Place::Group, Place::Group) {
        former(inner, recycled, bin, found)?;
    }
    Ok(())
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

/// The snapshot of a changed model, or a refusal. First the model is judged
/// for what it became: the model before and the edits say what every entry
/// and every group that an edit names, the settings, the deletion marks and
/// the attachments have to be. Then the model is read back through a file by the own reader,
/// and that reading is held to the model and to the snapshot before: it must
/// hold what the model holds, it may differ from the snapshot before only at
/// the places that the edits changed, and in the rest of the file only by
/// the deletion marks.
fn derive(
    before: &Snapshot,
    mut model: library::Database,
    edits: &[Edit],
    now: i64,
    touched: &edit::Touched,
) -> Result<Snapshot, Refusal> {
    let former = before.writable()?;
    let held = edit::held(&former, &model, edits, now);
    drop(former);
    if !held {
        return Err(refusal("edit-mismatch"));
    }
    let rendered = library::render(&mut model);
    let document = rendered.map_err(|stopped| refusal(stopped.edited()))?;
    let shape = shape::shape(&document.root).map_err(|_| refusal("edit-lost"))?;
    if library::early(&document.root) || !library::agree(&document, &model) {
        return Err(refusal("edit-lost"));
    }
    let differences = compare::compare(&before.document, &document)?;
    let rest = !touched.purged() || compare::rest_but_marks(&before.document, &document);
    if !rest || !differences.iter().all(|found| touched.allows(found)) {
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
/// own and must hold exactly the snapshot, and every attachment of it, one
/// that no entry names too.
fn accept(snapshot: &Snapshot, file: Vec<u8>, saved: &Document) -> Result<Vec<u8>, Refusal> {
    let randoms = [&snapshot.origin, &snapshot.document.randoms];
    if randoms.iter().any(|known| library::reused(known, saved)) {
        return Err(refusal("written-randomness"));
    }
    // The comparison sees an attachment where an entry names it. Here each
    // one is held by its place: its content and whether it is protected.
    let (held, written) = (&snapshot.document.pool, &saved.pool);
    let pool = held.len() == written.len()
        && held.iter().zip(written).all(|(held, written)| {
            held.content[..] == written.content[..] && (held.flags ^ written.flags) & 1 == 0
        });
    match pool && compare::compare(&snapshot.document, saved)?.is_empty() {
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
        derive(snapshot, model, edits, now, &touched)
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
    use ov_kdbx::model;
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

    // The guard of a save, tested with a save that goes wrong. The reference
    // that KeePassXC wrote has an entry in the root group with three earlier
    // versions and an attachment, and an entry in the recycle bin. One field
    // of the first is edited, or the second is removed for good. Then the
    // result is damaged, one thing at a time, as a defect of the library or
    // of the codec would damage it, and each time nothing may come out.
    const FILE: &[u8] = include_bytes!("../../tests/corpus/ref-keepassxc.kdbx");
    const PASSPHRASE: &str = "synthetic-marker-passphrase-keepassxc";
    const NOW: i64 = 1_800_000_000;

    fn code(refusal: &Refusal) -> &'static str {
        let cause = CAUSES.iter().find(|cause| cause.detail == refusal.detail);
        cause.map_or("unlisted", |cause| cause.code)
    }

    fn edited(library: &mut library::Database) -> &mut model::Entry {
        &mut library.root.entries[0]
    }

    fn other(library: &mut library::Database) -> &mut model::Entry {
        &mut library.root.groups[0].entries[0]
    }

    fn field<'a>(entry: &'a mut model::Entry, name: &str) -> &'a mut model::StringField {
        let found = entry.strings.iter_mut().find(|field| field.key == name);
        found.expect("the reference holds this field")
    }

    fn below<'a>(element: &'a mut Element, name: &str) -> &'a mut Element {
        let mut children = element.children.iter_mut();
        let found = children.find(|child| child.name == name);
        found.expect("the reference holds this element")
    }

    type Damage = fn(&mut library::Database);

    /// What goes wrong outside the edited entry, or in it at a place that
    /// the edit did not name.
    const BEYOND: &[(&str, Damage)] = &[
        ("another entry loses a field", |l| {
            other(l).strings.pop().unwrap();
        }),
        ("another entry gets another value", |l| {
            field(other(l), "Password").value.push('x')
        }),
        ("another entry gets another protection", |l| {
            field(other(l), "Password").protected ^= true
        }),
        ("another entry gets an earlier version", |l| {
            let copy = other(l).clone();
            other(l).history.push(copy)
        }),
        ("another entry gets another time", |l| {
            other(l).times.last_modification += 1
        }),
        ("another entry is lost", |l| {
            l.root.groups[0].entries.pop().unwrap();
        }),
        ("another entry moves", |l| {
            let moved = l.root.groups[0].entries.pop().unwrap();
            l.root.entries.push(moved)
        }),
        ("the edited entry loses another field", |l| {
            edited(l).strings.retain(|field| field.key != "UserName")
        }),
        ("the edited entry gets another value elsewhere", |l| {
            field(edited(l), "Notes").value.push('x')
        }),
        ("the edited entry gets another protection elsewhere", |l| {
            field(edited(l), "URL").protected ^= true
        }),
        ("the edited entry loses its attachment", |l| {
            edited(l).binaries.pop().unwrap();
        }),
        ("the content of an attachment changes", |l| {
            l.binaries[0].data[0] ^= 1
        }),
        ("the edited entry moves", |l| {
            let moved = l.root.entries.pop().unwrap();
            l.root.groups[0].entries.push(moved)
        }),
        ("a group gets another name", |l| l.root.name.push('x')),
        ("a group comes", |l| {
            let group = model::Group::new(model::Uuid::from_bytes([0xA5; 16]), "more", 0);
            l.root.groups.push(group)
        }),
        ("the settings change", |l| l.meta.database_name.push('x')),
        ("a deletion mark is lost", |l| {
            l.deleted_objects.pop().unwrap();
        }),
        ("an attachment that no entry names comes", |l| {
            l.binaries.push(model::Binary {
                data: b"synthetic-marker-unnamed".to_vec().into(),
                protected: true,
            })
        }),
    ];

    /// What goes wrong at the places that the edit did name: the field, the
    /// earlier versions and what else the entry holds. A comparison by
    /// places cannot tell these from the edit. `edit` judges what each place
    /// became, `encode` holds the file to the snapshot.
    const WITHIN: &[(&str, Damage)] = &[
        ("the edited field gets another value", |l| {
            field(edited(l), "Title").value.push('x')
        }),
        ("the edited field gets another protection", |l| {
            field(edited(l), "Title").protected ^= true
        }),
        ("the edited field stands at another place", |l| {
            let fields = &mut edited(l).strings;
            let at = fields.iter().position(|field| field.key == "Title");
            let moved = fields.remove(at.unwrap());
            // To the front, or from there to the end.
            fields.insert(if at == Some(0) { fields.len() } else { 0 }, moved)
        }),
        ("the earlier versions of the edited entry are lost", |l| {
            edited(l).history.clear()
        }),
        ("the oldest earlier version is lost", |l| {
            edited(l).history.remove(0);
        }),
        ("the state before the edit is not kept", |l| {
            edited(l).history.pop().unwrap();
        }),
        ("an earlier version gets another value", |l| {
            field(&mut edited(l).history[0], "Title").value.push('x')
        }),
        (
            "the state before the edit is kept with another value",
            |l| {
                let kept = edited(l).history.last_mut().unwrap();
                field(kept, "Notes").value.push('x')
            },
        ),
        ("an earlier version comes twice", |l| {
            let copy = edited(l).history[0].clone();
            edited(l).history.insert(0, copy)
        }),
        ("the edited entry gets another time", |l| {
            edited(l).times.last_modification += 1
        }),
        ("the edited entry counts another use", |l| {
            edited(l).times.usage_count += 1
        }),
        ("the edited entry gets another colour", |l| {
            edited(l).foreground_color.push_str("#000000")
        }),
    ];

    /// What goes wrong in the rest of the file when an entry is removed for
    /// good. Only its deletion mark may come.
    const BESIDE: &[(&str, Damage)] = &[
        ("the name of the database changes", |l| {
            l.meta.database_name.push('x')
        }),
        ("a setting changes", |l| l.meta.history_max_items += 1),
        ("an earlier deletion mark is lost", |l| {
            l.deleted_objects.remove(0);
        }),
        ("the deletion mark is not left", |l| {
            l.deleted_objects.pop().unwrap();
        }),
        ("the deletion mark gets another time", |l| {
            l.deleted_objects.last_mut().unwrap().deletion_time += 1
        }),
        ("the deletion mark names another entry", |l| {
            l.deleted_objects.last_mut().unwrap().uuid = model::Uuid::from_bytes([0xA5; 16])
        }),
        ("the deletion mark comes twice", |l| {
            let copy = *l.deleted_objects.last().unwrap();
            l.deleted_objects.push(copy)
        }),
    ];

    fn key() -> Key {
        Key {
            passphrase: Secret::from(PASSPHRASE.to_owned()),
            key_file: None,
        }
    }

    /// Another title for the entry in the root group.
    fn title(base: &Snapshot) -> [Edit; 1] {
        let outline = Kdbx.outline(base).unwrap();
        let entry = outline.entries.iter().find(|entry| !entry.in_bin).unwrap();
        [Edit::SetField {
            entry: entry.id,
            name: "Title".into(),
            value: Secret::from(String::from("synthetic title")),
            protected: false,
        }]
    }

    #[test]
    fn an_edit_whose_result_holds_more_than_the_edit_is_refused() {
        let base = open(FILE, &key(), true).unwrap();
        let attempt = |damage: Option<Damage>| {
            let mut model = base.writable().unwrap().clone();
            let edits = title(&base);
            let touched = edit::apply(&mut model, &edits, NOW).unwrap();
            if let Some(damage) = damage {
                damage(&mut model);
            }
            derive(&base, model, &edits, NOW, &touched)
        };
        // The control: the edit as it is goes through.
        attempt(None).unwrap();
        for (name, damage) in BEYOND.iter().chain(WITHIN) {
            let refusal = attempt(Some(*damage)).unwrap_err();
            assert_eq!(code(&refusal), "edit-mismatch", "{name}");
            assert_eq!(refusal.reason, Reason::Mismatch, "{name}");
        }
    }

    #[test]
    fn a_removal_for_good_leaves_its_deletion_mark_and_nothing_else() {
        let base = open(FILE, &key(), true).unwrap();
        let outline = Kdbx.outline(&base).unwrap();
        let recycled = outline.entries.iter().find(|entry| entry.in_bin).unwrap();
        let edits = [Edit::RemoveEntry { entry: recycled.id }];
        let attempt = |damage: Option<Damage>| {
            let mut model = base.writable().unwrap().clone();
            let touched = edit::apply(&mut model, &edits, NOW).unwrap();
            if let Some(damage) = damage {
                damage(&mut model);
            }
            derive(&base, model, &edits, NOW, &touched)
        };
        // The control: the entry is gone, and the rest of the file differs.
        let removed = attempt(None).unwrap();
        let found = Kdbx.compare(&base, &removed).unwrap();
        let rest = |found: &&Difference| found.place == crate::Place::Database;
        assert_eq!((found.len(), found.iter().filter(rest).count()), (2, 1));
        for (name, damage) in BESIDE {
            let refusal = attempt(Some(*damage)).unwrap_err();
            assert_eq!(code(&refusal), "edit-mismatch", "{name}");
            assert_eq!(refusal.reason, Reason::Mismatch, "{name}");
        }

        // The same rule on the two readings, without the model: a mark more
        // or less is no difference of the rest, a setting is one.
        let mut other = base.document.clone();
        let marks = below(below(&mut other.root, "Root"), "DeletedObjects");
        marks.children.pop().unwrap();
        assert!(compare::rest_but_marks(&base.document, &other));
        let name = below(below(&mut other.root, "Meta"), "DatabaseName");
        name.text.push('x');
        assert!(!compare::rest_but_marks(&base.document, &other));
    }

    // The guard of the edits of groups, of a move and of the attachments
    // that go with an entry, tested the same way: the result of the edits is
    // damaged, one thing at a time, and nothing may come out. Where the
    // damage lies at what an edit named, the first guard alone has to
    // refuse it: there a comparison by places cannot tell it from the edit.
    const GROUP: Uuid = Uuid([0x67; 16]);

    type Harm = Box<dyn Fn(&mut library::Database)>;

    /// A damage: what goes wrong, whether at what an edit named, and how.
    type Case = (&'static str, bool, Harm);

    fn within(name: &'static str, harm: impl Fn(&mut library::Database) + 'static) -> Case {
        (name, true, Box::new(harm))
    }

    fn beyond(name: &'static str, harm: impl Fn(&mut library::Database) + 'static) -> Case {
        (name, false, Box::new(harm))
    }

    fn theirs(identity: Uuid) -> model::Uuid {
        model::Uuid::from_bytes(identity.0)
    }

    fn entry_of(library: &mut library::Database, entry: Uuid) -> &mut model::Entry {
        let found = edit::entry_mut(&mut library.root, theirs(entry));
        found.expect("the entry is there")
    }

    fn group_of(library: &mut library::Database, group: Uuid) -> &mut model::Group {
        let found = edit::group_mut(&mut library.root, theirs(group));
        found.expect("the group is there")
    }

    /// Take an entry out of the group that holds it and put it into another.
    fn put(library: &mut library::Database, entry: Uuid, group: Uuid) {
        let taken = edit::detached(&mut library.root, theirs(entry));
        let taken = taken.expect("the entry is there");
        group_of(library, group).entries.push(taken);
    }

    /// Every name of an attachment in the database, of earlier versions
    /// too.
    fn names(group: &mut model::Group, each: &mut dyn FnMut(&mut model::BinaryRef)) {
        for entry in &mut group.entries {
            entry.binaries.iter_mut().for_each(&mut *each);
            let earlier = entry.history.iter_mut();
            earlier
                .flat_map(|version| version.binaries.iter_mut())
                .for_each(&mut *each);
        }
        for inner in &mut group.groups {
            names(inner, each);
        }
    }

    /// Where the pool holds this content.
    fn held_at(library: &library::Database, content: &[u8]) -> usize {
        let mut pool = library.binaries.iter();
        let found = pool.position(|one| one.data[..] == *content);
        found.expect("the pool holds this content")
    }

    /// The edits go through as they are, and with each damage they are
    /// refused: by the first guard alone where the damage lies at what an
    /// edit named, and by the two together in any case.
    fn refused_with_each(base: &Snapshot, edits: &[Edit], cases: Vec<Case>) {
        let attempt = |harm: Option<&Harm>| {
            let mut model = base.writable().unwrap().clone();
            let touched = edit::apply(&mut model, edits, NOW).unwrap();
            if let Some(harm) = harm {
                harm(&mut model);
            }
            let first = edit::held(&base.writable().unwrap(), &model, edits, NOW);
            (first, derive(base, model, edits, NOW, &touched))
        };
        let (first, whole) = attempt(None);
        assert!(first);
        whole.unwrap();
        let mut names = std::collections::BTreeSet::new();
        for (name, named, harm) in &cases {
            assert!(names.insert(*name), "{name} stands twice");
            let (first, whole) = attempt(Some(harm));
            assert!(!(first && *named), "the first guard lets through: {name}");
            let refusal = whole.expect_err(name);
            assert_eq!(code(&refusal), "edit-mismatch", "{name}");
            assert_eq!(refusal.reason, Reason::Mismatch, "{name}");
        }
    }

    /// The reference, the entry in its root group, the entry in its recycle
    /// bin, the root group and the bin.
    fn reference() -> (Snapshot, Uuid, Uuid, Uuid, Uuid) {
        let base = open(FILE, &key(), true).unwrap();
        let outline = Kdbx.outline(&base).unwrap();
        let live = outline.entries.iter().find(|entry| !entry.in_bin).unwrap();
        let other = outline.entries.iter().find(|entry| entry.in_bin).unwrap();
        let bin = outline.groups.iter().find(|group| group.bin).unwrap();
        let ids = (live.id, other.id, outline.root, bin.id);
        (base, ids.0, ids.1, ids.2, ids.3)
    }

    /// What goes wrong at an entry that was moved, wherever it has to lie.
    fn moved_wrongly(entry: Uuid, elsewhere: Uuid) -> Vec<Case> {
        vec![
            within("the moved entry loses its earlier versions", move |l| {
                entry_of(l, entry).history.clear()
            }),
            within(
                "the moved entry loses its oldest earlier version",
                move |l| {
                    entry_of(l, entry).history.remove(0);
                },
            ),
            within(
                "the moved entry loses its latest earlier version",
                move |l| {
                    entry_of(l, entry).history.pop().unwrap();
                },
            ),
            within("the move leaves an earlier version", move |l| {
                let mut copy = entry_of(l, entry).clone();
                copy.history.clear();
                entry_of(l, entry).history.push(copy)
            }),
            within("an earlier version of the moved entry changes", move |l| {
                field(&mut entry_of(l, entry).history[0], "Title")
                    .value
                    .push('x')
            }),
            within("the moved entry loses its attachment", move |l| {
                entry_of(l, entry).binaries.pop().unwrap();
            }),
            within("the moved entry gets another value", move |l| {
                field(entry_of(l, entry), "Notes").value.push('x')
            }),
            within("the moved entry gets another protection", move |l| {
                field(entry_of(l, entry), "URL").protected ^= true
            }),
            within("the moved entry loses a field", move |l| {
                entry_of(l, entry).strings.pop().unwrap();
            }),
            within(
                "the moved entry does not say where it came from",
                move |l| entry_of(l, entry).previous_parent_group = None,
            ),
            within(
                "the moved entry names another group as the former",
                move |l| entry_of(l, entry).previous_parent_group = Some(theirs(elsewhere)),
            ),
            within("the move has another time", move |l| {
                entry_of(l, entry).times.location_changed += 1
            }),
            within("the move counts as a change", move |l| {
                entry_of(l, entry).times.last_modification = NOW
            }),
            within("the move counts as a use", move |l| {
                entry_of(l, entry).times.usage_count += 1
            }),
            within("the moved entry gets another colour", move |l| {
                entry_of(l, entry).background_color.push_str("#000000")
            }),
        ]
    }

    #[test]
    fn a_group_or_a_move_whose_result_holds_more_than_was_asked_is_refused() {
        let (base, live, other, root, bin) = reference();
        // A new group, the entry with its three earlier versions and its
        // attachment into it, and another name for the recycle bin.
        let edits = [
            Edit::AddGroup {
                group: GROUP,
                parent: root,
                name: Secret::from(String::from("synthetic group")),
            },
            Edit::MoveEntry {
                entry: live,
                group: GROUP,
            },
            Edit::RenameGroup {
                group: bin,
                name: Secret::from(String::from("synthetic bin")),
            },
        ];
        let spare = || model::Group::new(model::Uuid::from_bytes([0xA5; 16]), "more", NOW);
        let mut cases = moved_wrongly(live, bin);
        cases.extend([
            within("the entry moves into another group", move |l| {
                put(l, live, bin)
            }),
            within("the entry stays where it was", move |l| put(l, live, root)),
            within("the new group gets another name", |l| {
                group_of(l, GROUP).name.push('x')
            }),
            within("the new group lies in another group", move |l| {
                let at = l
                    .root
                    .groups
                    .iter()
                    .position(|group| group.uuid == theirs(GROUP));
                let moved = l.root.groups.remove(at.unwrap());
                group_of(l, bin).groups.push(moved)
            }),
            within("the new group gets another icon", |l| {
                group_of(l, GROUP).icon_id += 1
            }),
            within("the new group gets notes", |l| {
                group_of(l, GROUP).notes.push('x')
            }),
            within("the new group gets another time", |l| {
                group_of(l, GROUP).times.creation += 1
            }),
            within("the new group expires", |l| {
                group_of(l, GROUP).times.expires = true
            }),
            within("the new group is folded", |l| {
                group_of(l, GROUP).is_expanded = false
            }),
            within("the new group is not searched", |l| {
                group_of(l, GROUP).enable_searching = Some(false)
            }),
            within("the new group says that it came from another", move |l| {
                group_of(l, GROUP).previous_parent_group = Some(theirs(root))
            }),
            within("the new group gets a label", |l| {
                group_of(l, GROUP).tags.push("x".into())
            }),
            within(
                "the new group holds an entry that nothing put there",
                move |l| {
                    let mut copy = entry_of(l, other).clone();
                    copy.uuid = model::Uuid::from_bytes([0xA6; 16]);
                    group_of(l, GROUP).entries.push(copy)
                },
            ),
            within(
                "the new group holds another entry of the database",
                move |l| put(l, other, GROUP),
            ),
            within("the new group holds a group that nothing added", move |l| {
                group_of(l, GROUP).groups.push(spare())
            }),
            within(
                "the renamed group gets another name than was said",
                move |l| group_of(l, bin).name.push('x'),
            ),
            within("the renamed group keeps its name", move |l| {
                group_of(l, bin).name = "marker-trash".into()
            }),
            within("the renamed group does not say when", move |l| {
                group_of(l, bin).times.last_modification -= 1
            }),
            within("the renamed group says another time of access", move |l| {
                group_of(l, bin).times.last_access += 1
            }),
            within(
                "the renamed group gets another time of its making",
                move |l| group_of(l, bin).times.creation += 1,
            ),
            within("the renamed group counts as moved", move |l| {
                group_of(l, bin).times.location_changed = NOW
            }),
            within("the renamed group gets another icon", move |l| {
                group_of(l, bin).icon_id += 1
            }),
            within("the renamed group gets notes", move |l| {
                group_of(l, bin).notes.push('x')
            }),
            within("the settings name another recycle bin", |l| {
                l.meta.recycle_bin_uuid = Some(theirs(GROUP))
            }),
            within("the name of the database changes", |l| {
                l.meta.database_name.push('x')
            }),
            within("a deletion mark comes", |l| {
                l.deleted_objects.push(model::DeletedObject {
                    uuid: model::Uuid::from_bytes([0xA7; 16]),
                    deletion_time: NOW,
                })
            }),
            within("an attachment changes", |l| l.binaries[1].data[0] ^= 1),
            beyond("another group gets another name", |l| l.root.name.push('x')),
            beyond("another group gets another time", |l| {
                l.root.times.last_modification += 1
            }),
            beyond("a second group comes", move |l| l.root.groups.push(spare())),
            beyond("another entry gets another value", move |l| {
                field(entry_of(l, other), "Password").value.push('x')
            }),
            beyond("another entry moves along", move |l| put(l, other, root)),
            beyond("another entry is lost", move |l| {
                edit::detached(&mut l.root, theirs(other)).unwrap();
            }),
        ]);
        assert_eq!(cases.len(), 48);
        refused_with_each(&base, &edits, cases);
    }

    #[test]
    fn a_return_from_the_recycle_bin_that_is_not_the_entry_as_it_was_is_refused() {
        let (base, live, other, root, bin) = reference();
        // The entry goes into the recycle bin, and there is a third group.
        let edits = [
            Edit::AddGroup {
                group: GROUP,
                parent: root,
                name: Secret::from(String::from("synthetic group")),
            },
            Edit::RemoveEntry { entry: live },
        ];
        let recycled = Kdbx.edit(&base, &edits, NOW - 10).unwrap();
        let told = Kdbx.former_groups(&recycled).unwrap();
        assert_eq!(
            told,
            [crate::FormerGroup {
                entry: live,
                group: root
            }]
        );
        // It returns to where it came from.
        let edits = [Edit::MoveEntry {
            entry: live,
            group: root,
        }];
        let mut cases = moved_wrongly(live, root);
        cases.extend([
            within("the entry returns into another group", move |l| {
                put(l, live, GROUP)
            }),
            within("the entry stays in the recycle bin", move |l| {
                put(l, live, bin)
            }),
            within(
                "the time of the return is the time of the removal",
                move |l| entry_of(l, live).times.location_changed = NOW - 10,
            ),
            beyond("another entry returns too", move |l| put(l, other, root)),
            beyond("a group gets another name", |l| {
                group_of(l, GROUP).name.push('x')
            }),
            beyond("a group goes", |l| {
                l.root.groups.pop().unwrap();
            }),
            within("the settings switch the recycle bin off", |l| {
                l.meta.recycle_bin_enabled = false
            }),
        ]);
        assert_eq!(cases.len(), 22);
        refused_with_each(&recycled, &edits, cases);
    }

    #[test]
    fn a_removal_for_good_takes_what_the_entry_named_and_nothing_else() {
        const ORPHAN: &[u8] = b"synthetic-marker-orphan";
        const SHARED: &[u8] = b"synthetic-marker-shared";
        // The reference with an attachment that nothing names.
        let theirs_key = ov_kdbx::CompositeKey::new().with_password(PASSPHRASE);
        let mut written = ov_kdbx::read(FILE, &theirs_key).unwrap();
        written.binaries.push(model::Binary {
            data: ORPHAN.to_vec().into(),
            protected: true,
        });
        let file = ov_kdbx::write(&written, &theirs_key).unwrap();
        let base = open(&file, &key(), true).unwrap();
        let outline = Kdbx.outline(&base).unwrap();
        let live = outline.entries.iter().find(|entry| !entry.in_bin).unwrap();
        let other = outline.entries.iter().find(|entry| entry.in_bin).unwrap();
        let (live, other) = (live.id, other.id);
        // The entry and the other one share an attachment, and the entry
        // goes into the recycle bin.
        let attach = |entry| Edit::SetAttachment {
            entry,
            name: "synthetic-shared.bin".into(),
            content: Secret::from(SHARED.to_vec()),
        };
        let edits = [
            attach(live),
            attach(other),
            Edit::RemoveEntry { entry: live },
        ];
        let recycled = Kdbx.edit(&base, &edits, NOW - 10).unwrap();
        let before = recycled.writable().unwrap().clone();
        assert_eq!(before.binaries.len(), 4);

        // Removed for good: its two attachments go, and what nothing named
        // and what the other entry names stay, in their order.
        let edits = [Edit::RemoveEntry { entry: live }];
        let purged = Kdbx.edit(&recycled, &edits, NOW).unwrap();
        let after = purged.writable().unwrap().clone();
        let pool: Vec<&[u8]> = after.binaries.iter().map(|one| &one.data[..]).collect();
        assert_eq!(pool, [ORPHAN, SHARED]);

        // What left the pool comes back in at its place, and every name
        // behind it moves on.
        let left: Vec<_> = before.binaries[..2].to_vec();
        let stays = move |l: &mut library::Database, count: usize| {
            for one in left[..count].iter().rev() {
                l.binaries.insert(0, one.clone());
            }
            let by = u32::try_from(count).unwrap();
            names(&mut l.root, &mut |name| name.index += by);
        };
        let (all, one) = (stays.clone(), stays);
        let cases = vec![
            within("the attachments of the removed entry stay", move |l| {
                all(l, 2)
            }),
            within("one attachment of the removed entry stays", move |l| {
                one(l, 1)
            }),
            within("the attachment that another entry shares goes too", |l| {
                let at = held_at(l, SHARED);
                l.binaries.remove(at);
            }),
            within("the attachment that nothing named goes too", |l| {
                let at = held_at(l, ORPHAN);
                l.binaries.remove(at);
                names(&mut l.root, &mut |name| name.index -= 1);
            }),
            within("the attachments that stay change places", |l| {
                l.binaries.swap(0, 1);
                names(&mut l.root, &mut |name| name.index ^= 1);
            }),
            within("an attachment that stays is not protected any more", |l| {
                let at = held_at(l, SHARED);
                l.binaries[at].protected ^= true
            }),
            within("an attachment that stays gets another content", |l| {
                let at = held_at(l, ORPHAN);
                l.binaries[at].data[0] ^= 1
            }),
            within("an attachment comes that nothing names", |l| {
                l.binaries.push(model::Binary {
                    data: b"synthetic-marker-unnamed".to_vec().into(),
                    protected: true,
                })
            }),
            beyond("another entry names another attachment", move |l| {
                let at = u32::try_from(held_at(l, ORPHAN)).unwrap();
                entry_of(l, other).binaries[0].index = at
            }),
            beyond(
                "another entry loses the attachment that it shared",
                move |l| entry_of(l, other).binaries.clear(),
            ),
            within("the entry is still there", move |l| {
                let mut copy = before.root.groups[0].entries.last().unwrap().clone();
                copy.binaries.clear();
                copy.history.clear();
                l.root.entries.push(copy)
            }),
        ];
        assert_eq!(cases.len(), 11);
        refused_with_each(&recycled, &edits, cases);
    }

    #[test]
    fn a_file_that_does_not_hold_the_snapshot_is_not_given_out() {
        let key = key();
        let base = open(FILE, &key, true).unwrap();
        let snapshot = Kdbx.edit(&base, &title(&base), NOW).unwrap();
        let (passphrase, text, key_file) = parts(&key).unwrap();
        let theirs = library::Key::new(text, key_file);
        let written = |damage: Option<Damage>| {
            let mut model = snapshot.writable().unwrap().clone();
            if let Some(damage) = damage {
                damage(&mut model);
            }
            let saved = library::save(&mut model, &theirs, passphrase, key_file);
            saved.unwrap_or_else(|_| panic!("the damaged model is written"))
        };
        // The control: the file as it is written is given out.
        let (file, saved) = written(None);
        assert_eq!(accept(&snapshot, file.clone(), &saved).unwrap(), file);
        for (name, damage) in BEYOND.iter().chain(WITHIN) {
            let (file, saved) = written(Some(*damage));
            let refusal = accept(&snapshot, file, &saved).unwrap_err();
            assert_eq!(code(&refusal), "written-mismatch", "{name}");
            assert_eq!(refusal.reason, Reason::Mismatch, "{name}");
        }

        // A file with one random value of the file that the database came
        // from, or of the copy that the edit was read back from.
        for at in 0..4 {
            for origin in [true, false] {
                let mut stale = Kdbx.edit(&base, &title(&base), NOW).unwrap();
                match origin {
                    true => stale.origin[at] = saved.randoms[at],
                    false => stale.document.randoms[at] = saved.randoms[at],
                }
                let refusal = accept(&stale, file.clone(), &saved).unwrap_err();
                assert_eq!(code(&refusal), "written-randomness", "{at} {origin}");
            }
        }
    }
}
