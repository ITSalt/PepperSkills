//! The edits of the contract, made on the model that the library writes.
//!
//! Nothing here reads or writes a file. An edit changes the entry that it
//! names and nothing else, and says which places it changed. The codec then
//! reads the changed model back through a file and refuses unless a
//! comparison with the snapshot before finds those places only.
use super::library::EPOCH;
use crate::{Difference, Edit, Place, Uuid};
use ov_kdbx::model::{self, Binary, BinaryRef, Database, DeletedObject, Entry, Group, StringField};
use std::collections::{HashMap, HashSet};
use zeroize::Zeroizing;

/// What the edits of one call did to one entry.
#[derive(Default)]
struct Touch {
    /// It was added by this call: it has no former state to keep.
    new: bool,
    /// It was added, moved into the recycle bin or removed for good.
    whole: bool,
    /// Its former state went into its history, and its times were set.
    kept: bool,
    fields: HashSet<String>,
    attachments: HashSet<String>,
}

/// The places that the edits of one call changed.
#[derive(Default)]
pub(super) struct Touched {
    entries: HashMap<Uuid, Touch>,
    /// An entry was removed for good, which leaves a deletion mark.
    purged: bool,
}

impl Touched {
    /// Whether an edit of this call accounts for a difference. A group is
    /// never changed by an edit, and the rest of the file only by a deletion
    /// mark.
    pub(super) fn allows(&self, difference: &Difference) -> bool {
        let of = |entry: &Uuid| self.entries.get(entry);
        match &difference.place {
            Place::Entry { entry, .. } => of(entry).is_some_and(|touch| touch.whole),
            Place::Field { entry, name } | Place::Protection { entry, name } => {
                of(entry).is_some_and(|touch| touch.fields.contains(name))
            }
            Place::Attachment { entry, name } => {
                of(entry).is_some_and(|touch| touch.attachments.contains(name))
            }
            Place::History { entry } => of(entry).is_some_and(|touch| touch.kept),
            Place::Metadata(entry) => of(entry).is_some_and(|touch| touch.kept || touch.whole),
            Place::Group { .. } => false,
            Place::Database => self.purged,
        }
    }
}

fn theirs(identity: Uuid) -> model::Uuid {
    model::Uuid::from_bytes(identity.0)
}

fn group(root: &Group, identity: model::Uuid) -> Option<&Group> {
    if root.uuid == identity {
        return Some(root);
    }
    root.groups.iter().find_map(|inner| group(inner, identity))
}

fn group_mut(root: &mut Group, identity: model::Uuid) -> Option<&mut Group> {
    if root.uuid == identity {
        return Some(root);
    }
    let mut inner = root.groups.iter_mut();
    inner.find_map(|inner| group_mut(inner, identity))
}

fn entry_mut(root: &mut Group, identity: model::Uuid) -> Option<&mut Entry> {
    if let Some(at) = root.entries.iter().position(|entry| entry.uuid == identity) {
        return root.entries.get_mut(at);
    }
    let mut inner = root.groups.iter_mut();
    inner.find_map(|inner| entry_mut(inner, identity))
}

/// The group that directly holds an entry.
fn holder(root: &Group, identity: model::Uuid) -> Option<model::Uuid> {
    if root.entries.iter().any(|entry| entry.uuid == identity) {
        return Some(root.uuid);
    }
    root.groups.iter().find_map(|inner| holder(inner, identity))
}

fn detached(root: &mut Group, identity: model::Uuid) -> Option<Entry> {
    if let Some(at) = root.entries.iter().position(|entry| entry.uuid == identity) {
        return Some(root.entries.remove(at));
    }
    let mut inner = root.groups.iter_mut();
    inner.find_map(|inner| detached(inner, identity))
}

/// Whether a group or an entry below `root` has this identity.
fn known(root: &Group, identity: model::Uuid) -> bool {
    root.uuid == identity
        || root.entries.iter().any(|entry| entry.uuid == identity)
        || root.groups.iter().any(|inner| known(inner, identity))
}

fn text(secret: &crate::Secret) -> Result<&str, &'static str> {
    std::str::from_utf8(secret.expose()).map_err(|_| "value-text")
}

/// What an earlier version counts for against the limit of the settings:
/// its names and values, its tags and what else it holds as text, and the
/// attachments that it names.
fn weight(pool: &[usize], version: &Entry) -> usize {
    let fields = version.strings.iter();
    let fields: usize = fields
        .map(|field| field.key.len() + field.value.len())
        .sum();
    let named = version.binaries.iter();
    let named: usize = named
        .filter_map(|named| pool.get(named.index as usize))
        .sum();
    let tags: usize = version.tags.iter().map(String::len).sum();
    let colors = version.foreground_color.len() + version.background_color.len();
    fields + named + tags + colors + version.override_url.len()
}

/// The entry to change. The first change of a call keeps the state that the
/// entry had before the call as its latest earlier version, sets the times of
/// its last change and access, and holds the history of this entry, and of
/// no other, to the limits of the settings.
fn changed<'a>(
    library: &'a mut Database,
    touched: &'a mut Touched,
    identity: Uuid,
    now: i64,
) -> Result<(&'a mut Entry, &'a mut Touch), &'static str> {
    let (items, size) = (
        library.meta.history_max_items,
        library.meta.history_max_size,
    );
    let pool: Vec<usize> = library.binaries.iter().map(|one| one.data.len()).collect();
    let entry = entry_mut(&mut library.root, theirs(identity)).ok_or("no-entry")?;
    let touch = touched.entries.entry(identity).or_default();
    if !touch.new && !touch.kept {
        touch.kept = true;
        let history = std::mem::take(&mut entry.history);
        let former = entry.clone();
        entry.history = history;
        entry.history.push(former);
        if let Ok(most) = usize::try_from(items) {
            let surplus = entry.history.len().saturating_sub(most);
            entry.history.drain(..surplus);
        }
        if let Ok(most) = usize::try_from(size) {
            let weights = entry.history.iter().map(|version| weight(&pool, version));
            let mut weights: Vec<usize> = weights.collect();
            let mut total: usize = weights.iter().sum();
            let mut surplus = 0;
            while total > most && surplus < weights.len() {
                total -= weights[surplus];
                surplus += 1;
            }
            weights.clear();
            entry.history.drain(..surplus);
        }
        entry.times.last_modification = now;
        entry.times.last_access = now;
    }
    Ok((entry, touch))
}

fn set(entry: &mut Entry, name: &str, value: &str, protected: bool) {
    let value = Zeroizing::new(value.to_owned());
    match entry.strings.iter_mut().find(|field| field.key == name) {
        Some(field) => {
            field.value = value;
            field.protected = protected;
        }
        None => entry.strings.push(StringField {
            key: name.to_owned(),
            value,
            protected,
        }),
    }
}

/// Move an entry into the recycle bin, or remove it for good if it is there
/// already or if the database keeps none.
fn remove(
    library: &mut Database,
    touched: &mut Touched,
    identity: Uuid,
    now: i64,
) -> Result<(), &'static str> {
    let entry = theirs(identity);
    let from = holder(&library.root, entry).ok_or("no-entry")?;
    let named = library.meta.recycle_bin_uuid;
    let bin = named.and_then(|bin| group(&library.root, bin));
    let recycled = bin.is_some_and(|bin| group(bin, from).is_some());
    let keeps = library.meta.recycle_bin_enabled && !recycled;
    let bin = bin.map(|bin| bin.uuid);
    if keeps && bin.is_none() {
        return Err("no-recycle-bin");
    }
    let mut removed = detached(&mut library.root, entry).ok_or("no-entry")?;
    touched.entries.entry(identity).or_default().whole = true;
    let bin = bin.filter(|_| keeps);
    match bin.and_then(|bin| group_mut(&mut library.root, bin)) {
        Some(bin) => {
            removed.times.location_changed = now;
            removed.previous_parent_group = Some(from);
            bin.entries.push(removed);
        }
        None => {
            library.deleted_objects.push(DeletedObject {
                uuid: entry,
                deletion_time: now,
            });
            touched.purged = true;
        }
    }
    Ok(())
}

/// Every name that an entry in this group or below it, or an earlier version
/// of one, gives to an attachment.
fn names(group: &mut Group, each: &mut impl FnMut(&mut BinaryRef)) {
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

/// Take out of the pool the content that this call brought in, from `first`
/// on, and that nothing names any more: an attachment that was set and then
/// set again or removed in the same call. What the pool held before the call
/// stays, named or not.
fn sweep(library: &mut Database, first: usize) {
    let Ok(start) = u32::try_from(first) else {
        return;
    };
    let mut named = vec![false; library.binaries.len().saturating_sub(first)];
    let brought = |index: u32| index.checked_sub(start).map(|at| at as usize);
    names(&mut library.root, &mut |name| {
        if let Some(found) = brought(name.index).and_then(|at| named.get_mut(at)) {
            *found = true;
        }
    });
    if named.iter().all(|named| *named) {
        return;
    }
    // Where each one that stays stands afterwards.
    let mut next = start;
    let places = named.iter().map(|named| {
        let place = next;
        next += u32::from(*named);
        place
    });
    let places: Vec<u32> = places.collect();
    let mut at = 0;
    library.binaries.retain(|_| {
        at += 1;
        at <= first || named[at - 1 - first]
    });
    names(&mut library.root, &mut |name| {
        if let Some(place) = brought(name.index).and_then(|at| places.get(at)) {
            name.index = *place;
        }
    });
}

/// Apply the edits in order to a model that the caller drops if one of them
/// is refused. A refusal is the code of its cause.
pub(super) fn apply(
    library: &mut Database,
    edits: &[Edit],
    now: i64,
) -> Result<Touched, &'static str> {
    if edits.is_empty() {
        return Err("no-edit");
    }
    // The format counts seconds from the year 1 in 64 bits.
    if !(-EPOCH..=i64::MAX - EPOCH).contains(&now) {
        return Err("edit-time");
    }
    let mut touched = Touched::default();
    let first = library.binaries.len();
    for edit in edits {
        match edit {
            Edit::SetField {
                entry,
                name,
                value,
                protected,
            } => {
                let value = text(value)?;
                if name.is_empty() {
                    return Err("edit-name");
                }
                let (entry, touch) = changed(library, &mut touched, *entry, now)?;
                set(entry, name, value, *protected);
                touch.fields.insert(name.clone());
            }
            Edit::RemoveField { entry, name } => {
                let (entry, touch) = changed(library, &mut touched, *entry, now)?;
                let before = entry.strings.len();
                entry.strings.retain(|field| field.key != *name);
                if entry.strings.len() == before {
                    return Err("no-field");
                }
                touch.fields.insert(name.clone());
            }
            Edit::AddEntry {
                entry,
                group: into,
                title,
                username,
                password,
                url,
                notes,
            } => {
                let identity = theirs(*entry);
                let mut marks = library.deleted_objects.iter();
                let marked = marks.any(|mark| mark.uuid == identity);
                if entry.0 == [0; 16] || marked || known(&library.root, identity) {
                    return Err("identity-in-use");
                }
                let mut added = Entry::new(identity, now);
                let values = [title, username, password, url, notes];
                for (name, value) in model::STANDARD_FIELDS.iter().zip(values) {
                    set(&mut added, name, text(value)?, *name == "Password");
                }
                let into = group_mut(&mut library.root, theirs(*into)).ok_or("no-group")?;
                into.entries.push(added);
                let touch = touched.entries.entry(*entry).or_default();
                touch.new = true;
                touch.whole = true;
            }
            Edit::RemoveEntry { entry } => remove(library, &mut touched, *entry, now)?,
            Edit::SetAttachment {
                entry,
                name,
                content,
            } => {
                if name.is_empty() {
                    return Err("edit-name");
                }
                // Content that the database holds already is named again.
                let content = content.expose();
                let mut held = library.binaries.iter();
                let held = held.position(|one| one.data[..] == *content);
                let index = held.unwrap_or(library.binaries.len());
                let index = u32::try_from(index).map_err(|_| "edit-limit")?;
                if held.is_none() {
                    library.binaries.push(Binary {
                        data: Zeroizing::new(content.to_vec()),
                        protected: true,
                    });
                }
                let (entry, touch) = changed(library, &mut touched, *entry, now)?;
                match entry.binaries.iter_mut().find(|named| named.name == *name) {
                    Some(named) => named.index = index,
                    None => entry.binaries.push(BinaryRef {
                        name: name.clone(),
                        index,
                    }),
                }
                touch.attachments.insert(name.clone());
            }
            Edit::RemoveAttachment { entry, name } => {
                let (entry, touch) = changed(library, &mut touched, *entry, now)?;
                let before = entry.binaries.len();
                entry.binaries.retain(|named| named.name != *name);
                if entry.binaries.len() == before {
                    return Err("no-attachment");
                }
                touch.attachments.insert(name.clone());
            }
        }
    }
    sweep(library, first);
    Ok(touched)
}

/// A new, empty database: the root group named as the database, and in it
/// the recycle bin, so that the first removal has where to go. The header is
/// set when the file is written. `None` if the time does not fit the format.
pub(super) fn fresh(name: &str, now: i64, root: [u8; 16], bin: [u8; 16]) -> Option<Database> {
    if !(-EPOCH..=i64::MAX - EPOCH).contains(&now) {
        return None;
    }
    let mut recycle = Group::new(model::Uuid::from_bytes(bin), "Recycle Bin", now);
    recycle.icon_id = 43;
    recycle.enable_auto_type = Some(false);
    recycle.enable_searching = Some(false);
    let mut top = Group::new(model::Uuid::from_bytes(root), name, now);
    top.groups.push(recycle);
    Some(Database {
        header: model::Header {
            version: model::KdbxVersion { major: 4, minor: 1 },
            cipher: model::Cipher::Aes256Cbc,
            compression: model::Compression::Gzip,
            kdf: model::Kdf::AesKdf {
                rounds: 0,
                seed: Vec::new(),
            },
            public_custom_data: None,
            unknown_fields: Vec::new(),
        },
        meta: model::Meta {
            generator: "Pepper Vault".into(),
            database_name: name.to_owned(),
            database_name_changed: Some(now),
            database_description_changed: Some(now),
            default_user_name_changed: Some(now),
            master_key_changed: Some(now),
            recycle_bin_uuid: Some(model::Uuid::from_bytes(bin)),
            recycle_bin_changed: Some(now),
            entry_templates_group_changed: Some(now),
            settings_changed: Some(now),
            ..model::Meta::default()
        },
        root: top,
        deleted_objects: Vec::new(),
        binaries: Vec::new(),
        unknown_file: Vec::new(),
        unknown_root: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Secret;

    #[test]
    fn content_that_a_call_brought_in_and_nothing_names_any_more_is_dropped() {
        let (root, entry) = ([1; 16], Uuid([3; 16]));
        let mut before = fresh("synthetic", 0, root, [2; 16]).unwrap();
        // The pool holds content that nothing names: it is not this call's.
        before.binaries.push(Binary {
            data: b"synthetic-unnamed".to_vec().into(),
            protected: false,
        });
        let empty = || Secret::from(String::new());
        let attach = |name: &str, content: &str| Edit::SetAttachment {
            entry,
            name: name.into(),
            content: Secret::from(content.to_owned()),
        };
        let edits = [
            Edit::AddEntry {
                entry,
                group: Uuid(root),
                title: empty(),
                username: empty(),
                password: empty(),
                url: empty(),
                notes: empty(),
            },
            attach("a", "first"),
            attach("b", "second"),
            attach("c", "third"),
            attach("a", "fourth"),
            Edit::RemoveAttachment {
                entry,
                name: "b".into(),
            },
        ];
        let mut after = before.clone();
        apply(&mut after, &edits, 5).unwrap();
        let pool: Vec<&[u8]> = after.binaries.iter().map(|one| &one.data[..]).collect();
        assert_eq!(pool, [&b"synthetic-unnamed"[..], b"third", b"fourth"]);
        let names = &after.root.entries[0].binaries;
        let names: Vec<_> = names
            .iter()
            .map(|name| (&name.name[..], name.index))
            .collect();
        assert_eq!(names, [("a", 2), ("c", 1)]);
    }
}
