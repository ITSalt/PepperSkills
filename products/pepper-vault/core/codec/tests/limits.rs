//! Every limit at its threshold and one step beyond. What lies beyond is
//! refused before memory is taken for it.
#![cfg(feature = "kdbx")]
mod support;

use pepper_vault_codec::kdbx::{KEY_LIMIT, Kdbx};
use pepper_vault_codec::{Codec, ReadOnly, Reason, Refusal};
use pepper_vault_kdbx_reader::{DEPTH_LIMIT, Element, FILE_LIMIT, INFLATED_LIMIT, NODE_LIMIT};
use std::sync::Mutex;
use support::seal::{
    CHEAP, PASSPHRASE, PROFILE, Plan, base64, body, gzip, header, leaf, node, seal, sealed,
};
use support::{case, code, count, key, verdict};

#[global_allocator]
static COUNT: count::Count = count::Count;

/// The largest cases take hundreds of megabytes each, so one test at a time.
static ONE: Mutex<()> = Mutex::new(());

const MIB: usize = 1 << 20;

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
    let rest = FILE_LIMIT - seal(&plan).len() - 5;
    plan.outer.push((200, vec![0; rest]));
    let at = seal(&plan);
    assert_eq!(at.len(), FILE_LIMIT);
    assert_eq!(opened(&at, PASSPHRASE).0, "read-only outer-extension");
    drop(at);

    plan.outer[0].1.push(0);
    let over = seal(&plan);
    assert_eq!(over.len(), FILE_LIMIT + 1);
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
    let at = inflating(INFLATED_LIMIT);
    let key = key(PASSPHRASE, None);
    // It opens. A save would write the document with every default spelled
    // out, which no longer fits, so the trial save makes it read-only.
    let snapshot = Kdbx.open(&at, &key).unwrap();
    assert_eq!(Kdbx.read_only(&snapshot), Some(ReadOnly::Loss));
    assert_eq!(snapshot.cause().unwrap().code, "saved-size");
    drop((snapshot, at));

    let over = inflating(INFLATED_LIMIT + 1);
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
    for name in ["cost-m", "cost-i", "cost-p"] {
        assert_eq!(verdict(&case(name).open()), "read-only profile", "{name}");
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
    // their key was not derived with. They are refused by the header alone.
    plan.costs = CHEAP;
    for stated in [
        (8191, 1, 1),
        (65535, 1, 8),
        (0, 1, 1),
        (8192, 0, 1),
        (8192, 1, 0),
        (8192, 1, 9),
        (8192, 11, 1),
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
    assert_eq!(code(&open(KEY_LIMIT, None)), "authentication");
    assert_eq!(code(&open(1, Some(KEY_LIMIT))), "keyfile");
    assert_eq!(code(&open(KEY_LIMIT + 1, None)), "key-limit");
    assert_eq!(code(&open(1, Some(KEY_LIMIT + 1))), "key-limit");
    assert_eq!(open(KEY_LIMIT + 1, None).reason, Reason::Limit);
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
    assert_eq!(
        opened(&nested(DEPTH_LIMIT), PASSPHRASE).0,
        "read-only profile"
    );
    assert_eq!(
        opened(&nested(DEPTH_LIMIT + 1), PASSPHRASE).0,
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
    assert_eq!(
        opened(&filled(NODE_LIMIT), PASSPHRASE).0,
        "read-only profile"
    );
    assert_eq!(
        opened(&filled(NODE_LIMIT + 1), PASSPHRASE).0,
        "refused node-limit"
    );
}
