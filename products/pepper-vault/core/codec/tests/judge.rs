//! The second judge: the Python guard of the storage prototype and the codec
//! give the same answer on every file of the corpus, or the difference is
//! explained here.
#![cfg(feature = "kdbx")]
mod support;

use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::time::Instant;
use support::count;

#[global_allocator]
static COUNT: count::Count = count::Count;

use pepper_vault_kdbx_reader::{Document, Element, read, reference_index};
use sha2::{Digest, Sha256};
use support::{CASES, Case, KEY_FILE, verdict};

fn frame(state: &mut Sha256, data: &[u8]) {
    state.update((data.len() as u64).to_le_bytes());
    state.update(data);
}

fn walk(state: &mut Sha256, element: &Element, document: &Document) {
    frame(state, element.name.as_bytes());
    frame(state, element.attributes.len().to_string().as_bytes());
    for (name, value) in &element.attributes {
        frame(state, name.as_bytes());
        frame(state, value.as_bytes());
    }
    frame(state, element.text.as_bytes());
    frame(state, element.tail.as_bytes());
    if let Some(reference) = element.attribute("Ref") {
        let attachment = &document.pool[reference_index(reference).unwrap()];
        frame(state, &[attachment.flags]);
        frame(state, &Sha256::digest(&attachment.content[..]));
    }
    frame(state, element.children.len().to_string().as_bytes());
    for child in &element.children {
        walk(state, child, document);
    }
}

/// The digest that judge.py takes of what the prototype read: every name,
/// attribute, text and attachment, protected values decrypted.
fn content(document: &Document) -> String {
    let mut state = Sha256::new();
    frame(&mut state, &document.version.to_le_bytes());
    frame(&mut state, &document.public);
    walk(&mut state, &document.root, document);
    state
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Codes that the prototype does not tell apart. It has one code for a
/// profile that it does not read. It has no rules of its own for the
/// shape of the document: an entry without one identity, a second root or an
/// entry outside the groups is found there only when the library shows
/// other entries than the prototype counted. It has one code for a key that
/// does not fit and for a block that is damaged behind a key that fits. And
/// it has one code for a cost of the key derivation above the limits and for
/// one that Argon2 does not run with.
fn prototype(verdict: &str) -> &str {
    match verdict {
        "refused cipher" | "refused kdf" => "refused profile",
        "refused identity" | "refused structure" => "refused reader-disagreement",
        "refused block" => "refused authentication",
        "refused kdf-floor" => "refused kdf-limit",
        other => other,
    }
}

const GROUP: &str = "a group without exactly one identity: the prototype looks at the identities of \
    entries only, the library gives the group the identity of zeros or the last of two, and a \
    save changes the file, which the prototype then calls a loss";
const DEPTH: &str = "nested deeper than the stated limit of the reader: the parser of the prototype \
    fails at some depth of its own";
const NAME: &str = "a name with a colon: the parser of the prototype calls the document malformed, \
    the reader takes the name and refuses the namespace";
const STREAM: &str = "another inner stream cipher than ChaCha20: the reader refuses it by name, the \
    prototype decrypts with ChaCha20 anyway and finds out when the library fails or shows \
    other values";
const PAIR: &str = "a field or an attachment with two keys or two values: the prototype takes the \
    first and holds only the fields of live entries against the library, the codec refuses \
    every field that is not one key and one value, in earlier versions of an entry too";

const CHECKSUM: &str = "a header that does not match its checksum: the prototype judges the fields \
    of the header and the lengths of the blocks first and names what it finds there, the codec \
    holds the header to its checksum before it judges a field, so that an altered header is \
    called altered and not by what the alteration made of a field";
const END: &str = "a header with an altered length, whose end then lies behind the end of the \
    file: the codec has to find the end of the header before it can test the checksum";

/// Where the codec answers otherwise than the prototype, and why. The case,
/// the answer of the codec, the reason. A case that is listed here and gets
/// the same answer from both fails the test as well.
const EXPLAINED: &[(&str, &str, &str)] = &[
    ("finding-nesting-100", "refused identity", GROUP),
    ("seed-inner-root-group-0", "refused identity", GROUP),
    ("mutated-xml-08", "refused identity", GROUP),
    ("mutated-xml-13", "refused identity", GROUP),
    ("mutated-xml-20", "refused identity", GROUP),
    ("finding-nesting-500", "refused depth-limit", DEPTH),
    ("finding-nesting-5000", "refused depth-limit", DEPTH),
    ("finding-name-0", "refused namespace", NAME),
    ("finding-name-1", "refused namespace", NAME),
    ("disagree-inner-stream", "refused inner-stream", STREAM),
    ("mutated-inner-09", "refused inner-stream", STREAM),
    ("mutated-inner-10", "refused inner-stream", STREAM),
    ("mutated-inner-17", "refused inner-stream", STREAM),
    ("mutated-inner-23", "refused inner-stream", STREAM),
    ("mutated-xml-00", "refused reader-disagreement", PAIR),
    ("mutated-xml-06", "refused reader-disagreement", PAIR),
    ("mutated-xml-09", "refused reader-disagreement", PAIR),
    ("bad-repeated-field", "refused digest", CHECKSUM),
    ("mutated-outer-01", "refused digest", CHECKSUM),
    ("mutated-outer-03", "refused digest", CHECKSUM),
    ("mutated-outer-04", "refused digest", CHECKSUM),
    ("mutated-outer-05", "refused digest", CHECKSUM),
    ("mutated-outer-06", "refused truncated", END),
    ("mutated-outer-07", "refused digest", CHECKSUM),
    ("mutated-outer-11", "refused digest", CHECKSUM),
    ("mutated-outer-12", "refused digest", CHECKSUM),
    ("mutated-outer-13", "refused digest", CHECKSUM),
    ("mutated-outer-22", "refused digest", CHECKSUM),
    ("mutated-outer-24", "refused digest", CHECKSUM),
    ("mutated-outer-26", "refused digest", CHECKSUM),
    ("mutated-outer-28", "refused digest", CHECKSUM),
    ("mutated-outer-30", "refused digest", CHECKSUM),
    ("mutated-outer-31", "refused digest", CHECKSUM),
    ("mutated-outer-33", "refused digest", CHECKSUM),
    ("mutated-outer-34", "refused digest", CHECKSUM),
    ("mutated-outer-35", "refused digest", CHECKSUM),
    ("mutated-outer-36", "refused digest", CHECKSUM),
    ("mutated-outer-39", "refused digest", CHECKSUM),
    ("seed-outer-aes-kdf", "refused digest", CHECKSUM),
    ("seed-outer-argon2d", "refused digest", CHECKSUM),
    ("seed-outer-chacha", "refused digest", CHECKSUM),
    (
        "finding-time-earliest",
        "refused time-range",
        "a time before the year 1: the library subtracts without a check and stops the \
         prototype, the codec refuses the file before the library sees it",
    ),
];

/// What one open may take. The prototype gives its guard 2 GiB of address
/// space and 90 seconds, with the 512 MiB of the largest key derivation
/// inside. The codec stays well below both.
const MEMORY: usize = 1 << 30;
const SECONDS: u64 = 90;

fn judge(case: &Case) -> Option<String> {
    count::start();
    let started = Instant::now();
    let opened = case.open();
    let (peak, seconds) = (count::peak(), started.elapsed().as_secs());
    if peak > MEMORY || seconds > SECONDS {
        return Some(format!("{}: {peak} bytes, {seconds} s", case.name));
    }
    PEAK.fetch_max(peak, SeqCst);
    let found = verdict(&opened);
    let explained = EXPLAINED.iter().find(|(name, ..)| *name == case.name);
    if let (Ok(_), false) = (&opened, case.content.is_empty()) {
        let key_file = case.key_file.then_some(KEY_FILE);
        let document = read(case.file, case.passphrase.as_bytes(), key_file).unwrap();
        if content(&document) != case.content {
            return Some(format!("{}: other content", case.name));
        }
    }
    match (prototype(&found) == case.verdict, explained) {
        (true, None) => None,
        (true, Some(_)) => Some(format!(
            "{}: explained, but the answers are the same",
            case.name
        )),
        (false, Some((_, answer, _))) if *answer == found => None,
        (false, _) => Some(format!(
            "{}: prototype {}, codec {found}",
            case.name, case.verdict
        )),
    }
}

/// The most memory that one open held, over all cases.
static PEAK: AtomicUsize = AtomicUsize::new(0);

fn shard(index: usize) {
    let cases = CASES
        .iter()
        .enumerate()
        .filter(|(number, _)| number % 8 == index);
    let wrong: Vec<_> = cases.filter_map(|(_, case)| judge(case)).collect();
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
    println!(
        "shard {index}: at most {} MiB in one open so far",
        PEAK.load(SeqCst) >> 20
    );
}

macro_rules! shards {
    ($($name:ident $index:literal)*) => {$(
        #[test]
        fn $name() {
            shard($index);
        }
    )*};
}

shards!(shard_0 0 shard_1 1 shard_2 2 shard_3 3 shard_4 4 shard_5 5 shard_6 6 shard_7 7);

#[test]
fn every_explanation_names_a_case() {
    for (name, ..) in EXPLAINED {
        assert!(CASES.iter().any(|case| case.name == *name), "{name}");
    }
}
