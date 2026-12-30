//! A database of the size that a person has after years of use: 2000
//! entries, each with ten earlier versions, in a file of about 3 MiB. It
//! opens for writing and compares within a stated amount of memory.
#![cfg(feature = "kdbx")]
mod support;

use pepper_vault_codec::kdbx::Kdbx;
use pepper_vault_codec::{Change, Codec, Difference, Edit, Place, Uuid};
use pepper_vault_kdbx_reader::Element;
use sha2::{Digest, Sha256};
use std::time::Instant;
use support::seal::{PASSPHRASE, PROFILE, Plan, base64, leaf, node, seal, with};
use support::{count, key, verdict};

#[global_allocator]
static COUNT: count::Count = count::Count;

const MIB: usize = 1 << 20;
const ENTRIES: u32 = 2000;
const VERSIONS: u32 = 10;
/// The most memory, in MiB, that `open` and `check` may hold above what the
/// caller holds: the file and, for `check`, the snapshot. Measured: 235 for
/// `open` and 222 for `check`, of which the key derivation takes 64. The aim
/// of the work package is 600; the limit stands closer to the measurement, so
/// that a representation that grows is seen here first.
const OPEN: usize = 320;
/// The same for `compare`, which views one group or one entry at a time and
/// holds less than 1 MiB for this database.
const COMPARE: usize = 8;
/// The first second of 2001.
const TIME: &str = "gCFs1w4AAAA=";

/// Text that does not repeat and does not compress, as passwords do not.
fn noise(entry: u32, version: u32, part: u8, length: usize) -> String {
    let mut seed = entry.to_le_bytes().to_vec();
    seed.extend_from_slice(&version.to_le_bytes());
    seed.push(part);
    base64(&Sha256::digest(&seed))[..length].to_owned()
}

fn identity(number: u32) -> Element {
    let mut bytes = [0x5a; 16];
    bytes[..4].copy_from_slice(&number.to_le_bytes());
    leaf("UUID", &base64(&bytes))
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

fn field(name: &str, value: Element) -> Element {
    node("String", "", vec![leaf("Key", name), value])
}

/// One version of an entry as KeePass programs write it. `title` stands in
/// its first field.
fn version(entry: u32, version: u32, title: &str, history: Option<Vec<Element>>) -> Element {
    let text = |part: u8, length: usize| noise(entry, version, part, length);
    let mut children = vec![identity(entry), leaf("IconID", "0")];
    children.extend(
        ["ForegroundColor", "BackgroundColor", "OverrideURL", "Tags"].map(|name| leaf(name, "")),
    );
    children.push(times());
    children.extend([
        field("Title", leaf("Value", title)),
        field("UserName", leaf("Value", &text(1, 12))),
        field(
            "Password",
            with(leaf("Value", &text(2, 24)), "Protected", "True"),
        ),
        field(
            "URL",
            leaf("Value", &format!("https://{}.example", text(3, 10))),
        ),
        field("Notes", leaf("Value", &text(4, 24))),
    ]);
    children.push(node(
        "AutoType",
        "",
        vec![
            leaf("Enabled", "True"),
            leaf("DataTransferObfuscation", "0"),
            leaf("DefaultSequence", ""),
        ],
    ));
    if let Some(history) = history {
        children.push(node("History", "", history));
    }
    node("Entry", "", children)
}

fn group(number: u32, name: &str, members: Vec<Element>) -> Element {
    let nil = base64(&[0; 16]);
    let mut children = vec![
        identity(number),
        leaf("Name", name),
        leaf("Notes", ""),
        leaf("IconID", "48"),
        times(),
        leaf("IsExpanded", "True"),
        leaf("DefaultAutoTypeSequence", ""),
        leaf("EnableAutoType", "null"),
        leaf("EnableSearching", "null"),
        leaf("LastTopVisibleEntry", &nil),
    ];
    children.extend(members);
    node("Group", "", children)
}

/// Line ends and tabs between the elements, as the programs indent them.
fn indent(element: &mut Element, depth: usize) {
    let inside = format!("\n{}", "\t".repeat(depth + 1));
    let last = format!("\n{}", "\t".repeat(depth));
    if !element.children.is_empty() {
        element.text = inside.clone().into();
    }
    let count = element.children.len();
    for (index, child) in element.children.iter_mut().enumerate() {
        indent(child, depth + 1);
        child.tail = if index + 1 == count { &last } else { &inside }
            .clone()
            .into();
    }
}

/// The database. `title` is the title of the first entry.
fn database(title: &str, count: u32) -> Vec<u8> {
    let mut groups = Vec::new();
    for number in 0..20 {
        let entries = (0..count).filter(|entry| entry % 20 == number);
        let members = entries.map(|entry| {
            let old = |old: u32| version(entry, old, &noise(entry, old, 0, 16), None);
            let history = (1..=VERSIONS).map(old).collect();
            let live = noise(entry, 0, 0, 16);
            let title = if entry == 0 { title } else { &live };
            version(entry, 0, title, Some(history))
        });
        groups.push(group(
            1_000_000 + number,
            &format!("group-{number}"),
            members.collect(),
        ));
    }
    let nil = base64(&[0; 16]);
    let protect = ["Title", "UserName", "Password", "URL", "Notes"].map(|name| {
        let value = if name == "Password" { "True" } else { "False" };
        leaf(&format!("Protect{name}"), value)
    });
    // Every setting that a program writes, so that a save adds none.
    let meta = vec![
        leaf("Generator", "synthetic"),
        leaf("DatabaseName", "synthetic-scale"),
        leaf("DatabaseDescription", ""),
        leaf("DefaultUserName", ""),
        leaf("MaintenanceHistoryDays", "365"),
        leaf("Color", ""),
        leaf("MasterKeyChangeRec", "-1"),
        leaf("MasterKeyChangeForce", "-1"),
        node("MemoryProtection", "", protect.to_vec()),
        leaf("RecycleBinEnabled", "False"),
        leaf("RecycleBinUUID", &nil),
        leaf("EntryTemplatesGroup", &nil),
        leaf("LastSelectedGroup", &nil),
        leaf("LastTopVisibleGroup", &nil),
        leaf("HistoryMaxItems", "10"),
        leaf("HistoryMaxSize", "6291456"),
    ];
    let root = vec![group(2_000_000, "root", groups), leaf("DeletedObjects", "")];
    let mut file = node(
        "KeePassFile",
        "",
        vec![node("Meta", "", meta), node("Root", "", root)],
    );
    indent(&mut file, 0);
    let mut plan = Plan::of(&file);
    plan.costs = PROFILE;
    seal(&plan)
}

/// Run and tell the most memory that it held and the seconds that it took.
fn measured<T>(run: impl FnOnce() -> T) -> (T, usize, f64) {
    count::start();
    let started = Instant::now();
    let result = run();
    (result, count::peak() / MIB, started.elapsed().as_secs_f64())
}

#[test]
fn a_large_database_opens_and_compares_in_bounded_memory() {
    let (before, after) = (
        database("synthetic-title", ENTRIES),
        database("synthetic-edited", ENTRIES),
    );
    println!("file: {} bytes", before.len());
    assert!(before.len() > 3 * MIB, "{}", before.len());
    let key = key(PASSPHRASE, None);

    let (opened, peak, seconds) = measured(|| Kdbx.open(&before, &key));
    println!("open: {peak} MiB, {seconds:.1} s");
    assert_eq!(verdict(&opened), "writable");
    assert!(peak < OPEN, "open held {peak} MiB");
    let (opened, edited) = (opened.unwrap(), Kdbx.open(&after, &key).unwrap());

    let (list, peak, seconds) = measured(|| Kdbx.compare(&opened, &edited).unwrap());
    println!("compare: {peak} MiB, {seconds:.1} s");
    let mut first = [0x5a; 16];
    first[..4].copy_from_slice(&0u32.to_le_bytes());
    let place = Place::Field {
        entry: Uuid(first),
        name: "Title".into(),
    };
    let change = Change::Changed;
    assert_eq!(list, [Difference { change, place }]);
    assert!(peak < COMPARE, "compare held {peak} MiB");

    let (checked, peak, seconds) = measured(|| Kdbx.check(&before, &key, &opened));
    println!("check: {peak} MiB, {seconds:.1} s");
    assert_eq!(checked, Ok(()));
    assert!(peak < OPEN, "check held {peak} MiB");
}

/// One save as the store makes it: open, edit, encode, and three checks: of
/// the file as it was encoded, of the draft that was written and read again,
/// and of the file in its place. That is ten key derivations. It prints the
/// time and the memory of each step for a small and a large database. Run it
/// in release:
///
///     cargo test --release --features kdbx --test scale -- --ignored --nocapture
#[test]
#[ignore = "a measurement, run in release when the numbers are asked for"]
fn one_save_takes_this_long() {
    let key = key(PASSPHRASE, None);
    let mut first = [0x5a; 16];
    first[..4].copy_from_slice(&0u32.to_le_bytes());
    for entries in [50, ENTRIES] {
        let file = database("synthetic-title", entries);
        println!("{entries} entries, {} bytes", file.len());
        let started = Instant::now();
        let (opened, peak, seconds) = measured(|| Kdbx.open(&file, &key));
        println!("  open: {seconds:.2} s, {peak} MiB");
        assert_eq!(verdict(&opened), "writable");
        let opened = opened.unwrap();
        let edits = [Edit::SetField {
            entry: Uuid(first),
            name: "Title".into(),
            value: String::from("synthetic-edited").into(),
            protected: false,
        }];
        let (edited, peak, seconds) = measured(|| Kdbx.edit(&opened, &edits, 1_800_000_000));
        println!("  edit: {seconds:.2} s, {peak} MiB");
        let edited = edited.unwrap();
        let (written, peak, seconds) = measured(|| Kdbx.encode(&edited, &key));
        println!("  encode: {seconds:.2} s, {peak} MiB");
        let written = written.unwrap();
        let checks = ["check", "check of the draft", "check of the file in place"];
        for step in checks {
            let (checked, peak, seconds) = measured(|| Kdbx.check(&written, &key, &edited));
            println!("  {step}: {seconds:.2} s, {peak} MiB");
            assert_eq!(checked, Ok(()));
        }
        println!("  one save: {:.2} s", started.elapsed().as_secs_f64());
    }
}
