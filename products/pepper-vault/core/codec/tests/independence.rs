//! The own reader does not depend on the KDBX library, as Cargo resolves it.
#![cfg(feature = "kdbx")]
use std::process::Command;

/// The names in the dependency tree of a package.
fn tree(package: &str, options: &[&str]) -> Vec<String> {
    let output = Command::new(env!("CARGO"))
        .args([
            "tree",
            "--locked",
            "--offline",
            "--prefix",
            "none",
            "--format",
            "{p}",
        ])
        .args(["--edges", "normal,build", "--package", package])
        .args(options)
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let lines = String::from_utf8(output.stdout).unwrap();
    let mut names: Vec<String> = lines
        .lines()
        .filter_map(|line| line.split(' ').next())
        .map(String::from)
        .collect();
    names.sort();
    names.dedup();
    names
}

const READER: &str = "pepper-vault-kdbx-reader";

#[test]
fn the_reader_shares_primitives_only() {
    // What the reader asks for itself: hashes, ciphers, the key derivation,
    // the DEFLATE decoder and the erasing of memory. No KDBX, XML, base64 or
    // gzip from anyone else.
    let direct = tree(READER, &["--depth", "1"]);
    let primitives = [
        "aes",
        "argon2",
        "cbc",
        "chacha20",
        "hmac",
        "miniz_oxide",
        READER,
        "sha2",
        "zeroize",
    ];
    assert_eq!(direct, primitives);

    let all = tree(READER, &[]);
    let families = ["openvireo", "kdbx", "keepass", "xml"];
    // What the library parses with. `base64ct` is not `base64`: the key
    // derivation brings it for a text form of hashes that nothing here uses.
    let parsers = [
        "base64",
        "flate2",
        "uuid",
        "serde",
        "serde_json",
        "crc32fast",
    ];
    for name in all.iter().filter(|name| *name != READER) {
        assert!(
            families.iter().all(|family| !name.contains(family)),
            "{name}"
        );
        assert!(!parsers.contains(&name.as_str()), "{name}");
    }
    // The control: the same search does find the library under the codec.
    let codec = tree("pepper-vault-codec", &["--features", "kdbx"]);
    for name in ["openvireo-kdbx", "quick-xml", READER] {
        assert!(codec.iter().any(|found| found == name), "{name}");
    }
}

#[test]
fn the_library_and_the_reader_use_the_same_primitives() {
    // One version of each in the whole tree, so both readings stand on the
    // same code where they share any.
    let output = Command::new(env!("CARGO"))
        .args([
            "tree",
            "--locked",
            "--offline",
            "--prefix",
            "none",
            "--format",
            "{p}",
        ])
        .args([
            "--edges",
            "normal,build",
            "--package",
            "pepper-vault-codec",
            "--features",
            "kdbx",
        ])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .unwrap();
    let lines = String::from_utf8(output.stdout).unwrap();
    for name in [
        "aes",
        "argon2",
        "cbc",
        "chacha20",
        "hmac",
        "miniz_oxide",
        "sha2",
    ] {
        let mut versions: Vec<_> = lines
            .lines()
            .filter(|line| line.split(' ').next() == Some(name))
            .collect();
        versions
            .iter_mut()
            .for_each(|line| *line = line.trim_end_matches(" (*)"));
        versions.sort();
        versions.dedup();
        assert_eq!(versions.len(), 1, "{name}: {versions:?}");
    }
}
