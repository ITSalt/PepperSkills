//! `compare` finds a change of every part of a database: every element of
//! the richest reference is changed, marked with an attribute, removed,
//! given a comment, a processing instruction, text behind it and an unknown
//! value of `Protected`, and changed and marked at once, one element at a
//! time. Each time the comparison must name exactly the places that hold
//! the element. Attachments that share a name are changed one and two at a
//! time.
#![cfg(feature = "kdbx")]
mod support;

use pepper_vault_codec::kdbx::{Kdbx, Snapshot};
use pepper_vault_codec::{Change, Codec, Difference, Parent, Place, Uuid};
use pepper_vault_kdbx_reader::{Document, Element, base64, read};
use support::seal::{Note, PASSPHRASE, Plan, noted, seal};
use support::{case, code, key};

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Text,
    Attribute,
    Remove,
    /// A comment in the text of the element.
    Comment,
    /// A processing instruction right behind the element.
    Instruction,
    /// `Protected` with a value that is not `True`.
    Protected,
    /// Another text and an attribute at once.
    Both,
    /// Text behind the element that is more than indentation.
    Tail,
}

const KINDS: [Kind; 8] = [
    Kind::Text,
    Kind::Attribute,
    Kind::Remove,
    Kind::Comment,
    Kind::Instruction,
    Kind::Protected,
    Kind::Both,
    Kind::Tail,
];

/// Another text of the same kind, so that the file still opens where it
/// can: a flag stays a flag, an identity an identity and a time a time.
fn other(text: &str) -> String {
    let decoded = base64(text).filter(|_| !text.is_empty());
    match (text, decoded.as_ref().map(|bytes| bytes.len())) {
        ("True", _) => "False".into(),
        ("False", _) => "True".into(),
        (_, Some(16)) => support::seal::base64(&[0xee; 16]),
        (_, Some(8)) => "AQAAAAAAAAA=".into(),
        // The picture of an icon: the library refuses one that is not base64.
        (_, Some(17..)) => support::seal::base64(&[0xee; 20]),
        _ if !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit()) => {
            format!("{text}1")
        }
        _ => format!("x{text}"),
    }
}

fn paths(element: &Element, path: &mut Vec<usize>, all: &mut Vec<Vec<usize>>) {
    for (index, child) in element.children.iter().enumerate() {
        path.push(index);
        all.push(path.clone());
        paths(child, path, all);
        path.pop();
    }
}

fn changed(root: &Element, path: &[usize], kind: Kind) -> Element {
    let mut root = root.clone();
    let (last, parents) = path.split_last().unwrap();
    let parent = parents
        .iter()
        .fold(&mut root, |element, index| &mut element.children[*index]);
    if kind == Kind::Remove {
        parent.children.remove(*last);
        return root;
    }
    let target = &mut parent.children[*last];
    if matches!(kind, Kind::Text | Kind::Both) {
        target.text = other(&target.text).into();
    }
    if matches!(kind, Kind::Attribute | Kind::Both) {
        let marker = ("Marker".into(), "x".to_owned().into());
        target.attributes.push(marker);
    }
    if kind == Kind::Protected {
        // In place of `True` where the value is protected. The value is
        // then written as it is and read as it is, so it stays the same.
        target.attributes.retain(|(name, _)| name != "Protected");
        let other = ("Protected".into(), "other".to_owned().into());
        target.attributes.push(other);
    }
    if kind == Kind::Tail {
        target.tail = format!("marker{}", target.tail.as_str()).into();
    }
    // Comments and processing instructions are written by `open`.
    root
}

fn at<'a>(root: &'a Element, path: &[usize]) -> &'a Element {
    path.iter()
        .fold(root, |element, index| &element.children[*index])
}

fn identity(element: &Element) -> Uuid {
    let bytes = base64(&element.child("UUID").unwrap().text).unwrap();
    Uuid(bytes[..].try_into().unwrap())
}

fn name(item: &Element) -> String {
    item.child("Key").unwrap().text.to_string()
}

enum Expected {
    /// The file no longer opens, so the change cannot go unseen.
    Refused,
    /// A change of identity or of the recycle bin: tests/compare.rs.
    Elsewhere,
    Places(Vec<Difference>),
}

#[derive(Clone, Copy)]
enum Owner {
    Database,
    Group(Uuid, Option<Parent>, bool),
    Entry(Uuid, Parent),
}

/// Everything that goes with a removed group.
fn removed(group: &Element, from: Option<Parent>, recycled: bool, list: &mut Vec<Difference>) {
    let place = |place| Difference {
        change: Change::Removed,
        place,
    };
    let own = identity(group);
    list.push(place(Place::Group {
        group: own,
        from,
        to: None,
    }));
    let inside = Some(Parent {
        group: own,
        recycled,
    });
    for child in &group.children {
        match child.name.as_str() {
            "Group" => removed(child, inside, recycled, list),
            "Entry" => list.push(place(Place::Entry {
                entry: identity(child),
                from: inside,
                to: None,
            })),
            _ => {}
        }
    }
}

/// The entry and the name of a field of a live entry, if `path` leads to
/// the value of one.
fn live_value(root: &Element, path: &[usize]) -> Option<(Uuid, String)> {
    let above = |up: usize| Some(at(root, path.get(..path.len().checked_sub(up)?)?));
    let (target, field, entry, group) = (above(0)?, above(1)?, above(2)?, above(3)?);
    let names = [&target.name, &field.name, &entry.name, &group.name];
    let fits = names.map(|name| name.as_str()) == ["Value", "String", "Entry", "Group"];
    fits.then(|| (identity(entry), name(field)))
}

/// The places that hold the element at `path`, told from the document alone.
fn expected(root: &Element, bin: Uuid, path: &[usize], kind: Kind) -> Expected {
    let target = at(root, path);
    match kind {
        // Markup stands with the element, as an attribute does, and so does
        // the text behind it.
        Kind::Comment | Kind::Instruction | Kind::Tail => simple(root, bin, path, Kind::Attribute),
        Kind::Protected => {
            let Some((entry, name)) = live_value(root, path) else {
                return simple(root, bin, path, Kind::Attribute);
            };
            let changed = |place| Difference {
                change: Change::Changed,
                place,
            };
            // The unknown value is of the entry. Where the value was
            // protected before, it is no longer, and that is listed too.
            let mut places = vec![changed(Place::Metadata(entry))];
            if target.protected() {
                places.push(changed(Place::Protection { entry, name }));
            }
            Expected::Places(places)
        }
        Kind::Both => {
            let text = simple(root, bin, path, Kind::Text);
            let mark = simple(root, bin, path, Kind::Attribute);
            match (text, mark) {
                (Expected::Places(mut text), Expected::Places(mark)) => {
                    // Another name is another field or attachment: the old
                    // one is removed and the new one added, each as a whole.
                    let renamed = text.iter().any(|found| found.change != Change::Changed);
                    let more = mark.into_iter().filter(|place| !text.contains(place));
                    let more: Vec<_> = more.filter(|_| !renamed).collect();
                    text.extend(more);
                    Expected::Places(text)
                }
                (text, _) => text,
            }
        }
        Kind::Text | Kind::Attribute | Kind::Remove => simple(root, bin, path, kind),
    }
}

/// The place for a change of one kind: another text, an attribute, or no
/// element.
fn simple(root: &Element, bin: Uuid, path: &[usize], kind: Kind) -> Expected {
    let one = |change, place| Expected::Places(vec![Difference { change, place }]);
    let metadata = |owner| one(Change::Changed, Place::Metadata(owner));
    let mut owner = Owner::Database;
    let mut element = root;
    // The children that lead from the owner to the element.
    let mut inner: Vec<&Element> = Vec::new();
    for (depth, index) in path.iter().enumerate() {
        let child = &element.children[*index];
        let direct = inner.is_empty();
        match owner {
            Owner::Database if depth == 1 && element.name == "Root" && child.name == "Group" => {
                owner = Owner::Group(identity(child), None, identity(child) == bin);
            }
            Owner::Group(group, _, recycled) if direct && child.name == "Group" => {
                let own = identity(child);
                owner = Owner::Group(
                    own,
                    Some(Parent { group, recycled }),
                    recycled || own == bin,
                );
            }
            Owner::Group(group, _, recycled) if direct && child.name == "Entry" => {
                owner = Owner::Entry(identity(child), Parent { group, recycled });
            }
            _ => {
                inner.push(child);
                element = child;
                continue;
            }
        }
        // Under a new owner the way starts anew.
        inner.clear();
        element = child;
    }
    let target = element;
    let pair = |holder: &Element| matches!(holder.name.as_str(), "String" | "Binary");
    let part = matches!(target.name.as_str(), "Key" | "Value");
    match (owner, &inner[..]) {
        (Owner::Database, [first, ..]) => match (first.name.as_str(), inner.len(), kind) {
            ("Meta" | "Root", 1, Kind::Remove) => Expected::Refused,
            _ if target.name == "RecycleBinUUID" && kind != Kind::Attribute => Expected::Elsewhere,
            _ => one(Change::Changed, Place::Database),
        },
        (Owner::Database, []) => unreachable!(),
        (Owner::Group(group, from, recycled), []) => match (kind, from) {
            (Kind::Remove, None) => Expected::Refused,
            (Kind::Remove, _) => {
                let mut list = Vec::new();
                removed(target, from, recycled, &mut list);
                Expected::Places(list)
            }
            _ => metadata(group),
        },
        (Owner::Entry(entry, from), []) => match kind {
            Kind::Remove => one(
                Change::Removed,
                Place::Entry {
                    entry,
                    from: Some(from),
                    to: None,
                },
            ),
            _ => metadata(entry),
        },
        (Owner::Group(..) | Owner::Entry(..), [only]) if only.name == "UUID" => match kind {
            Kind::Attribute => match owner {
                Owner::Group(owner, ..) | Owner::Entry(owner, _) => metadata(owner),
                Owner::Database => unreachable!(),
            },
            Kind::Remove => Expected::Refused,
            Kind::Text => Expected::Elsewhere,
            // `expected` asks for the three simple kinds only.
            _ => unreachable!(),
        },
        (Owner::Group(group, ..), _) => metadata(group),
        (Owner::Entry(entry, _), [first, rest @ ..]) => match (first.name.as_str(), rest) {
            ("History", [.., holder, _]) if pair(holder) && part && kind == Kind::Remove => {
                Expected::Refused
            }
            ("History", _) => one(Change::Changed, Place::History { entry }),
            ("String" | "Binary", [_]) if part && kind == Kind::Remove => Expected::Refused,
            ("String" | "Binary", rest) => {
                let field = first.name == "String";
                let place = |name: String| match field {
                    true => Place::Field { entry, name },
                    false => Place::Attachment { entry, name },
                };
                match (rest, kind, target.name.as_str()) {
                    ([], Kind::Remove, _) => one(Change::Removed, place(name(first))),
                    ([_], Kind::Text, "Key") => Expected::Places(vec![
                        Difference {
                            change: Change::Removed,
                            place: place(name(first)),
                        },
                        Difference {
                            change: Change::Added,
                            place: place(other(&name(first))),
                        },
                    ]),
                    ([_], Kind::Text, "Value") if field => one(Change::Changed, place(name(first))),
                    _ => metadata(entry),
                }
            }
            _ => metadata(entry),
        },
    }
}

fn open(root: &Element, document: &Document) -> Result<Snapshot, pepper_vault_codec::Refusal> {
    noted_open(root, document, None)
}

fn noted_open(
    root: &Element,
    document: &Document,
    note: Option<Note<'_>>,
) -> Result<Snapshot, pepper_vault_codec::Refusal> {
    let mut plan = Plan::new(Vec::new());
    plan.xml = noted(root, &plan.stream, note);
    plan.pool = document
        .pool
        .iter()
        .map(|item| (item.flags, item.content.to_vec()))
        .collect();
    Kdbx.open(&seal(&plan), &key(PASSPHRASE, None))
}

fn sorted(list: &[Difference]) -> Vec<String> {
    let mut list: Vec<_> = list
        .iter()
        .map(|difference| format!("{difference:?}"))
        .collect();
    list.sort();
    list
}

#[test]
fn every_part_of_the_rich_reference() {
    let reference = case("ref-rich");
    let document = read(reference.file, reference.passphrase.as_bytes(), None).unwrap();
    let root = &document.root;
    let bin = Uuid(
        base64("4G2jBDS5BKBjoTQT344vFA==").unwrap()[..]
            .try_into()
            .unwrap(),
    );
    let before = open(root, &document).unwrap();
    assert_eq!(
        Kdbx.compare(&before, &open(root, &document).unwrap())
            .unwrap(),
        []
    );

    let mut all = Vec::new();
    paths(root, &mut Vec::new(), &mut all);
    let (mut found, mut refused, mut elsewhere) = (0, 0, 0);
    let mut wrong = Vec::new();
    for path in &all {
        for kind in KINDS {
            let names = path.iter().scan(root, |element, index| {
                *element = &element.children[*index];
                Some(element.name.as_str())
            });
            let label = format!("{kind:?} {}", names.collect::<Vec<_>>().join("/"));
            let other = changed(root, path, kind);
            let note = |inside, behind| {
                let at = at(&other, path);
                Some(Note { at, inside, behind })
            };
            let note = match kind {
                Kind::Comment => note("<!--marker-->", ""),
                Kind::Instruction => note("", "<?marker trial?>"),
                _ => None,
            };
            let after = noted_open(&other, &document, note);
            match (expected(root, bin, path, kind), after) {
                (Expected::Elsewhere, _) => elsewhere += 1,
                (Expected::Refused, Err(_)) => refused += 1,
                (Expected::Refused, Ok(_)) => wrong.push(format!("{label}: opens")),
                (Expected::Places(_), Err(refusal)) => {
                    wrong.push(format!("{label}: {}", code(&refusal)))
                }
                (Expected::Places(places), Ok(after)) => {
                    let list = Kdbx.compare(&before, &after).unwrap();
                    assert!(!places.is_empty());
                    match sorted(&list) == sorted(&places) {
                        true => found += 1,
                        false => wrong.push(format!("{label}: {list:?}")),
                    }
                }
            }
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
    // The reference has not shrunk: 250 elements, each changed in eight
    // ways. Nearly every change is a difference in its place.
    assert_eq!((found, refused, elsewhere), (1950, 39, 11));
}

#[test]
fn every_attachment_of_the_rich_reference() {
    let reference = case("ref-rich");
    let document = read(reference.file, reference.passphrase.as_bytes(), None).unwrap();
    let before = open(&document.root, &document).unwrap();
    let entry = Uuid(
        base64("JHYQ9N7dSrckfQfb2hnIHA==").unwrap()[..]
            .try_into()
            .unwrap(),
    );
    let changed = |place| Difference {
        change: Change::Changed,
        place,
    };
    let live = || {
        changed(Place::Attachment {
            entry,
            name: "marker-current.bin".into(),
        })
    };
    let metadata = || changed(Place::Metadata(entry));
    let history = || vec![changed(Place::History { entry })];
    // The first attachment belongs to the entry, the second to an earlier
    // version of it. The content, the flags, and both at once: neither
    // difference hides the other.
    let cases = [
        (0, true, false, vec![live()]),
        (0, false, true, vec![metadata()]),
        (0, true, true, vec![live(), metadata()]),
        (1, true, false, history()),
        (1, false, true, history()),
        (1, true, true, history()),
    ];
    assert_eq!(document.pool.len(), 2);
    for (index, content, flags, expected) in cases {
        let mut changed = document.clone();
        if content {
            changed.pool[index].content[0] ^= 1;
        }
        if flags {
            changed.pool[index].flags ^= 1;
        }
        let after = open(&document.root, &changed).unwrap();
        assert_eq!(
            sorted(&Kdbx.compare(&before, &after).unwrap()),
            sorted(&expected),
            "{index} {content} {flags}"
        );
    }
}

/// One change of three attachments that share a name.
#[derive(Clone, Copy, Debug)]
enum Turn {
    /// Another content at this one.
    Content(usize),
    /// Other flags at this one.
    Flags(usize),
    /// The flags of these two exchanged.
    Exchange(usize, usize),
}

/// The content and the flags of each of the three.
type Three = [(Vec<u8>, u8); 3];

impl Turn {
    fn apply(self, three: &mut Three) {
        match self {
            // Its own content with a byte more: no two ever hold the same.
            Turn::Content(at) => three[at].0.push(b'x'),
            Turn::Flags(at) => three[at].1 ^= 1,
            Turn::Exchange(one, other) => {
                let flags = three[one].1;
                three[one].1 = three[other].1;
                three[other].1 = flags;
            }
        }
    }
}

/// What a comparison has to say of the three, told from the two states and
/// not from how they came about: whether a content came or went, and whether
/// anything else changed. Each attachment is one item. A content that both
/// sides have is the same attachment, and its flags are compared. Those
/// whose content only one side has replace each other, and their flags are
/// compared among themselves.
fn told(old: &Three, new: &Three) -> (bool, bool) {
    let flags = |three: &Three, content: &Vec<u8>| {
        let found = three.iter().find(|(held, _)| held == content);
        found.map(|(_, flags)| *flags)
    };
    let only = |three: &Three, other: &Three| {
        let alone = three
            .iter()
            .filter(|(content, _)| flags(other, content).is_none());
        let mut alone: Vec<u8> = alone.map(|(_, flags)| *flags).collect();
        alone.sort_unstable();
        alone
    };
    let stayed = old
        .iter()
        .filter_map(|(content, was)| Some((*was, flags(new, content)?)));
    let turned = stayed.clone().any(|(was, is)| was != is);
    let (gone, come) = (only(old, new), only(new, old));
    (stayed.count() < 3, turned || gone != come)
}

#[test]
fn attachments_of_one_name_in_the_rich_reference() {
    let reference = case("ref-rich");
    let document = read(reference.file, reference.passphrase.as_bytes(), None).unwrap();
    let entry = Uuid(
        base64("JHYQ9N7dSrckfQfb2hnIHA==").unwrap()[..]
            .try_into()
            .unwrap(),
    );
    // The attachment of the live entry three times under its name, at the
    // places 0, 2 and 3 of the pool. Place 1 belongs to an earlier version.
    let mut root = document.root.clone();
    let live = &mut root.children[1].children[0].children;
    let live = live.iter_mut().find(|child| child.name == "Entry").unwrap();
    assert_eq!(identity(live), entry);
    let at = live
        .children
        .iter()
        .position(|child| child.name == "Binary");
    let at = at.unwrap();
    assert_eq!(name(&live.children[at]), "marker-current.bin");
    for place in ["3", "2"] {
        let mut copy = live.children[at].clone();
        copy.children[1].attributes[0].1 = place.to_owned().into();
        live.children.insert(at + 1, copy);
    }
    let start: Three = [
        (b"marker-first".to_vec(), 0),
        (b"marker-second".to_vec(), 1),
        (b"marker-third".to_vec(), 0),
    ];
    let made = |three: &Three| {
        let mut document = document.clone();
        let more = [document.pool[0].clone(), document.pool[0].clone()];
        document.pool.extend(more);
        for (place, (content, flags)) in [0, 2, 3].into_iter().zip(three) {
            document.pool[place].content = content.clone().into();
            document.pool[place].flags = *flags;
        }
        open(&root, &document).unwrap()
    };
    let before = made(&start);
    assert_eq!(Kdbx.compare(&before, &made(&start)).unwrap(), []);

    let mut turns = Vec::new();
    for at in 0..3 {
        turns.extend([Turn::Content(at), Turn::Flags(at)]);
    }
    turns.extend([(0, 1), (1, 2), (0, 2)].map(|(one, other)| Turn::Exchange(one, other)));
    // Every one of them, and every two at once.
    let mut cases: Vec<Vec<Turn>> = turns.iter().map(|turn| vec![*turn]).collect();
    for (index, first) in turns.iter().enumerate() {
        cases.extend(
            turns[index + 1..]
                .iter()
                .map(|second| vec![*first, *second]),
        );
    }
    assert_eq!(cases.len(), 9 + 36);
    let changed = |place| Difference {
        change: Change::Changed,
        place,
    };
    let (mut both, mut wrong) = (0, Vec::new());
    for case in cases {
        let mut three = start.clone();
        case.iter().for_each(|turn| turn.apply(&mut three));
        let (content, other) = told(&start, &three);
        let mut expected = Vec::new();
        if content {
            let name = "marker-current.bin".into();
            expected.push(changed(Place::Attachment { entry, name }));
        }
        if other {
            expected.push(changed(Place::Metadata(entry)));
        }
        // Two changes that undo each other are no difference.
        assert_eq!(expected.is_empty(), three == start, "{case:?}");
        both += usize::from(content && other);
        let after = made(&three);
        for (old, new) in [(&before, &after), (&after, &before)] {
            let list = Kdbx.compare(old, new).unwrap();
            if sorted(&list) != sorted(&expected) {
                wrong.push(format!("{case:?}: {list:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
    // A content replaced and something else changed at once, among them
    // the flags of two that stayed exchanged while the third is replaced.
    assert_eq!(both, 15);
}
