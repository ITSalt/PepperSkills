//! KeePassXC opens what the codec wrote: a created database and an edited
//! one, and one after each edit of a group, each move and each removal, with
//! the groups and the entries where the edits put them. The tests need the
//! program, so they run only when they are asked for:
//!
//!     KEEPASSXC_CLI=.../keepassxc-cli cargo test --features kdbx --test interop -- --ignored
#![cfg(feature = "kdbx")]
mod support;

use pepper_vault_codec::kdbx::Kdbx;
use pepper_vault_codec::{Browse, Codec, Edit, Key, Secret, Uuid};
use std::io::Write;
use std::process::{Command, Stdio};
use support::{case, key, verdict};

const NOW: i64 = 1_800_000_000;
const NEW: Uuid = Uuid([0x4e; 16]);
const PASSPHRASE: &str = "synthetic-marker-passphrase-interop";

fn secret(text: &str) -> Secret {
    Secret::from(text.to_owned())
}

/// Add an entry with an own field and an attachment, and save.
fn edited(file: &[u8], key: &Key) -> Vec<u8> {
    let opened = Kdbx.open(file, key);
    assert_eq!(verdict(&opened), "writable");
    let base = opened.unwrap();
    let edits = [
        Edit::AddEntry {
            entry: NEW,
            group: Kdbx.outline(&base).unwrap().root,
            title: secret("synthetic-interop-title"),
            username: secret("synthetic-interop-user"),
            password: secret("synthetic-interop-password"),
            url: secret("https://synthetic.invalid/"),
            notes: secret("synthetic\ninterop & <notes>"),
        },
        Edit::SetField {
            entry: NEW,
            name: "Extra".into(),
            value: secret("synthetic-interop-extra"),
            protected: false,
        },
        Edit::SetAttachment {
            entry: NEW,
            name: "synthetic-interop.bin".into(),
            content: Secret::from(b"synthetic-interop-content".to_vec()),
        },
    ];
    let snapshot = Kdbx.edit(&base, &edits, NOW).unwrap();
    let file = Kdbx.encode(&snapshot, key).unwrap();
    Kdbx.check(&file, key, &snapshot).unwrap();
    file
}

/// What KeePassXC exports of a file, as XML with every value in clear.
fn exported(program: &str, name: &str, file: &[u8], passphrase: &str) -> String {
    asked(
        program,
        &["export", "-q", "-f", "xml"],
        name,
        file,
        passphrase,
    )
}

/// What KeePassXC lists of a file: every group and every entry by its path
/// from the root group, a group with a slash at its end.
fn listed(program: &str, name: &str, file: &[u8], passphrase: &str) -> Vec<String> {
    let lines = asked(program, &["ls", "-q", "-R", "-f"], name, file, passphrase);
    lines.lines().map(str::to_owned).collect()
}

/// What KeePassXC answers about a file. The passphrase travels on standard
/// input.
#[allow(
    clippy::disallowed_methods,
    clippy::disallowed_types,
    reason = "KeePassXC reads a file, so this test has to write one"
)]
fn asked(program: &str, command: &[&str], name: &str, file: &[u8], passphrase: &str) -> String {
    let home = std::env::temp_dir().join(format!(
        "pepper-vault-interop-{}-{name}",
        std::process::id()
    ));
    std::fs::create_dir_all(&home).unwrap();
    let path = home.join(name);
    std::fs::write(&path, file).unwrap();
    let mut client = Command::new(program)
        .args(command)
        .arg(&path)
        .env("HOME", &home)
        .env("QT_QPA_PLATFORM", "offscreen")
        .env_remove("LANG")
        .env_remove("LC_ALL")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = client.stdin.take().unwrap();
    input.write_all(passphrase.as_bytes()).unwrap();
    input.write_all(b"\n").unwrap();
    drop(input);
    let output = client.wait_with_output().unwrap();
    std::fs::remove_dir_all(&home).unwrap();
    assert!(
        output.status.success(),
        "{name}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

#[test]
#[ignore = "needs KeePassXC: set KEEPASSXC_CLI to its command line program"]
fn keepassxc_opens_a_created_and_an_edited_database() {
    let program = std::env::var("KEEPASSXC_CLI").expect("KEEPASSXC_CLI");
    let own = key(PASSPHRASE.as_bytes(), None);
    let created = Kdbx.create(&own, "synthetic-interop-name", NOW).unwrap();

    // The created database, empty: its name, its root group, its bin.
    let seen = exported(&program, "created.kdbx", &created, PASSPHRASE);
    for part in [
        "<DatabaseName>synthetic-interop-name</DatabaseName>",
        "<Name>synthetic-interop-name</Name>",
        "<Name>Recycle Bin</Name>",
        "<RecycleBinEnabled>True</RecycleBinEnabled>",
    ] {
        assert!(seen.contains(part), "created: {part}");
    }
    assert!(!seen.contains("<Entry>"));

    // The created database and the reference of KeePassXC, each edited.
    let reference = case("ref-keepassxc");
    for (name, file, key, passphrase) in [
        ("created-edited.kdbx", &created[..], &own, PASSPHRASE),
        (
            "keepassxc-edited.kdbx",
            reference.file,
            &reference.key(),
            reference.passphrase,
        ),
    ] {
        let seen = exported(&program, name, &edited(file, key), passphrase);
        for part in [
            "<Value>synthetic-interop-title</Value>",
            "<Value>synthetic-interop-user</Value>",
            "synthetic-interop-password</Value>",
            "<Value>https://synthetic.invalid/</Value>",
            "<Value>synthetic\ninterop &amp; &lt;notes&gt;</Value>",
            "<Key>Extra</Key>",
            "<Value>synthetic-interop-extra</Value>",
            "<Key>synthetic-interop.bin</Key>",
        ] {
            assert!(seen.contains(part), "{name}: {part}");
        }
        println!("{name}: KeePassXC exported {} bytes", seen.len());
    }
    // What the reference held before is still there for KeePassXC.
    let seen = exported(
        &program,
        "keepassxc-edited.kdbx",
        &edited(reference.file, &reference.key()),
        reference.passphrase,
    );
    for part in [
        "<Value>marker-title</Value>",
        "<Key>marker-current.bin</Key>",
    ] {
        assert!(seen.contains(part), "{part}");
    }
}

#[test]
#[ignore = "needs KeePassXC: set KEEPASSXC_CLI to its command line program"]
fn keepassxc_shows_the_groups_and_the_entries_where_each_edit_put_them() {
    let program = std::env::var("KEEPASSXC_CLI").expect("KEEPASSXC_CLI");
    const GROUP: Uuid = Uuid([0x67; 16]);
    const INNER: Uuid = Uuid([0x68; 16]);
    const ATTACHMENT: &str = "synthetic-interop-own.bin";

    // The created database with one entry, and the reference of KeePassXC
    // with the entry in its root group. Each entry has an attachment of
    // its own.
    let own = key(PASSPHRASE.as_bytes(), None);
    let created = Kdbx.create(&own, "synthetic-interop-name", NOW).unwrap();
    let created = Kdbx.open(&created, &own).unwrap();
    let root = Kdbx.outline(&created).unwrap().root;
    let edits = [Edit::AddEntry {
        entry: NEW,
        group: root,
        title: secret("synthetic-interop-title"),
        username: secret("synthetic-interop-user"),
        password: secret("synthetic-interop-password"),
        url: secret("https://synthetic.invalid/"),
        notes: secret("synthetic"),
    }];
    let created = Kdbx.edit(&created, &edits, NOW).unwrap();
    let reference = case("ref-keepassxc");
    let written = Kdbx.open(reference.file, &reference.key()).unwrap();
    let live = Kdbx.outline(&written).unwrap();
    let live = live.entries.iter().find(|entry| !entry.in_bin).unwrap().id;
    let bases = [
        (
            "created",
            created,
            own,
            PASSPHRASE,
            NEW,
            "synthetic-interop-title",
            "Recycle Bin",
        ),
        (
            "keepassxc",
            written,
            reference.key(),
            reference.passphrase,
            live,
            "marker-title",
            "marker-trash",
        ),
    ];

    let mut steps = 0;
    for (base, snapshot, key, passphrase, entry, title, bin) in bases {
        let outline = Kdbx.outline(&snapshot).unwrap();
        let (root, bin_id) = (outline.root, outline.groups.iter().find(|group| group.bin));
        let bin_id = bin_id.unwrap().id;
        // What KeePassXC lists after these edits, and what it exports.
        let state = std::cell::RefCell::new(snapshot);
        let mut at = NOW;
        let mut shown = |edits: &[Edit], name: &str| {
            at += 10;
            let edited = Kdbx.edit(&state.borrow(), edits, at).unwrap();
            let file = Kdbx.encode(&edited, &key).unwrap();
            Kdbx.check(&file, &key, &edited).unwrap();
            state.replace(edited);
            let name = format!("{base}-{name}.kdbx");
            let lines = listed(&program, &name, &file, passphrase);
            let export = exported(&program, &name, &file, passphrase);
            println!("{name}: KeePassXC lists {lines:?}");
            steps += 1;
            (lines, export)
        };
        let has = |lines: &[String], path: &str| lines.iter().any(|line| line == path);
        let attach = Edit::SetAttachment {
            entry,
            name: ATTACHMENT.into(),
            content: Secret::from(b"synthetic-interop-own-content".to_vec()),
        };
        let (lines, _) = shown(&[attach], "attached");
        assert!(has(&lines, title), "{base}");

        // A group comes.
        let add = Edit::AddGroup {
            group: GROUP,
            parent: root,
            name: secret("synthetic-interop-group"),
        };
        let (lines, _) = shown(&[add], "group-added");
        assert!(has(&lines, "synthetic-interop-group/"), "{base}");
        assert!(
            has(&lines, title) && has(&lines, &format!("{bin}/")),
            "{base}"
        );

        // It gets another name.
        let rename = Edit::RenameGroup {
            group: GROUP,
            name: secret("synthetic-interop-renamed"),
        };
        let (lines, _) = shown(&[rename], "group-renamed");
        assert!(has(&lines, "synthetic-interop-renamed/"), "{base}");
        assert!(!has(&lines, "synthetic-interop-group/"), "{base}");
        assert!(has(&lines, title), "{base}");

        // The entry moves into it, and into a group in it.
        let into = Edit::MoveEntry {
            entry,
            group: GROUP,
        };
        let (lines, export) = shown(&[into], "entry-moved");
        let moved = format!("synthetic-interop-renamed/{title}");
        assert!(has(&lines, &moved) && !has(&lines, title), "{base}");
        assert!(
            export.contains(&format!("<Key>{ATTACHMENT}</Key>")),
            "{base}"
        );
        let deeper = [
            Edit::AddGroup {
                group: INNER,
                parent: GROUP,
                name: secret("synthetic-interop-inner"),
            },
            Edit::MoveEntry {
                entry,
                group: INNER,
            },
        ];
        let (lines, _) = shown(&deeper, "entry-moved-deeper");
        let inner = "synthetic-interop-renamed/synthetic-interop-inner/";
        assert!(has(&lines, inner), "{base}");
        assert!(has(&lines, &format!("{inner}{title}")), "{base}");
        assert!(!has(&lines, &moved), "{base}");

        // Into the recycle bin and back to the group that it came from.
        let (lines, _) = shown(&[Edit::RemoveEntry { entry }], "entry-recycled");
        assert!(has(&lines, &format!("{bin}/{title}")), "{base}");
        assert!(has(&lines, inner), "{base}");
        assert!(!has(&lines, &format!("{inner}{title}")), "{base}");
        let told = Kdbx.former_groups(&state.borrow()).unwrap();
        let former = told.iter().find(|former| former.entry == entry).unwrap();
        assert_eq!(former.group, INNER, "{base}");
        let back = Edit::MoveEntry {
            entry,
            group: former.group,
        };
        let (lines, export) = shown(&[back], "entry-returned");
        assert!(has(&lines, &format!("{inner}{title}")), "{base}");
        assert!(!has(&lines, &format!("{bin}/{title}")), "{base}");
        assert!(
            export.contains(&format!("<Key>{ATTACHMENT}</Key>")),
            "{base}"
        );

        // The root group and the recycle bin get other names. The bin is
        // still the bin: the next removal goes into it.
        let names = [
            Edit::RenameGroup {
                group: root,
                name: secret("synthetic-interop-root"),
            },
            Edit::RenameGroup {
                group: bin_id,
                name: secret("synthetic-interop-bin"),
            },
        ];
        let (lines, export) = shown(&names, "root-and-bin-renamed");
        assert!(has(&lines, "synthetic-interop-bin/"), "{base}");
        assert!(!has(&lines, &format!("{bin}/")), "{base}");
        assert!(
            export.contains("<Name>synthetic-interop-root</Name>"),
            "{base}"
        );

        // Removed for good, in one call: the entry and its attachment are
        // gone, and every group is where it was.
        let removal = [Edit::RemoveEntry { entry }, Edit::RemoveEntry { entry }];
        let (lines, export) = shown(&removal, "entry-removed-for-good");
        assert!(lines.iter().all(|line| !line.ends_with(title)), "{base}");
        assert!(has(&lines, inner) && has(&lines, "synthetic-interop-bin/"));
        assert!(!export.contains(ATTACHMENT), "{base}");
        assert!(export.contains("<DeletedObject>"), "{base}");
    }
    println!("KeePassXC opened the database after each of {steps} steps");
}
