//! What differs between two databases, by place and never by value.
use super::shape::{bin, identity};
use super::view::{Label, Node, Slot, View, as_saved, first, view};
use crate::{Change, Difference, Parent, Place, Reason, Refusal, Uuid};
use pepper_vault_kdbx_reader::Document;
use std::collections::{BTreeMap, BTreeSet, HashSet};

/// A group or an entry: the group that holds it, and its content.
struct Item<'v, 'a> {
    parent: Option<Parent>,
    node: &'v Node<'a>,
}

type Items<'v, 'a> = BTreeMap<[u8; 16], Item<'v, 'a>>;

#[derive(Default)]
struct Index<'v, 'a> {
    groups: Items<'v, 'a>,
    entries: Items<'v, 'a>,
}

impl<'v, 'a> Index<'v, 'a> {
    /// `open` has found one identity in every group and entry. Without one
    /// the comparison stops: a shorter list would hide a difference.
    fn identity(node: &Node<'_>) -> Result<Uuid, Refusal> {
        let broken = Refusal::new(Reason::Failed, "a group or an entry lost its identity");
        node.text_of("UUID").and_then(identity).ok_or(broken)
    }

    fn group(
        &mut self,
        node: &'v Node<'a>,
        parent: Option<Parent>,
        bin: Option<Uuid>,
    ) -> Result<(), Refusal> {
        let group = Self::identity(node)?;
        self.groups.insert(group.0, Item { parent, node });
        let recycled = Some(group) == bin || parent.is_some_and(|parent| parent.recycled);
        let inside = Some(Parent { group, recycled });
        for (_, entry) in node.keyed("Entry") {
            let item = Item {
                parent: inside,
                node: entry,
            };
            self.entries.insert(Self::identity(entry)?.0, item);
        }
        node.keyed("Group")
            .try_for_each(|(_, child)| self.group(child, inside, bin))
    }

    fn of(view: &'v View<'a>, bin: Option<Uuid>) -> Result<Self, Refusal> {
        let mut index = Self::default();
        let groups = view
            .root
            .child("Root")
            .into_iter()
            .flat_map(|root| root.keyed("Group"));
        for (_, group) in groups {
            index.group(group, None, bin)?;
        }
        Ok(index)
    }
}

/// A node without its children.
fn shallow(before: &Node<'_>, after: &Node<'_>) -> bool {
    before.attributes == after.attributes
        && before.content == after.content
        && before.text == after.text
        && before.tail == after.tail
}

/// The children that `apart` does not take out.
fn rest(before: &Node<'_>, after: &Node<'_>, apart: impl Fn(&Label<'_>) -> bool) -> bool {
    let old = before.children.iter().filter(|(label, _)| !apart(label));
    let new = after.children.iter().filter(|(label, _)| !apart(label));
    old.eq(new)
}

fn keyed(label: &Label<'_>, name: &str) -> bool {
    label.name == name && matches!(label.slot, Slot::Key(..))
}

fn member(label: &Label<'_>) -> bool {
    keyed(label, "Group") || keyed(label, "Entry")
}

/// Everything of the file that is not a group or an entry.
fn database(before: &View<'_>, after: &View<'_>) -> bool {
    let roots = match (before.root.child("Root"), after.root.child("Root")) {
        (Some(before), Some(after)) => {
            shallow(before, after) && before.order == after.order && rest(before, after, member)
        }
        (before, after) => before.is_none() && after.is_none(),
    };
    roots
        && before.public == after.public
        && before.outer == after.outer
        && before.inner == after.inner
        && before.name == after.name
        && shallow(&before.root, &after.root)
        && before.root.order == after.root.order
        && rest(&before.root, &after.root, |label| *label == first("Root"))
}

/// A field without its value and its protection.
fn frame<'a>(field: &Node<'a>) -> Node<'a> {
    let mut frame = field.clone();
    if let Some(value) = frame.children.get_mut(&first("Value")) {
        value.text = None;
        value.attributes.retain(|(name, _)| *name != "Protected");
    }
    frame
}

/// The value of a field: absent, empty or text.
fn value<'s>(field: &'s Node<'_>) -> Option<Option<&'s str>> {
    field.child("Value").map(Node::text)
}

/// What the attachments of one name hold, whatever their order.
fn content<'a>(copies: &[&Node<'a>]) -> Vec<Option<&'a [u8]>> {
    let content = |copy: &&Node<'a>| Some(copy.child("Value")?.content?.1);
    let mut all: Vec<_> = copies.iter().map(content).collect();
    all.sort_unstable();
    all
}

fn protected(field: &Node<'_>) -> bool {
    let value = field.child("Value");
    value.is_some_and(|value| value.attributes.contains(&("Protected", "True")))
}

/// The names of the fields, or of the attachments, on either side.
fn names<'s>(
    before: &'s Node<'_>,
    after: &'s Node<'_>,
    name: &'s str,
) -> BTreeSet<Option<&'s str>> {
    let keys = |node: &'s Node<'_>| node.keyed(name).map(|(key, _)| key);
    keys(before).chain(keys(after)).collect()
}

fn copies<'s, 'a>(node: &'s Node<'a>, name: &'s str, key: Option<&str>) -> Vec<&'s Node<'a>> {
    node.keyed(name)
        .filter(|(found, _)| *found == key)
        .map(|(_, node)| node)
        .collect()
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
        let own = |name: Option<&str>| name.unwrap_or_default().to_owned();
        let mut metadata = !shallow(before, after);

        for name in names(before, after, "String") {
            let place = Place::Field {
                entry,
                name: own(name),
            };
            let (old, new) = (
                copies(before, "String", name),
                copies(after, "String", name),
            );
            let (&[old], &[new]) = (&old[..], &new[..]) else {
                // `open` lets through one field of a name at most.
                let change = match (old.is_empty(), new.is_empty()) {
                    (true, _) => Change::Added,
                    (_, true) => Change::Removed,
                    _ => Change::Changed,
                };
                self.add(change, place);
                continue;
            };
            if value(old) != value(new) {
                self.add(Change::Changed, place);
            }
            if protected(old) != protected(new) {
                let name = own(name);
                self.add(Change::Changed, Place::Protection { entry, name });
            }
            metadata |= frame(old) != frame(new);
        }

        for name in names(before, after, "Binary") {
            let place = Place::Attachment {
                entry,
                name: own(name),
            };
            let (old, new) = (
                copies(before, "Binary", name),
                copies(after, "Binary", name),
            );
            if old.is_empty() || new.is_empty() {
                let change = if old.is_empty() {
                    Change::Added
                } else {
                    Change::Removed
                };
                self.add(change, place);
            } else if content(&old) != content(&new) {
                self.add(Change::Changed, place);
            } else {
                // The same content with other flags, or under another frame.
                metadata |= old != new;
            }
        }

        let history = |label: &Label<'_>| label.name == "History";
        if !rest(before, after, |label| !history(label)) {
            self.add(Change::Changed, Place::History { entry });
        }

        // The order of the fields that both sides have. A field that was
        // added or removed is listed for itself.
        let shared = |order: &[Option<&str>], other: &[Option<&str>]| {
            let other: HashSet<_> = other.iter().collect();
            let shared = order.iter().filter(|name| other.contains(name));
            shared
                .map(|name| name.map(str::to_owned))
                .collect::<Vec<_>>()
        };
        metadata |= shared(&before.order, &after.order) != shared(&after.order, &before.order);
        let parts =
            |label: &Label<'_>| keyed(label, "String") || keyed(label, "Binary") || history(label);
        metadata |= !rest(before, after, parts);
        if metadata {
            self.add(Change::Changed, Place::Metadata(entry));
        }
    }

    fn compare(
        &mut self,
        before: &View<'_>,
        after: &View<'_>,
        bins: [Option<Uuid>; 2],
    ) -> Result<(), Refusal> {
        let (old, new) = (Index::of(before, bins[0])?, Index::of(after, bins[1])?);

        let groups: BTreeSet<_> = old.groups.keys().chain(new.groups.keys()).collect();
        for group in groups {
            let (from, to) = (old.groups.get(group), new.groups.get(group));
            let group = Uuid(*group);
            let place = |from: Option<&Item<'_, '_>>, to: Option<&Item<'_, '_>>| Place::Group {
                group,
                from: from.and_then(|item| item.parent),
                to: to.and_then(|item| item.parent),
            };
            match (from, to) {
                (Some(from), Some(to)) => {
                    if from.parent != to.parent {
                        self.add(Change::Changed, place(Some(from), Some(to)));
                    }
                    let (old, new) = (from.node, to.node);
                    if !shallow(old, new) || old.order != new.order || !rest(old, new, member) {
                        self.add(Change::Changed, Place::Metadata(group));
                    }
                }
                (None, to) => self.add(Change::Added, place(None, to)),
                (from, None) => self.add(Change::Removed, place(from, None)),
            }
        }

        let entries: BTreeSet<_> = old.entries.keys().chain(new.entries.keys()).collect();
        for entry in entries {
            let (from, to) = (old.entries.get(entry), new.entries.get(entry));
            let entry = Uuid(*entry);
            let place = |from: Option<&Item<'_, '_>>, to: Option<&Item<'_, '_>>| Place::Entry {
                entry,
                from: from.and_then(|item| item.parent),
                to: to.and_then(|item| item.parent),
            };
            match (from, to) {
                (Some(from), Some(to)) => {
                    if from.parent != to.parent {
                        self.add(Change::Changed, place(Some(from), Some(to)));
                    }
                    self.entry(entry, from.node, to.node);
                }
                (None, to) => self.add(Change::Added, place(None, to)),
                (from, None) => self.add(Change::Removed, place(from, None)),
            }
        }

        if !database(before, after) {
            self.add(Change::Changed, Place::Database);
        }
        Ok(())
    }
}

/// Both documents as a save writes them, so that defaults which a save only
/// spells out are no differences. If a save would damage either, both are
/// compared as they are.
pub(super) fn compare(before: &Document, after: &Document) -> Result<Vec<Difference>, Refusal> {
    let (mut old, mut new) = (view(before), view(after));
    if as_saved(&mut old).is_err() || as_saved(&mut new).is_err() {
        (old, new) = (view(before), view(after));
    }
    let mut found = Found { list: Vec::new() };
    found.compare(&old, &new, [bin(&before.root), bin(&after.root)])?;
    Ok(found.list)
}
