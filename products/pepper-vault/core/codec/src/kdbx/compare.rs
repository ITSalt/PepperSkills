//! What differs between two databases, by place and never by value.
//!
//! One rule: an empty list means that nothing in the two documents differs,
//! apart from what README.md names as left out. So every part of a document
//! is compared for itself, and what has no place of its own is `Metadata` of
//! its group or entry or `Database`. No difference hides another one: where
//! two things can change at one place, each is looked at whether or not the
//! other has changed, and where several items share a name, each is matched
//! as a whole before its parts are looked at.
use super::shape::{bin, own};
use super::view::{
    Child, NIL, Node, Rest, Slot, Source, Stamp, Stamps, kept, saved_entry, saved_group, size,
};
use crate::{Change, Difference, Parent, Place, Reason, Refusal, Uuid};
use pepper_vault_kdbx_reader::{Document, Element};
use std::collections::{BTreeMap, BTreeSet, HashSet};

/// A group or an entry: the group that holds it, and where it is.
struct Item<'a> {
    parent: Option<Parent>,
    element: &'a Element,
    /// The number of the element in the document, if elements are numbered.
    number: u32,
    /// For a group: the settings name it as the recycle bin, by the very
    /// text of its identity. For an entry: it lies directly in that group.
    bin: bool,
}

type Items<'a> = BTreeMap<[u8; 16], Item<'a>>;

/// One document: where its groups and entries are.
struct Side<'a> {
    source: Source<'a>,
    groups: Items<'a>,
    entries: Items<'a>,
    /// The recycle bin as the settings spell it.
    named: Option<&'a str>,
    /// How many groups have exactly that identity.
    bins: usize,
    /// The recycle bin by its identity, however it is spelled.
    recycle: Option<Uuid>,
}

/// `open` has found one identity in every group and entry, and no identity
/// twice. Where that does not hold the comparison stops: a shorter list
/// would hide a difference.
fn broken() -> Refusal {
    Refusal::new(
        Reason::Failed,
        "a group or an entry has no identity of its own",
    )
}

impl<'a> Side<'a> {
    fn of(document: &'a Document, stamps: &'a Stamps) -> Result<Self, Refusal> {
        let file = &document.root;
        let named = file
            .child("Meta")
            .and_then(|meta| meta.child("RecycleBinUUID"));
        let mut side = Self {
            source: Source::of(document, stamps),
            groups: Items::new(),
            entries: Items::new(),
            named: named.and_then(kept).filter(|named| *named != NIL),
            bins: 0,
            recycle: bin(file),
        };
        // Elements are numbered in the order of their start tags.
        let mut number = 1;
        for part in &file.children {
            if part.name != "Root" {
                number += side.count(part);
                continue;
            }
            number += 1;
            for child in &part.children {
                match child.name.as_str() {
                    "Group" => side.group(child, None, &mut number)?,
                    _ => number += side.count(child),
                }
            }
        }
        Ok(side)
    }

    /// The elements of a part that is not walked, if they are numbered.
    fn count(&self, element: &Element) -> u32 {
        match self.source.numbered() {
            true => size(element),
            false => 0,
        }
    }

    fn group(
        &mut self,
        element: &'a Element,
        parent: Option<Parent>,
        number: &mut u32,
    ) -> Result<(), Refusal> {
        let group = own(element).map_err(|_| broken())?;
        let named = self.named.is_some() && element.child("UUID").and_then(kept) == self.named;
        self.bins += usize::from(named);
        let item = Item {
            parent,
            element,
            number: *number,
            bin: named,
        };
        if self.groups.insert(group.0, item).is_some() {
            return Err(broken());
        }
        *number += 1;
        let recycled = Some(group) == self.recycle || parent.is_some_and(|parent| parent.recycled);
        let inside = Some(Parent { group, recycled });
        for child in &element.children {
            match child.name.as_str() {
                "Group" => self.group(child, inside, number)?,
                "Entry" => {
                    let entry = own(child).map_err(|_| broken())?;
                    let item = Item {
                        parent: inside,
                        element: child,
                        number: *number,
                        bin: named,
                    };
                    if self.entries.insert(entry.0, item).is_some() {
                        return Err(broken());
                    }
                    *number += self.count(child);
                }
                _ => *number += self.count(child),
            }
        }
        Ok(())
    }

    /// Whether a save keeps the recycle bin: the settings name none, or
    /// exactly one group.
    fn savable(&self) -> bool {
        self.bins == usize::from(self.named.is_some())
    }

    /// A group without what it holds. `foretold` gives it as a save would
    /// write it.
    fn group_part(&self, item: &Item<'a>, foretold: bool) -> Node<'a> {
        let mut node = self.source.group(item.element, item.number);
        if foretold {
            saved_group(&mut node, item.bin);
        }
        node
    }

    fn entry_part(&self, item: &Item<'a>, foretold: bool) -> Node<'a> {
        let mut node = self.source.entry(item.element, item.number);
        if foretold {
            saved_entry(&mut node, item.bin);
        }
        node
    }

    fn rest(&self) -> Rest<'a> {
        self.source.rest()
    }
}

/// A node without its children.
fn shallow(before: &Node<'_>, after: &Node<'_>) -> bool {
    before.attributes == after.attributes
        && before.content == after.content
        && before.text == after.text
        && before.tail == after.tail
        && before.marks == after.marks
}

/// What a field or an attachment has apart from the places of its own: a
/// field without its value and whether it is protected, an attachment
/// without its content. The flags of an attachment and every other
/// attribute stay, an unknown value of `Protected` too.
fn frame<'a>(item: &Node<'a>, field: bool) -> Node<'a> {
    let mut frame = item.clone();
    if let Some(value) = frame.child_mut("Value") {
        if field {
            value.text = None;
            value.attributes.retain(|pair| *pair != PROTECTED);
        } else {
            value.content = value.content.map(|(flags, _)| (flags, Stamp::NONE));
        }
    }
    frame
}

/// The one spelling that the reader decrypts a value for.
const PROTECTED: (&str, &str) = ("Protected", "True");

/// The value of a field: absent, empty or text.
fn value<'s>(field: &'s Node<'_>) -> Option<Option<&'s str>> {
    field.child("Value").map(Node::text)
}

fn protected(field: &Node<'_>) -> bool {
    let value = field.child("Value");
    value.is_some_and(|value| value.attributes.contains(&PROTECTED))
}

/// The content of an attachment.
fn content<'a>(attachment: &Node<'a>) -> Option<&'a Stamp> {
    Some(attachment.child("Value")?.content?.1)
}

/// Two lists of items, matched by what `key` says of each: how many pairs
/// have the same, and the items on either side that are left without one.
fn matched<'s, T, K: Ord>(
    mut old: Vec<&'s T>,
    mut new: Vec<&'s T>,
    key: impl Fn(&'s T) -> K,
) -> (usize, Vec<&'s T>, Vec<&'s T>) {
    use std::cmp::Ordering::{Equal, Greater, Less};
    old.sort_by_cached_key(|item| key(item));
    new.sort_by_cached_key(|item| key(item));
    let (mut pairs, mut left, mut right) = (0, Vec::new(), Vec::new());
    let (mut before, mut after) = (old.into_iter().peekable(), new.into_iter().peekable());
    loop {
        let order = match (before.peek(), after.peek()) {
            (Some(old), Some(new)) => key(old).cmp(&key(new)),
            (Some(_), None) => Less,
            (None, Some(_)) => Greater,
            (None, None) => return (pairs, left, right),
        };
        match order {
            Less => left.extend(before.next()),
            Greater => right.extend(after.next()),
            Equal => {
                pairs += 1;
                before.next();
                after.next();
            }
        }
    }
}

fn frames<'a>(copies: &[&Node<'a>]) -> Vec<Node<'a>> {
    let mut frames: Vec<_> = copies.iter().map(|copy| frame(copy, false)).collect();
    frames.sort_unstable();
    frames
}

/// What changed among the attachments of one name: whether a content, and
/// whether anything else.
///
/// Each attachment is one item: its content, its flags and the rest of it
/// stay together. Those that are the same in everything on both sides are
/// taken out first. Of the others, those with the same content are paired,
/// and such a pair differs in something else. What is still left has no
/// content in common: a content came, went or was replaced, and the rest of
/// these is compared among themselves. So a content that is replaced never
/// hides what changed at an attachment that stayed.
fn attachments(old: &[Child<'_>], new: &[Child<'_>]) -> (bool, bool) {
    let old: Vec<_> = old.iter().map(|(_, copy)| copy).collect();
    let new: Vec<_> = new.iter().map(|(_, copy)| copy).collect();
    let (_, old, new) = matched(old, new, |copy| copy);
    let (kept, old, new) = matched(old, new, content);
    let replaced = !old.is_empty() || !new.is_empty();
    (replaced, kept > 0 || frames(&old) != frames(&new))
}

fn name<'a>((label, _): &Child<'a>) -> Option<&'a str> {
    match label.slot {
        Slot::Key(key, _) => key,
        Slot::Index(_) => None,
    }
}

/// Take from the front of a sorted list the children that go by this key.
fn run<'s, 'a>(list: &mut &'s [Child<'a>], key: Option<&str>) -> &'s [Child<'a>] {
    let length = list.partition_point(|child| name(child) == key);
    let (run, rest) = list.split_at(length);
    *list = rest;
    run
}

/// Two lists of children that go by a key, each sorted: for every key on
/// either side those that have it before and after. One pass over both, so
/// the time does not grow by the square of their number.
fn joined<'s, 'a>(
    before: &'s [Child<'a>],
    after: &'s [Child<'a>],
) -> Vec<(Option<&'a str>, &'s [Child<'a>], &'s [Child<'a>])> {
    let mut all = Vec::new();
    let (mut old, mut new) = (before, after);
    loop {
        let key = match (old.first().map(name), new.first().map(name)) {
            (Some(old), Some(new)) => old.min(new),
            (Some(only), None) | (None, Some(only)) => only,
            (None, None) => return all,
        };
        all.push((key, run(&mut old, key), run(&mut new, key)));
    }
}

/// Those of a list that the other list has too, in their order.
fn shared<'a>(order: &[Option<&'a str>], other: &[Option<&str>]) -> Vec<Option<&'a str>> {
    let other: HashSet<_> = other.iter().copied().collect();
    let shared = order.iter().copied();
    shared.filter(|name| other.contains(name)).collect()
}

/// Whether those that both lists have stand in another order.
fn reordered(before: &[Option<&str>], after: &[Option<&str>]) -> bool {
    shared(before, after) != shared(after, before)
}

/// The children of an entry that have no place of their own: all but its
/// fields, its attachments and its earlier versions.
fn rest<'s, 'a>(entry: &'s Node<'a>) -> impl Iterator<Item = &'s Child<'a>> {
    let apart = |(label, _): &&Child<'a>| match label.name {
        "String" | "Binary" => matches!(label.slot, Slot::Key(..)),
        other => other == "History",
    };
    entry.children.iter().filter(move |child| !apart(child))
}

struct Found {
    list: Vec<Difference>,
}

impl Found {
    fn add(&mut self, change: Change, place: Place) {
        self.list.push(Difference { change, place });
    }

    /// The parts of an entry that is there on both sides.
    fn entry(&mut self, entry: Uuid, before: &Node<'_>, after: &Node<'_>) {
        let owned = |name: Option<&str>| name.unwrap_or_default().to_owned();
        let mut metadata = !shallow(before, after);

        for (name, old, new) in joined(before.keyed("String"), after.keyed("String")) {
            let name = owned(name);
            let place = Place::Field {
                entry,
                name: name.clone(),
            };
            match (old, new) {
                ([], _) => self.add(Change::Added, place),
                (_, []) => self.add(Change::Removed, place),
                ([(_, old)], [(_, new)]) => {
                    // Each for itself: the value, the protection, the rest.
                    if value(old) != value(new) {
                        self.add(Change::Changed, place);
                    }
                    if protected(old) != protected(new) {
                        self.add(Change::Changed, Place::Protection { entry, name });
                    }
                    metadata |= frame(old, true) != frame(new, true);
                }
                // `open` lets through one field of a name at most. More of
                // them cannot be told apart, so any difference is one of
                // the field.
                _ if old != new => self.add(Change::Changed, place),
                _ => {}
            }
        }

        for (name, old, new) in joined(before.keyed("Binary"), after.keyed("Binary")) {
            let place = Place::Attachment {
                entry,
                name: owned(name),
            };
            match (old, new) {
                ([], _) => self.add(Change::Added, place),
                (_, []) => self.add(Change::Removed, place),
                _ => {
                    let (content, other) = attachments(old, new);
                    if content {
                        self.add(Change::Changed, place);
                    }
                    metadata |= other;
                }
            }
        }

        if before.named("History") != after.named("History") {
            self.add(Change::Changed, Place::History { entry });
        }

        // The order of the fields that both sides have. A field that was
        // added or removed is listed for itself.
        metadata |= reordered(&before.order, &after.order);
        metadata |= !rest(before).eq(rest(after));
        if metadata {
            self.add(Change::Changed, Place::Metadata(entry));
        }
    }

    fn compare(&mut self, before: &Side<'_>, after: &Side<'_>, foretold: [bool; 2]) {
        let groups: BTreeSet<_> = before.groups.keys().chain(after.groups.keys()).collect();
        for group in groups {
            let (from, to) = (before.groups.get(group), after.groups.get(group));
            let group = Uuid(*group);
            let place = |from: Option<&Item<'_>>, to: Option<&Item<'_>>| Place::Group {
                group,
                from: from.and_then(|item| item.parent),
                to: to.and_then(|item| item.parent),
            };
            match (from, to) {
                (Some(from), Some(to)) => {
                    if from.parent != to.parent {
                        self.add(Change::Changed, place(Some(from), Some(to)));
                    }
                    // Without the groups and entries in it, so their order
                    // in the group is not compared: the contract says that
                    // it is no difference.
                    let old = before.group_part(from, foretold[0]);
                    if old != after.group_part(to, foretold[1]) {
                        self.add(Change::Changed, Place::Metadata(group));
                    }
                }
                (None, to) => self.add(Change::Added, place(None, to)),
                (from, None) => self.add(Change::Removed, place(from, None)),
            }
        }

        let entries: BTreeSet<_> = before.entries.keys().chain(after.entries.keys()).collect();
        for entry in entries {
            let (from, to) = (before.entries.get(entry), after.entries.get(entry));
            let entry = Uuid(*entry);
            let place = |from: Option<&Item<'_>>, to: Option<&Item<'_>>| Place::Entry {
                entry,
                from: from.and_then(|item| item.parent),
                to: to.and_then(|item| item.parent),
            };
            match (from, to) {
                (Some(from), Some(to)) => {
                    if from.parent != to.parent {
                        self.add(Change::Changed, place(Some(from), Some(to)));
                    }
                    // One entry at a time: its views are dropped before the
                    // next one is made.
                    let old = before.entry_part(from, foretold[0]);
                    self.entry(entry, &old, &after.entry_part(to, foretold[1]));
                }
                (None, to) => self.add(Change::Added, place(None, to)),
                (from, None) => self.add(Change::Removed, place(from, None)),
            }
        }

        if before.rest() != after.rest() {
            self.add(Change::Changed, Place::Database);
        }
    }
}

/// Both documents as a save writes them, so that defaults which a save only
/// spells out are no differences. If a save would damage either, both are
/// compared as they are.
pub(super) fn compare(before: &Document, after: &Document) -> Result<Vec<Difference>, Refusal> {
    let stamps = (Stamps::of(before), Stamps::of(after));
    let (old, new) = (Side::of(before, &stamps.0)?, Side::of(after, &stamps.1)?);
    let foretold = old.savable() && new.savable();
    let mut found = Found { list: Vec::new() };
    found.compare(&old, &new, [foretold; 2]);
    Ok(found.list)
}

/// Whether the rest of two files, what is no group and no entry, differs in
/// nothing but the deletion marks. Those are for the caller to judge.
pub(super) fn rest_but_marks(before: &Document, after: &Document) -> bool {
    let stamps = (Stamps::of(before), Stamps::of(after));
    let (old, new) = (Source::of(before, &stamps.0), Source::of(after, &stamps.1));
    old.rest().unmarked() == new.rest().unmarked()
}

/// Whether a trial save kept a document: what the own reader read back,
/// `saved`, is what a save is foretold to make of `source`, or is `source`
/// as it is. The version of the file is the caller's to check.
///
/// Refuses with `recycle-bin` if the settings of the source name a recycle
/// bin that is not there or is there twice. A saved document without one
/// identity for each group and entry is not the source.
pub(super) fn kept_by_save(source: &Document, saved: &Document) -> Result<bool, &'static str> {
    let stamps = (Stamps::of(source), Stamps::of(saved));
    // `open` has checked the source, so this cannot fail for it.
    let old = Side::of(source, &stamps.0).map_err(|_| "open")?;
    if !old.savable() {
        return Err("recycle-bin");
    }
    let Ok(new) = Side::of(saved, &stamps.1) else {
        return Ok(false);
    };
    let same = |foretold: bool| {
        let mut found = Found { list: Vec::new() };
        found.compare(&old, &new, [foretold, false]);
        found.list.is_empty()
    };
    Ok(same(true) || (saved.version == source.version && same(false)))
}
