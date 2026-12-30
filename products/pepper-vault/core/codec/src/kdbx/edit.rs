//! The edits of the contract, made on the model that the library writes.
//!
//! Nothing here reads or writes a file. An edit changes the entry that it
//! names and nothing else, and says which places it changed. The codec then
//! holds the changed model to two things. `held` judges what it became: from
//! the model before and the edits alone it says what every entry that an
//! edit names, the settings, the deletion marks and the attachments have to
//! be, and anything else is a refusal. Then the codec reads the changed model
//! back through a file and refuses unless a comparison with the snapshot
//! before finds the places of the edits only.
use super::library::EPOCH;
use crate::{Difference, Edit, Place, Uuid};
use ov_kdbx::model::{self, Binary, BinaryRef, Database, DeletedObject, Entry, Group, StringField};
use std::collections::{HashMap, HashSet, hash_map};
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
    /// It was moved into the recycle bin: the time of its last move and
    /// the group that it came from, as they were before.
    moved: Option<(i64, Option<model::Uuid>)>,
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
    /// Whether an entry was removed for good. Then the rest of the file may
    /// differ, and only in its deletion marks: the caller holds it to that.
    pub(super) fn purged(&self) -> bool {
        self.purged
    }

    /// Whether an edit of this call accounts for the place of a difference.
    /// A group is never changed by an edit, and the rest of the file only by
    /// a deletion mark. What the place became is for `held` to judge.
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

fn entry(root: &Group, identity: model::Uuid) -> Option<&Entry> {
    let own = root.entries.iter().find(|entry| entry.uuid == identity);
    own.or_else(|| root.groups.iter().find_map(|inner| entry(inner, identity)))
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
        let mut former = entry.clone();
        // The state before the call: a move into the recycle bin by this
        // call is no part of it.
        if let Some((time, from)) = touch.moved {
            former.times.location_changed = time;
            former.previous_parent_group = from;
        }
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
            let touch = touched.entries.entry(identity).or_default();
            touch.moved = Some((
                removed.times.location_changed,
                removed.previous_parent_group,
            ));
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

/// An entry apart from what an edit changes: its fields, its attachments,
/// its earlier versions, its times and the group that it came from. Every
/// part of an entry is named here, so that one which the library adds is not
/// left out unseen.
fn frame(entry: &Entry) -> impl PartialEq + '_ {
    let Entry {
        uuid,
        icon_id,
        custom_icon,
        foreground_color,
        background_color,
        override_url,
        tags,
        times: _,
        strings: _,
        binaries: _,
        auto_type,
        history: _,
        custom_data,
        quality_check,
        previous_parent_group: _,
        unknown,
    } = entry;
    (
        uuid,
        icon_id,
        custom_icon,
        foreground_color,
        background_color,
        override_url,
        tags,
        auto_type,
        custom_data,
        quality_check,
        unknown,
    )
}

/// Whether `history` is what the first change of a call leaves of the earlier
/// versions of an entry: those that `former`, its state before the call, had,
/// then that state itself without versions of its own, less the oldest ones
/// that the limits of the settings take away, and not one more than they
/// take. `limits` are the most versions and the most bytes, `pool` the sizes
/// of the attachments.
fn versions(former: &Entry, history: &[Entry], limits: (i32, i64), pool: &[usize]) -> bool {
    let Some(taken) = (former.history.len() + 1).checked_sub(history.len()) else {
        return false;
    };
    let same = match history.split_last() {
        Some((last, earlier)) => {
            former.history.get(taken..) == Some(earlier)
                && last.history.is_empty()
                && last.times == former.times
                && last.strings == former.strings
                && last.binaries == former.binaries
                && last.previous_parent_group == former.previous_parent_group
                && frame(last) == frame(former)
        }
        // The limits took the former state too.
        None => true,
    };
    let over = |count: usize, bytes: usize| {
        usize::try_from(limits.0).is_ok_and(|most| count > most)
            || usize::try_from(limits.1).is_ok_and(|most| bytes > most)
    };
    let bytes: usize = history.iter().map(|version| weight(pool, version)).sum();
    // With the latest of those that were taken the limits would not hold.
    let more = taken.checked_sub(1);
    let more = more.map(|at| former.history.get(at).unwrap_or(former));
    let spared =
        more.is_some_and(|more| !over(history.len() + 1, bytes.saturating_add(weight(pool, more))));
    same && !over(history.len(), bytes) && !spared
}

/// A field or an attachment that an entry has to have: one that it had
/// before the call, as it was, or one that an edit set, as the edit said.
enum Word<'a, Was, Set> {
    Was(&'a Was),
    Set(Set),
}

/// The fields or the attachments that an entry has to have, by their names
/// and in their order.
type Words<'a, Was, Set> = Vec<(&'a str, Word<'a, Was, Set>)>;

/// What setting does to such a list: the first of this name gets the word
/// and keeps its place, and a name that is not there stands at the end.
fn put<'a, Was, Set>(list: &mut Words<'a, Was, Set>, name: &'a str, set: Set) {
    match list.iter_mut().find(|(known, _)| *known == name) {
        Some(found) => found.1 = Word::Set(set),
        None => list.push((name, Word::Set(set))),
    }
}

/// What the edits of one call say of one entry, read from the edits and from
/// the database before the call.
struct Said<'a> {
    /// The call added it.
    new: bool,
    /// A field or an attachment of it was set or removed.
    changed: bool,
    /// The group that it was moved out of, into the recycle bin.
    moved: Option<model::Uuid>,
    /// The group that holds it, or none once it is removed for good.
    lies: Option<model::Uuid>,
    /// Its fields, in the order that follows from the entry before and from
    /// the edits in theirs: a field that is set keeps its place, a new one
    /// stands at the end, a removed one is gone. A field that was set has
    /// the last value that was said, and whether it is protected.
    fields: Words<'a, StringField, (&'a [u8], bool)>,
    /// Its attachments in the same way, each that was set with its content.
    /// A removal takes every attachment of the name.
    attachments: Words<'a, BinaryRef, &'a [u8]>,
}

impl Said<'_> {
    /// Whether `entry` is what the edits make of `former`, the state of the
    /// entry before the call, and nothing else. `pool` holds the attachments
    /// after the call.
    fn holds(
        &self,
        before: &Database,
        former: Option<&Entry>,
        entry: &Entry,
        pool: &[Binary],
        now: i64,
    ) -> bool {
        let fresh;
        let base = match former {
            Some(former) => former,
            None => {
                fresh = Entry::new(entry.uuid, now);
                &fresh
            }
        };
        // Of what has no place of its own only the times change, and the
        // group that a recycled entry came from.
        let mut times = base.times;
        if self.changed && !self.new {
            times.last_modification = now;
            times.last_access = now;
        }
        if self.moved.is_some() {
            times.location_changed = now;
        }
        let from = self.moved.or(base.previous_parent_group);
        if entry.times != times
            || entry.previous_parent_group != from
            || frame(entry) != frame(base)
        {
            return false;
        }

        // The fields and the attachments one by one, in their order: each
        // name where it has to stand, with what it has to hold.
        let field = |is: &StringField, word: &Word<StringField, (&[u8], bool)>| match word {
            Word::Was(was) => is == *was,
            Word::Set((value, protected)) => {
                is.value.as_bytes() == *value && is.protected == *protected
            }
        };
        let mut fields = entry.strings.iter().zip(&self.fields);
        if entry.strings.len() != self.fields.len()
            || !fields.all(|(is, (name, word))| is.key == *name && field(is, word))
        {
            return false;
        }
        let attachment = |is: &BinaryRef, word: &Word<BinaryRef, &[u8]>| match word {
            Word::Was(was) => is.index == was.index,
            Word::Set(content) => {
                let set = pool.get(is.index as usize);
                set.is_some_and(|set| set.data[..] == **content)
            }
        };
        let mut attachments = entry.binaries.iter().zip(&self.attachments);
        if entry.binaries.len() != self.attachments.len()
            || !attachments.all(|(is, (name, word))| is.name == *name && attachment(is, word))
        {
            return false;
        }

        match former.filter(|_| self.changed) {
            Some(former) => {
                let limits = (before.meta.history_max_items, before.meta.history_max_size);
                let pool: Vec<usize> = before.binaries.iter().map(|one| one.data.len()).collect();
                versions(former, &entry.history, limits, &pool)
            }
            None => entry.history == base.history,
        }
    }
}

/// Whether `after` is `before` with these edits and with nothing else, as far
/// as the edits reach: every entry that an edit names, the settings, the
/// deletion marks and the attachments. This is a judgment of its own. It
/// takes what each of them has to be from the database before the call and
/// from the edits, and nothing from the code that made the edits or from
/// what that code says it did. What no edit names is held to the snapshot
/// before by the comparison of the two readings.
pub(super) fn held<'a>(
    before: &'a Database,
    after: &Database,
    edits: &'a [Edit],
    now: i64,
) -> bool {
    let named_bin = before.meta.recycle_bin_uuid;
    let bin = named_bin.and_then(|bin| group(&before.root, bin));
    let mut said: HashMap<Uuid, Said> = HashMap::new();
    let mut marks = before.deleted_objects.clone();
    for edit in edits {
        let (identity, into) = match edit {
            Edit::AddEntry { entry, group, .. } => (*entry, Some(theirs(*group))),
            Edit::SetField { entry, .. }
            | Edit::RemoveField { entry, .. }
            | Edit::RemoveEntry { entry }
            | Edit::SetAttachment { entry, .. }
            | Edit::RemoveAttachment { entry, .. } => (*entry, None),
        };
        let one = match said.entry(identity) {
            hash_map::Entry::Occupied(_) if into.is_some() => return false,
            hash_map::Entry::Occupied(one) => one.into_mut(),
            hash_map::Entry::Vacant(place) => {
                // An entry is added once, and only if there is none of its
                // identity. Any other edit names one that is there.
                let lies = match (into, holder(&before.root, theirs(identity))) {
                    (Some(into), None) => into,
                    (None, Some(holder)) => holder,
                    _ => return false,
                };
                let former = entry(&before.root, theirs(identity));
                let fields = former.map(|former| former.strings.iter());
                let fields = fields.into_iter().flatten();
                let attachments = former.map(|former| former.binaries.iter());
                let attachments = attachments.into_iter().flatten();
                place.insert(Said {
                    new: into.is_some(),
                    changed: false,
                    moved: None,
                    lies: Some(lies),
                    fields: fields
                        .map(|field| (field.key.as_str(), Word::Was(field)))
                        .collect(),
                    attachments: attachments
                        .map(|named| (named.name.as_str(), Word::Was(named)))
                        .collect(),
                })
            }
        };
        // Nothing is done to an entry that is removed for good.
        let Some(lies) = one.lies else {
            return false;
        };
        match edit {
            Edit::AddEntry {
                title,
                username,
                password,
                url,
                notes,
                ..
            } => {
                let values = [title, username, password, url, notes];
                for (name, value) in model::STANDARD_FIELDS.iter().zip(values) {
                    put(&mut one.fields, name, (value.expose(), *name == "Password"));
                }
            }
            Edit::SetField {
                name,
                value,
                protected,
                ..
            } => {
                one.changed = true;
                put(&mut one.fields, name, (value.expose(), *protected));
            }
            Edit::RemoveField { name, .. } => {
                one.changed = true;
                one.fields.retain(|(known, _)| *known != name.as_str());
            }
            Edit::SetAttachment { name, content, .. } => {
                one.changed = true;
                put(&mut one.attachments, name, content.expose());
            }
            Edit::RemoveAttachment { name, .. } => {
                one.changed = true;
                one.attachments.retain(|(known, _)| *known != name.as_str());
            }
            Edit::RemoveEntry { .. } => {
                let recycled = bin.is_some_and(|bin| group(bin, lies).is_some());
                match bin.filter(|_| before.meta.recycle_bin_enabled && !recycled) {
                    Some(bin) => {
                        one.moved = Some(lies);
                        one.lies = Some(bin.uuid);
                    }
                    None => {
                        one.lies = None;
                        marks.push(DeletedObject {
                            uuid: theirs(identity),
                            deletion_time: now,
                        });
                    }
                }
            }
        }
    }

    // No setting changes, and the deletion marks are those before and one
    // for each entry that was removed for good.
    if after.meta != before.meta || after.deleted_objects != marks {
        return false;
    }
    // The attachments before the call stay as they are, named or not.
    let first = before.binaries.len();
    if !after.binaries.starts_with(&before.binaries) {
        return false;
    }
    let mut brought = vec![false; after.binaries.len() - first];
    for (identity, one) in &said {
        let identity = theirs(*identity);
        let found = entry(&after.root, identity);
        let (Some(lies), Some(found)) = (one.lies, found) else {
            if one.lies.is_some() || found.is_some() {
                return false;
            }
            continue;
        };
        let former = entry(&before.root, identity);
        if holder(&after.root, identity) != Some(lies)
            || !one.holds(before, former, found, &after.binaries, now)
        {
            return false;
        }
        for name in &found.binaries {
            let at = (name.index as usize).checked_sub(first);
            if let Some(named) = at.and_then(|at| brought.get_mut(at)) {
                *named = true;
            }
        }
    }
    // What the call brought in is protected and is named by an entry of the
    // call.
    let protected = after.binaries.iter().skip(first).all(|one| one.protected);
    protected && brought.iter().all(|named| *named)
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

    fn version(title: &str) -> Entry {
        let mut entry = Entry::new(model::Uuid::from_bytes([7; 16]), 0);
        set(&mut entry, "Title", title, false);
        entry
    }

    #[test]
    fn the_earlier_versions_are_held_to_the_limits_and_to_nothing_less() {
        // Three earlier versions and the state before the edit: four, each
        // of the same weight.
        let mut former = version("d");
        former.history = vec![version("a"), version("b"), version("c")];
        let latest = |count: usize| {
            let mut all = former.history.clone();
            all.push(version("d"));
            all.split_off(4 - count)
        };
        let one = i64::try_from(weight(&[], &former)).unwrap();
        // The limits of versions and of bytes, a negative one is none, and
        // how many of the four they leave.
        let cases = [
            ((-1, -1), 4),
            ((4, -1), 4),
            ((3, -1), 3),
            ((1, -1), 1),
            ((0, -1), 0),
            ((-1, 4 * one), 4),
            ((-1, 4 * one - 1), 3),
            ((-1, one), 1),
            ((-1, one - 1), 0),
            ((2, 3 * one), 2),
            ((3, 2 * one), 2),
        ];
        for (limits, left) in cases {
            for count in 0..=4 {
                let held = versions(&former, &latest(count), limits, &[]);
                assert_eq!(held, count == left, "{limits:?} {count}");
            }
        }

        let free = (-1, -1);
        let mut changed = latest(4);
        set(&mut changed[1], "Title", "x", false);
        assert!(!versions(&former, &changed, free, &[]));
        let mut nested = latest(4);
        nested[3].history.push(version("a"));
        assert!(!versions(&former, &nested, free, &[]));
        let mut more = latest(4);
        more.insert(0, version("a"));
        assert!(!versions(&former, &more, free, &[]));
        let mut swapped = latest(4);
        swapped.swap(0, 1);
        assert!(!versions(&former, &swapped, free, &[]));
    }

    fn add(entry: Uuid, group: [u8; 16]) -> Edit {
        let empty = || Secret::from(String::new());
        Edit::AddEntry {
            entry,
            group: Uuid(group),
            title: empty(),
            username: empty(),
            password: empty(),
            url: empty(),
            notes: empty(),
        }
    }

    #[test]
    fn the_state_before_the_call_is_kept_in_any_order_of_the_edits() {
        let (root, entry) = ([1; 16], Uuid([3; 16]));
        let mut before = fresh("synthetic", 0, root, [2; 16]).unwrap();
        apply(&mut before, &[add(entry, root)], 5).unwrap();
        let rename = || Edit::SetField {
            entry,
            name: "Title".into(),
            value: Secret::from(String::from("synthetic")),
            protected: false,
        };
        let recycle = || Edit::RemoveEntry { entry };
        // Changed and then moved into the recycle bin, or the other way
        // round: the earlier version is the entry as it was before both.
        for edits in [[rename(), recycle()], [recycle(), rename()]] {
            let mut after = before.clone();
            apply(&mut after, &edits, 9).unwrap();
            let moved = &after.root.groups[0].entries[0];
            assert_eq!(moved.times.location_changed, 9);
            assert_eq!(moved.history.len(), 1);
            assert_eq!(moved.history[0].times, before.root.entries[0].times);
            assert_eq!(moved.history[0].previous_parent_group, None);
            assert!(held(&before, &after, &edits, 9));
        }
    }

    #[test]
    fn fields_and_attachments_stand_where_the_entry_before_and_the_edits_put_them() {
        let (root, entry) = ([1; 16], Uuid([3; 16]));
        let mut before = fresh("synthetic", 0, root, [2; 16]).unwrap();
        apply(&mut before, &[add(entry, root)], 5).unwrap();
        // One name stands twice among the attachments, as another program
        // may leave it.
        for content in ["one", "two", "three"] {
            before.binaries.push(Binary {
                data: content.as_bytes().to_vec().into(),
                protected: true,
            });
        }
        let name = |name: &str, index| BinaryRef {
            name: name.into(),
            index,
        };
        before.root.entries[0].binaries = vec![name("a", 0), name("b", 1), name("a", 2)];
        let field = |name: &str| Edit::SetField {
            entry,
            name: name.into(),
            value: Secret::from(String::from("synthetic")),
            protected: false,
        };
        let attach = |name: &str| Edit::SetAttachment {
            entry,
            name: name.into(),
            content: Secret::from(String::from("four")),
        };
        let detach = |name: &str| Edit::RemoveAttachment {
            entry,
            name: name.into(),
        };
        let lost = |name: &str| Edit::RemoveField {
            entry,
            name: name.into(),
        };
        let names = |after: &Database| {
            let entry = &after.root.entries[0];
            let fields = entry.strings.iter().map(|field| field.key.clone());
            let attachments = entry.binaries.iter().map(|named| named.name.clone());
            (fields.collect::<Vec<_>>(), attachments.collect::<Vec<_>>())
        };

        // A field that is set keeps its place, a new one stands at the end,
        // and one that is removed and set again is a new one. A removal
        // takes every attachment of the name, and a set after it adds one.
        let edits = [
            field("UserName"),
            field("More"),
            lost("Title"),
            field("Title"),
            detach("a"),
            attach("a"),
        ];
        let mut after = before.clone();
        apply(&mut after, &edits, 9).unwrap();
        let fields = ["UserName", "Password", "URL", "Notes", "More", "Title"];
        assert_eq!(
            names(&after),
            (
                fields.map(String::from).to_vec(),
                vec!["b".to_owned(), "a".to_owned()]
            )
        );
        assert!(held(&before, &after, &edits, 9));

        // Set alone, the first of the name gets the content and the other
        // one stays.
        let edits = [attach("a")];
        let mut after = before.clone();
        apply(&mut after, &edits, 9).unwrap();
        let indexes = after.root.entries[0].binaries.iter();
        assert_eq!(
            indexes.map(|named| named.index).collect::<Vec<_>>(),
            [3, 1, 2]
        );
        assert!(held(&before, &after, &edits, 9));

        // The same content at another place is not what the edits made.
        let mut moved = after.clone();
        moved.root.entries[0].binaries.swap(0, 1);
        assert!(!held(&before, &moved, &edits, 9));
        let mut moved = after.clone();
        moved.root.entries[0].binaries.swap(0, 2);
        assert!(!held(&before, &moved, &edits, 9));
        let edits = [field("Notes")];
        let mut after = before.clone();
        apply(&mut after, &edits, 9).unwrap();
        assert!(held(&before, &after, &edits, 9));
        for to in [0, 1, 2, 4] {
            let mut moved = after.clone();
            moved.root.entries[0].strings.swap(3, to);
            assert!(!held(&before, &moved, &edits, 9), "{to}");
        }
    }

    #[test]
    fn content_that_a_call_brought_in_and_nothing_names_any_more_is_dropped() {
        let (root, entry) = ([1; 16], Uuid([3; 16]));
        let mut before = fresh("synthetic", 0, root, [2; 16]).unwrap();
        // The pool holds content that nothing names: it is not this call's.
        before.binaries.push(Binary {
            data: b"synthetic-unnamed".to_vec().into(),
            protected: false,
        });
        let attach = |name: &str, content: &str| Edit::SetAttachment {
            entry,
            name: name.into(),
            content: Secret::from(content.to_owned()),
        };
        let edits = [
            add(entry, root),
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
        assert!(held(&before, &after, &edits, 5));

        // The judgment asks the same of any result: content that the call
        // brought in and no entry names is a refusal, and so is the loss of
        // what the pool held before.
        let mut left = after.clone();
        left.binaries.push(Binary {
            data: b"second".to_vec().into(),
            protected: true,
        });
        assert!(!held(&before, &left, &edits, 5));
        let mut lost = after.clone();
        lost.binaries.remove(0);
        lost.root.entries[0].binaries.clear();
        assert!(!held(&before, &lost, &edits, 5));
    }
}
