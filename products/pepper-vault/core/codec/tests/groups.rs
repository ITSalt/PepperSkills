//! Groups, moves and the return from the recycle bin: after a save and a new
//! open, only what was edited has changed, on a file that the codec created
//! and on the reference that KeePassXC wrote. And a removal for good takes
//! the attachments of the entry out of the file.
#![cfg(feature = "kdbx")]
mod support;

use pepper_vault_codec::kdbx::{Kdbx, Snapshot};
use pepper_vault_codec::{
    Browse, Change, Codec, Difference, Edit, FormerGroup, Key, Outline, Parent, Place, Reason,
    Secret, Uuid,
};
use support::{case, code, key, verdict};

const NOW: i64 = 1_800_000_000;
const NEW: Uuid = Uuid([0x4e; 16]);
const OTHER: Uuid = Uuid([0x4f; 16]);
const GROUP: Uuid = Uuid([0x67; 16]);
const INNER: Uuid = Uuid([0x68; 16]);
const PASSPHRASE: &[u8] = b"synthetic-marker-passphrase-groups";

fn secret(text: &str) -> Secret {
    Secret::from(text.to_owned())
}

fn text(secret: &Secret) -> &str {
    std::str::from_utf8(secret.expose()).unwrap()
}

fn open(file: &[u8], key: &Key) -> Snapshot {
    let opened = Kdbx.open(file, key);
    assert_eq!(verdict(&opened), "writable");
    opened.unwrap()
}

fn add(entry: Uuid, group: Uuid, title: &str) -> Edit {
    Edit::AddEntry {
        entry,
        group,
        title: secret(title),
        username: secret("synthetic user"),
        password: secret("synthetic-marker-password"),
        url: secret("https://synthetic.invalid/"),
        notes: secret("two\nlines"),
    }
}

fn set(entry: Uuid, name: &str, value: &str) -> Edit {
    Edit::SetField {
        entry,
        name: name.into(),
        value: secret(value),
        protected: false,
    }
}

fn attach(entry: Uuid, name: &str, content: &[u8]) -> Edit {
    Edit::SetAttachment {
        entry,
        name: name.into(),
        content: Secret::from(content.to_vec()),
    }
}

fn group(group: Uuid, parent: Uuid, name: &str) -> Edit {
    Edit::AddGroup {
        group,
        parent,
        name: secret(name),
    }
}

fn rename(group: Uuid, name: &str) -> Edit {
    Edit::RenameGroup {
        group,
        name: secret(name),
    }
}

fn sorted(list: Vec<Difference>) -> Vec<String> {
    let mut list: Vec<_> = list.iter().map(|found| format!("{found:?}")).collect();
    list.sort();
    list
}

fn changed(place: Place) -> Difference {
    Difference {
        change: Change::Changed,
        place,
    }
}

fn parent(group: Uuid, recycled: bool) -> Option<Parent> {
    Some(Parent { group, recycled })
}

fn moved(entry: Uuid, from: Option<Parent>, to: Option<Parent>) -> Difference {
    changed(Place::Entry { entry, from, to })
}

fn bin(outline: &Outline) -> Uuid {
    let mut bins = outline.groups.iter().filter(|group| group.bin);
    let bin = bins.next().expect("a recycle bin").id;
    assert!(bins.next().is_none());
    bin
}

/// Save a snapshot, open the file anew and hold it to the snapshot: the
/// file holds exactly what was to be saved.
fn saved(snapshot: &Snapshot, key: &Key) -> Snapshot {
    let file = Kdbx.encode(snapshot, key).unwrap();
    Kdbx.check(&file, key, snapshot).unwrap();
    let again = open(&file, key);
    assert_eq!(Kdbx.compare(snapshot, &again).unwrap(), []);
    again
}

/// Edit, save and open anew, and what a comparison with the snapshot before
/// lists.
fn step(before: &Snapshot, key: &Key, edits: &[Edit], at: i64) -> (Snapshot, Vec<String>) {
    let after = saved(&Kdbx.edit(before, edits, at).unwrap(), key);
    let found = sorted(Kdbx.compare(before, &after).unwrap());
    (after, found)
}

/// The content of the attachments that a file holds, by the own reader.
fn pool(snapshot: &Snapshot, key: &Key) -> Vec<Vec<u8>> {
    let file = Kdbx.encode(snapshot, key).unwrap();
    let key_file = key.key_file.as_ref().map(Secret::expose);
    let document = pepper_vault_kdbx_reader::read(&file, key.passphrase.expose(), key_file);
    let pool = document.unwrap().pool;
    pool.iter().map(|one| one.content.to_vec()).collect()
}

/// The file as the library reads it, for what the contract does not show:
/// the times of a group, and where an entry says that it came from.
fn model(snapshot: &Snapshot, key: &Key) -> ov_kdbx::model::Database {
    let file = Kdbx.encode(snapshot, key).unwrap();
    let passphrase = std::str::from_utf8(key.passphrase.expose()).unwrap();
    let theirs = ov_kdbx::CompositeKey::new().with_password(passphrase);
    ov_kdbx::read(&file, &theirs).unwrap()
}

fn theirs(identity: Uuid) -> ov_kdbx::model::Uuid {
    ov_kdbx::model::Uuid::from_bytes(identity.0)
}

fn group_of(root: &ov_kdbx::model::Group, identity: Uuid) -> Option<&ov_kdbx::model::Group> {
    if root.uuid == theirs(identity) {
        return Some(root);
    }
    root.groups
        .iter()
        .find_map(|inner| group_of(inner, identity))
}

fn entry_of(root: &ov_kdbx::model::Group, identity: Uuid) -> Option<&ov_kdbx::model::Entry> {
    let own = root
        .entries
        .iter()
        .find(|entry| entry.uuid == theirs(identity));
    own.or_else(|| {
        root.groups
            .iter()
            .find_map(|inner| entry_of(inner, identity))
    })
}

/// The reference as the library reads it, changed and written again in the
/// profile, for a state that no file of the corpus has.
fn remade(change: impl FnOnce(&mut ov_kdbx::model::Database)) -> (Vec<u8>, Key) {
    let reference = case("ref-keepassxc");
    let theirs = ov_kdbx::CompositeKey::new().with_password(reference.passphrase);
    let mut model = ov_kdbx::read(reference.file, &theirs).unwrap();
    change(&mut model);
    (ov_kdbx::write(&model, &theirs).unwrap(), reference.key())
}

/// The two bases, each with an entry outside the recycle bin that has an
/// attachment and an earlier version: a file that the codec created, and
/// the reference that KeePassXC wrote, whose entry has three.
fn bases() -> Vec<(&'static str, Snapshot, Key, Uuid)> {
    let own = key(PASSPHRASE, None);
    let file = Kdbx.create(&own, "synthetic", NOW - 100).unwrap();
    let created = open(&file, &own);
    let root = Kdbx.outline(&created).unwrap().root;
    let edits = [
        add(NEW, root, "synthetic title"),
        attach(NEW, "synthetic.bin", b"synthetic-marker-attachment"),
    ];
    let created = Kdbx.edit(&created, &edits, NOW - 50).unwrap();
    let edits = [set(NEW, "Title", "synthetic second title")];
    let created = saved(&Kdbx.edit(&created, &edits, NOW - 40).unwrap(), &own);

    let reference = case("ref-keepassxc");
    let written = open(reference.file, &reference.key());
    let outline = Kdbx.outline(&written).unwrap();
    let live = outline.entries.iter().find(|entry| !entry.in_bin).unwrap();
    assert!(!live.attachments.is_empty());
    vec![
        ("created", created, own, NEW),
        ("keepassxc", written, reference.key(), live.id),
    ]
}

/// A field as it is shown: its name, whether it is protected, its value.
type Shown = (String, bool, Vec<u8>);

/// What the outline and `read` show of an entry: its fields with their
/// values, and the names of its attachments.
fn shown(snapshot: &Snapshot, entry: Uuid) -> (Vec<Shown>, Vec<String>) {
    let outline = Kdbx.outline(snapshot).unwrap();
    let found = outline.entries.iter().find(|found| found.id == entry);
    let found = found.expect("the entry is listed");
    let fields = found.fields.iter().map(|field| {
        let value = Kdbx.read(snapshot, entry, &field.name).unwrap();
        (field.name.clone(), field.protected, value.expose().to_vec())
    });
    (fields.collect(), found.attachments.clone())
}

#[test]
fn a_group_is_added_and_renamed_and_an_entry_moves_into_it() {
    for (name, base, key, entry) in bases() {
        let outline = Kdbx.outline(&base).unwrap();
        let (root, bin) = (outline.root, bin(&outline));
        let came = |group, from, to| Difference {
            change: Change::Added,
            place: Place::Group { group, from, to },
        };

        // Added: the group and nothing else. It stands behind the others.
        let edits = [group(GROUP, root, "synthetic group")];
        let (added, found) = step(&base, &key, &edits, NOW);
        assert_eq!(
            found,
            sorted(vec![came(GROUP, None, parent(root, false))]),
            "{name}"
        );
        let listed = Kdbx.outline(&added).unwrap();
        assert_eq!(listed.groups.len(), outline.groups.len() + 1, "{name}");
        let last = listed.groups.last().unwrap();
        assert_eq!(
            (last.id, last.parent, text(&last.name), last.bin),
            (GROUP, Some(root), "synthetic group", false)
        );
        assert_eq!(listed.entries.len(), outline.entries.len(), "{name}");
        // It is a group as KeePassXC makes one: every time is the time of
        // the call, the icon is the folder, and it says nothing else.
        let written = model(&added, &key);
        let made = group_of(&written.root, GROUP).unwrap();
        let fresh = ov_kdbx::model::Group::new(theirs(GROUP), "synthetic group", NOW);
        assert_eq!(*made, fresh, "{name}");

        // Renamed: the name and the times of the group, and nothing else.
        let edits = [rename(GROUP, "synthetic renamed")];
        let (renamed, found) = step(&added, &key, &edits, NOW + 10);
        assert_eq!(
            found,
            sorted(vec![changed(Place::Metadata(GROUP))]),
            "{name}"
        );
        let listed = Kdbx.outline(&renamed).unwrap();
        let shown_group = listed.groups.iter().find(|group| group.id == GROUP);
        assert_eq!(text(&shown_group.unwrap().name), "synthetic renamed");
        let written = model(&renamed, &key);
        let made = group_of(&written.root, GROUP).unwrap();
        let mut expected = fresh.clone();
        expected.name = "synthetic renamed".into();
        expected.times.last_modification = NOW + 10;
        expected.times.last_access = NOW + 10;
        assert_eq!(*made, expected, "{name}");

        // Moved: the entry lies in the group, says where it came from and
        // when, and nothing else of it changes: no earlier version comes.
        let before = shown(&renamed, entry);
        let held = pool(&renamed, &key);
        let was = model(&renamed, &key);
        let was = entry_of(&was.root, entry).unwrap().clone();
        let edits = [Edit::MoveEntry {
            entry,
            group: GROUP,
        }];
        let (moved_to, found) = step(&renamed, &key, &edits, NOW + 20);
        assert_eq!(
            found,
            sorted(vec![
                moved(entry, parent(root, false), parent(GROUP, false)),
                changed(Place::Metadata(entry)),
            ]),
            "{name}"
        );
        let listed = Kdbx.outline(&moved_to).unwrap();
        let found = listed.entries.iter().find(|found| found.id == entry);
        let found = found.unwrap();
        assert_eq!((found.group, found.in_bin), (GROUP, false), "{name}");
        assert_eq!(shown(&moved_to, entry), before, "{name}");
        assert_eq!(pool(&moved_to, &key), held, "{name}");
        let written = model(&moved_to, &key);
        let is = entry_of(&written.root, entry).unwrap();
        let mut expected = was;
        expected.times.location_changed = NOW + 20;
        expected.previous_parent_group = Some(theirs(root));
        assert_eq!(*is, expected, "{name}");
        assert_eq!(
            group_of(&written.root, GROUP).unwrap().entries.len(),
            1,
            "{name}"
        );

        // A move into the group that holds the entry already is none.
        let (still, found) = step(&moved_to, &key, &edits, NOW + 30);
        assert_eq!(found, Vec::<String>::new(), "{name}");

        // Any group can be named: the root group, whose name is not the
        // name of the database, and the recycle bin.
        let edits = [rename(root, "synthetic root"), rename(bin, "synthetic bin")];
        let (named, found) = step(&still, &key, &edits, NOW + 40);
        assert_eq!(
            found,
            sorted(vec![
                changed(Place::Metadata(root)),
                changed(Place::Metadata(bin)),
            ]),
            "{name}"
        );
        let listed = Kdbx.outline(&named).unwrap();
        assert_eq!(text(&listed.groups[0].name), "synthetic root");
        let shown_bin = listed.groups.iter().find(|group| group.bin).unwrap();
        assert_eq!(
            (shown_bin.id, text(&shown_bin.name)),
            (bin, "synthetic bin")
        );
        let database = |snapshot: &Snapshot| model(snapshot, &key).meta.database_name;
        assert_eq!(database(&named), database(&base), "{name}");

        // One call: a group in the new group, named twice, and the entry
        // into it. The last name holds.
        let edits = [
            group(INNER, GROUP, "synthetic inner"),
            Edit::MoveEntry {
                entry,
                group: INNER,
            },
            rename(INNER, "synthetic inner renamed"),
        ];
        let (nested, found) = step(&named, &key, &edits, NOW + 50);
        assert_eq!(
            found,
            sorted(vec![
                came(INNER, None, parent(GROUP, false)),
                moved(entry, parent(GROUP, false), parent(INNER, false)),
                changed(Place::Metadata(entry)),
            ]),
            "{name}"
        );
        let listed = Kdbx.outline(&nested).unwrap();
        let inner = listed.groups.iter().find(|group| group.id == INNER);
        let inner = inner.unwrap();
        assert_eq!(
            (inner.parent, text(&inner.name)),
            (Some(GROUP), "synthetic inner renamed")
        );
        assert_eq!(shown(&nested, entry), before, "{name}");
        let written = model(&nested, &key);
        let is = entry_of(&written.root, entry).unwrap();
        assert_eq!(is.previous_parent_group, Some(theirs(GROUP)), "{name}");
        assert_eq!(is.history, expected.history, "{name}");

        // There and back in one call: the entry lies where it lay, and says
        // that it came from the group that it left last.
        let edits = [
            Edit::MoveEntry { entry, group: root },
            Edit::MoveEntry {
                entry,
                group: INNER,
            },
        ];
        let (back, found) = step(&nested, &key, &edits, NOW + 60);
        assert_eq!(
            found,
            sorted(vec![changed(Place::Metadata(entry))]),
            "{name}"
        );
        let written = model(&back, &key);
        let is = entry_of(&written.root, entry).unwrap();
        assert_eq!(
            (is.previous_parent_group, is.times.location_changed),
            (Some(theirs(root)), NOW + 60),
            "{name}"
        );

        // A group in the recycle bin lies in the bin, and an entry that is
        // removed from it is removed for good.
        let edits = [
            group(OTHER, bin, "synthetic discarded group"),
            Edit::MoveEntry {
                entry,
                group: OTHER,
            },
        ];
        let (discarded, found) = step(&back, &key, &edits, NOW + 70);
        assert_eq!(
            found,
            sorted(vec![
                came(OTHER, None, parent(bin, true)),
                moved(entry, parent(INNER, false), parent(OTHER, true)),
                changed(Place::Metadata(entry)),
            ]),
            "{name}"
        );
        let listed = Kdbx.outline(&discarded).unwrap();
        let found = listed.entries.iter().find(|found| found.id == entry);
        assert!(found.unwrap().in_bin, "{name}");
        let edits = [Edit::RemoveEntry { entry }];
        let (_, found) = step(&discarded, &key, &edits, NOW + 80);
        let gone = Difference {
            change: Change::Removed,
            place: Place::Entry {
                entry,
                from: parent(OTHER, true),
                to: None,
            },
        };
        assert_eq!(
            found,
            sorted(vec![gone, changed(Place::Database)]),
            "{name}"
        );
    }
}

#[test]
fn an_entry_returns_from_the_recycle_bin_as_it_was() {
    for (name, base, key, entry) in bases() {
        let outline = Kdbx.outline(&base).unwrap();
        let (root, bin) = (outline.root, bin(&outline));
        let before = shown(&base, entry);
        let held = pool(&base, &key);
        let was = model(&base, &key);
        let was = entry_of(&was.root, entry).unwrap().clone();
        assert!(!was.history.is_empty() && !was.binaries.is_empty());
        // Nothing lies in the bin that says where it came from, or the
        // entry is not among those.
        let told = Kdbx.former_groups(&base).unwrap();
        assert!(told.iter().all(|former| former.entry != entry), "{name}");

        // Into the bin: the codec tells the group that it came from.
        let edits = [Edit::RemoveEntry { entry }];
        let (recycled, _) = step(&base, &key, &edits, NOW);
        let told = Kdbx.former_groups(&recycled).unwrap();
        let former = told.iter().find(|former| former.entry == entry);
        assert_eq!(former, Some(&FormerGroup { entry, group: root }), "{name}");

        // Back: the same group, the same fields, attachments and earlier
        // versions. Only the time of the move and the group that it came
        // from say that it was away.
        let edits = [Edit::MoveEntry {
            entry,
            group: former.unwrap().group,
        }];
        let (returned, found) = step(&recycled, &key, &edits, NOW + 10);
        assert_eq!(
            found,
            sorted(vec![
                moved(entry, parent(bin, true), parent(root, false)),
                changed(Place::Metadata(entry)),
            ]),
            "{name}"
        );
        assert_eq!(
            sorted(Kdbx.compare(&base, &returned).unwrap()),
            sorted(vec![changed(Place::Metadata(entry))]),
            "{name}"
        );
        let listed = Kdbx.outline(&returned).unwrap();
        let found = listed.entries.iter().find(|found| found.id == entry);
        let found = found.unwrap();
        assert_eq!((found.group, found.in_bin), (root, false), "{name}");
        assert_eq!(shown(&returned, entry), before, "{name}");
        assert_eq!(pool(&returned, &key), held, "{name}");
        let written = model(&returned, &key);
        let is = entry_of(&written.root, entry).unwrap();
        let mut expected = was;
        expected.times.location_changed = NOW + 10;
        expected.previous_parent_group = Some(theirs(bin));
        assert_eq!(*is, expected, "{name}");
        // It is not in the bin any more, so nothing is told of it.
        let told = Kdbx.former_groups(&returned).unwrap();
        assert!(told.iter().all(|former| former.entry != entry), "{name}");
    }
}

#[test]
fn the_former_group_is_told_only_where_the_entry_can_return_to_it() {
    // The entry in the recycle bin of the reference, with every group that
    // a file may name as the one it came from.
    let reference = case("ref-keepassxc");
    let base = open(reference.file, &reference.key());
    let outline = Kdbx.outline(&base).unwrap();
    let (root, bin) = (outline.root, bin(&outline));
    let discarded = outline.entries.iter().find(|entry| entry.in_bin).unwrap();
    let live = outline.entries.iter().find(|entry| !entry.in_bin).unwrap();
    let (discarded, live) = (discarded.id, live.id);
    let told = |named: Option<Uuid>, more: fn(&mut ov_kdbx::model::Database)| {
        let (file, key) = remade(|model| {
            // A group outside the bin and a group in it.
            let outside = ov_kdbx::model::Group::new(theirs(GROUP), "synthetic outside", 0);
            let inside = ov_kdbx::model::Group::new(theirs(INNER), "synthetic inside", 0);
            model.root.groups[0].groups.push(inside);
            model.root.groups.push(outside);
            model.root.groups[0].entries[0].previous_parent_group = named.map(theirs);
            more(model);
        });
        let snapshot = Kdbx.open(&file, &key).unwrap();
        let mut told = Kdbx.former_groups(&snapshot).unwrap();
        told.sort_by_key(|former| former.entry.0);
        told
    };
    let returns = |group| {
        vec![FormerGroup {
            entry: discarded,
            group,
        }]
    };
    let nothing = |_: &mut ov_kdbx::model::Database| {};
    // A group outside the bin, the root group too.
    assert_eq!(told(Some(root), nothing), returns(root));
    assert_eq!(told(Some(GROUP), nothing), returns(GROUP));
    // No group, a group that is not there, the bin and a group in the bin.
    assert_eq!(told(None, nothing), []);
    assert_eq!(told(Some(Uuid([0; 16])), nothing), []);
    assert_eq!(told(Some(Uuid([0x77; 16])), nothing), []);
    assert_eq!(told(Some(bin), nothing), []);
    assert_eq!(told(Some(INNER), nothing), []);
    // An entry outside the bin is not told of, whatever it names, and one
    // deeper in the bin is.
    let both = |model: &mut ov_kdbx::model::Database| {
        model.root.entries[0].previous_parent_group = Some(model.root.groups[1].uuid);
        let mut deeper = model.root.entries[0].clone();
        deeper.uuid = ov_kdbx::model::Uuid::from_bytes([0x4e; 16]);
        deeper.previous_parent_group = Some(model.root.uuid);
        model.root.groups[0].groups[0].entries.push(deeper);
    };
    let found = told(Some(GROUP), both);
    assert!(found.iter().all(|former| former.entry != live));
    let mut expected = returns(GROUP);
    expected.push(FormerGroup {
        entry: NEW,
        group: root,
    });
    expected.sort_by_key(|former| former.entry.0);
    assert_eq!(found, expected);

    // A database that keeps no recycle bin has nothing to return, and a
    // read-only one is asked like any other.
    let plain = case("ref-no-bin");
    let snapshot = open(plain.file, &plain.key());
    assert_eq!(Kdbx.former_groups(&snapshot).unwrap(), []);
    let rich = case("ref-rich").open().unwrap();
    assert!(Kdbx.read_only(&rich).is_some());
    Kdbx.former_groups(&rich).unwrap();
}

#[test]
fn a_removal_for_good_takes_the_attachments_of_the_entry_out_of_the_file() {
    let orphan = b"synthetic-marker-orphan".to_vec();
    let shared = b"synthetic-marker-shared-with-an-entry".to_vec();
    let earlier = b"synthetic-marker-shared-with-an-earlier-version".to_vec();
    let own = b"synthetic-marker-own-current".to_vec();
    let former = b"synthetic-marker-own-former".to_vec();

    // The reference with an attachment that no entry names, and a file that
    // the codec created. Each has the entry that is removed, with an
    // attachment and an earlier version, and gets another entry.
    let (file, key) = remade(|model| {
        model.binaries.push(ov_kdbx::model::Binary {
            data: zeroize::Zeroizing::new(b"synthetic-marker-orphan".to_vec()),
            protected: true,
        });
    });
    let written = open(&file, &key);
    let live = Kdbx.outline(&written).unwrap();
    let live = live.entries.iter().find(|entry| !entry.in_bin).unwrap().id;
    let mut all = vec![("keepassxc", written, key, live, true)];
    for (name, base, key, entry) in bases() {
        if name == "created" {
            all.push((name, base, key, entry, false));
        }
    }

    for (name, base, key, entry, orphaned) in all {
        let root = Kdbx.outline(&base).unwrap().root;
        assert_eq!(pool(&base, &key).contains(&orphan), orphaned, "{name}");
        // What only the entry names, and what it named once.
        let edits = [
            add(OTHER, root, "synthetic other"),
            attach(entry, "own.bin", &former),
        ];
        let state = Kdbx.edit(&base, &edits, NOW).unwrap();
        let edits = [attach(entry, "own.bin", &own)];
        let state = Kdbx.edit(&state, &edits, NOW + 1).unwrap();
        // What another entry names too, and what an earlier version of
        // another entry names.
        let edits = [
            attach(entry, "shared.bin", &shared),
            attach(OTHER, "shared.bin", &shared),
            attach(entry, "earlier.bin", &earlier),
            attach(OTHER, "earlier.bin", &earlier),
        ];
        let state = Kdbx.edit(&state, &edits, NOW + 2).unwrap();
        let edits = [Edit::RemoveAttachment {
            entry: OTHER,
            name: "earlier.bin".into(),
        }];
        let state = saved(&Kdbx.edit(&state, &edits, NOW + 3).unwrap(), &key);
        let before = pool(&state, &key);
        for content in [&shared, &earlier, &own, &former] {
            let count = before.iter().filter(|held| *held == content).count();
            assert_eq!(count, 1, "{name}");
        }
        let other = shown(&state, OTHER);

        // In the bin it keeps everything.
        let removal = [Edit::RemoveEntry { entry }];
        let (recycled, _) = step(&state, &key, &removal, NOW + 4);
        assert_eq!(pool(&recycled, &key), before, "{name}");

        // Removed for good: of the attachments before, those stay that the
        // other entry names, itself or in its earlier version, and the one
        // that nothing named. They stay in their order.
        let (purged, found) = step(&recycled, &key, &removal, NOW + 5);
        assert_eq!(found.len(), 2, "{name}: {found:?}");
        let stays = |held: &&Vec<u8>| [&shared, &earlier, &orphan].contains(held);
        let expected: Vec<_> = before.iter().filter(stays).cloned().collect();
        assert_eq!(expected.len(), 2 + usize::from(orphaned), "{name}");
        let after = pool(&purged, &key);
        assert_eq!(after, expected, "{name}");
        for content in [&own, &former] {
            assert!(!after.contains(content), "{name}");
        }
        // The other entry is as it was, and so is its earlier version.
        assert_eq!(shown(&purged, OTHER), other, "{name}");
        let written = model(&purged, &key);
        let is = entry_of(&written.root, OTHER).unwrap();
        let named = |entry: &ov_kdbx::model::Entry| {
            let names = entry.binaries.iter();
            let names = names.map(|name| {
                let content = written.binaries[name.index as usize].data.to_vec();
                (name.name.clone(), content)
            });
            names.collect::<Vec<_>>()
        };
        assert_eq!(named(is), [("shared.bin".to_owned(), shared.clone())]);
        let was = is.history.last().unwrap();
        assert_eq!(
            named(was),
            [
                ("shared.bin".to_owned(), shared.clone()),
                ("earlier.bin".to_owned(), earlier.clone())
            ],
            "{name}"
        );

        // In one call: set, into the bin and out of the file. What the
        // call brought in is not stored either.
        let edits = [
            attach(entry, "late.bin", b"synthetic-marker-late"),
            Edit::RemoveEntry { entry },
            Edit::RemoveEntry { entry },
        ];
        let (at_once, _) = step(&state, &key, &edits, NOW + 6);
        assert_eq!(pool(&at_once, &key), expected, "{name}");
    }

    // A database that keeps no recycle bin: the first removal is for good.
    let plain = case("ref-no-bin");
    let key = plain.key();
    let base = open(plain.file, &key);
    let entry = Kdbx.outline(&base).unwrap().entries[0].id;
    let held = pool(&base, &key);
    let edits = [attach(entry, "own.bin", &own)];
    let (attached, _) = step(&base, &key, &edits, NOW);
    assert!(pool(&attached, &key).contains(&own));
    let (purged, _) = step(&attached, &key, &[Edit::RemoveEntry { entry }], NOW + 1);
    let after = pool(&purged, &key);
    assert!(!after.contains(&own));
    assert!(after.iter().all(|content| held.contains(content)));
}

#[test]
fn a_group_or_a_move_that_cannot_be_made_says_what_to_do() {
    let (_, base, key, entry) = bases().remove(0);
    let outline = Kdbx.outline(&base).unwrap();
    let (root, bin) = (outline.root, bin(&outline));
    let absent = Uuid([0x77; 16]);
    let refused = |base: &Snapshot, edits: &[Edit]| {
        let refusal = Kdbx.edit(base, edits, NOW).unwrap_err();
        // What is wrong, then what to do.
        assert!(refusal.detail.contains(": "));
        (refusal.reason, code(&refusal))
    };
    let taken = (Reason::InvalidEdit, "identity-in-use");
    let unnamed = (Reason::InvalidEdit, "edit-name");
    let no_group = (Reason::NotFound, "no-group");

    // A new group needs an identity of its own, a group to lie in and a
    // name.
    for identity in [Uuid([0; 16]), root, bin, entry] {
        assert_eq!(refused(&base, &[group(identity, root, "synthetic")]), taken);
    }
    let twice = [
        group(GROUP, root, "synthetic"),
        group(GROUP, bin, "synthetic"),
    ];
    assert_eq!(refused(&base, &twice), taken);
    let both = [
        group(GROUP, root, "synthetic"),
        add(GROUP, root, "synthetic"),
    ];
    assert_eq!(refused(&base, &both), taken);
    let both = [
        add(OTHER, root, "synthetic"),
        group(OTHER, root, "synthetic"),
    ];
    assert_eq!(refused(&base, &both), taken);
    assert_eq!(
        refused(&base, &[group(GROUP, absent, "synthetic")]),
        no_group
    );
    assert_eq!(
        refused(&base, &[group(GROUP, entry, "synthetic")]),
        no_group
    );
    assert_eq!(refused(&base, &[group(GROUP, root, "")]), unnamed);
    let binary = |name: Vec<u8>| Edit::AddGroup {
        group: GROUP,
        parent: root,
        name: Secret::from(name),
    };
    assert_eq!(
        refused(&base, &[binary(vec![0xff, 0xfe])]),
        (Reason::InvalidEdit, "value-text")
    );
    // The identity of an entry that was removed for good stays taken.
    let removal = [Edit::RemoveEntry { entry }, Edit::RemoveEntry { entry }];
    let purged = Kdbx.edit(&base, &removal, NOW).unwrap();
    assert_eq!(refused(&purged, &[group(entry, root, "synthetic")]), taken);

    // A name is given to a group that is there, and it is not empty.
    assert_eq!(refused(&base, &[rename(absent, "synthetic")]), no_group);
    assert_eq!(refused(&base, &[rename(entry, "synthetic")]), no_group);
    assert_eq!(refused(&base, &[rename(root, "")]), unnamed);

    // An entry that is there moves into a group that is there.
    let to = |entry, group| [Edit::MoveEntry { entry, group }];
    assert_eq!(
        refused(&base, &to(absent, root)),
        (Reason::NotFound, "no-entry")
    );
    assert_eq!(refused(&base, &to(entry, absent)), no_group);
    assert_eq!(refused(&base, &to(entry, entry)), no_group);
    assert_eq!(
        refused(&purged, &to(entry, root)),
        (Reason::NotFound, "no-entry")
    );
    // All or none: a list that fails at its last edit changes nothing.
    let edits = [
        group(GROUP, root, "synthetic"),
        Edit::MoveEntry {
            entry,
            group: GROUP,
        },
        rename(absent, "synthetic"),
    ];
    assert_eq!(refused(&base, &edits), no_group);
    assert_eq!(
        Kdbx.outline(&base).unwrap().groups.len(),
        outline.groups.len()
    );

    // A name comes back as it was entered.
    let names = [
        " ",
        "  spaces at both ends  ",
        "<markup> & \"quotes\" 'too' ]]> &amp; &#10;",
        "кириллица, 日本語, emoji 🔑, combining e\u{301}",
        "a/slash and a\\backslash",
    ];
    for name in names {
        let edits = [group(GROUP, root, "synthetic"), rename(GROUP, name)];
        let named = saved(&Kdbx.edit(&base, &edits, NOW).unwrap(), &key);
        let listed = Kdbx.outline(&named).unwrap();
        let found = listed.groups.iter().find(|group| group.id == GROUP);
        assert_eq!(text(&found.unwrap().name), name);
    }
    // The XML cannot hold a control character, and the name of a group
    // stands in it as plain text: such a name is refused, and nothing is
    // changed.
    for name in ["a\u{1}control", "a\u{0}zero", "\u{ffff}"] {
        let lost = (Reason::InvalidEdit, "edit-lost");
        assert_eq!(
            refused(&base, &[group(GROUP, root, name)]),
            lost,
            "{name:?}"
        );
        assert_eq!(refused(&base, &[rename(root, name)]), lost, "{name:?}");
    }
}
