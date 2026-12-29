//! `compare`, `check` and `read` on files made for the purpose.
#![cfg(feature = "kdbx")]
mod support;

use pepper_vault_codec::kdbx::{Kdbx, Snapshot};
use pepper_vault_codec::{Change, Codec, Difference, Parent, Place, Reason, Uuid};
use pepper_vault_kdbx_reader::Element;
use support::seal::{PASSPHRASE, PROFILE, Plan, base64, leaf, node, seal, with};
use support::{code, key};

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
    ];
    for (after, expected) in cases {
        assert_eq!(compare(&before, &after), sorted(expected));
    }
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
