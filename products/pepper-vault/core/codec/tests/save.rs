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
