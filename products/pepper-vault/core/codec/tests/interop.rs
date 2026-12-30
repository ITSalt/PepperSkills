//! KeePassXC opens what the codec wrote: a created database and an edited
//! one. The test needs the program, so it runs only when it is asked for:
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

/// What KeePassXC exports of a file, as XML with every value in clear. The
/// passphrase travels on standard input.
#[allow(
    clippy::disallowed_methods,
    clippy::disallowed_types,
    reason = "KeePassXC reads a file, so this test has to write one"
)]
fn exported(program: &str, name: &str, file: &[u8], passphrase: &str) -> String {
    let home = std::env::temp_dir().join(format!("pepper-vault-interop-{}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    let path = home.join(name);
    std::fs::write(&path, file).unwrap();
    let mut client = Command::new(program)
        .args(["export", "-q", "-f", "xml"])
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
