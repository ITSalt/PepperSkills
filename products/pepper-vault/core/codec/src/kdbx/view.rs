//! One part of a document with its children under their keys, for comparing
//! two documents part by part.
//!
//! A document has three kinds of parts: each group without the groups and
//! entries in it, each entry with its earlier versions, and the rest of the
//! file. A part is viewed when it is compared and dropped afterwards, so a
//! comparison never holds a second copy of a whole document.
//!
//! In a view, fields, attachments and custom data go by their name, icons
//! and deletion marks by their identity, everything else by its position
//! among the elements of the same name. Indentation is left out. Comments
//! and processing instructions stay with the element whose text they stand
//! in. A view borrows from its document and copies no value.
use super::policy::blank;
use pepper_vault_kdbx_reader::{Anchor, Document, Element, Place, digest, reference_index};
use std::cell::OnceCell;
use std::collections::HashMap;
use zeroize::{Zeroize, Zeroizing};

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

/// A comment or a processing instruction where it stands: in the text of
/// an element or behind the element, and how far into that text.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Mark<'a> {
    behind: bool,
    offset: u32,
    /// Empty for a comment.
    target: &'a str,
    content: &'a str,
}

/// What tells one attachment from another: its length and its SHA-256.
/// Comparing these is comparing the content, and an attachment that many
/// places name is gone through once.
#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Stamp {
    length: usize,
    digest: [u8; 32],
}

impl Stamp {
    /// In place of a content that is left out of a comparison.
    pub(super) const NONE: &'static Stamp = &Stamp {
        length: 0,
        digest: [0; 32],
    };
}

/// The stamps of the attachments of one document, each taken when it is
/// first asked for and erased with the list.
pub(super) struct Stamps(Vec<OnceCell<Stamp>>);

impl Stamps {
    pub(super) fn of(document: &Document) -> Self {
        Self(document.pool.iter().map(|_| OnceCell::new()).collect())
    }
}

impl Drop for Stamps {
    fn drop(&mut self) {
        for stamp in &mut self.0 {
            if let Some(stamp) = stamp.get_mut() {
                stamp.digest.zeroize();
            }
        }
    }
}

pub(super) type Child<'a> = (Label<'a>, Node<'a>);

#[derive(Clone, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Node<'a> {
    /// Sorted by name. The `Value` of a `Binary` is without its `Ref`.
    pub(super) attributes: Vec<(&'a str, &'a str)>,
    /// For the `Value` of a `Binary`: the flags and the content of the
    /// attachment that its `Ref` names.
    pub(super) content: Option<(u8, &'a Stamp)>,
    /// Absent if empty, and for an element with children if it is only
    /// indentation.
    pub(super) text: Option<Text<'a>>,
    /// Text behind the element that is more than indentation.
    pub(super) tail: Option<&'a str>,
    /// The comments and processing instructions in the text of the element
    /// and behind it, in their order.
    pub(super) marks: Vec<Mark<'a>>,
    /// The names of the fields of an entry in their order.
    pub(super) order: Vec<Option<&'a str>>,
    /// Sorted by their labels.
    pub(super) children: Vec<Child<'a>>,
}

impl<'a> Node<'a> {
    fn place(&self, label: &Label<'_>) -> Result<usize, usize> {
        self.children
            .binary_search_by(|(found, _)| found.cmp(label))
    }

    pub(super) fn child(&self, name: &'static str) -> Option<&Node<'a>> {
        let at = self.place(&first(name)).ok()?;
        Some(&self.children[at].1)
    }

    pub(super) fn child_mut(&mut self, name: &'static str) -> Option<&mut Node<'a>> {
        let at = self.place(&first(name)).ok()?;
        Some(&mut self.children[at].1)
    }

    pub(super) fn text(&self) -> Option<&str> {
        self.text.as_ref().map(Text::as_str)
    }

    /// All children of this name: first those that go by their position,
    /// then those that go by a key.
    pub(super) fn named(&self, name: &str) -> &[Child<'a>] {
        let start = self
            .children
            .partition_point(|(label, _)| label.name < name);
        let length = self.children[start..].partition_point(|(label, _)| label.name == name);
        &self.children[start..start + length]
    }

    /// The children of this name that go by a key, sorted by it.
    pub(super) fn keyed(&self, name: &str) -> &[Child<'a>] {
        let named = self.named(name);
        let indexed = |(label, _): &Child<'a>| matches!(label.slot, Slot::Index(_));
        &named[named.partition_point(indexed)..]
    }

    /// Put a child in the first place of its name, unless one is there.
    fn default_to(&mut self, name: &'static str, node: impl FnOnce() -> Node<'a>) {
        if let Err(at) = self.place(&first(name)) {
            self.children.insert(at, (first(name), node()));
        }
    }

    fn spell(&mut self, name: &'static str, text: Option<&'static str>) {
        self.default_to(name, || Node {
            text: text.map(Text::Read),
            ..Node::default()
        });
    }
}

/// The text of an element as a view keeps it: absent if empty, and for an
/// element with children if it is only indentation.
pub(super) fn kept(element: &Element) -> Option<&str> {
    let text = element.text.as_str();
    let keep = match element.children.is_empty() {
        // An empty list of earlier versions or of deletion marks may be
        // written with a line break inside.
        true => {
            let list = matches!(element.name.as_str(), "History" | "DeletedObjects");
            !(list && element.attributes.is_empty() && blank(text))
        }
        false => !blank(text),
    };
    (keep && !text.is_empty()).then_some(text)
}

/// Which children go by a key instead of their position. A name means
/// this only at the place that the format gives it. In an extension it is
/// an element like any other and stands where it is written. Groups and
/// entries are parts of their own and never children in a view.
fn key(parent: Place, child: &Element) -> Option<Option<&str>> {
    let name = match (parent, child.name.as_str()) {
        (Place::Entry, "String" | "Binary") | (Place::CustomData, "Item") => "Key",
        (Place::CustomIcons, "Icon") | (Place::DeletedObjects, "DeletedObject") => "UUID",
        _ => return None,
    };
    Some(child.child(name).map(|key| key.text.as_str()))
}

/// How many elements an element is, itself included.
pub(super) fn size(element: &Element) -> u32 {
    // The reader bounds the number of elements far below the range.
    element
        .children
        .iter()
        .fold(1, |sum, child| sum + size(child))
}

/// What of an element belongs to other parts and is left out of its view.
#[derive(Clone, Copy, PartialEq)]
enum Cut {
    Nothing,
    /// The groups and the entries directly in a group.
    Members,
    /// The groups directly in a `Root` of the file.
    Roots,
    /// The groups directly in this `Root`.
    Root,
}

/// A document, and its markup by the element that it stands in.
pub(super) struct Source<'a> {
    pub(super) document: &'a Document,
    stamps: &'a Stamps,
    /// `None` without markup. Then elements are not numbered either.
    marks: Option<HashMap<u32, Vec<Mark<'a>>>>,
}

/// The rest of a file: what its headers hold beyond the encryption, and the
/// document without its groups and entries.
#[derive(PartialEq, Eq)]
pub(super) struct Rest<'a> {
    public: &'a [u8],
    outer: &'a [(u8, Vec<u8>)],
    inner: Vec<(u8, &'a [u8])>,
    /// Comments and processing instructions before the root element.
    prolog: Vec<(&'a str, &'a str)>,
    name: &'a str,
    root: Node<'a>,
}

impl Rest<'_> {
    /// Without the list of deletion marks, which a removal for good adds
    /// to.
    pub(super) fn unmarked(mut self) -> Self {
        if let Some(root) = self.root.child_mut("Root") {
            let marks = |(label, _): &Child<'_>| label.name == "DeletedObjects";
            root.children.retain(|child| !marks(child));
        }
        self
    }
}

struct Builder<'s, 'a> {
    source: &'s Source<'a>,
    /// The number of the next element, if elements are numbered.
    number: u32,
}

impl<'a> Builder<'_, 'a> {
    /// `place` is where the element stands in the document. Only in the
    /// value of an attachment of an entry a `Ref` names an attachment.
    /// Anywhere else it is an attribute like any other and stays as it is
    /// written.
    fn node(&mut self, element: &'a Element, cut: Cut, place: Place) -> Node<'a> {
        let mut result = Node::default();
        if let Some(marks) = &self.source.marks {
            result.marks = marks.get(&self.number).cloned().unwrap_or_default();
            self.number += 1;
        }
        for (name, value) in &element.attributes {
            // The reader has checked that the attachment is there.
            let found = match place == Place::Content && name == "Ref" {
                true => reference_index(value).and_then(|index| self.source.attachment(index)),
                false => None,
            };
            match found {
                Some(found) => result.content = Some(found),
                None => result.attributes.push((name, value)),
            }
        }
        result.attributes.sort_unstable();
        result.text = kept(element).map(Text::Read);
        if !blank(&element.tail) {
            result.tail = Some(&element.tail);
        }
        for (position, child) in element.children.iter().enumerate() {
            let name = child.name.as_str();
            let left = match cut {
                Cut::Members => matches!(name, "Group" | "Entry"),
                Cut::Root => name == "Group",
                Cut::Roots | Cut::Nothing => false,
            };
            if left {
                if self.source.marks.is_some() {
                    self.number += size(child);
                }
                continue;
            }
            let inner = match (cut, name) {
                (Cut::Roots, "Root") => Cut::Root,
                _ => Cut::Nothing,
            };
            // For now the place in the file and no number among equal keys.
            let slot = match key(place, child) {
                Some(key) => {
                    if name == "String" {
                        result.order.push(key);
                    }
                    Slot::Key(key, 0)
                }
                None => Slot::Index(position),
            };
            let node = self.node(child, inner, place.child(name));
            result.children.push((Label { name, slot }, node));
        }
        // By name, then by place or by key. Children of one key are sorted
        // by what they hold, so their order in the file does not matter.
        result
            .children
            .sort_unstable_by(|(label, node), (other, behind)| {
                label.cmp(other).then_with(|| node.cmp(behind))
            });
        // Now the number among those of the same name, or of the same key.
        let mut run: Option<(Label<'a>, usize)> = None;
        for (label, _) in &mut result.children {
            let same = |earlier: &Label<'a>| {
                earlier.name == label.name
                    && match (earlier.slot, label.slot) {
                        (Slot::Index(_), Slot::Index(_)) => true,
                        (Slot::Key(key, _), Slot::Key(other, _)) => key == other,
                        _ => false,
                    }
            };
            let count = match &run {
                Some((earlier, count)) if same(earlier) => count + 1,
                _ => 0,
            };
            run = Some((*label, count));
            label.slot = match label.slot {
                Slot::Index(_) => Slot::Index(count),
                Slot::Key(key, _) => Slot::Key(key, count),
            };
        }
        result
    }
}

impl<'a> Source<'a> {
    pub(super) fn of(document: &'a Document, stamps: &'a Stamps) -> Self {
        let mut marks: HashMap<u32, Vec<Mark<'a>>> = HashMap::new();
        for item in &document.markup {
            let (number, behind) = match item.anchor {
                Anchor::Prolog => continue,
                Anchor::Text(number) => (number, false),
                Anchor::Tail(number) => (number, true),
            };
            marks.entry(number).or_default().push(Mark {
                behind,
                offset: item.offset,
                target: &item.target,
                content: &item.content,
            });
        }
        Self {
            document,
            stamps,
            marks: (!document.markup.is_empty()).then_some(marks),
        }
    }

    /// The flags and the stamp of an attachment of the pool.
    fn attachment(&self, index: usize) -> Option<(u8, &'a Stamp)> {
        let found = self.document.pool.get(index)?;
        let stamp = self.stamps.0.get(index)?.get_or_init(|| Stamp {
            length: found.content.len(),
            digest: digest(&found.content),
        });
        Some((found.flags, stamp))
    }

    /// Whether the elements have to be numbered, to find their markup.
    pub(super) fn numbered(&self) -> bool {
        self.marks.is_some()
    }

    fn builder(&self, number: u32) -> Builder<'_, 'a> {
        Builder {
            source: self,
            number,
        }
    }

    /// A group without the groups and the entries in it. `number` is the
    /// number of the element in the document, if elements are numbered.
    pub(super) fn group(&self, group: &'a Element, number: u32) -> Node<'a> {
        self.builder(number).node(group, Cut::Members, Place::Group)
    }

    /// An entry with everything in it.
    pub(super) fn entry(&self, entry: &'a Element, number: u32) -> Node<'a> {
        self.builder(number).node(entry, Cut::Nothing, Place::Entry)
    }

    /// Everything of the file that is not a group or an entry.
    pub(super) fn rest(&self) -> Rest<'a> {
        let document = self.document;
        let inner = |(tag, value): &'a (u8, Zeroizing<Vec<u8>>)| (*tag, value.as_slice());
        let before = |item: &&pepper_vault_kdbx_reader::Markup| item.anchor == Anchor::Prolog;
        let prolog = document.markup.iter().filter(before);
        Rest {
            public: &document.public,
            outer: &document.outer_unknown,
            inner: document.inner_unknown.iter().map(inner).collect(),
            prolog: prolog
                .map(|item| (item.target.as_str(), item.content.as_str()))
                .collect(),
            name: &document.root.name,
            root: self
                .builder(0)
                .node(&document.root, Cut::Roots, Place::File),
        }
    }
}

pub(super) const NIL: &str = "AAAAAAAAAAAAAAAAAAAAAA==";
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
    if let Some(node) = entry.child_mut("Tags") {
        let text = node.text().unwrap_or_default();
        let plain = text.contains(',') && !text.contains([';', '\t', '"', '\\']);
        let whole = |part: &str| !part.is_empty() && part == part.trim();
        if plain && text.split(',').all(whole) {
            node.text = Some(Text::Foretold(Zeroizing::new(text.replace(',', ";"))));
        }
    }
    if let Some(history) = entry.child_mut("History") {
        let old = history
            .children
            .iter_mut()
            .filter(|(label, _)| label.name == "Entry");
        old.for_each(|(_, old)| tags(old));
    }
}

/// How a save writes a group, foretold from the document alone and never
/// from what a save gave. Only what a save may do without losing anything
/// is foretold: defaults spelled out, and the two flags that can be `null`
/// in lower case. `bin` says that the settings name this group as the
/// recycle bin.
pub(super) fn saved_group(group: &mut Node<'_>, bin: bool) {
    for name in ["EnableSearching", "EnableAutoType"] {
        if let Some(flag) = group.child_mut(name) {
            let lower = match flag.text() {
                Some("True") => "true",
                Some("False") => "false",
                _ => continue,
            };
            flag.text = Some(Text::Read(lower));
        }
    }
    if bin {
        // Only the recycle bin gets the defaults of a group spelled out: a
        // program may make it with nothing but a name.
        group.spell("IconID", Some("48"));
        group.spell("IsExpanded", Some("True"));
        group.default_to("Times", times);
        group.spell("Notes", None);
        group.spell("DefaultAutoTypeSequence", None);
        group.spell("EnableAutoType", Some("null"));
        group.spell("EnableSearching", Some("null"));
        group.spell("LastTopVisibleEntry", Some(NIL));
    }
}

/// How a save writes an entry: the separators of its tags and a list of
/// earlier versions, and for an entry directly in the recycle bin, `binned`,
/// its defaults spelled out.
pub(super) fn saved_entry(entry: &mut Node<'_>, binned: bool) {
    tags(entry);
    entry.default_to("History", Node::default);
    if binned {
        for name in ["ForegroundColor", "BackgroundColor", "OverrideURL", "Tags"] {
            entry.spell(name, None);
        }
        entry.default_to("Times", times);
        entry.spell("IconID", Some("0"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pepper_vault_kdbx_reader::Name;

    fn element(name: &str, text: &str, children: Vec<Element>) -> Element {
        Element {
            name: Name::from(name),
            text: Zeroizing::new(text.into()),
            children,
            ..Element::default()
        }
    }

    #[test]
    fn children_stand_under_their_name_and_place_or_key() {
        let item = |key: &str, value: &str| {
            let pair = vec![element("Key", key, vec![]), element("Value", value, vec![])];
            element("Item", "", pair)
        };
        let parent = element(
            "CustomData",
            "\n\t",
            vec![
                item("b", "2"),
                element("Other", "x", vec![]),
                item("a", "1"),
                element("Other", "y", vec![]),
                item("b", "1"),
            ],
        );
        let document = Document {
            version: 0x40001,
            public: Vec::new(),
            public_field: false,
            outer_unknown: Vec::new(),
            compressed: true,
            costs: (0, 0, 0),
            inner_unknown: Vec::new(),
            inner_key_length: 64,
            pool: Vec::new(),
            root: Element::default(),
            markup: Vec::new(),
            randoms: [[0; 32]; 4],
        };
        let stamps = Stamps::of(&document);
        let source = Source::of(&document, &stamps);
        let mut builder = source.builder(0);
        let node = builder.node(&parent, Cut::Nothing, Place::CustomData);
        assert_eq!(node.text(), None);
        let labels: Vec<_> = node.children.iter().map(|(label, _)| *label).collect();
        let label = |name, slot| Label { name, slot };
        let expected = [
            label("Item", Slot::Key(Some("a"), 0)),
            label("Item", Slot::Key(Some("b"), 0)),
            label("Item", Slot::Key(Some("b"), 1)),
            label("Other", Slot::Index(0)),
            label("Other", Slot::Index(1)),
        ];
        assert!(labels == expected);
        // Those of one key are sorted by what they hold.
        let values: Vec<_> = node
            .keyed("Item")
            .iter()
            .map(|(_, item)| item.child("Value").unwrap().text())
            .collect();
        assert_eq!(values, [Some("1"), Some("1"), Some("2")]);
        assert_eq!(node.named("Other").len(), 2);
        assert!(node.keyed("Other").is_empty() && node.named("None").is_empty());
        assert_eq!(node.child("Other").unwrap().text(), Some("x"));
        assert!(node.child("Item").is_none());
        // A group leaves out what it holds, an entry leaves out nothing.
        let group = element(
            "Group",
            "",
            vec![
                element("Name", "n", vec![]),
                element("Entry", "", vec![]),
                element("Group", "", vec![]),
            ],
        );
        assert_eq!(source.group(&group, 0).children.len(), 1);
        assert_eq!(source.entry(&group, 0).children.len(), 3);
        assert_eq!(size(&group), 4);
    }
}
