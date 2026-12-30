//! Values are not printed, and their memory is erased before it is freed.
mod support;
use pepper_vault_import::*;
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use support::*;

const MARKER: &str = "synthetic-marker-7319";

static WATCHED: AtomicBool = AtomicBool::new(false);
static LEFT: AtomicUsize = AtomicUsize::new(0);

struct Watch;

// SAFETY: every request goes to the system allocator unchanged.
unsafe impl GlobalAlloc for Watch {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // Zeroed, so that dealloc never looks at uninitialized memory.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
        // Text is aligned to one byte. Nothing else is looked at.
        if WATCHED.load(SeqCst) && layout.align() == 1 {
            let bytes = unsafe { std::slice::from_raw_parts(block, layout.size()) };
            let mut windows = bytes.windows(MARKER.len());
            if windows.any(|window| window == MARKER.as_bytes()) {
                LEFT.fetch_add(1, SeqCst);
            }
        }
        unsafe { System.dealloc(block, layout) }
    }
}

#[global_allocator]
static WATCH: Watch = Watch;

/// The marker in every kind of place where a value can be.
fn sources() -> Vec<(Format, String)> {
    let txt = "\
M heading
login: M
password: M
password: M
token: \"M\"
unknown: M
M
note: M
API_KEY='M' # M
https://example.com/M
-----BEGIN A-----
M
-----END A-----

# stage M

# prod M
";
    let dotenv = "\
A=M
B=\"M\\nM\" # M
C=\"M
M\"
D=\"M\\\\M\"
# M stage
E='M
prod: M
F=\"M\"M
";
    let marked = |text: &str| text.replace('M', MARKER);
    vec![(Format::Txt, marked(txt)), (Format::Dotenv, marked(dotenv))]
}

fn decisions() -> Vec<Decision> {
    let field = |lines, name: &str, take| Decision::Field {
        lines,
        draft: Some(0),
        name: Name::new(name).unwrap(),
        take,
    };
    let title = Title::new(MARKER).unwrap();
    vec![
        field(vec![7], MARKER, Take::Lines),
        field(vec![5], "a", Take::Dotenv { escapes: true }),
        field(vec![6], "b", Take::Value),
        field(vec![2], "c", Take::Part(0..9)),
        Decision::Two {
            line: 4,
            draft: Some(0),
            fields: [(Name::UserName, 0..9), (Name::Password, 10..31)],
        },
        Decision::Title { draft: 0, title },
        Decision::Split,
        Decision::Together,
        Decision::Note {
            lines: vec![9],
            draft: None,
        },
        field(vec![999], MARKER, Take::Lines),
    ]
}

/// One test, since the watch sees the whole process.
#[test]
fn values_are_neither_printed_nor_left_in_memory() {
    for (format, source) in sources() {
        let mut printed = String::new();
        let mut import = Import::new(source.as_bytes(), format, Encoding::Utf8).unwrap();
        for decision in [None].into_iter().chain(decisions().into_iter().map(Some)) {
            if let Some(decision) = decision {
                let decided = import.decide(&decision);
                printed += &format!("{decision:?} {decided:?}");
                printed += &decided.map_or_else(|refused| refused.to_string(), |()| String::new());
            }
            let (report, drafts) = (import.report(), import.drafts());
            printed += &format!("{import:?} {report:?} {drafts:?} {:?}", import.finish());
        }
        // Settle the rest to see the drafts themselves.
        import.decide(&Decision::Together).unwrap();
        while let Err(issues) = import.finish() {
            let decision = match &issues[0] {
                Issue::Lines { lines, .. } => Decision::Note {
                    lines: lines.clone(),
                    draft: Some(0),
                },
                Issue::RepeatedName { lines, .. } => Decision::Choose { line: lines[0] },
                Issue::NoTitle { draft } => Decision::Confirm { draft: *draft },
                Issue::RepeatedTitle { drafts } => Decision::Confirm { draft: drafts[0] },
                Issue::Environments { .. } => unreachable!(),
            };
            import.decide(&decision).unwrap();
        }
        let drafts = import.finish().unwrap();
        assert!(
            drafts
                .iter()
                .flat_map(shown)
                .any(|(_, value)| value.contains(MARKER))
        );
        printed += &format!("{drafts:?}");
        assert!(printed.contains("Secret(..)"));
        assert!(!printed.contains("marker"), "{printed}");
    }
    for bytes in [format!("{MARKER}\n\0"), format!("{MARKER}\u{FFFF}")] {
        let refusal = Import::new(bytes.as_bytes(), Format::Txt, Encoding::Utf8).unwrap_err();
        assert!(!format!("{refusal:?} {refusal}").contains("marker"));
    }

    let sources = sources();
    let decisions: Vec<_> = decisions()
        .into_iter()
        .filter(|decision| {
            // Names that the owner enters are not values.
            !matches!(decision, Decision::Title { .. })
                && !matches!(decision, Decision::Field { name, .. } if name.as_str() == MARKER)
        })
        .collect();
    WATCHED.store(true, SeqCst);
    // The control: an ordinary buffer is noticed.
    drop(String::from(MARKER));
    let control = LEFT.swap(0, SeqCst);
    for (format, source) in &sources {
        let mut import = Import::new(source.as_bytes(), *format, Encoding::Utf8).unwrap();
        for decision in &decisions {
            let _ = import.decide(decision);
            drop((import.report(), import.drafts(), import.finish().is_ok()));
        }
    }
    let settled = Import::new(
        &sources[1].1.as_bytes()[..24],
        Format::Dotenv,
        Encoding::Utf8,
    );
    assert_eq!(settled.unwrap().finish().unwrap().len(), 1);
    WATCHED.store(false, SeqCst);
    assert_eq!((control, LEFT.load(SeqCst)), (1, 0));
}
