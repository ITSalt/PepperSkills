//! A document with its parts under their keys, for comparing two of them.
//!
//! Fields, attachments and custom data go by their name, groups, entries,
//! icons and deletion marks by their identity, everything else by its
//! position among the elements of the same name. So the order of groups and
//! of entries does not matter, and a moved entry is found again. Indentation
//! is left out. A view borrows from its document and copies no value.
use super::policy::blank;
use pepper_vault_kdbx_reader::{Document, Element, reference_index};
use std::collections::BTreeMap;
use zeroize::Zeroizing;

/// Where a child stands under its parent.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Slot<'a> {
    /// The number among the children of this name.
    Index(usize),
    /// The text of its `Key` or `UUID`, and the number among those that
    /// share it. Equal ones are sorted, so their order does not matter.
    Key(Option<&'a str>, usize),
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Label<'a> {
    pub(super) name: &'a str,
    pub(super) slot: Slot<'a>,
}

pub(super) fn first(name: &'static str) -> Label<'static> {
    Label {
        name,
        slot: Slot::Index(0),
    }
}

/// Text of the document, or text that a save is foretold to write in its
/// place. Both compare by their content.
#[derive(Clone)]
pub(super) enum Text<'a> {
    Read(&'a str),
    Foretold(Zeroizing<String>),
}

impl Text<'_> {
    fn as_str(&self) -> &str {
        match self {
            Self::Read(text) => text,
            Self::Foretold(text) => text,
        }
    }
}

impl PartialEq for Text<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.as_str() == other.as_str()
    }
}

impl Eq for Text<'_> {}

impl PartialOrd for Text<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Text<'_> {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.as_str().cmp(other.as_str())
    }
}

#[derive(Clone, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Node<'a> {
    /// Sorted by name, without `Ref`.
    pub(super) attributes: Vec<(&'a str, &'a str)>,
    /// The flags and the content of the attachment behind a `Ref`.
    pub(super) content: Option<(u8, &'a [u8])>,
    /// Absent if empty, and for an element with children if it is only
    /// indentation.
    pub(super) text: Option<Text<'a>>,
    /// Text behind the element that is more than indentation.
    pub(super) tail: Option<&'a str>,
    /// The names of the fields in their order.
    pub(super) order: Vec<Option<&'a str>>,
    pub(super) children: BTreeMap<Label<'a>, Node<'a>>,
}

impl<'a> Node<'a> {
    pub(super) fn child(&self, name: &'static str) -> Option<&Node<'a>> {
        self.children.get(&first(name))
    }

    pub(super) fn text(&self) -> Option<&str> {
        self.text.as_ref().map(Text::as_str)
    }

    /// The text of the first child of this name.
    pub(super) fn text_of(&self, name: &'static str) -> Option<&str> {
        self.child(name)?.text()
    }

    /// The children that go by a key and have this name.
    pub(super) fn keyed<'s>(
        &'s self,
        name: &'s str,
    ) -> impl Iterator<Item = (Option<&'a str>, &'s Node<'a>)> {
        self.children
            .iter()
            .filter_map(move |(label, node)| match label.slot {
                Slot::Key(key, _) if label.name == name => Some((key, node)),
                _ => None,
            })
    }

    fn keyed_mut<'s>(&'s mut self, name: &'s str) -> impl Iterator<Item = &'s mut Node<'a>> {
        let keyed =
            move |label: &Label<'_>| label.name == name && matches!(label.slot, Slot::Key(..));
        self.children
            .iter_mut()
            .filter(move |(label, _)| keyed(label))
            .map(|(_, node)| node)
    }

    fn spell(&mut self, name: &'static str, text: Option<&'static str>) {
        let node = Node {
            text: text.map(Text::Read),
            ..Node::default()
        };
        self.children.entry(first(name)).or_insert(node);
    }
}

/// A whole file: what its header holds beyond the encryption, and the
/// document.
#[derive(PartialEq, Eq)]
pub(super) struct View<'a> {
    pub(super) version: u32,
    pub(super) public: &'a [u8],
    pub(super) outer: &'a [(u8, Vec<u8>)],
    pub(super) inner: Vec<(u8, &'a [u8])>,
    pub(super) name: &'a str,
    pub(super) root: Node<'a>,
}

/// Which children go by a key instead of their position.
fn key<'a>(parent: &str, child: &'a Element) -> Option<Option<&'a str>> {
    let name = match (parent, child.name.as_str()) {
        (_, "String" | "Binary") | ("CustomData", "Item") => "Key",
        ("CustomIcons", "Icon") | ("DeletedObjects", "DeletedObject") => "UUID",
        ("Root" | "Group", "Group") | ("Group", "Entry") => "UUID",
        _ => return None,
    };
    Some(child.child(name).map(|key| key.text.as_str()))
}

fn node<'a>(element: &'a Element, document: &'a Document) -> Node<'a> {
    let mut result = Node::default();
    for (name, value) in &element.attributes {
        if name == "Ref" {
            // The reader has checked that the attachment is there.
            let attachment = reference_index(value).and_then(|index| document.pool.get(index));
            result.content = attachment.map(|found| (found.flags, &found.content[..]));
        } else {
            result.attributes.push((name, value));
        }
    }
    result.attributes.sort_unstable();
    let leaf = element.children.is_empty();
    // An empty list of earlier versions or of deletion marks may be written
    // with a line break inside.
    let list = matches!(element.name.as_str(), "History" | "DeletedObjects");
    let text = element.text.as_str();
    let keep = match leaf {
        true => !(list && element.attributes.is_empty() && blank(text)),
        false => !blank(text),
    };
    if keep && !text.is_empty() {
        result.text = Some(Text::Read(text));
    }
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    let mut keyed: BTreeMap<(&str, Option<&str>), Vec<Node<'a>>> = BTreeMap::new();
    for child in &element.children {
        let name = child.name.as_str();
        let mut inner = node(child, document);
        if !blank(&child.tail) {
            inner.tail = Some(&child.tail);
        }
        if let Some(key) = key(&element.name, child) {
            if name == "String" {
                result.order.push(key);
            }
            keyed.entry((name, key)).or_default().push(inner);
            continue;
        }
        let count = counts.entry(name).or_default();
        let slot = Slot::Index(*count);
        *count += 1;
        result.children.insert(Label { name, slot }, inner);
    }
    for ((name, key), mut copies) in keyed {
        copies.sort_unstable();
        for (index, copy) in copies.into_iter().enumerate() {
            let slot = Slot::Key(key, index);
            result.children.insert(Label { name, slot }, copy);
        }
    }
    result
}

pub(super) fn view<'a>(document: &'a Document) -> View<'a> {
    let inner = |(tag, value): &'a (u8, Zeroizing<Vec<u8>>)| (*tag, value.as_slice());
    View {
        version: document.version,
        public: &document.public,
        outer: &document.outer_unknown,
        inner: document.inner_unknown.iter().map(inner).collect(),
        name: &document.root.name,
        root: node(&document.root, document),
    }
}

const NIL: &str = "AAAAAAAAAAAAAAAAAAAAAA==";
/// The time that the library gives a group or an entry without times: the
/// first second of 1970.
const START: &str = "APeRdw4AAAA=";

fn times<'a>() -> Node<'a> {
    let mut times = Node::default();
    let stamps = [
        "CreationTime",
        "LastAccessTime",
        "LastModificationTime",
        "ExpiryTime",
        "LocationChanged",
    ];
    for name in stamps {
        times.spell(name, Some(START));
    }
    times.spell("Expires", Some("False"));
    times.spell("UsageCount", Some("0"));
    times
}

/// A list of tags that is written with commas comes back with semicolons.
/// Only plain names are foretold: anything that could be quoted or escaped
/// stays as it is, and a save that changes it is a loss.
fn tags(entry: &mut Node<'_>) {
    if let Some(node) = entry.children.get_mut(&first("Tags")) {
        let text = node.text().unwrap_or_default();
        let plain = text.contains(',') && !text.contains([';', '\t', '"', '\\']);
        let whole = |part: &str| !part.is_empty() && part == part.trim();
        if plain && text.split(',').all(whole) {
            node.text = Some(Text::Foretold(Zeroizing::new(text.replace(',', ";"))));
        }
    }
    if let Some(history) = entry.children.get_mut(&first("History")) {
        let old = history
            .children
            .iter_mut()
            .filter(|(label, _)| label.name == "Entry");
        old.for_each(|(_, old)| tags(old));
    }
}

/// How a save writes this document, foretold from the document alone and
/// never from what a save gave. Only what a save may do without losing
/// anything is foretold: the newer version, defaults spelled out, and the
/// separators of tags.
///
/// Refuses with `recycle-bin` if the settings name a recycle bin that is not
/// there or is there twice.
pub(super) fn as_saved(view: &mut View<'_>) -> Result<(), &'static str> {
    view.version = 0x40001;
    let bin = view
        .root
        .child("Meta")
        .and_then(|meta| meta.text_of("RecycleBinUUID"));
    let bin = bin.filter(|bin| *bin != NIL).map(str::to_owned);
    let mut found = 0usize;
    if let Some(root) = view.root.children.get_mut(&first("Root")) {
        for group in root.keyed_mut("Group") {
            saved_group(group, bin.as_deref(), &mut found)?;
        }
    }
    if bin.is_some() && found == 0 {
        return Err("recycle-bin");
    }
    Ok(())
}

fn saved_group(
    group: &mut Node<'_>,
    bin: Option<&str>,
    found: &mut usize,
) -> Result<(), &'static str> {
    for name in ["EnableSearching", "EnableAutoType"] {
        if let Some(flag) = group.children.get_mut(&first(name)) {
            let lower = match flag.text() {
                Some("True") => "true",
                Some("False") => "false",
                _ => continue,
            };
            flag.text = Some(Text::Read(lower));
        }
    }
    let trash = bin.is_some() && group.text_of("UUID") == bin;
    if trash {
        *found += 1;
        if *found > 1 {
            return Err("recycle-bin");
        }
        // Only the recycle bin gets the defaults of a group spelled out: a
        // program may make it with nothing but a name.
        group.spell("IconID", Some("48"));
        group.spell("IsExpanded", Some("True"));
        group.children.entry(first("Times")).or_insert_with(times);
        group.spell("Notes", None);
        group.spell("DefaultAutoTypeSequence", None);
        group.spell("EnableAutoType", Some("null"));
        group.spell("EnableSearching", Some("null"));
        group.spell("LastTopVisibleEntry", Some(NIL));
    }
    for entry in group.keyed_mut("Entry") {
        tags(entry);
        entry.children.entry(first("History")).or_default();
        if trash {
            for name in ["ForegroundColor", "BackgroundColor", "OverrideURL", "Tags"] {
                entry.spell(name, None);
            }
            entry.children.entry(first("Times")).or_insert_with(times);
            entry.spell("IconID", Some("0"));
        }
    }
    for child in group.keyed_mut("Group") {
        saved_group(child, bin, found)?;
    }
    Ok(())
}
