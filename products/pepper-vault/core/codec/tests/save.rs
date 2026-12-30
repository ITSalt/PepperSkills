//! Edit, encode and create: after a save and a new open, only what was
//! edited has changed, on a file that the codec created and on the reference
//! that KeePassXC wrote.
#![cfg(feature = "kdbx")]
mod support;

use pepper_vault_codec::kdbx::{Kdbx, Snapshot};
use pepper_vault_codec::{
    Browse, Change, Codec, Difference, Edit, Key, Outline, Parent, Place, Reason, Secret, Uuid,
};
use pepper_vault_kdbx_reader::inspect;
use support::{case, code, key, verdict};

const NOW: i64 = 1_800_000_000;
const NEW: Uuid = Uuid([0x4e; 16]);
const PASSPHRASE: &[u8] = b"synthetic-marker-passphrase-created";

fn secret(text: &str) -> Secret {
    Secret::from(text.to_owned())
}

fn text(secret: &Secret) -> &str {
    std::str::from_utf8(secret.expose()).unwrap()
}

/// The two bases: a file that the codec created, and the reference that
/// KeePassXC wrote.
fn bases() -> Vec<(&'static str, Vec<u8>, Key)> {
    let created = key(PASSPHRASE, None);
    let file = Kdbx.create(&created, "synthetic", NOW - 100).unwrap();
    let reference = case("ref-keepassxc");
    vec![
        ("created", file, created),
        ("keepassxc", reference.file.to_vec(), reference.key()),
    ]
}

fn open(file: &[u8], key: &Key) -> Snapshot {
    let opened = Kdbx.open(file, key);
    assert_eq!(verdict(&opened), "writable");
    opened.unwrap()
}

fn add(entry: Uuid, group: Uuid) -> Edit {
    Edit::AddEntry {
        entry,
        group,
        title: secret("synthetic title"),
        username: secret("synthetic user"),
        password: secret("synthetic-marker-password"),
        url: secret("https://synthetic.invalid/"),
        notes: secret("two\nlines"),
    }
}

fn set(entry: Uuid, name: &str, value: &str, protected: bool) -> Edit {
    Edit::SetField {
        entry,
        name: name.into(),
        value: secret(value),
        protected,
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

fn field(entry: Uuid, name: &str, change: Change) -> Difference {
    let name = name.into();
    Difference {
        change,
        place: Place::Field { entry, name },
    }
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

#[test]
fn an_entry_is_added_changed_and_recycled() {
    for (name, file, key) in bases() {
        let base = open(&file, &key);
        let outline = Kdbx.outline(&base).unwrap();
        let (root, bin) = (outline.root, bin(&outline));
        let parent = |group, recycled| Some(Parent { group, recycled });

        // Added: the entry and nothing else.
        let added = Kdbx.edit(&base, &[add(NEW, root)], NOW).unwrap();
        let added = saved(&added, &key);
        let whole = |change, from, to| Difference {
            change,
            place: Place::Entry {
                entry: NEW,
                from,
                to,
            },
        };
        assert_eq!(
            Kdbx.compare(&base, &added).unwrap(),
            [whole(Change::Added, None, parent(root, false))],
            "{name}"
        );
        assert_eq!(
            text(&Kdbx.read(&added, NEW, "Password").unwrap()),
            "synthetic-marker-password"
        );
        assert_eq!(
            text(&Kdbx.read(&added, NEW, "Notes").unwrap()),
            "two\nlines"
        );
        let listed = Kdbx.outline(&added).unwrap();
        assert_eq!(listed.entries.len(), outline.entries.len() + 1, "{name}");
        let entry = listed.entries.iter().find(|entry| entry.id == NEW).unwrap();
        assert_eq!(
            (text(&entry.title), text(&entry.username), text(&entry.url)),
            (
                "synthetic title",
                "synthetic user",
                "https://synthetic.invalid/"
            )
        );
        assert_eq!(
            (entry.group, entry.modified, entry.in_bin),
            (root, NOW, false)
        );
        let names = entry.fields.iter();
        let names: Vec<_> = names
            .map(|field| (field.name.as_str(), field.protected))
            .collect();
        assert_eq!(
            names,
            [
                ("Title", false),
                ("UserName", false),
                ("Password", true),
                ("URL", false),
                ("Notes", false)
            ]
        );

        // Changed: two fields of that entry, one of them new, with the
        // former state in its history and its times.
        let edits = [
            set(NEW, "Password", "synthetic-marker-second", true),
            set(NEW, "Extra", "synthetic extra", false),
        ];
        let edited = saved(&Kdbx.edit(&added, &edits, NOW + 10).unwrap(), &key);
        assert_eq!(
            sorted(Kdbx.compare(&added, &edited).unwrap()),
            sorted(vec![
                field(NEW, "Password", Change::Changed),
                field(NEW, "Extra", Change::Added),
                changed(Place::History { entry: NEW }),
                changed(Place::Metadata(NEW)),
            ]),
            "{name}"
        );
        assert_eq!(
            text(&Kdbx.read(&edited, NEW, "Password").unwrap()),
            "synthetic-marker-second"
        );
        assert_eq!(
            text(&Kdbx.read(&edited, NEW, "Extra").unwrap()),
            "synthetic extra"
        );
        // The snapshot before is as it was.
        assert_eq!(
            text(&Kdbx.read(&added, NEW, "Password").unwrap()),
            "synthetic-marker-password"
        );

        // Recycled: the entry moves into the bin, and its times say so.
        let removal = [Edit::RemoveEntry { entry: NEW }];
        let recycled = saved(&Kdbx.edit(&edited, &removal, NOW + 20).unwrap(), &key);
        assert_eq!(
            sorted(Kdbx.compare(&edited, &recycled).unwrap()),
            sorted(vec![
                whole(Change::Changed, parent(root, false), parent(bin, true)),
                changed(Place::Metadata(NEW)),
            ]),
            "{name}"
        );
        let listed = Kdbx.outline(&recycled).unwrap();
        let entry = listed.entries.iter().find(|entry| entry.id == NEW).unwrap();
        assert_eq!((entry.group, entry.in_bin), (bin, true));

        // From the bin it is removed for good, which leaves a deletion mark.
        let purged = saved(&Kdbx.edit(&recycled, &removal, NOW + 30).unwrap(), &key);
        assert_eq!(
            sorted(Kdbx.compare(&recycled, &purged).unwrap()),
            sorted(vec![
                whole(Change::Removed, parent(bin, true), None),
                changed(Place::Database),
            ]),
            "{name}"
        );
        // The identity stays known by its mark.
        let again = Kdbx.edit(&purged, &[add(NEW, root)], NOW + 40).unwrap_err();
        assert_eq!(code(&again), "identity-in-use");
    }
}

#[test]
fn two_saves_of_one_database_share_no_salt_and_no_iv() {
    let (_, file, key) = bases().remove(0);
    let base = open(&file, &key);
    let edited = Kdbx.edit(&base, &[add(NEW, Kdbx.outline(&base).unwrap().root)], NOW);
    let edited = edited.unwrap();
    let files = [
        file.clone(),
        Kdbx.encode(&base, &key).unwrap(),
        Kdbx.encode(&edited, &key).unwrap(),
        Kdbx.encode(&edited, &key).unwrap(),
    ];
    for (index, one) in files.iter().enumerate() {
        for other in &files[..index] {
            let (one, other) = (inspect(one).unwrap(), inspect(other).unwrap());
            assert_ne!(one.salt, other.salt);
            assert_ne!(one.seed, other.seed);
            assert_ne!(one.iv, other.iv);
        }
    }
}

#[test]
fn an_edit_that_cannot_be_made_says_what_to_do() {
    let (_, file, key) = bases().remove(0);
    let base = open(&file, &key);
    let root = Kdbx.outline(&base).unwrap().root;
    let absent = Uuid([0x77; 16]);
    let refused = |edits: &[Edit]| {
        let refusal = Kdbx.edit(&base, edits, NOW).unwrap_err();
        // What is wrong, then what to do.
        assert!(refusal.detail.contains(": "));
        (refusal.reason, code(&refusal))
    };
    assert_eq!(refused(&[]), (Reason::InvalidEdit, "no-edit"));
    assert_eq!(
        refused(&[set(absent, "Title", "x", false)]),
        (Reason::NotFound, "no-entry")
    );
    assert_eq!(refused(&[add(NEW, absent)]), (Reason::NotFound, "no-group"));
    assert_eq!(
        refused(&[add(Uuid([0; 16]), root)]),
        (Reason::InvalidEdit, "identity-in-use")
    );
    assert_eq!(
        refused(&[add(root, root)]),
        (Reason::InvalidEdit, "identity-in-use")
    );
    // All or none: a list that fails at its second edit changes nothing.
    assert_eq!(
        refused(&[add(NEW, root), add(NEW, root)]),
        (Reason::InvalidEdit, "identity-in-use")
    );
    assert_eq!(Kdbx.outline(&base).unwrap().entries.len(), 0);

    // A database that keeps no recycle bin: the entry is removed for good.
    let reference = case("ref-no-bin");
    let kept = open(reference.file, &reference.key());
    let outline = Kdbx.outline(&kept).unwrap();
    assert!(outline.groups.iter().all(|group| !group.bin));
    let entry = outline.entries[0].id;
    let removal = [Edit::RemoveEntry { entry }];
    let purged = Kdbx.edit(&kept, &removal, NOW).unwrap();
    assert_eq!(Kdbx.outline(&purged).unwrap().entries.len(), 0);

    // The same database with the recycle bin switched on, as a program
    // leaves it that makes the bin at the first removal: there is none yet.
    let theirs = ov_kdbx::CompositeKey::new().with_password(reference.passphrase);
    let mut model = ov_kdbx::read(reference.file, &theirs).unwrap();
    assert!(!model.meta.recycle_bin_enabled && model.meta.recycle_bin_uuid.is_none());
    model.meta.recycle_bin_enabled = true;
    let waiting = open(&ov_kdbx::write(&model, &theirs).unwrap(), &reference.key());
    let refusal = Kdbx.edit(&waiting, &removal, NOW).unwrap_err();
    assert_eq!(
        (refusal.reason, code(&refusal)),
        (Reason::InvalidEdit, "no-recycle-bin")
    );
    assert!(refusal.detail.contains("has none yet") && refusal.detail.contains(": remove"));
    // Everything else can be done there.
    let edits = [set(entry, "Title", "synthetic renamed", false)];
    saved(&Kdbx.edit(&waiting, &edits, NOW).unwrap(), &reference.key());
}

fn place(entry: Uuid, name: &str, attachment: bool) -> Place {
    let name = name.into();
    match attachment {
        true => Place::Attachment { entry, name },
        false => Place::Field { entry, name },
    }
}

/// What every change of an entry that was there before brings along.
fn touched(entry: Uuid, mut more: Vec<Difference>) -> Vec<String> {
    more.push(changed(Place::History { entry }));
    more.push(changed(Place::Metadata(entry)));
    sorted(more)
}

/// The content of the attachments that a file holds, by the own reader.
fn pool(file: &[u8], key: &Key) -> Vec<Vec<u8>> {
    let key_file = key.key_file.as_ref().map(Secret::expose);
    let document = pepper_vault_kdbx_reader::read(file, key.passphrase.expose(), key_file);
    let pool = document.unwrap().pool;
    pool.iter().map(|one| one.content.to_vec()).collect()
}

#[test]
fn fields_and_attachments_are_set_and_removed() {
    for (name, file, key) in bases() {
        // An entry that was there before the edits, with its own history:
        // the one of the reference, and one that is saved first.
        let mut base = open(&file, &key);
        let outline = Kdbx.outline(&base).unwrap();
        let entry = match outline.entries.iter().find(|entry| !entry.in_bin) {
            Some(entry) => entry.id,
            None => {
                let added = Kdbx.edit(&base, &[add(NEW, outline.root)], NOW).unwrap();
                base = saved(&added, &key);
                NEW
            }
        };
        let step = |before: &Snapshot, edits: &[Edit], at: i64| {
            let after = saved(&Kdbx.edit(before, edits, at).unwrap(), &key);
            let found = sorted(Kdbx.compare(before, &after).unwrap());
            (after, found)
        };
        let difference = |change, name: &str, attachment| Difference {
            change,
            place: place(entry, name, attachment),
        };

        // The protection of a field alone, with its value as it was.
        let user = Kdbx.read(&base, entry, "UserName").unwrap();
        let edits = [set(entry, "UserName", text(&user), true)];
        let (protected, found) = step(&base, &edits, NOW + 1);
        let name_of = |name: &str| name.to_owned();
        let protection = changed(Place::Protection {
            entry,
            name: name_of("UserName"),
        });
        assert_eq!(found, touched(entry, vec![protection]), "{name}");
        assert_eq!(
            Kdbx.read(&protected, entry, "UserName").unwrap().expose(),
            user.expose()
        );

        // A field is removed.
        let edits = [Edit::RemoveField {
            entry,
            name: "URL".into(),
        }];
        let (removed, found) = step(&protected, &edits, NOW + 2);
        assert_eq!(
            found,
            touched(entry, vec![difference(Change::Removed, "URL", false)]),
            "{name}"
        );
        let gone = Kdbx.read(&removed, entry, "URL").unwrap_err();
        assert_eq!(gone.reason, Reason::NotFound);
        let again = Kdbx.edit(&removed, &edits, NOW + 3).unwrap_err();
        assert_eq!((again.reason, code(&again)), (Reason::NotFound, "no-field"));

        // An attachment comes, gets another content and goes.
        let attach = |content: &[u8]| Edit::SetAttachment {
            entry,
            name: "synthetic.bin".into(),
            content: Secret::from(content.to_vec()),
        };
        let first = b"synthetic-marker-attachment-one\x00\xff".to_vec();
        let second = b"synthetic-marker-attachment-two".to_vec();
        let (attached, found) = step(&removed, &[attach(&first)], NOW + 4);
        assert_eq!(
            found,
            touched(
                entry,
                vec![difference(Change::Added, "synthetic.bin", true)]
            ),
            "{name}"
        );
        let listed = Kdbx.outline(&attached).unwrap();
        let listed = listed.entries.iter().find(|one| one.id == entry).unwrap();
        assert!(listed.attachments.contains(&name_of("synthetic.bin")));
        assert!(pool(&Kdbx.encode(&attached, &key).unwrap(), &key).contains(&first));

        let (replaced, found) = step(&attached, &[attach(&second)], NOW + 5);
        assert_eq!(
            found,
            touched(
                entry,
                vec![difference(Change::Changed, "synthetic.bin", true)]
            ),
            "{name}"
        );
        // The earlier version still names the first content.
        let held = pool(&Kdbx.encode(&replaced, &key).unwrap(), &key);
        assert!(held.contains(&first) && held.contains(&second));

        let edits = [Edit::RemoveAttachment {
            entry,
            name: "synthetic.bin".into(),
        }];
        let (detached, found) = step(&replaced, &edits, NOW + 6);
        assert_eq!(
            found,
            touched(
                entry,
                vec![difference(Change::Removed, "synthetic.bin", true)]
            ),
            "{name}"
        );
        let again = Kdbx.edit(&detached, &edits, NOW + 7).unwrap_err();
        assert_eq!(
            (again.reason, code(&again)),
            (Reason::NotFound, "no-attachment")
        );

        // Several edits of one entry in one call keep one earlier version,
        // and from the first snapshot to the last everything is listed once.
        let edits = [
            set(entry, "Title", "synthetic first", false),
            set(entry, "Title", "synthetic second", false),
            set(entry, "Extra", "synthetic extra", true),
        ];
        let (last, found) = step(&detached, &edits, NOW + 8);
        assert_eq!(
            found,
            touched(
                entry,
                vec![
                    difference(Change::Changed, "Title", false),
                    difference(Change::Added, "Extra", false),
                ]
            ),
            "{name}"
        );
        assert_eq!(
            text(&Kdbx.read(&last, entry, "Title").unwrap()),
            "synthetic second"
        );
        assert_eq!(
            sorted(Kdbx.compare(&base, &last).unwrap()),
            touched(
                entry,
                vec![
                    protection_of(entry, "UserName"),
                    difference(Change::Removed, "URL", false),
                    difference(Change::Changed, "Title", false),
                    difference(Change::Added, "Extra", false),
                ]
            ),
            "{name}"
        );
    }
}

fn protection_of(entry: Uuid, name: &str) -> Difference {
    let name = name.into();
    changed(Place::Protection { entry, name })
}

#[test]
fn the_outline_shows_the_groups_and_entries() {
    // The reference that KeePassXC wrote.
    let reference = case("ref-keepassxc");
    let outline = Kdbx
        .outline(&open(reference.file, &reference.key()))
        .unwrap();
    let groups: Vec<_> = outline.groups.iter().collect();
    let [root, trash] = groups[..] else {
        panic!("{}", groups.len());
    };
    assert_eq!(
        (root.id, root.parent, text(&root.name), root.bin),
        (outline.root, None, "marker-root", false)
    );
    assert_eq!(
        (trash.parent, text(&trash.name), trash.bin),
        (Some(root.id), "marker-trash", true)
    );
    let entries: Vec<_> = outline.entries.iter().collect();
    let [live, discarded] = entries[..] else {
        panic!("{}", entries.len());
    };
    assert_eq!(
        (
            live.group,
            text(&live.title),
            text(&live.username),
            text(&live.url),
            live.in_bin
        ),
        (
            root.id,
            "marker-title",
            "marker-xc-user",
            "urn:marker:url",
            false
        )
    );
    assert_eq!(live.modified, 1_798_451_735);
    assert_eq!(live.attachments, ["marker-current.bin"]);
    let field = |name: &str, protected| pepper_vault_codec::FieldInfo {
        name: name.into(),
        protected,
    };
    assert_eq!(
        live.fields,
        [
            field("Empty", false),
            field("EmptyProtected", true),
            field("Multiline", true),
            field("Notes", false),
            field("Password", true),
            field("PlainLines", false),
            field("Title", false),
            field("URL", false),
            field("UserName", false),
        ]
    );
    assert_eq!(
        (
            discarded.group,
            text(&discarded.title),
            discarded.in_bin,
            discarded.attachments.len()
        ),
        (trash.id, "marker-discarded", true, 0)
    );
    // Every value that the outline shows is the one that `read` gives.
    let snapshot = open(reference.file, &reference.key());
    for entry in &outline.entries {
        for (name, shown) in [
            ("Title", &entry.title),
            ("UserName", &entry.username),
            ("URL", &entry.url),
        ] {
            let read = Kdbx.read(&snapshot, entry.id, name).unwrap();
            assert_eq!(read.expose(), shown.expose(), "{name}");
        }
    }

    // A created database: the root group named as the database, and the
    // recycle bin in it.
    let key = key(PASSPHRASE, None);
    let file = Kdbx.create(&key, "synthetic name", NOW).unwrap();
    let outline = Kdbx.outline(&open(&file, &key)).unwrap();
    let groups: Vec<_> = outline.groups.iter().collect();
    let [root, trash] = groups[..] else {
        panic!("{}", groups.len());
    };
    assert_eq!(
        (root.id, root.parent, text(&root.name), root.bin),
        (outline.root, None, "synthetic name", false)
    );
    assert_eq!((trash.parent, trash.bin), (Some(root.id), true));
    assert!(outline.entries.is_empty());
    // Two created databases share no identity and no file.
    let other = Kdbx.create(&key, "synthetic name", NOW).unwrap();
    let other = Kdbx.outline(&open(&other, &key)).unwrap();
    assert_ne!(other.root, outline.root);
    assert_ne!(other.groups[1].id, trash.id);

    // A read-only database is listed too.
    let reference = case("ref-rich");
    let snapshot = reference.open().unwrap();
    assert!(Kdbx.read_only(&snapshot).is_some());
    assert!(!Kdbx.outline(&snapshot).unwrap().entries.is_empty());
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

#[test]
fn the_history_limit_is_held_for_the_edited_entry_alone() {
    // The settings keep one earlier version, and the entry in the root
    // group has three: more than the limit, and not this program's doing.
    let (file, key) = remade(|model| {
        assert_eq!(model.root.entries[0].history.len(), 3);
        model.meta.history_max_items = 1;
    });
    let base = open(&file, &key);
    let outline = Kdbx.outline(&base).unwrap();
    let long = outline.entries.iter().find(|entry| !entry.in_bin).unwrap();
    let other = outline.entries.iter().find(|entry| entry.in_bin).unwrap();

    // An edit of the other entry says nothing about this one, and the three
    // versions are still there after the save.
    let edits = [set(other.id, "Title", "synthetic renamed", false)];
    let edited = saved(&Kdbx.edit(&base, &edits, NOW).unwrap(), &key);
    assert_eq!(
        sorted(Kdbx.compare(&base, &edited).unwrap()),
        touched(other.id, vec![field(other.id, "Title", Change::Changed)])
    );
    let theirs = ov_kdbx::CompositeKey::new().with_password(case("ref-keepassxc").passphrase);
    let written = Kdbx.encode(&edited, &key).unwrap();
    let model = ov_kdbx::read(&written, &theirs).unwrap();
    assert_eq!(model.root.entries[0].history.len(), 3);
    assert_eq!(model.root.groups[0].entries[0].history.len(), 1);

    // An edit of the long entry itself holds it to the limit.
    let edits = [set(long.id, "Title", "synthetic renamed", false)];
    let edited = saved(&Kdbx.edit(&edited, &edits, NOW + 1).unwrap(), &key);
    let written = Kdbx.encode(&edited, &key).unwrap();
    let model = ov_kdbx::read(&written, &theirs).unwrap();
    assert_eq!(model.root.entries[0].history.len(), 1);
    assert_eq!(
        *model.root.entries[0].history[0]
            .field("Title")
            .unwrap()
            .value,
        "marker-title"
    );
}

#[test]
fn an_attachment_that_no_entry_names_is_kept_as_it_is() {
    let orphan = b"synthetic-marker-orphan".to_vec();
    let (file, key) = remade(|model| {
        model.binaries.push(ov_kdbx::model::Binary {
            data: zeroize::Zeroizing::new(b"synthetic-marker-orphan".to_vec()),
            protected: true,
        });
    });
    assert!(pool(&file, &key).contains(&orphan));
    // Such a database opens for writing, and a save keeps the attachment.
    let base = open(&file, &key);
    let entry = Kdbx.outline(&base).unwrap().entries[0].id;
    let edits = [set(entry, "Title", "synthetic renamed", false)];
    let edited = saved(&Kdbx.edit(&base, &edits, NOW).unwrap(), &key);
    assert!(pool(&Kdbx.encode(&edited, &key).unwrap(), &key).contains(&orphan));
}

#[test]
fn content_that_one_call_sets_and_gives_up_is_not_stored() {
    let reference = case("ref-keepassxc");
    let key = reference.key();
    let base = open(reference.file, &key);
    let outline = Kdbx.outline(&base).unwrap();
    let entry = outline
        .entries
        .iter()
        .find(|entry| !entry.in_bin)
        .unwrap()
        .id;
    let attach = |name: &str, content: &[u8]| Edit::SetAttachment {
        entry,
        name: name.into(),
        content: Secret::from(content.to_vec()),
    };
    // One attachment is set twice, another is set and removed: of the four
    // contents only the last of the first is named in the end.
    let edits = [
        attach("synthetic-one.bin", b"synthetic-marker-given-up-one"),
        attach("synthetic-two.bin", b"synthetic-marker-given-up-two"),
        attach("synthetic-one.bin", b"synthetic-marker-named"),
        Edit::RemoveAttachment {
            entry,
            name: "synthetic-two.bin".into(),
        },
    ];
    let edited = Kdbx.edit(&base, &edits, NOW).unwrap();
    let file = Kdbx.encode(&edited, &key).unwrap();
    Kdbx.check(&file, &key, &edited).unwrap();
    let mut expected = pool(reference.file, &key);
    expected.push(b"synthetic-marker-named".to_vec());
    assert_eq!(pool(&file, &key), expected);
    assert_eq!(
        sorted(Kdbx.compare(&base, &edited).unwrap()),
        touched(
            entry,
            vec![Difference {
                change: Change::Added,
                place: place(entry, "synthetic-one.bin", true),
            }]
        )
    );
}

#[test]
fn an_attachment_whose_name_stands_twice_is_removed_and_set_in_one_call() {
    // Another program may leave one name twice in an entry.
    let (file, key) = remade(|model| {
        model.binaries.push(ov_kdbx::model::Binary {
            data: zeroize::Zeroizing::new(b"synthetic-marker-twice".to_vec()),
            protected: true,
        });
        let entry = &mut model.root.entries[0];
        let name = entry.binaries[0].name.clone();
        entry
            .binaries
            .push(ov_kdbx::model::BinaryRef { name, index: 2 });
    });
    let base = open(&file, &key);
    let outline = Kdbx.outline(&base).unwrap();
    let found = outline.entries.iter().find(|entry| !entry.in_bin).unwrap();
    let (entry, name) = (found.id, found.attachments[0].clone());
    assert_eq!(found.attachments, [name.clone(), name.clone()]);
    // The removal takes both, and the set after it adds one.
    let edits = [
        Edit::RemoveAttachment {
            entry,
            name: name.clone(),
        },
        Edit::SetAttachment {
            entry,
            name: name.clone(),
            content: Secret::from(b"synthetic-marker-once".to_vec()),
        },
    ];
    let edited = saved(&Kdbx.edit(&base, &edits, NOW).unwrap(), &key);
    let outline = Kdbx.outline(&edited).unwrap();
    let found = outline.entries.iter().find(|found| found.id == entry);
    assert_eq!(found.unwrap().attachments, std::slice::from_ref(&name));
    assert_eq!(
        sorted(Kdbx.compare(&base, &edited).unwrap()),
        touched(entry, vec![changed(place(entry, &name, true))])
    );
}

#[test]
fn every_writable_file_of_the_corpus_is_edited_and_saved() {
    // Files of two versions, with a key file, without a recycle bin, with
    // empty values, sparse settings and whatever else opens for writing:
    // edits of every kind but a removal and a save go through for each, and
    // `encode` has held the file to the snapshot before it gave it out.
    let mut count = 0;
    for case in support::CASES {
        if case.verdict != "writable" {
            continue;
        }
        count += 1;
        let key = case.key();
        let base = open(case.file, &key);
        let outline = Kdbx.outline(&base).unwrap();
        let mut edits = vec![add(NEW, outline.root)];
        if let Some(entry) = outline.entries.first() {
            edits.push(set(entry.id, "Title", "synthetic renamed", false));
            edits.push(set(entry.id, "Extra", "synthetic extra", true));
        }
        // A group, another name for the root group, and every entry that
        // was there into the new group.
        let group = Uuid([0x67; 16]);
        edits.push(Edit::AddGroup {
            group,
            parent: outline.root,
            name: secret("synthetic group"),
        });
        edits.push(Edit::RenameGroup {
            group: outline.root,
            name: secret("synthetic root"),
        });
        for entry in &outline.entries {
            let entry = entry.id;
            edits.push(Edit::MoveEntry { entry, group });
        }
        let edited = Kdbx.edit(&base, &edits, NOW);
        let edited = edited.unwrap_or_else(|refusal| panic!("{}: {refusal}", case.name));
        let listed = Kdbx.compare(&base, &edited).unwrap();
        assert!(!listed.is_empty(), "{}", case.name);
        let moved = Kdbx.outline(&edited).unwrap();
        let there = moved.entries.iter().filter(|entry| entry.group == group);
        assert_eq!(there.count(), outline.entries.len(), "{}", case.name);
        let file = Kdbx.encode(&edited, &key);
        let file = file.unwrap_or_else(|refusal| panic!("{}: {refusal}", case.name));
        assert_eq!(inspect(&file).unwrap().version, 0x40001, "{}", case.name);
        // The references as they are, saved without an edit, too.
        if case.name.starts_with("ref-") {
            let plain = Kdbx.encode(&base, &key);
            plain.unwrap_or_else(|refusal| panic!("{}: {refusal}", case.name));
        }
    }
    assert!(count >= 40, "{count}");
}

#[test]
fn values_come_back_as_they_were_entered() {
    let (_, file, key) = bases().remove(0);
    let base = open(&file, &key);
    let root = Kdbx.outline(&base).unwrap().root;
    let values = [
        "",
        " ",
        "  spaces at both ends  ",
        "two\nlines",
        "windows\r\nlines",
        "a lone\rreturn",
        "a\ttab",
        "\n",
        "<markup> & \"quotes\" 'too' ]]> &amp; &#10;",
        "кириллица, 日本語, emoji 🔑, combining e\u{301}",
        "a no-break\u{a0}space and a zero\u{200b}width one",
    ];
    let mut edits = vec![add(NEW, root)];
    for (index, value) in values.iter().enumerate() {
        edits.push(set(NEW, &format!("Plain{index}"), value, false));
        edits.push(set(NEW, &format!("Protected{index}"), value, true));
    }
    let edited = saved(&Kdbx.edit(&base, &edits, NOW).unwrap(), &key);
    for (index, value) in values.iter().enumerate() {
        for name in [format!("Plain{index}"), format!("Protected{index}")] {
            let read = Kdbx.read(&edited, NEW, &name).unwrap();
            assert_eq!(text(&read), *value, "{name}");
        }
    }

    // A plain value stands in the XML as text, which cannot hold a control
    // character: such an edit is refused, and nothing is changed. A
    // protected value is encrypted first and comes back as it is.
    for value in ["a\u{1}control", "a\u{0}zero", "\u{ffff}"] {
        let edits = [add(NEW, root), set(NEW, "Odd", value, false)];
        let refusal = Kdbx.edit(&base, &edits, NOW).unwrap_err();
        assert_eq!(
            (refusal.reason, code(&refusal)),
            (Reason::InvalidEdit, "edit-lost"),
            "{value:?}"
        );
        let edits = [add(NEW, root), set(NEW, "Odd", value, true)];
        let odd = saved(&Kdbx.edit(&base, &edits, NOW).unwrap(), &key);
        assert_eq!(text(&Kdbx.read(&odd, NEW, "Odd").unwrap()), value);
    }
    let binary = Edit::SetField {
        entry: NEW,
        name: "Odd".into(),
        value: Secret::from(vec![0xff, 0xfe]),
        protected: true,
    };
    let refusal = Kdbx
        .edit(&base, &[add(NEW, root), binary], NOW)
        .unwrap_err();
    assert_eq!(
        (refusal.reason, code(&refusal)),
        (Reason::InvalidEdit, "value-text")
    );
}
