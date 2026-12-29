//! `compare` finds a change of every part of a database: every element of
//! the richest reference is changed, marked with an attribute and removed,
//! one at a time, and each time the comparison must name exactly the place
//! that holds the element.
#![cfg(feature = "kdbx")]
mod support;

use pepper_vault_codec::kdbx::{Kdbx, Snapshot};
use pepper_vault_codec::{Change, Codec, Difference, Parent, Place, Uuid};
use pepper_vault_kdbx_reader::{Document, Element, base64, read};
use support::seal::{PASSPHRASE, Plan, seal, written};
use support::{case, code, key};

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Text,
    Attribute,
    Remove,
}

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
    match kind {
        Kind::Remove => drop(parent.children.remove(*last)),
        Kind::Text => {
            let target = &mut parent.children[*last];
            target.text = other(&target.text).into();
        }
        Kind::Attribute => {
            let target = &mut parent.children[*last];
            target
                .attributes
                .push(("Marker".into(), "x".to_owned().into()));
        }
    }
    root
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

/// The place that holds the element at `path`, told from the document alone.
fn expected(root: &Element, bin: Uuid, path: &[usize], kind: Kind) -> Expected {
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
    let mut plan = Plan::new(Vec::new());
    plan.xml = written(root, &plan.stream);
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
        for kind in [Kind::Text, Kind::Attribute, Kind::Remove] {
            let names = path.iter().scan(root, |element, index| {
                *element = &element.children[*index];
                Some(element.name.as_str())
            });
            let label = format!("{kind:?} {}", names.collect::<Vec<_>>().join("/"));
            let after = open(&changed(root, path, kind), &document);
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
    // The reference has not shrunk: 250 elements, each changed in three
    // ways. Nearly every change is a difference in its place.
    assert_eq!((found, refused, elsewhere), (705, 39, 6));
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
    let place = |place| {
        vec![Difference {
            change: Change::Changed,
            place,
        }]
    };
    let live = Place::Attachment {
        entry,
        name: "marker-current.bin".into(),
    };
    // The first attachment belongs to the entry, the second to an earlier
    // version of it.
    let cases = [
        (0, false, place(live)),
        (0, true, place(Place::Metadata(entry))),
        (1, false, place(Place::History { entry })),
        (1, true, place(Place::History { entry })),
    ];
    assert_eq!(document.pool.len(), 2);
    for (index, flags, expected) in cases {
        let mut changed = document.clone();
        match flags {
            true => changed.pool[index].flags ^= 1,
            false => changed.pool[index].content[0] ^= 1,
        }
        let after = open(&document.root, &changed).unwrap();
        assert_eq!(
            Kdbx.compare(&before, &after).unwrap(),
            expected,
            "{index} {flags}"
        );
    }
}
