//! Secrets are not printed, and their memory is erased before it is freed.
use pepper_vault_codec::{Edit, Key, Secret, Uuid};
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

const MARKER: &str = "synthetic-marker-7319";
/// Only buffers of this unusual size are looked at. They are always full.
const SIZE: usize = 4099;
const FILL: u8 = 0xA7;

static ERASED: AtomicUsize = AtomicUsize::new(0);
static LEFT: AtomicUsize = AtomicUsize::new(0);

struct Watch;

// SAFETY: every request goes to the system allocator unchanged.
unsafe impl GlobalAlloc for Watch {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // Zeroed, so that dealloc never looks at uninitialized memory.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
        if layout.size() == SIZE && layout.align() == 1 {
            let bytes = unsafe { std::slice::from_raw_parts(block, SIZE) };
            let erased = bytes.iter().all(|byte| *byte == 0);
            if erased { &ERASED } else { &LEFT }.fetch_add(1, SeqCst);
        }
        unsafe { System.dealloc(block, layout) }
    }
}

#[global_allocator]
static WATCH: Watch = Watch;

/// Buffers freed by `run`: erased and not erased.
fn freed(run: impl FnOnce()) -> (usize, usize) {
    let before = (ERASED.load(SeqCst), LEFT.load(SeqCst));
    run();
    (ERASED.load(SeqCst) - before.0, LEFT.load(SeqCst) - before.1)
}

fn full() -> Secret {
    vec![FILL; SIZE].into()
}

#[test]
fn erased_before_freed() {
    // The control: an ordinary buffer is noticed.
    assert_eq!(freed(|| drop(vec![FILL; SIZE])), (0, 1));
    assert_eq!(freed(|| drop(full())), (1, 0));
    let text = || String::from_utf8(vec![b'x'; SIZE]).unwrap();
    assert_eq!(freed(|| drop(Secret::from(text()))), (1, 0));
    let key = || Key {
        passphrase: full(),
        key_file: Some(full()),
    };
    assert_eq!(freed(|| drop(key())), (2, 0));
    let entry = Uuid([1; 16]);
    let set = || Edit::SetField {
        entry,
        name: "Password".into(),
        value: full(),
        protected: true,
    };
    assert_eq!(freed(|| drop(set())), (1, 0));
    let add = || Edit::AddEntry {
        entry,
        group: entry,
        title: full(),
        username: full(),
        password: full(),
        url: full(),
        notes: full(),
    };
    assert_eq!(freed(|| drop(add())), (5, 0));
    let attach = || Edit::SetAttachment {
        entry,
        name: "file".into(),
        content: full(),
    };
    assert_eq!(freed(|| drop(attach())), (1, 0));
}

#[test]
fn never_printed() {
    let marker = || Secret::from(MARKER.to_owned());
    assert_eq!(marker().expose(), MARKER.as_bytes());
    assert_eq!(
        format!("{:?} {:#?}", marker(), marker()),
        "Secret(..) Secret(..)"
    );
    let key = Key {
        passphrase: marker(),
        key_file: Some(marker()),
    };
    assert_eq!(
        format!("{key:?}"),
        "Key { passphrase: Secret(..), key_file: Some(Secret(..)) }"
    );
    let entry = Uuid([1; 16]);
    let edits = [
        Edit::SetField {
            entry,
            name: "Password".into(),
            value: marker(),
            protected: false,
        },
        Edit::AddEntry {
            entry,
            group: entry,
            title: marker(),
            username: marker(),
            password: marker(),
            url: marker(),
            notes: marker(),
        },
        Edit::SetAttachment {
            entry,
            name: "file".into(),
            content: marker(),
        },
    ];
    let printed = format!("{edits:?}");
    assert_eq!(printed.matches("Secret(..)").count(), 7);
    // As text and as the numbers that a list of bytes prints.
    let numbers = format!("{:?}", MARKER.as_bytes());
    assert!(!printed.contains(MARKER) && !printed.contains(numbers.trim_matches(['[', ']'])));
}
