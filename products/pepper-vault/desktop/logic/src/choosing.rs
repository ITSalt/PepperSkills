//! Two versions of one database side by side: where they differ, which of the
//! two has changed what, and one new version of what the owner takes from each.
//!
//! A new version is one of the two, its foundation, with values of the other
//! one brought over by edits. What no edit can bring over stays as it is in
//! the foundation, and that is said before the owner answers. Nothing here
//! goes by a time.
use crate::Engine;
use crate::failure::{Code, Failure, Result};
use pepper_vault_codec::{
    Change, Difference, Edit, EntryInfo, FormerGroup, GroupInfo, Outline, Place, Refusal, Secret,
    Uuid,
};
use pepper_vault_store::Digest;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

/// A part of a database that can differ. It names no version.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum What {
    /// Whether the entry is there.
    Entry(Uuid),
    /// The group that holds the entry, or the recycle bin.
    Place(Uuid),
    /// The value of a field or its protection.
    Field(Uuid, String),
    Attachment(Uuid, String),
    /// Whether the group is there.
    Group(Uuid),
    GroupPlace(Uuid),
    GroupName(Uuid),
    /// Earlier versions, times, icon, tags and so on of an entry or a group.
    Rest(Uuid),
    Database,
}

/// One version, decrypted.
pub struct Version<S> {
    pub id: Digest,
    pub snapshot: S,
    pub outline: Outline,
}

fn entry(outline: &Outline, id: Uuid) -> Option<&EntryInfo> {
    outline.entries.iter().find(|entry| entry.id == id)
}

fn group(outline: &Outline, id: Uuid) -> Option<&GroupInfo> {
    outline.groups.iter().find(|group| group.id == id)
}

/// The names of the groups down to this one, without the root group, and
/// whether it is the recycle bin or lies in it.
fn path(outline: &Outline, id: Uuid) -> (Vec<String>, bool) {
    let (mut names, mut bin) = (Vec::new(), false);
    let mut next = group(outline, id);
    while let Some(at) = next {
        bin |= at.bin;
        if at.parent.is_some() && !at.bin {
            names.insert(0, String::from_utf8_lossy(at.name.expose()).into_owned());
        }
        next = at.parent.and_then(|parent| group(outline, parent));
    }
    (names, bin)
}

fn place(outline: &Outline, id: Uuid) -> Value {
    let (path, bin) = path(outline, id);
    json!({ "path": path, "bin": bin })
}

/// The version had this entry or group and has deleted it for good. The file keeps
/// a mark of that, and the codec tells of it by not giving the identity to a new
/// entry.
fn deleted<E: Engine>(engine: &E, version: &Version<E::Snapshot>, id: Uuid) -> bool {
    let empty = || Secret::from(String::new());
    let edit = Edit::AddEntry {
        entry: id,
        group: version.outline.root,
        title: empty(),
        username: empty(),
        password: empty(),
        url: empty(),
        notes: empty(),
    };
    // Only tried, never kept: the time does not matter.
    let refusal = engine.edit(&version.snapshot, &[edit], 1_000_000_000).err();
    let refused = refusal.is_some_and(|refusal| Failure::from(refusal).code == Code::InvalidEdit);
    let outline = &version.outline;
    refused && entry(outline, id).is_none() && group(outline, id).is_none()
}

/// An entry that both sides have or had was there before they parted, so a
/// version that never had it is not the common one, however close it is.
pub fn plausible<E: Engine>(
    engine: &E,
    base: &Version<E::Snapshot>,
    sides: &[Version<E::Snapshot>; 2],
) -> bool {
    let had = |version: &Version<E::Snapshot>, id: Uuid| {
        entry(&version.outline, id).is_some() || deleted(engine, version, id)
    };
    let entries = sides.iter().flat_map(|side| &side.outline.entries);
    let mut missing = entries.filter(|one| entry(&base.outline, one.id).is_none());
    !missing.any(|one| sides.iter().all(|side| had(side, one.id)) && !had(base, one.id))
}

/// The parts that differ, each once.
fn parts(found: &[Difference], before: &Outline, after: &Outline) -> Vec<What> {
    let mut parts = Vec::new();
    for Difference { change, place } in found {
        let there = *change != Change::Changed;
        let part = match place {
            Place::Entry { entry, .. } if there => What::Entry(*entry),
            // Where in the recycle bin it lies does not matter.
            Place::Entry {
                entry,
                from: Some(from),
                to: Some(to),
            } if from.recycled && to.recycled => What::Rest(*entry),
            Place::Entry { entry, .. } => What::Place(*entry),
            Place::Field { entry, name } | Place::Protection { entry, name } => {
                What::Field(*entry, name.clone())
            }
            Place::Attachment { entry, name } => What::Attachment(*entry, name.clone()),
            Place::Group { group, .. } if there => What::Group(*group),
            Place::Group { group, .. } => What::GroupPlace(*group),
            Place::Metadata(item) => match (group(before, *item), group(after, *item)) {
                (Some(one), Some(two)) if one.name.expose() != two.name.expose() => {
                    What::GroupName(*item)
                }
                _ => What::Rest(*item),
            },
            Place::History { entry } => What::Rest(*entry),
            Place::Database => What::Database,
        };
        if !parts.contains(&part) {
            parts.push(part);
        }
    }
    parts
}

/// What two versions differ in.
#[derive(Clone, Default)]
pub struct Apart {
    parts: Vec<What>,
    /// How far the two are from each other. An entry that is only in one of
    /// them weighs as much as all its fields and more: otherwise a version from
    /// before the entry would seem closer than one in which it was changed.
    pub distance: usize,
}

impl Apart {
    pub fn of<E: Engine>(
        engine: &E,
        before: &Version<E::Snapshot>,
        after: &Version<E::Snapshot>,
    ) -> Result<Self> {
        let found = engine.compare(&before.snapshot, &after.snapshot)?;
        Ok(Self::new(&found, &before.outline, &after.outline))
    }

    pub fn new(found: &[Difference], before: &Outline, after: &Outline) -> Self {
        let parts = parts(found, before, after);
        let weight = |part: &What| match part {
            What::Entry(id) => {
                let there = entry(before, *id).or(entry(after, *id));
                2 + there.map_or(0, |one| one.fields.len() + one.attachments.len())
            }
            What::Group(_) => 2,
            What::Rest(_) | What::Database => 0,
            _ => 1,
        };
        Self {
            distance: parts.iter().map(weight).sum(),
            parts,
        }
    }

    /// Whether the two differ in this part. A part of an entry or a group that
    /// only one of them has differs as well.
    pub fn has(&self, part: &What) -> bool {
        let whole = match part {
            What::Field(id, _) | What::Place(id) | What::Attachment(id, _) => What::Entry(*id),
            What::GroupPlace(id) | What::GroupName(id) => What::Group(*id),
            _ => return self.parts.contains(part),
        };
        self.parts.contains(part) || self.parts.contains(&whole)
    }
}

/// The entries whose earlier values differ.
fn histories(found: &[Difference]) -> HashSet<Uuid> {
    let entry = |one: &Difference| match &one.place {
        Place::History { entry } => Some(*entry),
        _ => None,
    };
    found.iter().filter_map(entry).collect()
}

/// The database after one change, and the entries whose state from before a
/// change stays among their earlier values. The settings of the database can keep
/// none, or none as large as this one. Two empty histories are alike and prove
/// nothing. The history cannot be read, so it is tried: after two changes the
/// state between them is kept or not, and only its time tells two trials apart.
fn simulated<E: Engine>(
    engine: &E,
    base: &E::Snapshot,
    edits: &[Edit],
) -> std::result::Result<(E::Snapshot, HashSet<Uuid>), Refusal> {
    const TIME: i64 = 1_000_000_000;
    let once = engine.edit(base, edits, TIME)?;
    let other = engine.edit(base, edits, TIME + 1)?;
    let twice = [&once, &other].map(|one| engine.edit(one, edits, TIME + 2));
    let [one, two] = twice;
    let kept = histories(&engine.compare(&one?, &two?)?);
    Ok((once, kept))
}

/// The parts for which this version of another program proves that it was made
/// on top of `base`, with one change of an entry at most: that one has put the
/// state of `base`, and no other, behind the earlier values. A move proves it by
/// the group that the entry came from, which a file tells for the recycle bin
/// alone. A deletion, a name and a missing history prove nothing.
fn proven<E: Engine>(
    engine: &E,
    base: &Version<E::Snapshot>,
    version: &Version<E::Snapshot>,
    parts: &[What],
) -> Result<HashSet<What>> {
    let (old, new) = (&base.outline, &version.outline);
    let found = engine.compare(&base.snapshot, &version.snapshot)?;
    let rest = |id: Uuid| {
        let mut found = found.iter();
        found.any(|one| matches!(&one.place, Place::Metadata(item) if *item == id))
    };
    let both = |id: Uuid| Some((entry(old, id)?, entry(new, id)?));
    let mut changed = HashSet::new();
    for one in &found {
        if let Place::Field { entry, .. }
        | Place::Protection { entry, .. }
        | Place::Attachment { entry, .. }
        | Place::History { entry } = &one.place
        {
            changed.insert(*entry);
        }
    }
    let later = old.entries.iter().filter(|one| {
        let new = entry(new, one.id);
        new.is_some_and(|new| new.modified != one.modified)
    });
    changed.extend(later.map(|one| one.id));
    changed.retain(|id| both(*id).is_some());
    // The same title again: only what the change leaves in the history counts.
    let touch = |one: &EntryInfo| Edit::SetField {
        entry: one.id,
        name: "Title".into(),
        value: Secret::from(one.title.expose().to_vec()),
        protected: one.fields.iter().any(|f| f.name == "Title" && f.protected),
    };
    let touched = old.entries.iter().filter(|one| changed.contains(&one.id));
    let edits: Vec<_> = touched.map(touch).collect();
    if !edits.is_empty()
        && let Ok((once, keeps)) = simulated(engine, &base.snapshot, &edits)
        && let Ok(found) = engine.compare(&once, &version.snapshot)
    {
        let differ = histories(&found);
        changed.retain(|id| differ.contains(id) || !keeps.contains(id));
    }
    let unmarked = |id| !deleted(engine, base, id) && !deleted(engine, version, id);
    let came = engine.former_groups(&version.snapshot)?;
    let holds = |part: &&What| match part {
        What::Field(id, _) | What::Attachment(id, _) => {
            both(*id).is_some() && !changed.contains(id)
        }
        What::Place(id) => both(*id).is_some_and(|(old, new)| {
            let from = |one: &FormerGroup| one.entry == *id && one.group == old.group;
            let stayed = old.group == new.group && !rest(*id);
            !changed.contains(id) && (stayed || came.iter().any(from))
        }),
        What::Entry(id) => match (entry(old, *id), entry(new, *id)) {
            (Some(_), Some(_)) => !changed.contains(id),
            (Some(_), None) => false,
            (None, _) => unmarked(*id),
        },
        What::Group(id) if group(old, *id).is_none() => unmarked(*id),
        What::Group(id) | What::GroupPlace(id) | What::GroupName(id) => {
            group(new, *id).is_some() && !rest(*id)
        }
        What::Rest(_) | What::Database => true,
    };
    Ok(parts.iter().filter(holds).cloned().collect())
}

/// The differences that are for the owner to decide: both sides have changed them
/// since `base`, or there is no proof that only one has. `strangers` are the sides
/// that another program can have written: they have to prove that they come from
/// `base`. This program has no need to, but must not have had another value since.
/// A kept version with the value of the other program leaves a doubt as well.
/// `kept` tells what each side has different from each of them, `later` of those
/// that are later than `base`.
#[allow(clippy::too_many_arguments)]
pub fn open<E: Engine>(
    engine: &E,
    sides: &[Version<E::Snapshot>; 2],
    apart: &Apart,
    since: &[Apart; 2],
    base: &Version<E::Snapshot>,
    kept: &[[Apart; 2]],
    later: &[[Apart; 2]],
    strangers: [bool; 2],
) -> Result<HashSet<What>> {
    let mut proofs = Vec::new();
    for side in (0..2).filter(|side| strangers[*side]) {
        proofs.push(proven(engine, base, &sides[side], &apart.parts)?);
    }
    let decided = |part: &What| {
        let told = |side: usize| match (since[side].has(part), strangers[side]) {
            (true, true) => kept.iter().any(|since| !since[side].has(part)),
            (false, false) => later.iter().any(|since| since[side].has(part)),
            _ => false,
        };
        // Nobody is asked about the rest.
        matches!(part, What::Rest(_) | What::Database)
            || since[0].has(part) != since[1].has(part)
                && proofs.iter().all(|proof| proof.contains(part))
                && !told(0)
                && !told(1)
    };
    let parts = apart.parts.iter().filter(|part| !decided(part));
    Ok(parts.cloned().collect())
}

/// One difference that the owner is asked about.
struct Item {
    what: What,
    /// Which sides have changed it since the common version.
    changed: Option<[bool; 2]>,
    /// The side that is proposed: the only one that has changed it.
    offer: Option<usize>,
    /// Deleted on one side and changed on the other.
    clash: bool,
    /// With this side as the foundation nothing can be chosen.
    fixed: [bool; 2],
}

/// An attachment that is not in the new version.
struct Lost {
    side: usize,
    entry: Uuid,
    name: String,
}

/// A new version as the owner was shown it. Only that one is written.
struct Plan {
    number: u64,
    foundation: usize,
    edits: Vec<Edit>,
    lost: Vec<Lost>,
}

pub struct Choosing<E: Engine> {
    engine: E,
    sides: [Version<E::Snapshot>; 2],
    items: Vec<Item>,
    apart: Vec<What>,
    changed: Option<[bool; 2]>,
    /// The other side has nothing that the owner has to be asked about.
    old: bool,
    plan: Option<Plan>,
    plans: u64,
}

fn other(side: usize) -> usize {
    1 - side
}

impl<E: Engine> Choosing<E> {
    /// `since` tells what each side has changed since the common version, if
    /// there is one, and `open` which differences are for the owner all the same.
    pub fn new(
        engine: E,
        sides: [Version<E::Snapshot>; 2],
        apart: Apart,
        since: Option<[Apart; 2]>,
        open: &HashSet<What>,
    ) -> Self {
        let changed = since
            .as_ref()
            .filter(|_| open.is_empty())
            .map(|since| since.each_ref().map(|one| !one.parts.is_empty()));
        let since = since.map(|since| since.map(|one| HashSet::from_iter(one.parts)));
        let mut choosing = Self {
            engine,
            sides,
            items: Vec::new(),
            old: since
                .as_ref()
                .is_some_and(|since| !apart.parts.iter().any(|part| since[1].contains(part))),
            apart: apart.parts,
            changed,
            plan: None,
            plans: 0,
        };
        let items = choosing.apart.iter();
        choosing.items = items
            .filter_map(|what| choosing.item(what, since.as_ref()))
            .map(
                |item| match item.offer.is_some() && open.contains(&item.what) {
                    true => Item {
                        changed: None,
                        offer: None,
                        ..item
                    },
                    false => item,
                },
            )
            .collect();
        // Each difference is a change of side 0 alone, and no attachment is only
        // in side 1, whoever has removed it.
        choosing.old &= choosing.items.iter().all(|item| item.offer == Some(0))
            && choosing.lost(0, None).is_empty();
        choosing
    }

    fn outline(&self, side: usize) -> &Outline {
        &self.sides[side].outline
    }

    fn entry(&self, side: usize, id: Uuid) -> Option<&EntryInfo> {
        entry(self.outline(side), id)
    }

    fn group(&self, side: usize, id: Uuid) -> Option<&GroupInfo> {
        group(self.outline(side), id)
    }

    pub fn ids(&self) -> [Digest; 2] {
        [self.sides[0].id, self.sides[1].id]
    }

    /// The versions hold the same, apart from how they are encrypted.
    pub fn same(&self) -> bool {
        self.apart.is_empty()
    }

    /// Side 1 has nothing that side 0 has not had before, so there is nothing
    /// to take from it.
    pub fn old(&self) -> bool {
        self.old && !self.foreign()
    }

    /// The only side that has changed anything since the common version.
    pub fn only(&self) -> Option<usize> {
        match self.changed? {
            [true, false] => Some(0),
            [false, true] => Some(1),
            _ => None,
        }
    }

    /// Two databases have two root groups, whatever their names are.
    fn foreign(&self) -> bool {
        self.outline(0).root != self.outline(1).root
    }

    fn item(&self, what: &What, since: Option<&[HashSet<What>; 2]>) -> Option<Item> {
        let mut fixed = [false; 2];
        match what {
            What::Entry(_) | What::Place(_) | What::Field(..) | What::GroupName(_) => (),
            // No edit removes a group or moves one.
            What::Group(id) => {
                let there = |side| self.group(side, *id).is_some();
                let bin = [0, 1].map(|side| path(self.outline(side), *id).1);
                fixed = [0, 1].map(|side| there(side) || bin[other(side)]);
            }
            What::GroupPlace(_) => fixed = [true; 2],
            What::Attachment(..) | What::Rest(_) | What::Database => return None,
        }
        // A new entry on both sides has no part of its own in the common one.
        let changed = since.map(|since| {
            since.each_ref().map(|since| {
                let whole = |id: &Uuid| since.contains(&What::Entry(*id));
                since.contains(what)
                    || matches!(what, What::Field(id, _) | What::Place(id) if whole(id))
            })
        });
        let mut offer = match changed {
            Some([true, false]) => Some(0),
            Some([false, true]) => Some(1),
            _ => None,
        };
        // Whoever has deleted it did not see what the other side has changed.
        // What a side never had it has not deleted.
        let touched = |side: usize, id: Uuid, moved: bool| {
            since.is_some_and(|since| {
                since[side].iter().any(|part| match part {
                    What::Field(one, _) | What::Attachment(one, _) => *one == id,
                    What::Place(one) => moved && *one == id,
                    _ => false,
                })
            })
        };
        let gone = |side: usize| match what {
            _ if changed.is_none_or(|changed| !changed[side]) => false,
            What::Entry(id) => self.entry(side, *id).is_none(),
            What::Place(id) => self.entry(side, *id).is_some_and(|entry| entry.in_bin),
            What::Group(id) => self.group(side, *id).is_none(),
            _ => false,
        };
        // The side has put something into the group since.
        let filled = |side: usize, id: Uuid| {
            self.outline(side).entries.iter().any(|entry| {
                let put = |since: &[HashSet<What>; 2]| {
                    [What::Entry(entry.id), What::Place(entry.id)]
                        .iter()
                        .any(|what| since[side].contains(what))
                };
                entry.group == id && since.is_some_and(put)
            })
        };
        let clash = match what {
            What::Group(id) => (0..2).any(|side| gone(side) && filled(other(side), *id)),
            What::Entry(id) | What::Place(id) => [0, 1].into_iter().any(|side| {
                let moved = matches!(what, What::Entry(_));
                gone(side) && !gone(other(side)) && touched(other(side), *id, moved)
            }),
            _ => false,
        };
        if clash {
            offer = None;
        }
        Some(Item {
            what: what.clone(),
            changed,
            offer,
            clash,
            fixed,
        })
    }

    /// The attachments that a new version on this foundation does not have.
    /// `after` is that version, if it is more than the foundation itself.
    fn lost(&self, foundation: usize, after: Option<&Outline>) -> Vec<Lost> {
        let from = other(foundation);
        let lost = |side, entry, name: &String| Lost {
            side,
            entry,
            name: name.clone(),
        };
        let mut all = Vec::new();
        for one in &self.outline(from).entries {
            let known = self.entry(foundation, one.id).is_some();
            for name in &one.attachments {
                let differs = || self.apart.contains(&What::Attachment(one.id, name.clone()));
                if !known || differs() {
                    all.push(lost(from, one.id, name));
                }
            }
        }
        let gone = |id| after.is_some_and(|after| entry(after, id).is_none());
        for one in &self.outline(foundation).entries {
            if gone(one.id) {
                let names = one.attachments.iter();
                all.extend(names.map(|name| lost(foundation, one.id, name)));
            }
        }
        all
    }

    /// The side that loses least as the foundation. It is a proposal.
    fn foundation(&self) -> usize {
        let cost = |side: usize| {
            let bin = self.outline(side).groups.iter().any(|group| group.bin);
            let read_only = self.engine.read_only(&self.sides[side].snapshot);
            (read_only.is_some(), self.lost(side, None).len(), !bin)
        };
        usize::from(cost(1) < cost(0))
    }

    /// Taking this version whole would lose attachments of the other one.
    pub fn loses(&self, id: &Digest) -> bool {
        let side = self.ids().iter().position(|one| one == id);
        side.is_some_and(|side| !self.lost(side, None).is_empty())
    }

    /// An entry by its title, on the side that has it. A title that the file
    /// protects is not told.
    fn label(&self, preferred: usize, id: Uuid) -> Value {
        let sides = [preferred, other(preferred)].into_iter();
        let mut found = sides.filter_map(|side| Some((side, self.entry(side, id)?)));
        let Some((side, one)) = found.next() else {
            return Value::Null;
        };
        let covered = |field: &&pepper_vault_codec::FieldInfo| field.name == "Title";
        let covered = one.fields.iter().find(covered);
        let covered = covered.is_some_and(|field| field.protected);
        let title = (!covered).then(|| String::from_utf8_lossy(one.title.expose()).into_owned());
        let (path, bin) = path(self.outline(side), one.group);
        json!({ "id": super::desk::hex(id), "title": title, "path": path, "bin": bin })
    }

    fn lost_rows(&self, lost: &[Lost]) -> Vec<Value> {
        let row = |one: &Lost| {
            json!({
                "entry": self.label(one.side, one.entry),
                "name": one.name,
                "side": one.side,
                "both": self.entry(other(one.side), one.entry)
                    .is_some_and(|entry| entry.attachments.contains(&one.name)),
            })
        };
        lost.iter().map(row).collect()
    }

    fn there(&self, check: impl Fn(usize) -> bool) -> [bool; 2] {
        [0, 1].map(check)
    }

    fn row(&self, item: &Item) -> Result<Value> {
        let field = |side: usize, id: Uuid, name: &str| {
            let one = self.entry(side, id)?;
            one.fields.iter().find(|field| field.name == name)
        };
        let mut row = match &item.what {
            What::Entry(id) => {
                let side = usize::from(self.entry(0, *id).is_none());
                let one = self.entry(side, *id).ok_or(Code::Internal)?;
                let fields: Vec<_> = one.fields.iter().map(|field| &field.name).collect();
                json!({
                    "kind": "entry",
                    "entry": self.label(side, *id),
                    "there": self.there(|side| self.entry(side, *id).is_some()),
                    "fields": fields,
                    "attachments": one.attachments,
                })
            }
            What::Place(id) => {
                let place = |side: usize| {
                    let one = self.entry(side, *id)?;
                    Some(place(self.outline(side), one.group))
                };
                json!({
                    "kind": "place",
                    "entry": self.label(0, *id),
                    "places": [place(0), place(1)],
                })
            }
            What::Field(id, name) => {
                let there = self.there(|side| field(side, *id, name).is_some());
                // With the same value only the protection differs.
                let same = there == [true; 2]
                    && self.read(0, *id, name)?.expose() == self.read(1, *id, name)?.expose();
                json!({
                    "kind": if same { "protection" } else { "field" },
                    "entry": self.label(0, *id),
                    "name": name,
                    "there": there,
                    "protected": self.there(|side| field(side, *id, name).is_some_and(|field| field.protected)),
                })
            }
            What::Group(id) | What::GroupPlace(id) | What::GroupName(id) => {
                let one = |side: usize| self.group(side, *id);
                let kind = match &item.what {
                    What::Group(_) => "group",
                    What::GroupPlace(_) => "group_place",
                    _ => "group_name",
                };
                let name =
                    |group: &GroupInfo| String::from_utf8_lossy(group.name.expose()).into_owned();
                let above = |side: usize| {
                    let parent = one(side)?.parent?;
                    Some(place(self.outline(side), parent))
                };
                json!({
                    "kind": kind,
                    "names": [one(0).map(name), one(1).map(name)],
                    "there": self.there(|side| one(side).is_some()),
                    "places": [above(0), above(1)],
                })
            }
            _ => return Err(Code::Internal.into()),
        };
        row["changed"] = json!(item.changed);
        row["offer"] = json!(item.offer);
        row["clash"] = json!(item.clash);
        row["fixed"] = json!(item.fixed);
        Ok(row)
    }

    /// Everything about the two versions but their values.
    pub fn look(&self) -> Result<Value> {
        if self.foreign() {
            return Ok(json!({ "foreign": true }));
        }
        let rows: Result<Vec<_>> = self.items.iter().map(|item| self.row(item)).collect();
        // Of an entry or a group whose other parts are listed, this is no news.
        let listed = |id: Uuid| {
            self.apart.iter().any(|what| match what {
                What::Entry(one) | What::Place(one) | What::Group(one) => *one == id,
                What::Field(one, _) | What::Attachment(one, _) => *one == id,
                What::GroupPlace(one) | What::GroupName(one) => *one == id,
                What::Rest(_) | What::Database => false,
            })
        };
        let (mut entries, mut groups, mut attachments) = (Vec::new(), Vec::new(), Vec::new());
        for what in &self.apart {
            match what {
                What::Rest(id) if listed(*id) => (),
                What::Rest(id) if self.entry(0, *id).is_some() => {
                    entries.push(self.label(0, *id));
                }
                What::Rest(id) => {
                    let one = self.group(0, *id).filter(|group| group.parent.is_some());
                    let name = one.map(|group| String::from_utf8_lossy(group.name.expose()));
                    groups.extend(name.map(|name| name.into_owned()));
                }
                What::Attachment(id, name) => {
                    let has = |side| {
                        let one = self.entry(side, *id);
                        one.is_some_and(|entry| entry.attachments.contains(name))
                    };
                    attachments.push(json!({
                        "entry": self.label(0, *id),
                        "name": name,
                        "there": self.there(has),
                    }));
                }
                _ => (),
            }
        }
        let read_only = self.there(|side| {
            let cause = self.engine.read_only(&self.sides[side].snapshot);
            cause.is_some()
        });
        let loses = [0, 1].map(|side| self.lost_rows(&self.lost(side, None)));
        Ok(json!({
            "foreign": false,
            "same": self.same(),
            "old": self.old(),
            "changed": self.changed,
            "only": self.only(),
            "foundation": self.foundation(),
            "read_only": read_only,
            "items": rows?,
            "attachments": attachments,
            "entries": entries,
            "groups": groups,
            "loses": loses,
        }))
    }

    fn read(&self, side: usize, entry: Uuid, field: &str) -> Result<Secret> {
        let version = self.sides.get(side).ok_or(Code::Internal)?;
        Ok(self.engine.read(&version.snapshot, entry, field)?)
    }

    /// One value after Show.
    pub fn reveal(&self, side: usize, entry: Uuid, field: &str) -> Result<Value> {
        let value = self.read(side, entry, field)?;
        Ok(json!(String::from_utf8_lossy(value.expose())))
    }

    /// Try the answers in memory and tell what comes of them. An answer is the
    /// side that is taken. Where nothing can be chosen there is none.
    pub fn plan(
        &mut self,
        foundation: usize,
        answers: &[Option<usize>],
        now: i64,
    ) -> Result<Value> {
        self.plan = None;
        if self.foreign() || foundation > 1 || answers.len() != self.items.len() {
            return Err(Code::Internal.into());
        }
        let mut taken = Vec::new();
        for (item, answer) in self.items.iter().zip(answers) {
            taken.push(match answer {
                _ if item.fixed[foundation] => foundation,
                Some(side @ (0 | 1)) => *side,
                _ => return Err(Code::ChoiceOpen.into()),
            });
        }
        let snapshot = &self.sides[foundation].snapshot;
        let mut fresh = false;
        let (made, after) = loop {
            let mut made = Building::new(self, foundation, &taken, fresh);
            made.build()?;
            let Building { edits, ids, .. } = made;
            if edits.is_empty() {
                break ((edits, ids), None);
            }
            match self.engine.edit(snapshot, &edits, now) {
                Ok(after) => break ((edits, ids), Some(after)),
                // A deletion mark can hold an identity. Then the copy of the
                // entry gets a new one.
                Err(refusal)
                    if !fresh
                        && !ids.is_empty()
                        && Failure::from(refusal).code == Code::InvalidEdit =>
                {
                    fresh = true;
                }
                Err(refusal) => return Err(refusal.into()),
            }
        };
        let (edits, ids) = made;
        let made = after.map(|after| Ok::<_, Failure>((self.engine.outline(&after)?, after)));
        let made = made.transpose()?;
        let outline = made
            .as_ref()
            .map_or(self.outline(foundation), |made| &made.0);
        let snapshot = made.as_ref().map_or(snapshot, |made| &made.1);
        let mut rows = Vec::new();
        for (item, side) in self.items.iter().zip(&taken) {
            rows.push(self.held(item, *side, outline, snapshot, &ids)?);
        }
        let lost = self.lost(foundation, made.as_ref().map(|made| &made.0));
        let answer = json!({
            "plan": self.plans + 1,
            "foundation": foundation,
            "taken": taken,
            "places": rows,
            // Without its earlier versions, its icon and so on.
            "copied": ids.keys().any(|id| self.entry(other(foundation), *id).is_some()),
            "lost": self.lost_rows(&lost),
        });
        self.plans += 1;
        self.plan = Some(Plan {
            number: self.plans,
            foundation,
            edits,
            lost,
        });
        Ok(answer)
    }

    /// The new version has what the answer has promised. Tells where an entry
    /// lies now, if the item is about that.
    fn held(
        &self,
        item: &Item,
        side: usize,
        outline: &Outline,
        snapshot: &E::Snapshot,
        ids: &HashMap<Uuid, Uuid>,
    ) -> Result<Value> {
        let wrong = |what: &str| Failure::new(Code::CheckFailed, format!("the choice: {what}"));
        let now = |id: &Uuid| entry(outline, *ids.get(id).unwrap_or(id));
        match &item.what {
            What::Entry(id) => {
                let Some(wanted) = self.entry(side, *id) else {
                    // It can lie in the recycle bin now.
                    let left = now(id);
                    return match left {
                        Some(left) if !left.in_bin => Err(wrong("an entry is still there")),
                        left => {
                            Ok(left.map_or(Value::Null, |_| json!({ "path": [], "bin": true })))
                        }
                    };
                };
                let found = now(id).ok_or_else(|| wrong("an entry is missing"))?;
                for field in &wanted.fields {
                    self.equal(side, *id, &field.name, found, snapshot)?;
                }
                match found.fields.len() == wanted.fields.len() {
                    true => Ok(place(outline, found.group)),
                    false => Err(wrong("an entry has another field")),
                }
            }
            What::Place(id) => {
                let wanted = self.entry(side, *id).ok_or(Code::Internal)?;
                match now(id) {
                    Some(found) if found.in_bin == wanted.in_bin => Ok(place(outline, found.group)),
                    // The database keeps no bin: it would be gone for good.
                    None if wanted.in_bin => Err(Code::NoRecycleBin.into()),
                    _ => Err(wrong("an entry lies elsewhere")),
                }
            }
            What::Field(id, name) => {
                // An entry that is deleted for good has no fields.
                let Some(found) = now(id) else {
                    return Ok(Value::Null);
                };
                match self.read(side, *id, name) {
                    Ok(_) => self.equal(side, *id, name, found, snapshot)?,
                    Err(_) if found.fields.iter().any(|field| field.name == *name) => {
                        return Err(wrong("a field is still there"));
                    }
                    Err(_) => (),
                }
                Ok(Value::Null)
            }
            _ => Ok(Value::Null),
        }
    }

    fn equal(
        &self,
        side: usize,
        id: Uuid,
        name: &str,
        found: &EntryInfo,
        snapshot: &E::Snapshot,
    ) -> Result<()> {
        let wanted = self.read(side, id, name)?;
        let value = self.engine.read(snapshot, found.id, name)?;
        let flag = |entry: &EntryInfo| {
            let mut fields = entry.fields.iter();
            fields
                .find(|field| field.name == name)
                .map(|field| field.protected)
        };
        let flags = self.entry(side, id).and_then(flag) == flag(found);
        match flags && wanted.expose() == value.expose() {
            true => Ok(()),
            false => Err(Failure::new(Code::CheckFailed, "the choice: another value")),
        }
    }

    /// The foundation and the edits of the plan that the owner has confirmed,
    /// with a yes to every attachment that is lost by it.
    pub fn confirmed(&self, number: u64, drops: &[usize]) -> Result<(usize, &[Edit])> {
        let plan = self.plan.as_ref().filter(|plan| plan.number == number);
        let plan = plan.ok_or(Code::ChoiceOpen)?;
        match (0..plan.lost.len()).all(|at| drops.contains(&at)) {
            true => Ok((plan.foundation, &plan.edits)),
            false => Err(Code::ChoiceAttachment.into()),
        }
    }
}

/// The edits that turn the foundation into the new version.
struct Building<'a, E: Engine> {
    choosing: &'a Choosing<E>,
    foundation: usize,
    taken: &'a [usize],
    /// Give what the foundation has deleted for good a new identity.
    fresh: bool,
    edits: Vec<Edit>,
    /// The identity in the new version of what was added, by its own one.
    ids: HashMap<Uuid, Uuid>,
}

impl<'a, E: Engine> Building<'a, E> {
    fn new(choosing: &'a Choosing<E>, foundation: usize, taken: &'a [usize], fresh: bool) -> Self {
        Self {
            choosing,
            foundation,
            taken,
            fresh,
            edits: Vec::new(),
            ids: HashMap::new(),
        }
    }

    fn from(&self) -> usize {
        other(self.foundation)
    }

    /// The items that are taken from the other side.
    fn brought(&self) -> impl Iterator<Item = &'a What> + use<'a, E> {
        let from = self.from();
        let items = self.choosing.items.iter().zip(self.taken);
        items.filter_map(move |(item, side)| (*side == from).then_some(&item.what))
    }

    fn identity(&mut self, id: Uuid, fresh: bool) -> Result<Uuid> {
        let into = &self.choosing.sides[self.foundation];
        let new = match fresh || self.fresh && deleted(&self.choosing.engine, into, id) {
            true => super::desk::random()?,
            false => id,
        };
        self.ids.insert(id, new);
        Ok(new)
    }

    /// The recycle bin of the foundation.
    fn bin(&self) -> Result<Uuid> {
        let mut groups = self.choosing.outline(self.foundation).groups.iter();
        let bin = groups.find(|group| group.bin).map(|group| group.id);
        bin.ok_or(Code::NoRecycleBin.into())
    }

    /// The group in the new version for a live group of the other side. One
    /// that the owner does not take leaves what it holds to the group above.
    fn target(&mut self, id: Uuid) -> Result<Uuid> {
        if let Some(done) = self.ids.get(&id) {
            return Ok(*done);
        }
        let choosing = self.choosing;
        let wanted = choosing.group(self.from(), id).ok_or(Code::Internal)?;
        let Some(parent) = wanted.parent else {
            return Ok(choosing.outline(self.foundation).root);
        };
        let known = choosing.group(self.foundation, id).is_some();
        if known && !path(choosing.outline(self.foundation), id).1 {
            return Ok(id);
        }
        let above = self.target(parent)?;
        // In the foundation it lies in the bin: what is live needs another one.
        let taken = known || self.brought().any(|what| *what == What::Group(id));
        if !taken || wanted.name.expose().is_empty() {
            return Ok(above);
        }
        let group = self.identity(id, known)?;
        self.edits.push(Edit::AddGroup {
            group,
            parent: above,
            name: wanted.name.expose().to_vec().into(),
        });
        Ok(group)
    }

    fn build(&mut self) -> Result<()> {
        let (choosing, from) = (self.choosing, self.from());
        let brought: Vec<_> = self.brought().collect();
        for what in &brought {
            match what {
                What::Group(id) => {
                    self.target(*id)?;
                }
                What::GroupName(id) => {
                    let named = choosing.group(from, *id).ok_or(Code::Internal)?;
                    self.edits.push(Edit::RenameGroup {
                        group: *id,
                        name: named.name.expose().to_vec().into(),
                    });
                }
                _ => (),
            }
        }
        // Values before moves: an entry can leave for good.
        for what in &brought {
            if let What::Field(entry, name) = what {
                self.edits.push(match choosing.read(from, *entry, name) {
                    Ok(value) => self.set(*entry, *entry, name, value)?,
                    Err(_) => Edit::RemoveField {
                        entry: *entry,
                        name: name.clone(),
                    },
                });
            }
        }
        for what in &brought {
            match what {
                What::Place(id) => {
                    let wanted = choosing.entry(from, *id).ok_or(Code::Internal)?;
                    let entry = *id;
                    let edit = match wanted.in_bin {
                        true => Edit::RemoveEntry { entry },
                        false => Edit::MoveEntry {
                            entry,
                            group: self.target(wanted.group)?,
                        },
                    };
                    self.edits.push(edit);
                }
                What::Entry(id) => match choosing.entry(from, *id) {
                    Some(wanted) => self.add(wanted)?,
                    None => self.edits.push(Edit::RemoveEntry { entry: *id }),
                },
                _ => (),
            }
        }
        Ok(())
    }

    fn set(&self, source: Uuid, entry: Uuid, name: &str, value: Secret) -> Result<Edit> {
        let one = self.choosing.entry(self.from(), source);
        let mut fields = one.into_iter().flat_map(|entry| &entry.fields);
        let field = fields.find(|field| field.name == name);
        Ok(Edit::SetField {
            entry,
            name: name.to_owned(),
            value,
            protected: field.ok_or(Code::Internal)?.protected,
        })
    }

    /// An entry that only the other side has, with every field that it has
    /// there and no other.
    fn add(&mut self, wanted: &EntryInfo) -> Result<()> {
        let group = match wanted.in_bin {
            true => self.bin()?,
            false => self.target(wanted.group)?,
        };
        let entry = self.identity(wanted.id, false)?;
        let empty = || Secret::from(String::new());
        self.edits.push(Edit::AddEntry {
            entry,
            group,
            title: empty(),
            username: empty(),
            password: empty(),
            url: empty(),
            notes: empty(),
        });
        for field in &wanted.fields {
            let value = self.choosing.read(self.from(), wanted.id, &field.name)?;
            let edit = self.set(wanted.id, entry, &field.name, value)?;
            self.edits.push(edit);
        }
        for name in ["Title", "UserName", "Password", "URL", "Notes"] {
            if !wanted.fields.iter().any(|field| field.name == name) {
                self.edits.push(Edit::RemoveField {
                    entry,
                    name: name.into(),
                });
            }
        }
        Ok(())
    }
}
