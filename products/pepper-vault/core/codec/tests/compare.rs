//! `compare`, `check` and `read` on files made for the purpose.
#![cfg(feature = "kdbx")]
mod support;

use pepper_vault_codec::kdbx::{Kdbx, Snapshot};
use pepper_vault_codec::{Change, Codec, Difference, Parent, Place, ReadOnly, Reason, Uuid};
use pepper_vault_kdbx_reader::{Element, read};
use support::seal::{PASSPHRASE, PROFILE, Plan, base64, leaf, node, seal, with};
use support::{case, code, key, verdict};

const NIL: [u8; 16] = [0; 16];
/// The first second of 2001.
const TIME: &str = "gCFs1w4AAAA=";

fn id(number: u8) -> Uuid {
    Uuid([number; 16])
}

fn identity(number: u8) -> Element {
    leaf("UUID", &base64(&[number; 16]))
}

fn times() -> Element {
    let stamps = [
        "LastModificationTime",
        "CreationTime",
        "LastAccessTime",
        "ExpiryTime",
    ];
    let mut children: Vec<_> = stamps.iter().map(|name| leaf(name, TIME)).collect();
    children.extend([
        leaf("Expires", "False"),
        leaf("UsageCount", "0"),
        leaf("LocationChanged", TIME),
    ]);
    node("Times", "", children)
}

fn field(name: &str, value: &str) -> Element {
    node("String", "", vec![leaf("Key", name), leaf("Value", value)])
}

fn protected(name: &str, value: &str) -> Element {
    let value = with(leaf("Value", value), "Protected", "True");
    node("String", "", vec![leaf("Key", name), value])
}

fn attachment(name: &str, index: usize) -> Element {
    let value = with(leaf("Value", ""), "Ref", &index.to_string());
    node("Binary", "", vec![leaf("Key", name), value])
}

/// An entry as a program writes it, with every default spelled out.
fn entry(number: u8, parts: Vec<Element>) -> Element {
    let mut children = vec![identity(number), leaf("IconID", "0")];
    children.extend(
        ["ForegroundColor", "BackgroundColor", "OverrideURL", "Tags"].map(|name| leaf(name, "")),
    );
    children.push(times());
    children.extend(parts);
    if children.iter().all(|child| child.name != "History") {
        children.push(leaf("History", ""));
    }
    node("Entry", "", children)
}

fn titled(number: u8, title: &str) -> Element {
    entry(
        number,
        vec![
            field("Title", title),
            protected("Password", "synthetic-secret"),
        ],
    )
}

fn group(number: u8, members: Vec<Element>) -> Element {
    let mut children = vec![
        identity(number),
        leaf("Name", &format!("group-{number}")),
        leaf("Notes", ""),
        leaf("IconID", "48"),
        times(),
        leaf("IsExpanded", "True"),
        leaf("DefaultAutoTypeSequence", ""),
        leaf("EnableAutoType", "null"),
        leaf("EnableSearching", "null"),
        leaf("LastTopVisibleEntry", &base64(&NIL)),
    ];
    children.extend(members);
    node("Group", "", children)
}

fn file(bin: [u8; 16], root: Element) -> Element {
    let meta = vec![
        leaf("Generator", "synthetic"),
        leaf("RecycleBinEnabled", "True"),
        leaf("RecycleBinUUID", &base64(&bin)),
    ];
    node(
        "KeePassFile",
        "",
        vec![node("Meta", "", meta), node("Root", "", vec![root])],
    )
}

fn open(plan: &Plan) -> Snapshot {
    Kdbx.open(&seal(plan), &key(&plan.passphrase, None))
        .unwrap()
}

fn sorted(mut list: Vec<Difference>) -> Vec<String> {
    let mut list: Vec<_> = list
        .drain(..)
        .map(|difference| format!("{difference:?}"))
        .collect();
    list.sort();
    list
}

fn compare(before: &Plan, after: &Plan) -> Vec<String> {
    let (before, after) = (open(before), open(after));
    // Nothing differs from itself, and the answer does not depend on which
    // of two equal snapshots is asked.
    assert_eq!(Kdbx.compare(&after, &after).unwrap(), []);
    sorted(Kdbx.compare(&before, &after).unwrap())
}

fn differences(before: &Element, after: &Element) -> Vec<String> {
    compare(&Plan::of(before), &Plan::of(after))
}

fn parent(group: u8, recycled: bool) -> Option<Parent> {
    Some(Parent {
        group: id(group),
        recycled,
    })
}

fn changed(place: Place) -> Difference {
    Difference {
        change: Change::Changed,
        place,
    }
}

fn moved_group(group: u8, from: (u8, bool), to: (u8, bool)) -> Difference {
    changed(Place::Group {
        group: id(group),
        from: parent(from.0, from.1),
        to: parent(to.0, to.1),
    })
}

fn moved_entry(entry: u8, from: (u8, bool), to: (u8, bool)) -> Difference {
    changed(Place::Entry {
        entry: id(entry),
        from: parent(from.0, from.1),
        to: parent(to.0, to.1),
    })
}

fn value(entry: u8, name: &str, change: Change) -> Difference {
    let place = Place::Field {
        entry: id(entry),
        name: name.into(),
    };
    Difference { change, place }
}

fn content(entry: u8, name: &str, change: Change) -> Difference {
    let place = Place::Attachment {
        entry: id(entry),
        name: name.into(),
    };
    Difference { change, place }
}

/// A root with a group that holds a group, a group beside them, and the
/// recycle bin. `inner` is the title of the entry in the nested group and
/// `outer` of the one beside.
fn tree(recycled: bool, inner: &str, outer: &str) -> Element {
    let held = group(
        2,
        vec![group(3, vec![titled(10, inner)]), titled(11, "eleven")],
    );
    let beside = group(4, vec![titled(12, outer)]);
    let (kept, bin) = match recycled {
        true => (vec![beside], vec![held]),
        false => (vec![held, beside], vec![]),
    };
    let mut members = kept;
    members.push(group(9, bin));
    file([9; 16], group(1, members))
}

/// What recycling the group lists, whatever else happens.
fn recycling() -> Vec<Difference> {
    vec![
        moved_group(2, (1, false), (9, true)),
        moved_group(3, (2, false), (2, true)),
        moved_entry(10, (3, false), (3, true)),
        moved_entry(11, (2, false), (2, true)),
    ]
}

#[test]
fn recycling_a_group_lists_everything_in_it() {
    let before = tree(false, "ten", "twelve");
    // One device recycles the group and another edits an entry: inside the
    // group, or outside. The two answers differ, and only in the first does
    // the edited entry stand among the recycled ones.
    let mut inside = recycling();
    inside.push(value(10, "Title", Change::Changed));
    assert_eq!(
        differences(&before, &tree(true, "ten-edited", "twelve")),
        sorted(inside)
    );
    let mut outside = recycling();
    outside.push(value(12, "Title", Change::Changed));
    assert_eq!(
        differences(&before, &tree(true, "ten", "twelve-edited")),
        sorted(outside)
    );
    // Without the recycling an edit lists the field alone.
    let edit = vec![value(10, "Title", Change::Changed)];
    assert_eq!(
        differences(&before, &tree(false, "ten-edited", "twelve")),
        sorted(edit)
    );
}

#[test]
fn restoring_a_group_lists_everything_in_it() {
    let restored = vec![
        moved_group(2, (9, true), (1, false)),
        moved_group(3, (2, true), (2, false)),
        moved_entry(10, (3, true), (3, false)),
        moved_entry(11, (2, true), (2, false)),
    ];
    let (before, after) = (tree(true, "ten", "twelve"), tree(false, "ten", "twelve"));
    assert_eq!(differences(&before, &after), sorted(restored));
}

#[test]
fn a_move_that_recycles_nothing_lists_the_group_alone() {
    let nested = |outer: Vec<Element>, inner: Vec<Element>| {
        let mut second = vec![titled(12, "twelve")];
        second.extend(inner);
        let mut first = vec![titled(11, "eleven")];
        first.extend(outer);
        file(
            [9; 16],
            group(1, vec![group(2, first), group(4, second), group(9, vec![])]),
        )
    };
    let moving = || group(3, vec![titled(10, "ten")]);
    let (before, after) = (
        nested(vec![moving()], vec![]),
        nested(vec![], vec![moving()]),
    );
    let moved = vec![moved_group(3, (2, false), (4, false))];
    assert_eq!(differences(&before, &after), sorted(moved));

    // The same inside the recycle bin.
    let binned = |outer: Vec<Element>, inner: Vec<Element>| {
        let mut second = vec![titled(12, "twelve")];
        second.extend(inner);
        let mut bin = vec![group(4, second)];
        bin.extend(outer);
        file([9; 16], group(1, vec![group(9, bin)]))
    };
    let (before, after) = (
        binned(vec![moving()], vec![]),
        binned(vec![], vec![moving()]),
    );
    let moved = vec![moved_group(3, (9, true), (4, true))];
    assert_eq!(differences(&before, &after), sorted(moved));
}

#[test]
fn another_recycle_bin_lists_what_it_recycles_and_restores() {
    let with_bin = |bin: [u8; 16]| {
        let old = group(
            9,
            vec![
                titled(14, "fourteen"),
                group(5, vec![titled(15, "fifteen")]),
            ],
        );
        file(
            bin,
            group(1, vec![group(4, vec![titled(12, "twelve")]), old]),
        )
    };
    let other = vec![
        moved_entry(14, (9, true), (9, false)),
        moved_group(5, (9, true), (9, false)),
        moved_entry(15, (5, true), (5, false)),
        moved_entry(12, (4, false), (4, true)),
        changed(Place::Database),
    ];
    assert_eq!(
        differences(&with_bin([9; 16]), &with_bin([4; 16])),
        sorted(other)
    );
    // No recycle bin any more.
    let none = vec![
        moved_entry(14, (9, true), (9, false)),
        moved_group(5, (9, true), (9, false)),
        moved_entry(15, (5, true), (5, false)),
        changed(Place::Database),
    ];
    assert_eq!(
        differences(&with_bin([9; 16]), &with_bin(NIL)),
        sorted(none)
    );
}

#[test]
fn a_moved_entry_lists_its_own_differences_too() {
    let placed = |first: Vec<Element>, second: Vec<Element>| {
        file(
            [9; 16],
            group(1, vec![group(2, first), group(4, second), group(9, vec![])]),
        )
    };
    let before = placed(vec![titled(11, "eleven")], vec![]);
    let after = placed(vec![], vec![titled(11, "eleven-edited")]);
    let moved = vec![
        moved_entry(11, (2, false), (4, false)),
        value(11, "Title", Change::Changed),
    ];
    assert_eq!(differences(&before, &after), sorted(moved));
    // Into the recycle bin.
    let binned = file(
        [9; 16],
        group(
            1,
            vec![
                group(2, vec![]),
                group(4, vec![]),
                group(9, vec![titled(11, "eleven")]),
            ],
        ),
    );
    let moved = vec![moved_entry(11, (2, false), (9, true))];
    assert_eq!(differences(&before, &binned), sorted(moved));
}

fn single(parts: Vec<Element>) -> Element {
    file(NIL, group(1, vec![entry(10, parts)]))
}

#[test]
fn groups_and_entries_come_and_go() {
    let before = file(NIL, group(1, vec![titled(10, "ten")]));
    let added = group(2, vec![titled(11, "eleven"), group(3, vec![])]);
    let after = file(NIL, group(1, vec![titled(10, "ten"), added]));
    let place = |change, place| Difference { change, place };
    let group = |group: u8, from, to| Place::Group {
        group: id(group),
        from,
        to,
    };
    let entry = |from, to| Place::Entry {
        entry: id(11),
        from,
        to,
    };
    let comes = vec![
        place(Change::Added, group(2, None, parent(1, false))),
        place(Change::Added, group(3, None, parent(2, false))),
        place(Change::Added, entry(None, parent(2, false))),
    ];
    assert_eq!(differences(&before, &after), sorted(comes));
    let goes = vec![
        place(Change::Removed, group(2, parent(1, false), None)),
        place(Change::Removed, group(3, parent(2, false), None)),
        place(Change::Removed, entry(parent(2, false), None)),
    ];
    assert_eq!(differences(&after, &before), sorted(goes));
    // Another root group: the old one is removed and the new one added,
    // neither with a parent, and the entry has moved.
    let other = file(NIL, self::group(7, vec![titled(10, "ten")]));
    let roots = vec![
        place(Change::Removed, group(1, None, None)),
        place(Change::Added, group(7, None, None)),
        moved_entry(10, (1, false), (7, false)),
    ];
    assert_eq!(differences(&before, &other), sorted(roots));
}

#[test]
fn fields_differ_by_value_protection_presence_and_order() {
    let before = single(vec![
        field("Title", "ten"),
        field("Extra", "one"),
        protected("Password", "secret"),
    ]);
    let cases: Vec<(Vec<Element>, Vec<Difference>)> = vec![
        (
            vec![
                field("Title", "ten"),
                field("Extra", "two"),
                protected("Password", "secret"),
            ],
            vec![value(10, "Extra", Change::Changed)],
        ),
        (
            vec![
                field("Title", "ten"),
                field("Extra", "one"),
                protected("Password", "other"),
            ],
            vec![value(10, "Password", Change::Changed)],
        ),
        (
            vec![
                field("Title", "ten"),
                protected("Extra", "one"),
                protected("Password", "secret"),
            ],
            vec![changed(Place::Protection {
                entry: id(10),
                name: "Extra".into(),
            })],
        ),
        (
            vec![
                field("Title", "ten"),
                field("Extra", "one"),
                field("Password", "other"),
            ],
            vec![
                value(10, "Password", Change::Changed),
                changed(Place::Protection {
                    entry: id(10),
                    name: "Password".into(),
                }),
            ],
        ),
        (
            vec![field("Title", "ten"), protected("Password", "secret")],
            vec![value(10, "Extra", Change::Removed)],
        ),
        (
            vec![
                field("Title", "ten"),
                field("Extra", "one"),
                protected("Password", "secret"),
                field("New", ""),
            ],
            vec![value(10, "New", Change::Added)],
        ),
        (
            vec![
                field("Extra", "one"),
                field("Title", "ten"),
                protected("Password", "secret"),
            ],
            vec![changed(Place::Metadata(id(10)))],
        ),
        // An empty value is not an absent one, and a name is taken as it is.
        (
            vec![
                field("Title", "ten"),
                field("Extra", ""),
                protected("Password", "secret"),
            ],
            vec![value(10, "Extra", Change::Changed)],
        ),
        (
            vec![
                field("Title", "ten"),
                field("extra", "one"),
                protected("Password", "secret"),
            ],
            vec![
                value(10, "Extra", Change::Removed),
                value(10, "extra", Change::Added),
            ],
        ),
    ];
    for (parts, expected) in cases {
        assert_eq!(differences(&before, &single(parts)), sorted(expected));
    }
}

#[test]
fn attachments_differ_by_content_presence_and_flags() {
    let plan = |parts: Vec<Element>, pool: &[(u8, &[u8])]| {
        let mut plan = Plan::of(&single(parts));
        plan.pool = pool
            .iter()
            .map(|(flags, content)| (*flags, content.to_vec()))
            .collect();
        plan
    };
    let named = |name: &str, index| vec![field("Title", "ten"), attachment(name, index)];
    let before = plan(named("a.bin", 0), &[(1, b"one")]);
    let metadata = || changed(Place::Metadata(id(10)));
    let cases = vec![
        (
            plan(named("a.bin", 0), &[(1, b"two")]),
            vec![content(10, "a.bin", Change::Changed)],
        ),
        // The same content from another place of the pool is no difference,
        // and an attachment that no entry names is none either.
        (
            plan(named("a.bin", 1), &[(1, b"unused"), (1, b"one")]),
            vec![],
        ),
        (plan(named("a.bin", 0), &[(0, b"one")]), vec![metadata()]),
        (
            plan(named("b.bin", 0), &[(1, b"one")]),
            vec![
                content(10, "a.bin", Change::Removed),
                content(10, "b.bin", Change::Added),
            ],
        ),
        (
            plan(vec![field("Title", "ten")], &[(1, b"one")]),
            vec![content(10, "a.bin", Change::Removed)],
        ),
        (
            plan(named("a.bin", 0), &[(1, b"")]),
            vec![content(10, "a.bin", Change::Changed)],
        ),
        // Another content and other flags at once: both are listed.
        (
            plan(named("a.bin", 0), &[(0, b"two")]),
            vec![content(10, "a.bin", Change::Changed), metadata()],
        ),
    ];
    for (after, expected) in cases {
        assert_eq!(compare(&before, &after), sorted(expected));
    }

    // Two attachments of one name. Which content has which flags is not a
    // difference of the content, and it is not lost either.
    let twice = |first, second| {
        let parts = vec![
            field("Title", "ten"),
            attachment("a.bin", first),
            attachment("a.bin", second),
        ];
        plan(parts, &[(0, b"one"), (1, b"two"), (1, b"one"), (0, b"two")])
    };
    assert_eq!(compare(&twice(0, 1), &twice(1, 0)), Vec::<String>::new());
    assert_eq!(
        compare(&twice(0, 1), &twice(2, 3)),
        sorted(vec![metadata()])
    );
    assert_eq!(
        compare(&twice(0, 1), &twice(0, 0)),
        sorted(vec![content(10, "a.bin", Change::Changed), metadata()])
    );
}

/// The document with `put` in place of the first `find` in its XML.
fn respelled(root: &Element, find: &str, put: &str) -> Plan {
    let mut plan = Plan::of(root);
    let xml = String::from_utf8(plan.xml).unwrap();
    assert!(xml.contains(find), "{find}");
    plan.xml = xml.replacen(find, put, 1).into_bytes();
    plan
}

#[test]
fn comments_and_processing_instructions_are_compared_where_they_stand() {
    let old = node("History", "", vec![entry(10, vec![field("Title", "nine")])]);
    let live = entry(10, vec![field("Title", "ten"), old]);
    let root = file(
        NIL,
        group(1, vec![group(2, vec![titled(11, "eleven")]), live]),
    );
    let plain = Plan::of(&root);
    let database = || vec![changed(Place::Database)];
    let of = |owner: u8| vec![changed(Place::Metadata(id(owner)))];
    let inner = base64(&[2; 16]);
    // Where the markup is put, and the one place that it belongs to.
    let places: Vec<(&str, String, Vec<Difference>)> = vec![
        ("<KeePassFile>", "<!--c--><KeePassFile>".into(), database()),
        (
            "</KeePassFile>",
            "</KeePassFile><!--c-->".into(),
            database(),
        ),
        ("<KeePassFile>", "<KeePassFile><!--c-->".into(), database()),
        ("<Meta>", "<Meta><?marker trial?>".into(), database()),
        ("<Generator>", "<Generator><!--c-->".into(), database()),
        ("</Meta>", "</Meta><!--c-->".into(), database()),
        ("<Root>", "<Root><!--c-->".into(), database()),
        // In and behind a group: of that group, not of what it holds.
        ("<Group>", "<Group><!--c-->".into(), of(1)),
        ("<Name>group-2", "<Name><!--c-->group-2".into(), of(2)),
        (
            "</Group><Entry>",
            "</Group><?marker trial?><Entry>".into(),
            of(2),
        ),
        // In an entry: of the entry, its field included.
        ("<Value>eleven", "<Value>ele<!--c-->ven".into(), of(11)),
        (
            "<Key>Title</Key><Value>ten",
            "<Key>Title</Key><!--c--><Value>ten".into(),
            of(10),
        ),
        (
            "<Value>nine",
            "<Value><!--c-->nine".into(),
            vec![changed(Place::History { entry: id(10) })],
        ),
        (
            &inner,
            format!("{}<!--c-->{}", &inner[..4], &inner[4..]),
            of(2),
        ),
    ];
    for (find, put, expected) in &places {
        let marked = respelled(&root, find, put);
        assert_eq!(compare(&plain, &marked), sorted(expected.clone()), "{put}");
        assert_eq!(compare(&marked, &plain), sorted(expected.clone()), "{put}");
        // `check` holds a file to a snapshot by the same rule.
        let refusal = Kdbx
            .check(&seal(&marked), &key(PASSPHRASE, None), &open(&plain))
            .unwrap_err();
        assert_eq!(refusal.reason, Reason::Mismatch, "{put}");
        assert_eq!(
            Kdbx.check(&seal(&marked), &key(PASSPHRASE, None), &open(&marked)),
            Ok(()),
            "{put}"
        );
    }

    // Two documents that both hold markup: another content, another kind,
    // another target, another place in the same text, one more.
    let noted = |put: &str| respelled(&root, "<Value>eleven</Value>", put);
    let spellings = [
        "<Value><!--c-->eleven</Value>",
        "<Value><!--d-->eleven</Value>",
        "<Value><?c?>eleven</Value>",
        "<Value><?c d?>eleven</Value>",
        "<Value><?d c?>eleven</Value>",
        "<Value>e<!--c-->leven</Value>",
        "<Value>eleven<!--c--></Value>",
        "<Value><!--c--><!--c-->eleven</Value>",
        "<Value><!--c-->eleven</Value><!--c-->",
        "<Value>eleven</Value><!--c-->",
    ];
    for (index, before) in spellings.iter().enumerate() {
        for (other, after) in spellings.iter().enumerate() {
            let expected = if index == other { vec![] } else { of(11) };
            assert_eq!(
                compare(&noted(before), &noted(after)),
                sorted(expected),
                "{before} {after}"
            );
        }
    }
    // The same comment in another entry is a difference of both.
    let moved = respelled(&root, "<Value>ten", "<Value><!--c-->ten");
    let both = vec![
        changed(Place::Metadata(id(10))),
        changed(Place::Metadata(id(11))),
    ];
    assert_eq!(compare(&noted(spellings[0]), &moved), sorted(both));
    // Groups and entries in another order keep their markup with them.
    let turned = file(
        NIL,
        group(
            1,
            vec![
                entry(10, vec![field("Title", "ten"), root_history()]),
                group(2, vec![titled(11, "eleven")]),
            ],
        ),
    );
    let turned = respelled(&turned, "<Value>eleven</Value>", spellings[0]);
    assert_eq!(compare(&noted(spellings[0]), &turned), Vec::<String>::new());
}

fn root_history() -> Element {
    node("History", "", vec![entry(10, vec![field("Title", "nine")])])
}

#[test]
fn the_references_with_markup_differ_from_the_one_without() {
    // The files of the corpus: one database as it is, with a comment and
    // with a processing instruction before the times of its root group.
    let [plain, comment, instruction] = ["release-control", "markup-0", "markup-1"].map(case);
    let open = |case: &support::Case| case.open().unwrap();
    let (before, noted) = (open(plain), open(comment));
    assert_eq!(Kdbx.read_only(&before), None);
    assert_eq!(Kdbx.read_only(&noted), Some(ReadOnly::UnknownContent));
    let list = Kdbx.compare(&before, &noted).unwrap();
    assert!(
        matches!(
            &list[..],
            [Difference {
                change: Change::Changed,
                place: Place::Metadata(_)
            }]
        ),
        "{list:?}"
    );
    assert_eq!(Kdbx.compare(&noted, &before).unwrap(), list);
    assert_eq!(Kdbx.compare(&noted, &open(instruction)).unwrap(), list);
    assert_eq!(Kdbx.compare(&noted, &open(comment)).unwrap(), []);
    for other in [comment, instruction] {
        let refusal = Kdbx.check(other.file, &other.key(), &before).unwrap_err();
        assert_eq!(refusal.reason, Reason::Mismatch, "{}", other.name);
    }
    assert_eq!(Kdbx.check(comment.file, &comment.key(), &noted), Ok(()));
}

#[test]
fn an_unknown_value_of_protected_is_metadata_of_the_entry() {
    let spelled = |title: Element, password: Element| {
        single(vec![
            node("String", "", vec![leaf("Key", "Title"), title]),
            node("String", "", vec![leaf("Key", "Password"), password]),
        ])
    };
    let marked = |value: &str, spelling: &str| with(leaf("Value", value), "Protected", spelling);
    let (plain, secret) = (leaf("Value", "ten"), marked("synthetic-secret", "True"));
    let before = spelled(plain.clone(), secret.clone());
    let metadata = || changed(Place::Metadata(id(10)));
    let protection = |name: &str| {
        changed(Place::Protection {
            entry: id(10),
            name: name.into(),
        })
    };
    let cases = vec![
        // On a plain value: the value and its protection stay as they are.
        (
            spelled(marked("ten", "other"), secret.clone()),
            vec![metadata()],
        ),
        (
            spelled(marked("ten", "False"), secret.clone()),
            vec![metadata()],
        ),
        (spelled(marked("ten", ""), secret.clone()), vec![metadata()]),
        // With another value at once: both are listed.
        (
            spelled(marked("eleven", "other"), secret.clone()),
            vec![value(10, "Title", Change::Changed), metadata()],
        ),
        // In place of `True`: the value is no longer protected.
        (
            spelled(plain.clone(), marked("synthetic-secret", "other")),
            vec![protection("Password"), metadata()],
        ),
        (
            spelled(plain.clone(), marked("another", "other")),
            vec![
                value(10, "Password", Change::Changed),
                protection("Password"),
                metadata(),
            ],
        ),
    ];
    for (after, expected) in cases {
        assert_eq!(differences(&before, &after), sorted(expected.clone()));
        assert_eq!(differences(&after, &before), sorted(expected));
        let refusal = Kdbx
            .check(
                &seal(&Plan::of(&after)),
                &key(PASSPHRASE, None),
                &open(&Plan::of(&before)),
            )
            .unwrap_err();
        assert_eq!(refusal.reason, Reason::Mismatch);
    }
    // Two unknown values differ from each other too.
    let other = spelled(marked("ten", "other"), secret.clone());
    let another = spelled(marked("ten", "another"), secret);
    assert_eq!(differences(&other, &another), sorted(vec![metadata()]));
}

#[test]
fn a_reference_with_an_unknown_value_of_protected_differs_from_itself() {
    // A reference that opens for writing, written anew as it is and with
    // `Protected="other"` at the plain title of its first entry.
    let reference = case("ref-v41");
    let document = read(reference.file, reference.passphrase.as_bytes(), None).unwrap();
    let sealed = |root: &Element| {
        let mut plan = Plan::of(root);
        plan.costs = PROFILE;
        let pool = document.pool.iter();
        plan.pool = pool
            .map(|item| (item.flags, item.content.to_vec()))
            .collect();
        seal(&plan)
    };
    fn title(element: &mut Element) -> Option<(&mut Element, String)> {
        if element.name == "Entry" {
            let identity = element.child("UUID")?.text.to_string();
            let fields = element.children.iter_mut();
            let mut titles = fields.filter(|field| {
                field.name == "String"
                    && field.child("Key").is_some_and(|key| *key.text == *"Title")
            });
            let mut parts = titles.next()?.children.iter_mut();
            return Some((parts.find(|part| part.name == "Value")?, identity));
        }
        element.children.iter_mut().find_map(title)
    }
    let mut marked = document.root.clone();
    let (value, identity) = title(&mut marked).unwrap();
    assert!(value.attributes.is_empty());
    let other = ("Protected".into(), "other".to_owned().into());
    value.attributes.push(other);
    let entry = Uuid(
        pepper_vault_kdbx_reader::base64(&identity).unwrap()[..]
            .try_into()
            .unwrap(),
    );

    let key = key(PASSPHRASE, None);
    let (plain, marked) = (sealed(&document.root), sealed(&marked));
    let before = Kdbx.open(&plain, &key).unwrap();
    let after = Kdbx.open(&marked, &key).unwrap();
    assert_eq!(Kdbx.read_only(&before), None);
    assert_eq!(after.cause().unwrap().code, "xml-extension");
    let metadata = vec![changed(Place::Metadata(entry))];
    assert_eq!(Kdbx.compare(&before, &after).unwrap(), metadata);
    assert_eq!(
        Kdbx.check(&marked, &key, &before).unwrap_err().reason,
        Reason::Mismatch
    );
    assert_eq!(Kdbx.check(&plain, &key, &before), Ok(()));
}

#[test]
fn differences_at_one_place_do_not_hide_each_other() {
    let old = |title: &str| node("History", "", vec![entry(10, vec![field("Title", title)])]);
    let made = |title: &str, color: &str, flags: u8, content: &[u8], earlier: &str, name: &str| {
        let mut parts = vec![field("Title", title), attachment("a.bin", 0), old(earlier)];
        parts[1].children[1]
            .attributes
            .push(("Marker".into(), color.to_owned().into()));
        let mut inner = group(2, vec![entry(10, parts)]);
        inner.children[1].text = name.to_owned().into();
        let mut plan = Plan::of(&file(NIL, group(1, vec![inner, group(3, vec![])])));
        plan.pool = vec![(flags, content.to_vec())];
        plan
    };
    let before = made("ten", "x", 1, b"one", "nine", "old");
    let entry = id(10);
    let all = [
        value(10, "Title", Change::Changed),
        content(10, "a.bin", Change::Changed),
        changed(Place::History { entry }),
        changed(Place::Metadata(entry)),
        changed(Place::Metadata(id(2))),
    ];
    // Every one alone, every pair, and all at once.
    let pick = |mask: u32| {
        let on = |bit: u32| mask & (1 << bit) != 0;
        let after = made(
            if on(0) { "eleven" } else { "ten" },
            if on(3) { "y" } else { "x" },
            1,
            if on(1) { b"two" } else { b"one" },
            if on(2) { "eight" } else { "nine" },
            if on(4) { "new" } else { "old" },
        );
        let expected = (0..5).filter(|bit| on(*bit));
        let expected: Vec<_> = expected.map(|bit| all[bit as usize].clone()).collect();
        (after, expected)
    };
    for mask in 0..32 {
        let (after, expected) = pick(mask);
        assert_eq!(compare(&before, &after), sorted(expected), "{mask:05b}");
    }
    // A group that moves and changes, with an entry that moves with it and
    // changes: the move, and what changed in each.
    let placed = |inside: bool, name: &str, title: &str| {
        let mut moving = group(2, vec![titled(10, title)]);
        moving.children[1].text = name.to_owned().into();
        let (first, second) = match inside {
            true => (vec![moving], vec![]),
            false => (vec![], vec![moving]),
        };
        file([9; 16], group(1, vec![group(3, first), group(9, second)]))
    };
    let together = vec![
        moved_group(2, (3, false), (9, true)),
        moved_entry(10, (2, false), (2, true)),
        changed(Place::Metadata(id(2))),
        value(10, "Title", Change::Changed),
    ];
    assert_eq!(
        differences(&placed(true, "old", "ten"), &placed(false, "new", "eleven")),
        sorted(together)
    );
}

#[test]
fn a_name_that_is_encrypted_is_refused() {
    let hidden = |name: &str| with(leaf("Key", name), "Protected", "True");
    let refused = |parts: Vec<Element>| {
        let opened = Kdbx.open(&seal(&Plan::of(&single(parts))), &key(PASSPHRASE, None));
        verdict(&opened)
    };
    // The name of the second field is `Title` once it is decrypted: two
    // fields of one name, which `read` could answer in two ways.
    let twice = || node("String", "", vec![hidden("Title"), leaf("Value", "other")]);
    assert_eq!(
        refused(vec![field("Title", "ten"), twice()]),
        "refused protected-name"
    );
    // In an earlier version of the entry too.
    let old = entry(10, vec![field("Title", "nine"), twice()]);
    assert_eq!(
        refused(vec![field("Title", "ten"), node("History", "", vec![old])]),
        "refused protected-name"
    );
    // And where the name is not repeated: no known program encrypts one.
    assert_eq!(
        refused(vec![node(
            "String",
            "",
            vec![hidden("Extra"), leaf("Value", "x")]
        )]),
        "refused protected-name"
    );
    let file = node(
        "Binary",
        "",
        vec![hidden("a.bin"), with(leaf("Value", ""), "Ref", "0")],
    );
    let mut plan = Plan::of(&single(vec![field("Title", "ten"), file]));
    plan.pool = vec![(1, b"one".to_vec())];
    let opened = Kdbx.open(&seal(&plan), &key(PASSPHRASE, None));
    assert_eq!(verdict(&opened), "refused protected-name");
    // Plain names that differ still open, and two that are equal are
    // refused as before.
    assert_eq!(
        refused(vec![field("Title", "ten"), field("title", "other")]),
        "read-only profile"
    );
    assert_eq!(
        refused(vec![field("Title", "ten"), field("Title", "other")]),
        "refused duplicate-field"
    );
    let refusal = Kdbx
        .open(
            &seal(&Plan::of(&single(vec![field("Title", "ten"), twice()]))),
            &key(PASSPHRASE, None),
        )
        .unwrap_err();
    assert_eq!(refusal.reason, Reason::Unsupported);
}

#[test]
fn history_and_metadata_are_places_of_their_own() {
    let old = |title: &str| node("History", "", vec![entry(10, vec![field("Title", title)])]);
    let before = single(vec![field("Title", "ten"), old("nine")]);
    let history = vec![changed(Place::History { entry: id(10) })];
    assert_eq!(
        differences(&before, &single(vec![field("Title", "ten"), old("eight")])),
        sorted(history.clone())
    );
    assert_eq!(
        differences(&before, &single(vec![field("Title", "ten")])),
        sorted(history)
    );
    // An absent list of earlier versions is an empty one.
    let none = single(vec![field("Title", "ten"), leaf("History", "\n\t")]);
    assert_eq!(
        differences(&none, &single(vec![field("Title", "ten")])),
        Vec::<String>::new()
    );

    let renamed = |name: &str| {
        let mut inner = group(2, vec![]);
        inner.children[1].text = name.to_owned().into();
        file(NIL, group(1, vec![inner, titled(10, "ten")]))
    };
    let metadata = vec![changed(Place::Metadata(id(2)))];
    assert_eq!(
        differences(&renamed("old"), &renamed("new")),
        sorted(metadata)
    );
}

/// The first group, from the file down, that holds an entry.
fn holder(element: &mut Element) -> Option<&mut Element> {
    if element.children.iter().any(|child| child.name == "Entry") {
        return Some(element);
    }
    let inner = element.children.iter_mut();
    inner
        .filter(|child| matches!(child.name.as_str(), "Root" | "Group"))
        .find_map(holder)
}

/// An entry under another identity, in its earlier versions too.
fn renamed(entry: &Element, number: u8) -> Element {
    let mut entry = entry.clone();
    for child in &mut entry.children {
        match child.name.as_str() {
            "UUID" => *child = identity(number),
            "History" => {
                let old = child.children.iter().map(|old| renamed(old, number));
                child.children = old.collect();
            }
            _ => {}
        }
    }
    entry
}

#[test]
fn the_order_of_siblings_is_no_difference() {
    // A reference that opens for writing, with a second entry beside its
    // first one and two more groups beside them. The contract says that
    // the order of groups and of entries inside their group is no
    // difference, so exchanging them changes nothing, and `check` takes
    // the one file for the other.
    let reference = case("ref-v41");
    let document = read(reference.file, reference.passphrase.as_bytes(), None).unwrap();
    let sealed = |root: &Element| {
        let mut plan = Plan::of(root);
        plan.costs = PROFILE;
        let pool = document.pool.iter();
        plan.pool = pool
            .map(|item| (item.flags, item.content.to_vec()))
            .collect();
        seal(&plan)
    };
    let mut root = document.root.clone();
    let group = holder(&mut root).unwrap();
    let first = group
        .children
        .iter()
        .position(|child| child.name == "Entry");
    let first = first.unwrap();
    let second = renamed(&group.children[first], 77);
    group.children.insert(first + 1, second);
    let groups = group.children.len();
    group.children.push(self::group(78, vec![]));
    group.children.push(self::group(79, vec![]));

    let exchanged = |one: usize, other: usize| {
        let mut root = root.clone();
        holder(&mut root).unwrap().children.swap(one, other);
        root
    };
    let key = key(PASSPHRASE, None);
    let before = Kdbx.open(&sealed(&root), &key).unwrap();
    assert_eq!(Kdbx.read_only(&before), None);
    let cases = [
        ("entries", exchanged(first, first + 1)),
        ("groups", exchanged(groups, groups + 1)),
        ("an entry and a group", exchanged(first, groups)),
    ];
    for (name, turned) in cases {
        let file = sealed(&turned);
        let after = Kdbx.open(&file, &key).unwrap();
        assert_eq!(Kdbx.read_only(&after), None, "{name}");
        assert_eq!(Kdbx.compare(&before, &after).unwrap(), [], "{name}");
        assert_eq!(Kdbx.compare(&after, &before).unwrap(), [], "{name}");
        assert_eq!(Kdbx.check(&file, &key, &before), Ok(()), "{name}");
    }
    // What stands in the entry that was exchanged is still compared.
    let mut edited = exchanged(first, first + 1);
    let moved = &mut holder(&mut edited).unwrap().children[first];
    moved.children.push(leaf("Extra", "x"));
    let after = Kdbx.open(&sealed(&edited), &key).unwrap();
    let list = Kdbx.compare(&before, &after).unwrap();
    assert_eq!(list, [changed(Place::Metadata(id(77)))]);
}

#[test]
fn a_replaced_attachment_does_not_hide_what_changed_at_one_that_stayed() {
    // Three attachments of one name. `marked` puts an attribute that no
    // program knows on the first of them.
    type Three = [(u8, &'static [u8]); 3];
    let made = |pool: Three, marked: bool, costs| {
        let mut parts = vec![field("Title", "ten")];
        parts.extend((0..3).map(|index| attachment("same.bin", index)));
        if marked {
            let first = std::mem::take(&mut parts[1]);
            parts[1] = with(first, "Marker", "x");
        }
        let mut plan = Plan::of(&single(parts));
        plan.pool = pool
            .iter()
            .map(|(flags, content)| (*flags, content.to_vec()))
            .collect();
        plan.costs = costs;
        plan
    };
    let content = || content(10, "same.bin", Change::Changed);
    let metadata = || changed(Place::Metadata(id(10)));
    let before: Three = [(0, b"A"), (1, b"B"), (0, b"C")];
    let cases: [(Three, bool, Vec<Difference>); 9] = [
        ([(0, b"A"), (1, b"B"), (0, b"C")], false, vec![]),
        // The flags of the first two exchanged.
        ([(1, b"A"), (0, b"B"), (0, b"C")], false, vec![metadata()]),
        // The third replaced.
        ([(0, b"A"), (1, b"B"), (0, b"D")], false, vec![content()]),
        // Both at once: the flags of each side are the same as a whole, and
        // still two attachments that stayed have other flags.
        (
            [(1, b"A"), (0, b"B"), (0, b"D")],
            false,
            vec![content(), metadata()],
        ),
        // The third replaced, with other flags: the two are of one item.
        (
            [(0, b"A"), (1, b"B"), (1, b"D")],
            false,
            vec![content(), metadata()],
        ),
        // The contents of the first two exchanged is the same as their
        // flags exchanged: no content is new.
        ([(0, b"B"), (1, b"A"), (0, b"C")], false, vec![metadata()]),
        // An unknown attribute at one that stayed, alone and with another
        // one replaced.
        ([(0, b"A"), (1, b"B"), (0, b"C")], true, vec![metadata()]),
        (
            [(0, b"A"), (1, b"B"), (0, b"D")],
            true,
            vec![content(), metadata()],
        ),
        // Two replaced, and the flags of the one that stayed changed.
        (
            [(1, b"A"), (1, b"E"), (0, b"D")],
            false,
            vec![content(), metadata()],
        ),
    ];
    for (pool, marked, expected) in &cases {
        let costs = support::seal::CHEAP;
        let (old, new) = (made(before, false, costs), made(*pool, *marked, costs));
        let label = format!("{pool:?} {marked}");
        let expected = sorted(expected.clone());
        assert_eq!(compare(&old, &new), expected, "{label}");
        assert_eq!(compare(&new, &old), expected, "back: {label}");
        let checked = Kdbx.check(&seal(&new), &key(PASSPHRASE, None), &open(&old));
        assert_eq!(checked.is_ok(), expected.is_empty(), "{label}");
    }
    // The case of both at once in the profile that the codec writes.
    let (pool, _, expected) = &cases[3];
    let (old, new) = (made(before, false, PROFILE), made(*pool, false, PROFILE));
    assert_eq!(compare(&old, &new), sorted(expected.clone()));
}

#[test]
fn a_ref_means_an_attachment_only_in_the_value_of_one() {
    // Two attachments with the same bytes and flags at two places of the
    // pool, and an element that no program knows with a `Ref` of its own.
    let made = |reference: &str, costs| {
        let extra = with(leaf("Extra", ""), "Ref", reference);
        let parts = vec![
            field("Title", "ten"),
            attachment("a.bin", 0),
            attachment("b.bin", 1),
            extra,
        ];
        let mut plan = Plan::of(&single(parts));
        plan.pool = vec![(1, b"same".to_vec()), (1, b"same".to_vec())];
        plan.costs = costs;
        plan
    };
    let metadata = vec![changed(Place::Metadata(id(10)))];
    let cheap = support::seal::CHEAP;
    let (old, new) = (made("0", cheap), made("1", cheap));
    assert_eq!(compare(&old, &new), sorted(metadata.clone()));
    assert_eq!(compare(&old, &made("0", cheap)), Vec::<String>::new());
    // In the profile that the codec writes, with `check`.
    let key = key(PASSPHRASE, None);
    let (old, new) = (open(&made("0", PROFILE)), seal(&made("1", PROFILE)));
    assert_eq!(old.cause().unwrap().code, "xml-extension");
    let other = Kdbx.open(&new, &key).unwrap();
    assert_eq!(other.cause().unwrap().code, "xml-extension");
    assert_eq!(Kdbx.compare(&old, &other).unwrap(), metadata);
    let refusal = Kdbx.check(&new, &key, &old).unwrap_err();
    assert_eq!(refusal.reason, Reason::Mismatch);

    // The same wherever such an element stands: in an attachment beside
    // its value, in a field, in an earlier version, in a group, in the
    // settings. And at the value of a field, which is no attachment.
    let placed = |reference: &str| {
        let extra = || with(leaf("Extra", ""), "Ref", reference);
        let mut file = attachment("a.bin", 0);
        file.children.push(extra());
        let mut text = field("Title", "ten");
        text.children[1] = with(leaf("Value", "ten"), "Ref", reference);
        let old = entry(10, vec![field("Title", "nine"), extra()]);
        let parts = vec![
            text,
            file,
            attachment("b.bin", 1),
            node("History", "", vec![old]),
        ];
        let mut inner = group(1, vec![entry(10, parts)]);
        inner.children.push(extra());
        let mut whole = self::file(NIL, inner);
        whole.children[0].children.push(extra());
        let mut plan = Plan::of(&whole);
        plan.pool = vec![(1, b"same".to_vec()), (1, b"same".to_vec())];
        plan
    };
    let everywhere = vec![
        changed(Place::Metadata(id(10))),
        changed(Place::History { entry: id(10) }),
        changed(Place::Metadata(id(1))),
        changed(Place::Database),
    ];
    assert_eq!(compare(&placed("0"), &placed("1")), sorted(everywhere));
    // The same cause in another place: a `String` goes by its name only in
    // an entry. Inside an element that no program knows, two of one name
    // are elements like any other and stand where they are written.
    let nested = |values: [&str; 2]| {
        let inner = values.map(|value| field("a", value)).to_vec();
        let parts = vec![field("Title", "ten"), node("Extra", "", inner)];
        Plan::of(&single(parts))
    };
    assert_eq!(
        compare(&nested(["x", "y"]), &nested(["y", "x"])),
        sorted(vec![changed(Place::Metadata(id(10)))])
    );
    // The number in the `Ref` of an attachment itself is still left out:
    // the content behind it is what is compared.
    let turned = |first, second| {
        let parts = vec![attachment("a.bin", first), attachment("b.bin", second)];
        let mut plan = Plan::of(&single(parts));
        plan.pool = vec![(1, b"same".to_vec()), (1, b"same".to_vec())];
        plan
    };
    assert_eq!(compare(&turned(0, 1), &turned(1, 0)), Vec::<String>::new());
}

/// An element that no program knows, with a `Binary` of its own whose value
/// has a `Ref`: the choice of the extension, and no attachment.
fn choice(reference: &str) -> Element {
    let value = with(leaf("Value", "choice"), "Ref", reference);
    node("Extra", "", vec![node("Binary", "", vec![value])])
}

/// Where the extension of `choice` stands.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Stands {
    Live,
    Earlier,
    Group,
    Settings,
}

/// An entry with two attachments, in its live and in its earlier version,
/// that name these two places of the pool, and one extension with a `Ref`.
fn extended(at: Stands, reference: &str, places: [usize; 2], pool: [&[u8]; 2]) -> Plan {
    let parts = |title: &str, stands: Stands| {
        let mut parts = vec![
            field("Title", title),
            attachment("a.bin", places[0]),
            attachment("b.bin", places[1]),
        ];
        if at == stands {
            parts.push(choice(reference));
        }
        parts
    };
    let mut live = parts("ten", Stands::Live);
    let earlier = entry(10, parts("nine", Stands::Earlier));
    live.push(node("History", "", vec![earlier]));
    let mut inner = group(1, vec![entry(10, live)]);
    if at == Stands::Group {
        inner.children.push(choice(reference));
    }
    let mut whole = file(NIL, inner);
    if at == Stands::Settings {
        whole.children[0].children.push(choice(reference));
    }
    let mut plan = Plan::of(&whole);
    plan.pool = pool.map(|content| (1, content.to_vec())).to_vec();
    plan
}

#[test]
fn a_binary_in_an_extension_is_no_attachment() {
    let key = key(PASSPHRASE, None);
    let places = [
        (Stands::Live, Place::Metadata(id(10))),
        (Stands::Earlier, Place::History { entry: id(10) }),
        (Stands::Group, Place::Metadata(id(1))),
        (Stands::Settings, Place::Database),
    ];
    for (at, place) in places {
        // One direction: the two places of the pool hold the same bytes
        // and flags, and only the `Ref` of the extension changes. It names
        // no attachment, so it is compared as it is written.
        let same: [&[u8]; 2] = [b"same", b"same"];
        let (old, new) = (
            extended(at, "0", [0, 1], same),
            extended(at, "1", [0, 1], same),
        );
        let expected = sorted(vec![changed(place)]);
        assert_eq!(compare(&old, &new), expected, "{at:?}");
        assert_eq!(compare(&new, &old), expected, "{at:?}");
        let refusal = Kdbx.check(&seal(&new), &key, &open(&old)).unwrap_err();
        assert_eq!(refusal.reason, Reason::Mismatch, "{at:?}");

        // The other direction: the pool is numbered anew and the real
        // attachments follow it. The extension is written as before, and
        // nothing differs.
        let (old, new) = (
            extended(at, "0", [0, 1], [b"one", b"two"]),
            extended(at, "0", [1, 0], [b"two", b"one"]),
        );
        assert_eq!(compare(&old, &new), Vec::<String>::new(), "{at:?}");
        assert_eq!(compare(&new, &old), Vec::<String>::new(), "{at:?}");
        Kdbx.check(&seal(&new), &key, &open(&old)).unwrap();
        // The control: a real attachment that takes another content.
        let other = extended(at, "0", [1, 1], [b"one", b"two"]);
        let mut expected = vec![content(10, "a.bin", Change::Changed)];
        expected.push(changed(Place::History { entry: id(10) }));
        assert_eq!(compare(&old, &other), sorted(expected), "{at:?}");
    }

    // In the profile that the codec writes, such a file opens for reading
    // and says why.
    let profile = |reference: &str| {
        let mut plan = extended(Stands::Live, reference, [0, 1], [b"same", b"same"]);
        plan.costs = PROFILE;
        plan
    };
    let (old, new) = (open(&profile("0")), seal(&profile("1")));
    assert_eq!(old.cause().unwrap().code, "xml-extension");
    let other = Kdbx.open(&new, &key).unwrap();
    assert_eq!(
        Kdbx.compare(&old, &other).unwrap(),
        [changed(Place::Metadata(id(10)))]
    );
    assert_eq!(
        Kdbx.check(&new, &key, &old).unwrap_err().reason,
        Reason::Mismatch
    );

    // An earlier version inside an extension is no earlier version, so
    // its `Binary` is no attachment either: `History` means one directly
    // in an entry only.
    let nested = |reference: &str| {
        let value = with(leaf("Value", ""), "Ref", reference);
        let binary = node("Binary", "", vec![leaf("Key", "a.bin"), value]);
        let old = entry(10, vec![field("Title", "nine"), binary]);
        let list = node("History", "", vec![old]);
        let parts = vec![
            field("Title", "ten"),
            attachment("a.bin", 0),
            attachment("b.bin", 1),
            node("Extra", "", vec![list]),
        ];
        let mut plan = Plan::of(&single(parts));
        plan.pool = vec![(1, b"same".to_vec()), (1, b"same".to_vec())];
        plan
    };
    assert_eq!(
        compare(&nested("0"), &nested("1")),
        sorted(vec![changed(Place::Metadata(id(10)))])
    );
}

#[test]
fn a_ref_is_held_to_the_pool_only_at_an_attachment() {
    let key = key(PASSPHRASE, None);
    let opened = |parts: Vec<Element>| {
        let mut plan = Plan::of(&single(parts));
        plan.pool = vec![(1, b"one".to_vec()), (1, b"two".to_vec())];
        plan.costs = PROFILE;
        verdict(&Kdbx.open(&seal(&plan), &key))
    };
    let real = |reference: &str| {
        let value = with(leaf("Value", ""), "Ref", reference);
        node("Binary", "", vec![leaf("Key", "a.bin"), value])
    };
    // The `Ref` of an extension may say anything: a word, nothing, a
    // number beyond the pool. The file opens for reading, since it holds
    // what no program knows.
    for reference in ["literal", "", "2", "-1", "0"] {
        let extra = with(leaf("Extra", ""), "Ref", reference);
        let live = vec![field("Title", "ten"), real("0"), extra.clone()];
        assert_eq!(opened(live), "read-only xml-extension", "{reference}");
        let live = vec![field("Title", "ten"), real("0"), choice(reference)];
        assert_eq!(opened(live), "read-only xml-extension", "{reference}");
        let old = entry(10, vec![field("Title", "nine"), extra]);
        let live = vec![field("Title", "ten"), node("History", "", vec![old])];
        assert_eq!(opened(live), "read-only xml-extension", "{reference}");
    }
    // And it is compared as it is written.
    let literal = |reference: &str| {
        let extra = with(leaf("Extra", ""), "Ref", reference);
        Plan::of(&single(vec![field("Title", "ten"), extra]))
    };
    assert_eq!(
        compare(&literal("literal"), &literal("other")),
        sorted(vec![changed(Place::Metadata(id(10)))])
    );

    // The `Ref` of an attachment has to name one that is there, in a live
    // entry and in an earlier version.
    // The files of this test are sparse and open for reading for that
    // reason alone, so the control is that the file opens at all.
    let both = vec![field("Title", "ten"), real("1"), attachment("b.bin", 0)];
    assert_eq!(opened(both), "read-only loss");
    for reference in ["literal", "", "2", "-1", "+1", " 1", "1 "] {
        let live = vec![field("Title", "ten"), real(reference)];
        assert_eq!(opened(live), "refused invalid", "{reference}");
        let old = entry(10, vec![field("Title", "nine"), real(reference)]);
        let live = vec![field("Title", "ten"), node("History", "", vec![old])];
        assert_eq!(opened(live), "refused invalid", "{reference}");
    }
}

#[test]
fn a_content_that_comes_or_goes_under_a_name_that_stays_is_listed() {
    let made = |pool: &[(u8, &[u8])]| {
        let mut parts = vec![field("Title", "ten")];
        parts.extend((0..pool.len()).map(|index| attachment("a.bin", index)));
        let mut plan = Plan::of(&single(parts));
        plan.pool = pool
            .iter()
            .map(|(flags, content)| (*flags, content.to_vec()))
            .collect();
        plan
    };
    let key = key(PASSPHRASE, None);
    let one = made(&[(1, b"one")]);
    // A second content under the name of the first, with the same flags or
    // with others, and a second copy of the same content.
    for second in [(1, &b"two"[..]), (0, b"two"), (0, b"one")] {
        let two = made(&[(1, b"one"), second]);
        let list = compare(&one, &two);
        let attachment = sorted(vec![content(10, "a.bin", Change::Changed)]);
        assert!(list.contains(&attachment[0]), "{second:?}: {list:?}");
        let back = compare(&two, &one);
        assert!(back.contains(&attachment[0]), "{second:?}: {back:?}");
        let refusal = Kdbx.check(&seal(&two), &key, &open(&one)).unwrap_err();
        assert_eq!(refusal.reason, Reason::Mismatch);
    }
}

#[test]
fn order_and_encryption_are_no_differences() {
    let members = || {
        vec![
            titled(10, "ten"),
            titled(11, "eleven"),
            group(2, vec![]),
            group(3, vec![]),
        ]
    };
    let before = file(NIL, group(1, members()));
    let mut turned = members();
    turned.reverse();
    let mut after = Plan::of(&file(NIL, group(1, turned)));
    assert_eq!(compare(&Plan::of(&before), &after), Vec::<String>::new());
    // Another version, cost, compression, key of the inner stream and
    // passphrase.
    after.version = 0x40000;
    after.costs = (16384, 2, 2);
    after.compressed = false;
    after.stream = vec![7; 32];
    after.passphrase = b"another-synthetic-trial".to_vec();
    after.xml = support::seal::written(&before, &after.stream);
    assert_eq!(compare(&Plan::of(&before), &after), Vec::<String>::new());
}

#[test]
fn the_rest_of_the_file_is_the_database() {
    let root = file(NIL, group(1, vec![titled(10, "ten")]));
    let before = Plan::of(&root);
    let database = sorted(vec![changed(Place::Database)]);
    let mut public = Plan::of(&root);
    public.public = Some(support::seal::dictionary(&[(0x18, "marker", b"public")]));
    assert_eq!(compare(&before, &public), database);
    let mut outer = Plan::of(&root);
    outer.outer.push((200, b"unknown".to_vec()));
    assert_eq!(compare(&before, &outer), database);
    let mut inner = Plan::of(&root);
    inner.inner.push((200, b"unknown".to_vec()));
    assert_eq!(compare(&before, &inner), database);
    let mut generator = root.clone();
    generator.children[0].children[0].text = "another".to_owned().into();
    assert_eq!(differences(&root, &generator), database);
    let mut marks = root.clone();
    let mark = node(
        "DeletedObject",
        "",
        vec![identity(20), leaf("DeletionTime", TIME)],
    );
    marks.children[1]
        .children
        .push(node("DeletedObjects", "", vec![mark]));
    assert_eq!(differences(&root, &marks), database);
}

#[test]
fn check_holds_a_file_to_a_snapshot() {
    let root = file(
        [9; 16],
        group(
            1,
            vec![titled(10, "ten"), group(9, vec![titled(11, "eleven")])],
        ),
    );
    let expected = open(&Plan::of(&root));
    // The same content under another key and in the profile of a save.
    let mut same = Plan::of(&root);
    same.costs = PROFILE;
    same.passphrase = b"another-synthetic-trial".to_vec();
    let other = key(&same.passphrase, None);
    assert_eq!(Kdbx.check(&seal(&same), &other, &expected), Ok(()));

    let edited = file(
        [9; 16],
        group(
            1,
            vec![titled(10, "ten"), group(9, vec![titled(11, "edited")])],
        ),
    );
    let refusal = Kdbx
        .check(&seal(&Plan::of(&edited)), &key(PASSPHRASE, None), &expected)
        .unwrap_err();
    assert_eq!(refusal.reason, Reason::Mismatch);
    // A file that does not open is refused as `open` refuses it.
    let refusal = Kdbx
        .check(&seal(&same), &key(PASSPHRASE, None), &expected)
        .unwrap_err();
    assert_eq!(code(&refusal), "authentication");
}

#[test]
fn read_gives_the_value_of_one_field() {
    let live = entry(
        10,
        vec![
            field("Title", "ten"),
            protected("Password", "synthetic-secret"),
            field("Empty", ""),
        ],
    );
    let binned = entry(11, vec![field("Title", "eleven")]);
    let snapshot = open(&Plan::of(&file(
        [9; 16],
        group(1, vec![live, group(9, vec![binned])]),
    )));
    let read = |entry: u8, name: &str| Kdbx.read(&snapshot, id(entry), name);
    assert_eq!(read(10, "Title").unwrap().expose(), b"ten");
    assert_eq!(read(10, "Password").unwrap().expose(), b"synthetic-secret");
    assert_eq!(read(10, "Empty").unwrap().expose(), b"");
    assert_eq!(read(11, "Title").unwrap().expose(), b"eleven");
    for (entry, name) in [
        (10, "title"),
        (10, "UUID"),
        (12, "Title"),
        (1, "Title"),
        (9, "Title"),
    ] {
        assert_eq!(read(entry, name).unwrap_err().reason, Reason::NotFound);
    }
}

#[test]
fn a_read_only_snapshot_is_not_edited_or_encoded() {
    let snapshot = open(&Plan::of(&file(NIL, group(1, vec![titled(10, "ten")]))));
    let cause = Kdbx.read_only(&snapshot).unwrap();
    assert_eq!(cause, pepper_vault_codec::ReadOnly::Profile);
    assert_eq!(snapshot.cause().unwrap().code, "profile");
    assert_eq!(Kdbx.edit(&snapshot, &[], 0).unwrap_err(), cause.into());
    assert_eq!(
        Kdbx.encode(&snapshot, &key(PASSPHRASE, None)).unwrap_err(),
        cause.into()
    );
}
