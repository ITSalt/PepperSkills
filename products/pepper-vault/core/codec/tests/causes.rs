//! A refusal tells the owner what is wrong and what helps: a key that does
//! not fit is told apart from damage behind a key that fits, a cost that is
//! too low from one that is too high, and a key file of another version is
//! not taken.
#![cfg(feature = "kdbx")]
mod support;

use pepper_vault_codec::kdbx::{Kdbx, cause_of};
use pepper_vault_codec::{Codec, Reason};
use pepper_vault_kdbx_reader::{Element, inspect};
use support::seal::{PASSPHRASE, Plan, base64, leaf, node, seal};
use support::{KEY_FILE, case, code, key, verdict};

fn file() -> Element {
    let identity = leaf("UUID", &base64(&[1; 16]));
    let group = node("Group", "", vec![identity, leaf("Name", "root")]);
    node(
        "KeePassFile",
        "",
        vec![node("Meta", "", vec![]), node("Root", "", vec![group])],
    )
}

fn answer(file: &[u8], passphrase: &[u8]) -> String {
    verdict(&Kdbx.open(file, &key(passphrase, None)))
}

#[test]
fn a_wrong_key_and_a_damaged_file_are_told_apart() {
    // Content of more than one block, so that there is a first, a middle
    // and a last one.
    let mut plan = Plan::of(&file());
    plan.compressed = false;
    plan.inner.push((200, vec![0x5a; 2 << 20]));
    let sound = seal(&plan);
    assert_eq!(answer(&sound, PASSPHRASE), "read-only profile");
    let header = inspect(&sound).unwrap().header.len();
    // The header, its checksum, its MAC, then the blocks: a MAC of 32 bytes,
    // a length of 4 and the content.
    let first = header + 64;
    let second = first + 36 + (1 << 20);
    let last = sound.len() - 36;
    let flipped = |at: usize| {
        let mut file = sound.clone();
        file[at] ^= 1;
        file
    };

    // The key does not fit: the passphrase, or the MAC of the header.
    assert_eq!(answer(&sound, b"another"), "refused authentication");
    assert_eq!(
        answer(&flipped(header + 32), PASSPHRASE),
        "refused authentication"
    );
    // The key fits and a block is damaged: its MAC, its content, the first,
    // a later one and the empty last one.
    for at in [
        first,
        first + 36,
        second - 1,
        second + 31,
        second + 36 + 4096,
        last,
        last + 31,
    ] {
        assert_eq!(answer(&flipped(at), PASSPHRASE), "refused block", "{at}");
    }
    // With a wrong passphrase the same damage is a key that does not fit:
    // nothing is said about a file that the key does not open.
    assert_eq!(
        answer(&flipped(first + 36), b"another"),
        "refused authentication"
    );
    // Damage of the header itself is found without the key.
    // The master seed starts at byte 47: the signature and the version, the
    // cipher, the compression, then the tag and the length of the seed.
    assert_eq!(answer(&flipped(50), PASSPHRASE), "refused digest");
    assert_eq!(answer(&flipped(header), PASSPHRASE), "refused digest");

    let refusal = Kdbx
        .open(&flipped(first + 36), &key(PASSPHRASE, None))
        .unwrap_err();
    assert_eq!((code(&refusal), refusal.reason), ("block", Reason::Damaged));
    let wrong = Kdbx.open(&sound, &key(b"another", None)).unwrap_err();
    assert_eq!(wrong.reason, Reason::Authentication);
    // The advice differs: check the key, or take a copy and leave the key.
    assert!(wrong.detail.contains("check both"));
    assert!(refusal.detail.contains("the key fits") && refusal.detail.contains("earlier copy"));
    assert!(!refusal.detail.contains("check"));
}

#[test]
fn an_altered_header_is_called_altered_whatever_became_of_its_fields() {
    let mut plan = Plan::of(&file());
    plan.public = Some(vec![0, 1, 0]);
    plan.outer.push((200, vec![0x5a; 9]));
    let sound = seal(&plan);
    let header = inspect(&sound).unwrap().header.len();
    // The bytes that say where the header ends: the length of each field,
    // and the identifier of the end field. One of them altered moves the
    // end, which may then lie behind the end of the file.
    let mut lengths = Vec::new();
    let mut at = 12;
    while at < header {
        lengths.extend(at + 1..at + 5);
        let length = <[u8; 4]>::try_from(&sound[at + 1..at + 5]).unwrap();
        let next = at + 5 + u32::from_le_bytes(length) as usize;
        if next == header {
            assert_eq!(sound[at], 0);
            lengths.push(at);
        }
        at = next;
    }
    assert_eq!(at, header);
    assert!(lengths.len() > 4 * 8, "{}", lengths.len());

    let mut answers = std::collections::BTreeMap::new();
    for at in 0..header {
        for bit in 0..8 {
            let mut file = sound.clone();
            file[at] ^= 1 << bit;
            let answer = answer(&file, PASSPHRASE);
            let fits = match (at, answer.as_str()) {
                // Not a file for this reader at all, or of another version.
                (0..8, "refused signature") => true,
                // One bit makes 4.0 of 4.1: a version that is read, and
                // not the one that was written.
                (8..12, "refused version") => true,
                (8, "refused digest") => bit == 0,
                (12.., "refused digest") => true,
                (12.., "refused truncated") => lengths.contains(&at),
                _ => false,
            };
            assert!(fits, "byte {at}, bit {bit}: {answer}");
            *answers.entry(answer).or_insert(0) += 1;
        }
    }
    // Every cipher, compression, cost and length of this header was altered
    // on the way, and no answer names a field.
    let names: Vec<_> = answers.keys().map(String::as_str).collect();
    let all = [
        "refused digest",
        "refused signature",
        "refused truncated",
        "refused version",
    ];
    assert_eq!(names, all);
    assert_eq!(answers["refused signature"], 64);
    assert_eq!(answers["refused version"], 31);
    assert!(answers["refused truncated"] <= 8 * lengths.len());

    // A header that was written so, and matches its checksum, is still
    // judged by its fields.
    let mut costly = Plan::of(&file());
    costly.costs = (1 << 30, 1, 1);
    assert_eq!(answer(&seal(&costly), PASSPHRASE), "refused kdf-limit");
    assert_eq!(
        verdict(&case("bad-unknown-cipher").open()),
        "refused cipher"
    );
    // And a file that ends inside its header or its checksum ends too early.
    for length in [12, 13, header - 1, header, header + 31] {
        assert_eq!(
            answer(&sound[..length], PASSPHRASE),
            "refused truncated",
            "{length}"
        );
    }
}

#[test]
fn the_damaged_references_of_the_corpus_say_what_is_damaged() {
    for (name, expected) in [
        ("bad-wrong-key", "refused authentication"),
        ("bad-header-auth", "refused authentication"),
        ("bad-corrupt", "refused block"),
        ("bad-last-mac", "refused block"),
        ("key-wrong-passphrase", "refused authentication"),
        ("key-missing-file", "refused authentication"),
    ] {
        assert_eq!(verdict(&case(name).open()), expected, "{name}");
    }
}

#[test]
fn only_a_key_file_of_version_2_0_opens() {
    let reference = case("ref-keyfile");
    let opened = |key_file: &[u8]| {
        let key = key(reference.passphrase.as_bytes(), Some(key_file));
        verdict(&Kdbx.open(reference.file, &key))
    };
    assert_eq!(opened(KEY_FILE), "writable");
    let stated = std::str::from_utf8(KEY_FILE).unwrap();
    assert!(stated.contains("<Version>2.0</Version>"));
    // The same key under another version, or under none that there is.
    for version in ["2.1", "2.invalid", "2.", "2.00", "1.0", "20", " 2.0"] {
        let other = stated.replace("<Version>2.0<", &format!("<Version>{version}<"));
        assert_eq!(opened(other.as_bytes()), "refused keyfile", "{version}");
    }
}

#[test]
fn the_advice_for_a_cost_fits_its_direction() {
    let (high, low) = (
        cause_of("kdf-limit").unwrap(),
        cause_of("kdf-floor").unwrap(),
    );
    assert!(high.detail.contains("more than") && high.detail.contains(": lower its cost"));
    assert!(low.detail.contains("less than") && low.detail.contains("raise the cost"));
    // Neither names the other direction.
    assert!(!high.detail.contains("less") && !high.detail.contains("raise"));
    assert!(!low.detail.contains("more than") && !low.detail.contains("lower"));
    assert_eq!(high.reason, Reason::Limit);
}
