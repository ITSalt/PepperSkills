//! Every limit at its threshold and one step beyond. What lies beyond is
//! refused before memory is taken for it.
//!
//! The thresholds stand here as numbers of their own, those of S2 of the
//! storage specification and those that the codec adds. A test that took
//! them from the code would follow the code wherever it went.
#![cfg(feature = "kdbx")]
mod support;

use pepper_vault_codec::kdbx::{KEY_LIMIT, Kdbx};
use pepper_vault_codec::{Codec, ReadOnly, Reason, Refusal};
use pepper_vault_kdbx_reader::{
    ATTRIBUTE_LIMIT, DEPTH_LIMIT, Element, FIELD_LIMIT, FILE_LIMIT, INFLATED_LIMIT, LANES_LIMIT,
    MEMORY_LIMIT, NODE_LIMIT, PASSES_LIMIT, inspect,
};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use support::seal::{
    CHEAP, PASSPHRASE, PROFILE, Plan, base64, body, gzip, header, leaf, node, seal, sealed,
};
use support::{case, code, count, key, verdict};

#[global_allocator]
static COUNT: count::Count = count::Count;

/// The largest cases take hundreds of megabytes each, so one test at a time.
static ONE: Mutex<()> = Mutex::new(());

const MIB: usize = 1 << 20;

/// S2: 64 MiB for a file.
const FILE: usize = 67_108_864;
/// S2: 256 MiB after decompression.
const INFLATED: usize = 268_435_456;
/// S2: 512 MiB of memory, 10 passes and 8 lanes for the key derivation.
const MEMORY: u64 = 536_870_912;
const PASSES: u64 = 10;
const LANES: u32 = 8;
/// S2, the profile of a save: 64 MiB, 3 passes, 4 lanes.
const SAVED: (u64, u64, u32) = (67_108_864, 3, 4);
/// Of the codec: nesting, nodes, the size of a key, the attributes of one
/// element and the fields of one entry.
const DEPTH: usize = 128;
const NODES: usize = 2_097_152;
const KEY: usize = 1_048_576;
const ATTRIBUTES: usize = 16;
const FIELDS: usize = 1024;

#[test]
fn the_code_has_the_limits_of_the_specification() {
    assert_eq!((FILE_LIMIT, INFLATED_LIMIT), (FILE, INFLATED));
    assert_eq!(
        (MEMORY_LIMIT, PASSES_LIMIT, LANES_LIMIT),
        (MEMORY, PASSES, LANES)
    );
    assert_eq!(pepper_vault_kdbx_reader::PROFILE, SAVED);
    assert_eq!(PROFILE, SAVED);
    assert_eq!((DEPTH_LIMIT, NODE_LIMIT, KEY_LIMIT), (DEPTH, NODES, KEY));
    assert_eq!((ATTRIBUTE_LIMIT, FIELD_LIMIT), (ATTRIBUTES, FIELDS));
}

/// The answer of the codec and the most memory that the open held.
fn opened(file: &[u8], passphrase: &[u8]) -> (String, usize) {
    let key = key(passphrase, None);
    count::start();
    let opened = Kdbx.open(file, &key);
    let peak = count::peak();
    (verdict(&opened), peak)
}

fn file() -> Element {
    let identity = leaf("UUID", &base64(&[1; 16]));
    let group = node("Group", "", vec![identity, leaf("Name", "root")]);
    node(
        "KeePassFile",
        "",
        vec![node("Meta", "", vec![]), node("Root", "", vec![group])],
    )
}

#[test]
fn file_size() {
    let _one = ONE.lock().unwrap();
    let mut plan = Plan::of(&file());
    plan.costs = PROFILE;
    // A header field that nobody knows fills the file up to the limit.
    let rest = FILE - seal(&plan).len() - 5;
    plan.outer.push((200, vec![0; rest]));
    let at = seal(&plan);
    assert_eq!(at.len(), FILE);
    assert_eq!(opened(&at, PASSPHRASE).0, "read-only outer-extension");
    drop(at);

    plan.outer[0].1.push(0);
    let over = seal(&plan);
    assert_eq!(over.len(), FILE + 1);
    // Refused by its length alone: nothing is allocated at all.
    assert_eq!(opened(&over, PASSPHRASE), ("refused file-limit".into(), 0));
}

/// A database whose content takes exactly `size` bytes when unpacked: an
/// attachment of zeros fills it up.
fn inflating(size: usize) -> Vec<u8> {
    let mut plan = Plan::of(&file());
    plan.costs = PROFILE;
    plan.pool.push((1, Vec::new()));
    let rest = size - body(&plan).len();
    plan.pool[0].1 = vec![0; rest];
    let body = body(&plan);
    assert_eq!(body.len(), size);
    let (header, randoms) = header(&plan);
    sealed(&header, &randoms, &plan, &gzip(&body))
}

#[test]
fn unpacked_size() {
    let _one = ONE.lock().unwrap();
    let at = inflating(INFLATED);
    let key = key(PASSPHRASE, None);
    // It opens. A save would write the document with every default spelled
    // out, which no longer fits, so the trial save makes it read-only.
    let snapshot = Kdbx.open(&at, &key).unwrap();
    assert_eq!(Kdbx.read_only(&snapshot), Some(ReadOnly::Loss));
    assert_eq!(snapshot.cause().unwrap().code, "saved-size");
    drop((snapshot, at));

    let over = inflating(INFLATED + 1);
    let (answer, peak) = opened(&over, PASSPHRASE);
    assert_eq!(answer, "refused inflated-limit");
    // The size is counted through a window of 64 KiB first. Memory went to
    // the key derivation and to a copy of the small encrypted content, and
    // none to the 256 MiB.
    assert!(peak < PROFILE.0 as usize + 2 * over.len() + MIB, "{peak}");
}

#[test]
fn key_derivation_at_the_upper_limits() {
    let _one = ONE.lock().unwrap();
    // 512 MiB, 10 passes and 8 lanes, each with the other costs of the
    // profile, and each one step beyond. The files are made by the generator
    // of the prototype with these very costs.
    let at = [
        ("cost-m", (MEMORY, SAVED.1, SAVED.2)),
        ("cost-i", (SAVED.0, PASSES, SAVED.2)),
        ("cost-p", (SAVED.0, SAVED.1, LANES)),
    ];
    for (name, costs) in at {
        // The header of the file states the very limit, and the key is
        // derived with it.
        assert_eq!(inspect(case(name).file).unwrap().costs, costs, "{name}");
        assert_eq!(verdict(&case(name).open()), "read-only profile", "{name}");
    }
    // One step beyond each limit, stated by a header of its own.
    let mut cheap = Plan::of(&file());
    cheap.costs = CHEAP;
    for stated in [
        (MEMORY + 1, SAVED.1, SAVED.2),
        (SAVED.0, PASSES + 1, SAVED.2),
        (SAVED.0, SAVED.1, LANES + 1),
    ] {
        let mut lie = Plan::of(&file());
        lie.costs = stated;
        let (header, randoms) = header(&lie);
        let file = sealed(&header, &randoms, &cheap, &gzip(&body(&cheap)));
        assert_eq!(
            opened(&file, PASSPHRASE),
            ("refused kdf-limit".into(), 0),
            "{stated:?}"
        );
    }
    for name in [
        "cost-m-over",
        "cost-i-over",
        "cost-p-over",
        "finding-memory",
        "finding-lanes",
    ] {
        let case = case(name);
        let (answer, peak) = opened(case.file, case.passphrase.as_bytes());
        // Refused by the numbers in the header: no memory for the derivation.
        assert_eq!((answer.as_str(), peak), ("refused kdf-limit", 0), "{name}");
    }
}

#[test]
fn key_derivation_at_the_lower_limits() {
    let _one = ONE.lock().unwrap();
    // Argon2 takes at least 8 KiB for each lane.
    let mut plan = Plan::of(&file());
    for lanes in [1, 8] {
        plan.costs = (8192 * u64::from(lanes), 1, lanes);
        assert_eq!(
            opened(&seal(&plan), PASSPHRASE).0,
            "read-only profile",
            "{lanes}"
        );
    }
    // Below that there is no derivation, so these files state costs that
    // their key was not derived with. They are refused by the header alone,
    // and not with the advice to lower a cost.
    plan.costs = CHEAP;
    let stated = [
        ((8191, 1, 1), "kdf-floor"),
        ((65535, 1, 8), "kdf-floor"),
        ((0, 1, 1), "kdf-floor"),
        ((8192, 0, 1), "kdf-floor"),
        ((8192, 1, 0), "kdf-floor"),
        ((0, 0, 0), "kdf-floor"),
        // Above a limit: lowering comes first, whatever else is too low.
        ((8192, 1, 9), "kdf-limit"),
        ((8192, 11, 1), "kdf-limit"),
        ((0, 11, 1), "kdf-limit"),
        ((MEMORY + 1, 0, 1), "kdf-limit"),
    ];
    for (stated, code) in stated {
        let mut lie = Plan::of(&file());
        lie.costs = stated;
        let (header, randoms) = header(&lie);
        let file = sealed(&header, &randoms, &plan, &gzip(&body(&plan)));
        assert_eq!(
            opened(&file, PASSPHRASE),
            (format!("refused {code}"), 0),
            "{stated:?}"
        );
    }
    // The largest numbers that the fields hold.
    for stated in [
        (u64::MAX, 1, 1),
        (8192, u64::MAX, 1),
        (8192, 1, u32::MAX),
        (u64::MAX, u64::MAX, u32::MAX),
    ] {
        let mut lie = Plan::of(&file());
        lie.costs = stated;
        let (header, randoms) = header(&lie);
        let file = sealed(&header, &randoms, &plan, &gzip(&body(&plan)));
        assert_eq!(
            opened(&file, PASSPHRASE),
            ("refused kdf-limit".into(), 0),
            "{stated:?}"
        );
    }
}

#[test]
fn passphrase_and_key_file() {
    let _one = ONE.lock().unwrap();
    let file = seal(&Plan::of(&file()));
    let open = |passphrase: usize, key_file: Option<usize>| -> Refusal {
        let key_file = key_file.map(|size| vec![b' '; size]);
        Kdbx.open(&file, &key(&vec![b'x'; passphrase], key_file.as_deref()))
            .unwrap_err()
    };
    // At the limit the key is taken and then found wrong.
    assert_eq!(code(&open(KEY, None)), "authentication");
    assert_eq!(code(&open(1, Some(KEY))), "keyfile");
    assert_eq!(code(&open(KEY + 1, None)), "key-limit");
    assert_eq!(code(&open(1, Some(KEY + 1))), "key-limit");
    assert_eq!(open(KEY + 1, None).reason, Reason::Limit);
}

#[test]
fn nesting() {
    let _one = ONE.lock().unwrap();
    // The document, its settings, and unknown elements inside each other.
    let nested = |depth: usize| {
        let mut inner = leaf("Deep", "");
        for _ in 0..depth - 3 {
            inner = node("Deep", "", vec![inner]);
        }
        let mut file = file();
        file.children[0].children.push(inner);
        seal(&Plan::of(&file))
    };
    assert_eq!(opened(&nested(DEPTH), PASSPHRASE).0, "read-only profile");
    assert_eq!(
        opened(&nested(DEPTH + 1), PASSPHRASE).0,
        "refused depth-limit"
    );
}

#[test]
fn elements() {
    let _one = ONE.lock().unwrap();
    // The six elements of the smallest file and as many empty ones as fit.
    let filled = |count: usize| {
        let mut plan = Plan::of(&file());
        let xml = String::from_utf8(plan.xml).unwrap();
        let fill = "<E/>".repeat(count - 6);
        plan.xml = xml.replace("<Meta>", &format!("<Meta>{fill}")).into_bytes();
        seal(&plan)
    };
    assert_eq!(opened(&filled(NODES), PASSPHRASE).0, "read-only profile");
    assert_eq!(
        opened(&filled(NODES + 1), PASSPHRASE).0,
        "refused node-limit"
    );
    // Comments and processing instructions are kept, so they count too.
    let noted = |count: usize| {
        let mut plan = Plan::of(&file());
        let xml = String::from_utf8(plan.xml).unwrap();
        let fill = "<!---->".repeat(count - 6);
        plan.xml = xml.replace("<Meta>", &format!("<Meta>{fill}")).into_bytes();
        seal(&plan)
    };
    assert_eq!(opened(&noted(NODES), PASSPHRASE).0, "read-only profile");
    assert_eq!(
        opened(&noted(NODES + 1), PASSPHRASE).0,
        "refused node-limit"
    );
}

/// What a refusal took: the answer, the memory and the time.
fn refused(file: &[u8]) -> (String, usize, Duration) {
    let started = Instant::now();
    let (answer, peak) = opened(file, PASSPHRASE);
    (answer, peak, started.elapsed())
}

#[test]
fn attributes_of_one_element() {
    let _one = ONE.lock().unwrap();
    // An element of the settings with this many attributes.
    let wide = |count: usize| {
        let mut plan = Plan::of(&file());
        let xml = String::from_utf8(plan.xml).unwrap();
        let attributes: String = (0..count).map(|index| format!(" a{index}=\"x\"")).collect();
        let marked = format!("<Meta><Wide{attributes}/>");
        plan.xml = xml.replace("<Meta>", &marked).into_bytes();
        seal(&plan)
    };
    assert_eq!(opened(&wide(ATTRIBUTES), PASSPHRASE).0, "read-only profile");
    let (answer, ..) = refused(&wide(ATTRIBUTES + 1));
    assert_eq!(answer, "refused attribute-limit");
    // A hundred thousand of them took the own reader and the library more
    // than half a minute each, in a file of a quarter of a megabyte. Now the
    // own reader stops at the seventeenth, and the library never sees them.
    let (answer, peak, time) = refused(&wide(100_000));
    assert_eq!(answer, "refused attribute-limit");
    assert!(
        peak < 16 * MIB && time < Duration::from_secs(10),
        "{peak} {time:?}"
    );
}

#[test]
fn fields_of_one_entry() {
    let _one = ONE.lock().unwrap();
    let field = |index: usize| {
        let key = leaf("Key", &format!("field-{index}"));
        node("String", "", vec![key, leaf("Value", "x")])
    };
    // An entry with this many fields, live or as an earlier version.
    let entry = |count: usize, old: bool| {
        let fields = (0..count).map(field);
        let mut parts = vec![leaf("UUID", &base64(&[2; 16]))];
        let mut live = parts.clone();
        parts.extend(fields);
        if old {
            live.push(node("History", "", vec![node("Entry", "", parts)]));
            parts = live;
        }
        let mut file = file();
        file.children[1].children[0]
            .children
            .push(node("Entry", "", parts));
        seal(&Plan::of(&file))
    };
    for old in [false, true] {
        assert_eq!(
            opened(&entry(FIELDS, old), PASSPHRASE).0,
            "read-only profile",
            "{old}"
        );
        let (answer, ..) = refused(&entry(FIELDS + 1, old));
        assert_eq!(answer, "refused field-limit", "{old}");
    }
    // Twenty thousand fields in one entry took a comparison two minutes.
    let (answer, _, time) = refused(&entry(20_000, false));
    assert_eq!(answer, "refused field-limit");
    assert!(time < Duration::from_secs(10), "{time:?}");
}

#[test]
fn a_comparison_does_not_search_by_the_square() {
    let _one = ONE.lock().unwrap();
    // Attachments and custom data have no limit of their own. An entry with
    // twenty thousand of each compares in the time of a sort.
    let many = 20_000;
    let entry = |changed: usize| {
        let attachment = |index: usize| {
            let key = leaf("Key", &format!("file-{index}"));
            let mut value = leaf("Value", "");
            let number = usize::from(index == changed).to_string();
            value.attributes.push(("Ref".into(), number.into()));
            node("Binary", "", vec![key, value])
        };
        let item = |index: usize| {
            let key = leaf("Key", &format!("item-{index}"));
            node("Item", "", vec![key, leaf("Value", "x")])
        };
        let mut parts = vec![leaf("UUID", &base64(&[2; 16]))];
        parts.extend((0..many).map(attachment));
        parts.push(node("CustomData", "", (0..many).map(item).collect()));
        let mut file = file();
        file.children[1].children[0]
            .children
            .push(node("Entry", "", parts));
        let mut plan = Plan::of(&file);
        plan.pool = vec![(0, b"one".to_vec()), (0, b"two".to_vec())];
        Kdbx.open(&seal(&plan), &key(PASSPHRASE, None)).unwrap()
    };
    let (before, after) = (entry(many), entry(7));
    let started = Instant::now();
    let list = Kdbx.compare(&before, &after).unwrap();
    let time = started.elapsed();
    assert_eq!(list.len(), 1, "{list:?}");
    assert!(time < Duration::from_secs(20), "{time:?}");
}

#[test]
fn an_attachment_that_many_places_name_is_gone_through_once() {
    let _one = ONE.lock().unwrap();
    // Attachments of one name in one entry, each of them the same 32 MiB of
    // the pool. Compared byte by byte at every place that names them, two
    // hundred of them took `open` six times as long as one, and a
    // comparison half a minute. Now the content is gone through once for
    // each document, however many places name it.
    let made = |title: &str, names: usize| {
        let attachment = || {
            let mut value = leaf("Value", "");
            value.attributes.push(("Ref".into(), "0".to_owned().into()));
            node("Binary", "", vec![leaf("Key", "same.bin"), value])
        };
        let field = node(
            "String",
            "",
            vec![leaf("Key", "Title"), leaf("Value", title)],
        );
        let mut parts = vec![leaf("UUID", &base64(&[2; 16])), field];
        parts.extend((0..names).map(|_| attachment()));
        let mut file = file();
        file.children[1].children[0]
            .children
            .push(node("Entry", "", parts));
        let mut plan = Plan::of(&file);
        plan.pool = vec![(0, vec![0x5a; 32 * MIB])];
        // The profile of a save, so that `open` compares the trial save too.
        plan.costs = PROFILE;
        seal(&plan)
    };
    let key = key(PASSPHRASE, None);
    // What `open` and `compare` take: for one name, then for two hundred.
    let taken = |names: usize| {
        let (before, after) = (made("one", names), made("two", names));
        let started = Instant::now();
        let before = Kdbx.open(&before, &key).unwrap();
        let open = started.elapsed();
        let after = Kdbx.open(&after, &key).unwrap();
        let started = Instant::now();
        let list = Kdbx.compare(&before, &after).unwrap();
        let compare = started.elapsed();
        assert_eq!(list.len(), 1, "{list:?}");
        println!("{names}: open {open:?}, compare {compare:?}");
        (open, compare)
    };
    let (one, many) = (taken(1), taken(200));
    let second = Duration::from_secs(1);
    assert!(many.0 < one.0 * 2 + 3 * second, "{one:?} {many:?}");
    assert!(many.1 < one.1 * 2 + 3 * second, "{one:?} {many:?}");
}
