//! The edits of the contract, made on the model that the library writes.
//!
//! Nothing here reads or writes a file. An edit changes the entry or the
//! group that it names and nothing else, and says which places it changed.
//! The codec then holds the changed model to two things. `held` judges what
//! it became: from the model before and the edits alone it says what every
//! entry and every group that an edit names, the settings, the deletion
//! marks and the attachments have to be, and anything else is a refusal.
//! Then the codec reads the changed model back through a file and refuses
//! unless a comparison with the snapshot before finds the places of the
//! edits only.
use super::library::EPOCH;
use crate::{Change, Difference, Edit, Place, Uuid};
use ov_kdbx::model::{self, Binary, BinaryRef, Database, DeletedObject, Entry, Group, StringField};
use std::collections::{HashMap, HashSet, hash_map};
use zeroize::Zeroizing;

/// What the edits of one call did to one entry.
#[derive(Default)]
struct Touch {
    /// It was added by this call: it has no former state to keep.
    new: bool,
    /// It was added, moved to another group or removed for good.
    whole: bool,
    /// Its former state went into its history, and its times were set.
    kept: bool,
    /// It was moved, into the recycle bin or anywhere else: the time of its
    /// last move and the group that it came from, as they were before the
    /// call.
    moved: Option<(i64, Option<model::Uuid>)>,
    fields: HashSet<String>,
    attachments: HashSet<String>,
}

/// What the edits of one call did to one group.
#[derive(Default)]
struct Shift {
    /// It was added by this call.
    new: bool,
    /// It got a name, and the times of its last change and access were set.
    named: bool,
}

/// The places that the edits of one call changed.
#[derive(Default)]
pub(super) struct Touched {
    entries: HashMap<Uuid, Touch>,
    groups: HashMap<Uuid, Shift>,
    /// An entry was removed for good, which leaves a deletion mark.
    purged: bool,
    /// The attachments that the entries which were removed for good, and
    /// their earlier versions, named before the call, by their places.
    orphaned: HashSet<u32>,
}

impl Touched {
    /// Whether an entry was removed for good. Then the rest of the file may
    /// differ, and only in its deletion marks: the caller holds it to that.
    pub(super) fn purged(&self) -> bool {
        self.purged
    }

    /// Whether an edit of this call accounts for the place of a difference.
    /// A group comes only whole, and of a group that was there only its
    /// name and times change, so it never moves and never goes. The rest of
    /// the file changes only by a deletion mark. What the place became is
    /// for `held` to judge.
    pub(super) fn allows(&self, difference: &Difference) -> bool {
        let of = |entry: &Uuid| self.entries.get(entry);
        let group = |group: &Uuid| self.groups.get(group);
        match &difference.place {
            Place::Entry { entry, .. } => of(entry).is_some_and(|touch| touch.whole),
            Place::Field { entry, name } | Place::Protection { entry, name } => {
                of(entry).is_some_and(|touch| touch.fields.contains(name))
            }
            Place::Attachment { entry, name } => {
                of(entry).is_some_and(|touch| touch.attachments.contains(name))
            }
            Place::History { entry } => of(entry).is_some_and(|touch| touch.kept),
            // A group and an entry never share an identity.
            Place::Metadata(item) => {
                of(item).is_some_and(|touch| touch.kept || touch.whole)
                    || group(item).is_some_and(|shift| shift.named && !shift.new)
            }
            Place::Group { group: added, .. } => {
                difference.change == Change::Added && group(added).is_some_and(|shift| shift.new)
            }
            Place::Database => self.purged,
        }
    }
}

fn theirs(identity: Uuid) -> model::Uuid {
    model::Uuid::from_bytes(identity.0)
}

fn ours(identity: model::Uuid) -> Uuid {
    Uuid(*identity.as_bytes())
}

fn group(root: &Group, identity: model::Uuid) -> Option<&Group> {
    if root.uuid == identity {
        return Some(root);
    }
    root.groups.iter().find_map(|inner| group(inner, identity))
}

pub(super) fn group_mut(root: &mut Group, identity: model::Uuid) -> Option<&mut Group> {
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

pub(super) fn entry_mut(root: &mut Group, identity: model::Uuid) -> Option<&mut Entry> {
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

/// The group that directly holds a group, or none for the root group.
fn above(root: &Group, identity: model::Uuid) -> Option<model::Uuid> {
    if root.groups.iter().any(|inner| inner.uuid == identity) {
        return Some(root.uuid);
    }
    root.groups.iter().find_map(|inner| above(inner, identity))
}

pub(super) fn detached(root: &mut Group, identity: model::Uuid) -> Option<Entry> {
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

/// The name of a group: text, and not empty.
fn title(secret: &crate::Secret) -> Result<&str, &'static str> {
    let name = text(secret)?;
    match name.is_empty() {
        true => Err("edit-name"),
        false => Ok(name),
    }
}

/// Whether a new entry or group may have this identity: it is not all
/// zeros, and the database does not know it, of an entry, of a group or in
/// a deletion mark.
fn free(library: &Database, identity: model::Uuid) -> bool {
    let mut marks = library.deleted_objects.iter();
    let marked = marks.any(|mark| mark.uuid == identity);
    *identity.as_bytes() != [0; 16] && !marked && !known(&library.root, identity)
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
/// already or if the database keeps none. `attached` are the attachments
/// that it named before the call, if it was there then.
fn remove(
    library: &mut Database,
    touched: &mut Touched,
    identity: Uuid,
    attached: Option<&Vec<u32>>,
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
    if let Some(bin) = bin.filter(|_| keeps) {
        return carry(library, touched, identity, bin, now);
    }
    detached(&mut library.root, entry).ok_or("no-entry")?;
    touched.entries.entry(identity).or_default().whole = true;
    library.deleted_objects.push(DeletedObject {
        uuid: entry,
        deletion_time: now,
    });
    touched.purged = true;
    // What it named before the call goes with it, unless something else
    // names it when the call ends: `sweep` settles that.
    touched.orphaned.extend(attached.into_iter().flatten());
    Ok(())
}

/// Move an entry into another group, as KeePassXC moves one: it keeps the
/// group that it came from and the time of the move, and nothing else of it
/// changes. A move into the group that holds it already is none.
fn carry(
    library: &mut Database,
    touched: &mut Touched,
    identity: Uuid,
    into: model::Uuid,
    now: i64,
) -> Result<(), &'static str> {
    let entry = theirs(identity);
    let from = holder(&library.root, entry).ok_or("no-entry")?;
    if group(&library.root, into).is_none() {
        return Err("no-group");
    }
    if from == into {
        return Ok(());
    }
    let mut moved = detached(&mut library.root, entry).ok_or("no-entry")?;
    let touch = touched.entries.entry(identity).or_default();
    touch.whole = true;
    // The first move of a call knows the state before the call.
    touch
        .moved
        .get_or_insert((moved.times.location_changed, moved.previous_parent_group));
    moved.times.location_changed = now;
    moved.previous_parent_group = Some(from);
    let into = group_mut(&mut library.root, into).ok_or("no-group")?;
    into.entries.push(moved);
    Ok(())
}

/// The places of the attachments that an entry and its earlier versions
/// name.
fn places(entry: &Entry) -> impl Iterator<Item = u32> + '_ {
    let earlier = entry.history.iter();
    let earlier = earlier.flat_map(|version| version.binaries.iter());
    entry
        .binaries
        .iter()
        .chain(earlier)
        .map(|named| named.index)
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

/// Take out of the pool what nothing names when the call ends, of two
/// kinds of content only. One is what this call brought in, from `first`
/// on: an attachment that was set and then set again or removed in the same
/// call. The other is what an entry that this call removed for good named
/// before the call, `orphaned`. Anything else that the pool held before the
/// call stays, named or not.
fn sweep(library: &mut Database, first: usize, orphaned: &HashSet<u32>) {
    let mut named = vec![false; library.binaries.len()];
    names(&mut library.root, &mut |name| {
        if let Some(found) = named.get_mut(name.index as usize) {
            *found = true;
        }
    });
    let stays = |at: usize| {
        let held = at < first && !u32::try_from(at).is_ok_and(|at| orphaned.contains(&at));
        held || named[at]
    };
    if (0..named.len()).all(stays) {
        return;
    }
    // Where each one that stays stands afterwards.
    let mut next = 0u32;
    let places = (0..named.len()).map(|at| {
        let place = next;
        next += u32::from(stays(at));
        place
    });
    let places: Vec<u32> = places.collect();
    let mut at = 0;
    library.binaries.retain(|_| {
        at += 1;
        stays(at - 1)
    });
    names(&mut library.root, &mut |name| {
        if let Some(place) = places.get(name.index as usize) {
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
    // What an entry that may be removed for good names now, before any edit
    // of this call has changed it.
    let mut named: HashMap<Uuid, Vec<u32>> = HashMap::new();
    for edit in edits {
        if let Edit::RemoveEntry { entry: removed } = edit
            && let Some(found) = entry(&library.root, theirs(*removed))
        {
            named.insert(*removed, places(found).collect());
        }
    }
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
                if !free(library, identity) {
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
            Edit::RemoveEntry { entry } => {
                remove(library, &mut touched, *entry, named.get(entry), now)?
            }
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
            Edit::AddGroup {
                group: added,
                parent,
                name,
            } => {
                let identity = theirs(*added);
                if !free(library, identity) {
                    return Err("identity-in-use");
                }
                let name = title(name)?;
                let parent = group_mut(&mut library.root, theirs(*parent)).ok_or("no-group")?;
                parent.groups.push(Group::new(identity, name, now));
                touched.groups.entry(*added).or_default().new = true;
            }
            Edit::RenameGroup {
                group: renamed,
                name,
            } => {
                let name = title(name)?;
                let found = group_mut(&mut library.root, theirs(*renamed)).ok_or("no-group")?;
                found.name = name.to_owned();
                found.times.last_modification = now;
                found.times.last_access = now;
                touched.groups.entry(*renamed).or_default().named = true;
            }
            Edit::MoveEntry { entry, group: into } => {
                carry(library, &mut touched, *entry, theirs(*into), now)?
            }
        }
    }
    sweep(library, first, &touched.orphaned);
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

/// A group apart from what an edit changes: its name, its times and what
/// lies in it. Every part of a group is named here, so that one which the
/// library adds is not left out unseen.
fn shell(group: &Group) -> impl PartialEq + '_ {
    let Group {
        uuid,
        name: _,
        notes,
        icon_id,
        custom_icon,
        times: _,
        is_expanded,
        default_auto_type_sequence,
        enable_auto_type,
        enable_searching,
        last_top_visible_entry,
        tags,
        previous_parent_group,
        custom_data,
        entries: _,
        groups: _,
        unknown,
    } = group;
    (
        (uuid, notes, icon_id, custom_icon, is_expanded, tags),
        (
            default_auto_type_sequence,
            enable_auto_type,
            enable_searching,
            last_top_visible_entry,
            previous_parent_group,
            custom_data,
            unknown,
        ),
    )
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

/// Where the database before the call holds this content first: an
/// attachment that is set to it names that one again.
fn first_of(before: &Database, content: &[u8]) -> Option<u32> {
    let mut held = before.binaries.iter();
    let first = held.position(|one| one.data[..] == *content)?;
    u32::try_from(first).ok()
}

/// What the edits of one call say of one entry, read from the edits and from
/// the database before the call.
struct Said<'a> {
    /// The call added it.
    new: bool,
    /// A field or an attachment of it was set or removed.
    changed: bool,
    /// The group that its last move took it out of, into the recycle bin or
    /// anywhere else.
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

/// What the edits of one call say of one group.
#[derive(Default)]
struct Named<'a> {
    /// The call added it, in this group.
    parent: Option<model::Uuid>,
    /// The last name that was said, if one was.
    name: Option<&'a [u8]>,
    /// It was there before and got a name: its times say so.
    renamed: bool,
}

/// Where the attachments that the database held before the call stand after
/// it. They keep their order. Gone are only those that an entry which the
/// call removed for good named before the call, itself or in an earlier
/// version, and that nothing names when the call ends. Which those are
/// follows from the database before and from the edits: an entry that no
/// edit names keeps what it names, and what an entry that an edit names has
/// to name is what the edits say.
struct Pool {
    /// For each attachment before the call its place after it, or none if
    /// it is gone.
    places: Vec<Option<u32>>,
    /// For each one that stays, in the order after the call, its place
    /// before. What the call brought in stands behind these.
    origins: Vec<u32>,
}

/// Every entry in this group or below it.
fn each<'a>(group: &'a Group, see: &mut impl FnMut(&'a Entry)) {
    group.entries.iter().for_each(&mut *see);
    for inner in &group.groups {
        each(inner, see);
    }
}

impl Pool {
    fn of(before: &Database, after: &Database, said: &HashMap<Uuid, Said>) -> Self {
        let first = before.binaries.len();
        let mark = |list: &mut Vec<bool>, place: u32| {
            if let Some(found) = list.get_mut(place as usize) {
                *found = true;
            }
        };
        // What the entries that are removed for good named before the call.
        let mut orphaned = vec![false; first];
        for (identity, one) in said {
            let former = entry(&before.root, theirs(*identity));
            if let Some(former) = former.filter(|_| one.lies.is_none()) {
                places(former).for_each(|place| mark(&mut orphaned, place));
            }
        }
        let mut named = vec![false; first];
        if orphaned.contains(&true) {
            // An entry that no edit names keeps what it names.
            each(&before.root, &mut |entry| {
                if !said.contains_key(&ours(entry.uuid)) {
                    places(entry).for_each(|place| mark(&mut named, place));
                }
            });
            // An entry that an edit names and that stays: what the edits
            // leave it, and its earlier versions as far as the limits of
            // the settings keep them.
            for (identity, one) in said.iter().filter(|(_, one)| one.lies.is_some()) {
                for (_, word) in &one.attachments {
                    let place = match word {
                        Word::Was(was) => Some(was.index),
                        Word::Set(content) => first_of(before, content),
                    };
                    place.into_iter().for_each(|place| mark(&mut named, place));
                }
                let Some(former) = entry(&before.root, theirs(*identity)) else {
                    continue;
                };
                let earlier = former.history.iter().map(|version| &version.binaries);
                // A change keeps the state before the call as the latest,
                // and `versions` holds the number that is left to the
                // limits.
                let latest = one.changed.then_some(&former.binaries);
                let all: Vec<_> = earlier.chain(latest).collect();
                let left = match one.changed {
                    true => entry(&after.root, theirs(*identity)).map_or(0, |is| is.history.len()),
                    false => all.len(),
                };
                let kept = all.iter().skip(all.len().saturating_sub(left));
                kept.flat_map(|version| version.iter())
                    .for_each(|name| mark(&mut named, name.index));
            }
        }
        let mut origins = Vec::new();
        let gone = orphaned.iter().zip(&named);
        let places = (0u32..).zip(gone).map(|(origin, (orphaned, named))| {
            let stays = !*orphaned || *named;
            let place = u32::try_from(origins.len()).ok().filter(|_| stays);
            if place.is_some() {
                origins.push(origin);
            }
            place
        });
        Self {
            places: places.collect(),
            origins,
        }
    }

    /// Where an attachment of the database before the call stands now.
    fn place(&self, before: u32) -> Option<u32> {
        self.places.get(before as usize).copied().flatten()
    }

    /// Whether any attachment is gone, so that the others stand elsewhere.
    fn shifted(&self) -> bool {
        self.origins.len() != self.places.len()
    }

    /// Earlier versions with every attachment at the place that it had
    /// before the call. What stood nowhere then gets a place that nothing
    /// has.
    fn back(&self, versions: &[Entry]) -> Vec<Entry> {
        let mut versions = versions.to_vec();
        for version in &mut versions {
            for name in &mut version.binaries {
                let origin = self.origins.get(name.index as usize);
                name.index = origin.copied().unwrap_or(u32::MAX);
            }
            version.history = self.back(&version.history);
        }
        versions
    }
}

impl Said<'_> {
    /// Whether `entry` is what the edits make of `former`, the state of the
    /// entry before the call, and nothing else. `after` holds the
    /// attachments after the call, and `pool` says where those of the
    /// database before stand in it.
    fn holds(
        &self,
        before: &Database,
        former: Option<&Entry>,
        entry: &Entry,
        after: &[Binary],
        pool: &Pool,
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
        // group that a moved entry came from.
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
            Word::Was(was) => pool.place(was.index) == Some(is.index),
            // Content that the database held already is named again where
            // it first stands, and any other is what the call brought in.
            Word::Set(content) => match first_of(before, content) {
                Some(first) => pool.place(first) == Some(is.index),
                None => {
                    let set = after.get(is.index as usize);
                    let brought = is.index as usize >= pool.origins.len();
                    brought && set.is_some_and(|set| set.data[..] == **content)
                }
            },
        };
        let mut attachments = entry.binaries.iter().zip(&self.attachments);
        if entry.binaries.len() != self.attachments.len()
            || !attachments.all(|(is, (name, word))| is.name == *name && attachment(is, word))
        {
            return false;
        }

        // The earlier versions name their attachments by the places before
        // the call: the limits of the settings weigh them as they were.
        let back;
        let history = match pool.shifted() {
            true => {
                back = pool.back(&entry.history);
                &back
            }
            false => &entry.history,
        };
        match former.filter(|_| self.changed) {
            Some(former) => {
                let limits = (before.meta.history_max_items, before.meta.history_max_size);
                let sizes: Vec<usize> = before.binaries.iter().map(|one| one.data.len()).collect();
                versions(former, history, limits, &sizes)
            }
            None => *history == base.history,
        }
    }
}

/// Whether a group lies in the recycle bin `bin` of the database before the
/// call, or is that group. A group that the call added lies where the group
/// lies that it was added in.
fn recycled(bin: Option<&Group>, added: &HashMap<Uuid, Named>, mut at: model::Uuid) -> bool {
    while let Some(parent) = added.get(&ours(at)).and_then(|one| one.parent) {
        at = parent;
    }
    bin.is_some_and(|bin| group(bin, at).is_some())
}

/// Whether `after` is `before` with these edits and with nothing else, as far
/// as the edits reach: every entry and every group that an edit names, the
/// settings, the deletion marks and the attachments. This is a judgment of
/// its own. It takes what each of them has to be from the database before
/// the call and from the edits, and nothing from the code that made the
/// edits or from what that code says it did. What no edit names is held to
/// the snapshot before by the comparison of the two readings.
pub(super) fn held<'a>(
    before: &'a Database,
    after: &Database,
    edits: &'a [Edit],
    now: i64,
) -> bool {
    let named_bin = before.meta.recycle_bin_uuid;
    let bin = named_bin.and_then(|bin| group(&before.root, bin));
    let mut said: HashMap<Uuid, Said> = HashMap::new();
    let mut groups: HashMap<Uuid, Named> = HashMap::new();
    let mut marks = before.deleted_objects.clone();
    // A group that was there before the call, or that an edit of it added.
    let there = |groups: &HashMap<Uuid, Named>, identity: Uuid| {
        groups.contains_key(&identity) || group(&before.root, theirs(identity)).is_some()
    };
    for edit in edits {
        let (identity, into) = match edit {
            Edit::AddGroup {
                group: added,
                parent,
                name,
            } => {
                // A group is added once, in a group that is there, and only
                // under an identity that nothing has and nothing had.
                let identity = theirs(*added);
                let taken = added.0 == [0; 16]
                    || known(&before.root, identity)
                    || said.contains_key(added)
                    || groups.contains_key(added)
                    || marks.iter().any(|mark| mark.uuid == identity);
                if taken || !there(&groups, *parent) {
                    return false;
                }
                let one = Named {
                    parent: Some(theirs(*parent)),
                    name: Some(name.expose()),
                    renamed: false,
                };
                groups.insert(*added, one);
                continue;
            }
            Edit::RenameGroup {
                group: renamed,
                name,
            } => {
                if !there(&groups, *renamed) {
                    return false;
                }
                let one = groups.entry(*renamed).or_default();
                one.name = Some(name.expose());
                one.renamed = one.parent.is_none();
                continue;
            }
            Edit::AddEntry { entry, group, .. } => (*entry, Some(theirs(*group))),
            Edit::SetField { entry, .. }
            | Edit::RemoveField { entry, .. }
            | Edit::RemoveEntry { entry }
            | Edit::SetAttachment { entry, .. }
            | Edit::RemoveAttachment { entry, .. }
            | Edit::MoveEntry { entry, .. } => (*entry, None),
        };
        let one = match said.entry(identity) {
            hash_map::Entry::Occupied(_) if into.is_some() => return false,
            hash_map::Entry::Occupied(one) => one.into_mut(),
            hash_map::Entry::Vacant(place) => {
                // An entry is added once, and only if there is none of its
                // identity. Any other edit names one that is there.
                let lies = match (into, holder(&before.root, theirs(identity))) {
                    (Some(into), None) if !groups.contains_key(&identity) => into,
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
            Edit::MoveEntry { group: into, .. } => {
                if !there(&groups, *into) {
                    return false;
                }
                // A move into the group that holds it already is none.
                let into = theirs(*into);
                if into != lies {
                    one.moved = Some(lies);
                    one.lies = Some(into);
                }
            }
            Edit::RemoveEntry { .. } => {
                let keeps = before.meta.recycle_bin_enabled && !recycled(bin, &groups, lies);
                match bin.filter(|_| keeps) {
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
            Edit::AddGroup { .. } | Edit::RenameGroup { .. } => {}
        }
    }

    // No setting changes, and the deletion marks are those before and one
    // for each entry that was removed for good.
    if after.meta != before.meta || after.deleted_objects != marks {
        return false;
    }

    // A group that an edit names: one that was added is a new, empty group
    // of this name in the group that was said, and holds what the edits put
    // there and nothing else. Of one that was there only the name and the
    // times of its last change and access differ, and it lies where it lay.
    for (identity, one) in &groups {
        let identity = theirs(*identity);
        let Some(found) = group(&after.root, identity) else {
            return false;
        };
        let fresh;
        let (base, parent) = match (one.parent, group(&before.root, identity)) {
            (Some(parent), None) => {
                fresh = Group::new(identity, "", now);
                (&fresh, Some(parent))
            }
            (None, Some(was)) => (was, above(&before.root, identity)),
            _ => return false,
        };
        let mut times = base.times;
        if one.renamed {
            times.last_modification = now;
            times.last_access = now;
        }
        let name = one.name.unwrap_or(base.name.as_bytes());
        if found.name.as_bytes() != name
            || found.times != times
            || shell(found) != shell(base)
            || above(&after.root, identity) != parent
        {
            return false;
        }
        if one.parent.is_some() {
            let lie = |entry: &Entry| {
                let entry = said.get(&ours(entry.uuid));
                entry.is_some_and(|entry| entry.lies == Some(identity))
            };
            let added = |inner: &Group| {
                let inner = groups.get(&ours(inner.uuid));
                inner.is_some_and(|inner| inner.parent == Some(identity))
            };
            if !found.entries.iter().all(lie) || !found.groups.iter().all(added) {
                return false;
            }
        }
    }

    // The attachments before the call stay as they are and in their order,
    // named or not, but for those that went with an entry.
    let pool = Pool::of(before, after, &said);
    let first = pool.origins.len();
    let stayed = after.binaries.get(..first).is_some_and(|stayed| {
        let origins = pool.origins.iter();
        let mut pairs = origins.zip(stayed);
        pairs.all(|(origin, is)| before.binaries.get(*origin as usize) == Some(is))
    });
    if !stayed {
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
            || !one.holds(before, former, found, &after.binaries, &pool, now)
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
    fn binary(content: &str) -> Binary {
        Binary {
            data: content.as_bytes().to_vec().into(),
            protected: true,
        }
    }

    fn named(name: &str, index: u32) -> BinaryRef {
        BinaryRef {
            name: name.into(),
            index,
        }
    }

    fn pool(library: &Database) -> Vec<&[u8]> {
        library.binaries.iter().map(|one| &one.data[..]).collect()
    }

    #[test]
    fn what_a_removed_entry_named_goes_unless_something_else_names_it() {
        let (root, gone, stays) = ([1; 16], Uuid([3; 16]), Uuid([4; 16]));
        let mut before = fresh("synthetic", 0, root, [2; 16]).unwrap();
        before.meta.recycle_bin_enabled = false;
        apply(&mut before, &[add(gone, root), add(stays, root)], 5).unwrap();
        // Seven attachments. The entry that goes names the first five, one
        // of them in an earlier version. The entry that stays names the
        // second, and the third in an earlier version, and the fifth stands
        // a second time behind the others. Nothing names the sixth.
        let contents = [
            "own", "shared", "earlier", "former", "twice", "unnamed", "twice",
        ];
        before.binaries = contents.iter().map(|content| binary(content)).collect();
        let entries = &mut before.root.entries;
        entries[0].binaries = vec![named("a", 0), named("b", 1), named("c", 2), named("e", 4)];
        let mut version = entries[0].clone();
        version.binaries = vec![named("d", 3)];
        entries[0].history.push(version);
        entries[1].binaries = vec![named("b", 1), named("own", 6)];
        let mut version = entries[1].clone();
        version.binaries = vec![named("c", 2)];
        entries[1].history.push(version);

        let removal = || Edit::RemoveEntry { entry: gone };
        let mut after = before.clone();
        apply(&mut after, &[removal()], 9).unwrap();
        assert_eq!(
            pool(&after),
            [&b"shared"[..], b"earlier", b"unnamed", b"twice"]
        );
        let left = &after.root.entries[0];
        assert_eq!(left.binaries, [named("b", 0), named("own", 3)]);
        assert_eq!(left.history[0].binaries, [named("c", 1)]);
        assert!(held(&before, &after, &[removal()], 9));

        // The entry that stays is changed in the same call. What it gives
        // up of the removed entry's goes, what it takes on stays, and its
        // earlier versions name what they named, at the new places.
        let edits = [
            Edit::RemoveAttachment {
                entry: stays,
                name: "b".into(),
            },
            Edit::SetAttachment {
                entry: stays,
                name: "new".into(),
                content: Secret::from(String::from("own")),
            },
            Edit::SetAttachment {
                entry: stays,
                name: "more".into(),
                content: Secret::from(String::from("twice")),
            },
            removal(),
        ];
        let mut after = before.clone();
        apply(&mut after, &edits, 9).unwrap();
        // The state before the call is an earlier version and names the
        // second: it stays. Content that stands twice is named where it
        // stands first.
        assert_eq!(
            pool(&after),
            [
                &b"own"[..],
                b"shared",
                b"earlier",
                b"twice",
                b"unnamed",
                b"twice"
            ]
        );
        let left = &after.root.entries[0];
        assert_eq!(
            left.binaries,
            [named("own", 5), named("new", 0), named("more", 3)]
        );
        assert_eq!(left.history[0].binaries, [named("c", 2)]);
        assert_eq!(left.history[1].binaries, [named("b", 1), named("own", 5)]);
        assert!(held(&before, &after, &edits, 9));
        // The same content at its other place is not what the edits made,
        // and neither is another content under a name that no edit named.
        let mut other = after.clone();
        other.root.entries[0].binaries[2].index = 5;
        assert!(!held(&before, &other, &edits, 9));
        let mut other = after.clone();
        other.root.entries[0].binaries[0].index = 3;
        assert!(!held(&before, &other, &edits, 9));

        // The settings keep no earlier version: then the state before the
        // call is not kept, and what only it named goes as well.
        let mut short = before.clone();
        short.meta.history_max_items = 0;
        let mut after = short.clone();
        apply(&mut after, &edits, 9).unwrap();
        assert_eq!(pool(&after), [&b"own"[..], b"twice", b"unnamed", b"twice"]);
        let left = &after.root.entries[0];
        assert_eq!(
            left.binaries,
            [named("own", 3), named("new", 0), named("more", 1)]
        );
        assert!(left.history.is_empty());
        assert!(held(&short, &after, &edits, 9));
        // A result that kept the earlier versions against the limit, with
        // what they name, is refused.
        let mut kept = before.clone();
        apply(&mut kept, &edits, 9).unwrap();
        assert!(!held(&short, &kept, &edits, 9));

        // An entry that is changed and then removed in one call takes
        // along what it named before the call, although nothing of the
        // result names it when it goes.
        let edits = [
            Edit::RemoveAttachment {
                entry: gone,
                name: "a".into(),
            },
            removal(),
        ];
        let mut after = short.clone();
        apply(&mut after, &edits, 9).unwrap();
        assert_eq!(
            pool(&after),
            [&b"shared"[..], b"earlier", b"unnamed", b"twice"]
        );
        assert!(held(&short, &after, &edits, 9));

        // Without a removal for good nothing leaves the pool, named or not.
        let edits = [Edit::RemoveAttachment {
            entry: gone,
            name: "a".into(),
        }];
        let mut after = short.clone();
        apply(&mut after, &edits, 9).unwrap();
        assert_eq!(pool(&after), pool(&short));
        assert!(held(&short, &after, &edits, 9));
    }

    #[test]
    fn a_group_and_a_move_are_held_to_the_edits_in_their_order() {
        let (root, bin, entry) = ([1; 16], [2; 16], Uuid([3; 16]));
        let (first, second) = (Uuid([5; 16]), Uuid([6; 16]));
        let mut before = fresh("synthetic", 0, root, bin).unwrap();
        apply(&mut before, &[add(entry, root)], 5).unwrap();
        let name = |name: &str| Secret::from(name.to_owned());
        let group = |group, parent: [u8; 16], named: &str| Edit::AddGroup {
            group,
            parent: Uuid(parent),
            name: name(named),
        };
        let to = |group: Uuid| Edit::MoveEntry { entry, group };

        // A group in a group of the same call, the entry through both, and
        // a field of it: the state before the call is the earlier version,
        // in any order of the move and the change.
        let field = || Edit::SetField {
            entry,
            name: "Title".into(),
            value: name("synthetic"),
            protected: false,
        };
        let groups = || [group(first, root, "one"), group(second, first.0, "two")];
        let [one, two] = groups();
        let orders = [vec![one, two, to(first), to(second), field()], {
            let [one, two] = groups();
            vec![one, field(), to(first), two, to(second)]
        }];
        for edits in orders {
            let mut after = before.clone();
            apply(&mut after, &edits, 9).unwrap();
            let outer = &after.root.groups[1];
            let moved = &outer.groups[0].entries[0];
            assert_eq!((outer.name.as_str(), outer.entries.len()), ("one", 0));
            assert_eq!(moved.previous_parent_group, Some(theirs(first)));
            assert_eq!(moved.times.location_changed, 9);
            assert_eq!(moved.history.len(), 1);
            assert_eq!(moved.history[0].times, before.root.entries[0].times);
            assert_eq!(moved.history[0].previous_parent_group, None);
            assert!(held(&before, &after, &edits, 9));
            // The entry in the outer of the two groups is another result.
            let mut other = after.clone();
            let moved = other.root.groups[1].groups[0].entries.pop().unwrap();
            other.root.groups[1].entries.push(moved);
            assert!(!held(&before, &other, &edits, 9));
        }

        // A group that the call adds in the recycle bin lies in the bin: an
        // entry that is removed from it is removed for good.
        let edits = [
            group(first, bin, "one"),
            to(first),
            Edit::RemoveEntry { entry },
        ];
        let mut after = before.clone();
        apply(&mut after, &edits, 9).unwrap();
        assert!(after.root.groups[0].groups[0].entries.is_empty());
        assert_eq!(after.deleted_objects.len(), 1);
        assert!(held(&before, &after, &edits, 9));
        // In a group outside the bin the same edits move it into the bin.
        let edits = [
            group(first, root, "one"),
            to(first),
            Edit::RemoveEntry { entry },
        ];
        let mut after = before.clone();
        apply(&mut after, &edits, 9).unwrap();
        let recycled = &after.root.groups[0].entries[0];
        assert_eq!(recycled.previous_parent_group, Some(theirs(first)));
        assert!(after.deleted_objects.is_empty());
        assert!(held(&before, &after, &edits, 9));

        // The judgment does not take an edit that could not be made for
        // one that was: a group under an identity that is taken, in a
        // group that is not there, a name for a group that is not there,
        // a move into one.
        let absent = Uuid([9; 16]);
        let rename = |group| Edit::RenameGroup {
            group,
            name: name("other"),
        };
        let impossible = [
            vec![group(entry, root, "one")],
            vec![group(Uuid(root), root, "one")],
            vec![group(Uuid([0; 16]), root, "one")],
            vec![group(first, root, "one"), group(first, root, "one")],
            vec![group(first, absent.0, "one")],
            vec![group(first, second.0, "one"), group(second, root, "two")],
            vec![rename(absent)],
            vec![rename(first), group(first, root, "one")],
            vec![to(absent)],
            vec![to(first), group(first, root, "one")],
            vec![group(first, root, "one"), add(first, root)],
        ];
        for edits in impossible {
            assert!(!held(&before, &before, &edits, 9), "{edits:?}");
            let mut after = before.clone();
            assert!(apply(&mut after, &edits, 9).is_err(), "{edits:?}");
        }
        // A group under an identity that the database knows is not an
        // added group, although the result holds one that looks like it:
        // the identity of an entry, of a deletion mark, or none.
        let mut marked = before.clone();
        marked.deleted_objects.push(DeletedObject {
            uuid: theirs(absent),
            deletion_time: 5,
        });
        for (before, taken) in [
            (&before, entry),
            (&marked, absent),
            (&before, Uuid([0; 16])),
        ] {
            let edits = [group(taken, root, "one")];
            let mut after = before.clone();
            let made = Group::new(theirs(taken), "one", 9);
            after.root.groups.push(made);
            assert!(!held(before, &after, &edits, 9), "{taken:?}");
            // The same result under an identity of its own is held.
            let edits = [group(first, root, "one")];
            after.root.groups[1].uuid = theirs(first);
            assert!(held(before, &after, &edits, 9), "{taken:?}");
        }
        // A group that gets a name lies where it lay: the same group in
        // the recycle bin is another result.
        let mut named = before.clone();
        apply(&mut named, &[group(first, root, "one")], 7).unwrap();
        let edits = [rename(first)];
        let mut after = named.clone();
        apply(&mut after, &edits, 9).unwrap();
        let renamed = &after.root.groups[1];
        assert_eq!(renamed.name, "other");
        assert_eq!(
            (renamed.times.last_modification, renamed.times.creation),
            (9, 7)
        );
        assert!(held(&named, &after, &edits, 9));
        let moved = after.root.groups.pop().unwrap();
        after.root.groups[0].groups.push(moved);
        assert!(!held(&named, &after, &edits, 9));
        // A move into the group that holds the entry changes nothing, and
        // a result in which it did is refused.
        let edits = [to(Uuid(root))];
        let mut after = before.clone();
        apply(&mut after, &edits, 9).unwrap();
        assert!(after == before && held(&before, &after, &edits, 9));
        after.root.entries[0].times.location_changed = 9;
        assert!(!held(&before, &after, &edits, 9));
    }
}
