//! No value of a database leaves through a refusal, through `Debug` or
//! through a log, and what stays in freed memory is measured.
#![cfg(feature = "kdbx")]
mod support;

use pepper_vault_codec::kdbx::{CAUSES, Kdbx};
use pepper_vault_codec::{Codec, Uuid};
use pepper_vault_kdbx_reader::{Element, read};
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use support::seal::{PROFILE, Plan, base64, leaf, node, seal, with};
use support::{CASES, key, verdict};

/// What the file below holds as its passphrase, as a plain and a protected
/// value and as an attachment. Each starts with a byte that is rare in
/// text, which keeps the search of freed memory short.
const NEEDLES: [&str; 4] = [
    "~synthetic-passphrase-5417",
    "~synthetic-plain-value-9032",
    "~synthetic-protected-value-7754",
    "~synthetic-attachment-1186",
];

static ARMED: AtomicBool = AtomicBool::new(false);
static LEFT: [AtomicUsize; 4] = [const { AtomicUsize::new(0) }; 4];
static ONE: Mutex<()> = Mutex::new(());

fn holds(bytes: &[u8], needle: &[u8]) -> bool {
    let mut rest = bytes;
    while let Some(at) = rest.iter().position(|byte| *byte == needle[0]) {
        if rest[at..].starts_with(needle) {
            return true;
        }
        rest = &rest[at + 1..];
    }
    false
}

struct Watch;

// SAFETY: every request goes to the system allocator unchanged.
unsafe impl GlobalAlloc for Watch {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // Zeroed, so that dealloc never looks at uninitialized memory.
        unsafe { System.alloc_zeroed(layout) }
    }

    // `realloc` is the default: a new block, a copy, and `dealloc` of the
    // old one, which is looked at like any other.
    unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
        if ARMED.load(SeqCst) {
            let bytes = unsafe { std::slice::from_raw_parts(block, layout.size()) };
            for (needle, left) in NEEDLES.iter().zip(&LEFT) {
                if holds(bytes, needle.as_bytes()) {
                    left.fetch_add(1, SeqCst);
                }
            }
        }
        unsafe { System.dealloc(block, layout) }
    }
}

#[global_allocator]
static WATCH: Watch = Watch;

/// How many blocks `run` freed with each needle still in them.
fn left(run: impl FnOnce()) -> [usize; 4] {
    LEFT.iter().for_each(|left| left.store(0, SeqCst));
    ARMED.store(true, SeqCst);
    run();
    ARMED.store(false, SeqCst);
    [0, 1, 2, 3].map(|index| LEFT[index].load(SeqCst))
}

fn document(title: &str) -> Element {
    let identity = |number: u8| leaf("UUID", &base64(&[number; 16]));
    let field = |name: &str, value: Element| node("String", "", vec![leaf("Key", name), value]);
    let fields = vec![
        identity(10),
        field("Title", leaf("Value", title)),
        field("Notes", leaf("Value", NEEDLES[1])),
        field(
            "Password",
            with(leaf("Value", NEEDLES[2]), "Protected", "True"),
        ),
        node(
            "Binary",
            "",
            vec![leaf("Key", "a.bin"), with(leaf("Value", ""), "Ref", "0")],
        ),
    ];
    let group = node(
        "Group",
        "",
        vec![identity(1), leaf("Name", "root"), node("Entry", "", fields)],
    );
    node(
        "KeePassFile",
        "",
        vec![node("Meta", "", vec![]), node("Root", "", vec![group])],
    )
}

/// A file in the profile of a save, so that `open` goes through all of its
/// steps, the trial save too.
fn file(title: &str) -> Vec<u8> {
    let mut plan = Plan::of(&document(title));
    plan.costs = PROFILE;
    plan.passphrase = NEEDLES[0].into();
    plan.pool.push((1, NEEDLES[3].repeat(3).into_bytes()));
    seal(&plan)
}

#[test]
fn freed_memory() {
    let _one = ONE.lock().unwrap();
    let file = file("title");
    // The control: a buffer that is dropped as it is gets noticed.
    assert_eq!(left(|| drop(NEEDLES[2].as_bytes().to_vec())), [0, 0, 1, 0]);

    // The own reader leaves nothing.
    let own = left(|| drop(read(&file, NEEDLES[0].as_bytes(), None).unwrap()));
    assert_eq!(own, [0; 4]);

    // The library alone, doing what the codec asks of it: read, then save.
    let library = left(|| {
        let key = ov_kdbx::CompositeKey::new().with_password(NEEDLES[0]);
        let database = ov_kdbx::read(&file, &key).unwrap();
        drop(ov_kdbx::write(&database, &key).unwrap());
    });

    // The codec: open with its trial save, read, compare, drop.
    let key = key(NEEDLES[0].as_bytes(), None);
    let codec = left(|| {
        let snapshot = Kdbx.open(&file, &key).unwrap();
        assert_eq!(
            verdict(&Ok(Kdbx.open(&file, &key).unwrap())),
            "read-only loss"
        );
        for name in ["Notes", "Password"] {
            drop(Kdbx.read(&snapshot, Uuid([10; 16]), name).unwrap());
        }
        assert_eq!(Kdbx.compare(&snapshot, &snapshot).unwrap(), []);
    });
    println!("left in freed memory: reader {own:?}, library {library:?}, codec {codec:?}");
    // The passphrase, a plain value, a protected value, an attachment. The
    // library frees plain values and attachments without erasing them: it
    // holds the first in ordinary strings and copies the second on its way.
    // The passphrase and protected values it erases.
    assert!(library[1] > 0 && library[3] > 0, "{library:?}");
    assert_eq!((library[0], library[2]), (0, 0));
    // The codec has opened twice here. It adds nothing of its own.
    assert_eq!(codec, library.map(|blocks| 2 * blocks));
}

#[test]
fn refusals_and_debug_output() {
    let _one = ONE.lock().unwrap();
    // Everything that the codec can say comes from one table of fixed text.
    for cause in CAUSES {
        let text = format!("{cause:?}");
        assert!(
            !text.contains("marker") && !text.contains('~'),
            "{}",
            cause.code
        );
    }
    let (before, after) = (file("~synthetic-title-3391"), file("~synthetic-title-3392"));
    let key = key(NEEDLES[0].as_bytes(), None);
    let wrong = support::key(b"another", None);
    let (old, new) = (
        Kdbx.open(&before, &key).unwrap(),
        Kdbx.open(&after, &key).unwrap(),
    );
    let differences = Kdbx.compare(&old, &new).unwrap();
    assert_eq!(differences.len(), 1);
    let refusals = [
        Kdbx.open(&before, &wrong).unwrap_err(),
        Kdbx.open(&before[..before.len() - 1], &key).unwrap_err(),
        Kdbx.check(&after, &key, &old).unwrap_err(),
        Kdbx.read(&old, Uuid([10; 16]), NEEDLES[1]).unwrap_err(),
        Kdbx.edit(&old, &[], 0).unwrap_err(),
        Kdbx.encode(&old, &key).unwrap_err(),
    ];
    let document = read(&before, NEEDLES[0].as_bytes(), None).unwrap();
    let said = [
        format!("{refusals:?}"),
        refusals.map(|refusal| refusal.to_string()).join("\n"),
        format!("{old:?} {:?} {:?}", old.cause(), Kdbx.read_only(&old)),
        format!("{differences:?} {key:?} {Kdbx:?}"),
        format!(
            "{:?} {document:?} {:?}",
            Kdbx.read(&old, Uuid([10; 16]), "Notes"),
            document.root
        ),
    ]
    .join("\n");
    let values = ["~synthetic", "3391", "3392", "5417", "9032", "7754", "1186"];
    for value in values {
        assert!(!said.contains(value), "{value}: {said}");
    }
    // The control: the names of fields may be said, and are.
    assert!(said.contains("Title"));
}

#[test]
fn the_corpus_is_refused_in_fixed_words() {
    // `verdict` fails for a refusal whose text is not a line of the table.
    // The key derivation is not needed for that: cut every file short.
    for case in CASES {
        let cut = &case.file[..case.file.len().min(200)];
        assert!(
            verdict(&Kdbx.open(cut, &case.key())).starts_with("refused "),
            "{}",
            case.name
        );
    }
}

/// Every Rust source below a directory, by listing it: a new file is read
/// without being named here.
///
/// The lints of this crate keep the codec away from files. This test reads
/// the sources of the codec itself, so it alone is let through, here and
/// nowhere else.
#[allow(
    clippy::disallowed_methods,
    reason = "a test of the sources has to list and read them"
)]
fn sources(directory: &str, found: &mut Vec<(String, String)>) {
    for entry in std::fs::read_dir(directory).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path().to_string_lossy().replace('\\', "/");
        if entry.file_type().unwrap().is_dir() {
            sources(&path, found);
        } else if path.ends_with(".rs") {
            let source = std::fs::read_to_string(&path).unwrap();
            found.push((path, source));
        }
    }
}

/// A source without its test modules and its doc comments.
///
/// A test module is `#[cfg(test)]` on a line of its own right before a
/// `mod` in the first column, up to the brace that closes it in the first
/// column. A `#[cfg(test)]` anywhere else stands inside production code,
/// which goes on behind it and is kept. Doc comments hold examples and
/// are not code.
fn production(source: &str) -> String {
    let mut kept = String::new();
    let mut lines = source.lines().peekable();
    while let Some(line) = lines.next() {
        let opens = |next: &&str| next.starts_with("mod ") && next.ends_with('{');
        if line == "#[cfg(test)]" && lines.peek().is_some_and(opens) {
            for line in lines.by_ref() {
                if line == "}" {
                    break;
                }
            }
            continue;
        }
        let text = line.trim_start();
        if !(text.starts_with("///") || text.starts_with("//!")) {
            kept.push_str(line);
            kept.push('\n');
        }
    }
    kept
}

const PRINTS: [&str; 8] = [
    "println!",
    "eprintln!",
    "print!",
    "eprint!",
    "dbg!",
    "log::",
    "tracing::",
    "std::io",
];
/// Whatever a failed check would print is fixed text too: no value is ever
/// formatted into a message.
const FORMATS: [&str; 5] = ["format!", "panic!", "unwrap()", "expect(", "assert"];

#[test]
fn only_test_modules_are_left_out_of_the_search() {
    let source = [
        "//! println!(\"in a doc comment\")",
        "fn first() {",
        "    #[cfg(test)]",
        "    let hook = tests::hook();",
        "    eprintln!(\"behind a hook\");",
        "}",
        "",
        "#[cfg(test)]",
        "mod tests {",
        "    fn hook() {",
        "        println!(\"in a test\");",
        "    }",
        "}",
        "",
        "fn last() {",
        "    dbg!(1);",
        "}",
    ]
    .join("\n");
    let kept = production(&source);
    assert!(kept.contains("eprintln!") && kept.contains("dbg!") && kept.contains("let hook"));
    assert!(!kept.contains("println!(\"in a test\")") && !kept.contains("doc comment"));
    assert!(!kept.contains("mod tests"));
    assert_eq!(kept.lines().count(), 10);
}

#[test]
fn nothing_prints_or_logs() {
    let package = env!("CARGO_MANIFEST_DIR").replace('\\', "/");
    let mut found = Vec::new();
    sources(&format!("{package}/src"), &mut found);
    sources(&format!("{package}/reader/src"), &mut found);
    // The contract, the codec and the reader: none of them was missed.
    for name in [
        "/src/lib.rs",
        "/src/kdbx/library.rs",
        "/src/kdbx/compare.rs",
        "/reader/src/lib.rs",
        "/reader/src/name.rs",
        "/reader/src/xml.rs",
    ] {
        assert!(found.iter().any(|(path, _)| path.ends_with(name)), "{name}");
    }
    assert!(found.len() >= 18, "{}", found.len());
    for (name, source) in &found {
        let code = production(source);
        for word in PRINTS.iter().chain(&FORMATS) {
            assert!(!code.contains(word), "{name}: {word}");
        }
    }
    let library = found.iter().find(|(path, _)| path.ends_with("/library.rs"));
    let library = production(&library.unwrap().1);
    assert!(library.contains("#[cfg(test)]") && library.contains("pub(super) fn trial("));
    assert!(!library.contains("mod tests"));
}

#[test]
fn the_readme_lists_every_cause() {
    let readme = include_str!("../README.md");
    for cause in CAUSES {
        let row = format!(
            "| `{}` | `{:?}` | {} |",
            cause.code, cause.reason, cause.detail
        );
        assert!(readme.contains(&row), "{}", cause.code);
    }
    let rows = readme
        .lines()
        .filter(|line| line.starts_with("| `") && line.contains(": "));
    assert_eq!(rows.count(), CAUSES.len());
}
