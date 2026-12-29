//! Another writer at every request of an operation.
use super::*;

type Edit = fn(&Path);

const EDITS: [(&str, Edit); 2] = [
    ("rename over", |file| replace_by_rename(file, &later())),
    ("write in place", |file| fs::write(file, later()).unwrap()),
];

/// Run the operation while `edit` happens before the request `index`.
fn raced(mode: &str, scratch: &Scratch, index: usize, edit: Edit) -> Result<bool, Error> {
    let file = scratch.file();
    let mut count = 0;
    let hook = move |_: &Request| {
        if count == index {
            edit(&file);
        }
        count += 1;
        Reply::Go
    };
    hooked(hook, || attempt(mode, scratch)).1
}

test_each! { raced_anywhere:
    save "save",
    take_theirs "take theirs",
    take_theirs_of_a_conflict "take theirs of a conflict",
    put_ours_of_a_conflict "put ours of a conflict",
    undo_theirs "undo theirs",
    restore "restore",
    new_registry "new registry",
    mend_the_copy "mend the copy",
}

/// Where another writer can come in between. SQLite only asks right next to a
/// request that is on this list.
fn moments(requests: &[Request]) -> Vec<usize> {
    let moments = requests.iter().enumerate();
    let moments = moments.filter(|(_, request)| !request.only_asks());
    moments.map(|(index, _)| index).collect()
}

/// A version that arrives during a save or a decision is neither accepted
/// nor lost.
fn raced_anywhere(mode: &str) {
    let requests = requests(mode);
    let moments = moments(&requests);
    let counts = [const { AtomicUsize::new(0) }; 3];
    in_lanes(moments.len() * EDITS.len(), |round| {
        let index = moments[round / EDITS.len()];
        let (name, edit) = EDITS[round % EDITS.len()];
        let scratch = prepared(mode);
        let before = Before::of(mode, &scratch);
        let result = raced(mode, &scratch, index, edit);
        let at = format!("{mode}, {name} at {index} {}: {result:?}", requests[index]);
        assert!(
            scratch.live() == Some(later()) || scratch.has(&later()),
            "{at}: lost their version"
        );
        let now = scratch.accepted();
        let outcome = match result {
            // Between the opening and the reading of the last look, or
            // after it: the next look finds it.
            Ok(_) => {
                assert!(requests[index..].iter().all(Request::only_looks), "{at}");
                2
            }
            Err(Error::ChangedAfter { accepted, file }) => {
                assert_eq!(accepted.id, id(&wanted(mode)), "{at}");
                assert_eq!(file, holding(&later()), "{at}");
                1
            }
            Err(Error::FileChanged { .. } | Error::Conflict(_) | Error::Blocked(_)) => {
                assert_eq!(now, before.accepted, "{at}");
                0
            }
            Err(_) => panic!("{at}"),
        };
        if outcome > 0 {
            assert_eq!(now.map(|now| now.id), Some(id(&wanted(mode))), "{at}");
        }
        counts[outcome].fetch_add(1, Ordering::Relaxed);
        let blocks = before.assert_kept(mode, &scratch, &at);
        assert!(!blocks.is_empty(), "{at}");
        // The owner looks again and decides. Theirs stays.
        scratch.settle(&at);
        assert!(scratch.has(&later()), "{at}");
    });
    let [nothing, after, unseen] = counts.map(AtomicUsize::into_inner);
    assert!(nothing > 0, "{mode}");
    report(&format!(
        "{mode}: file replaced at each of {} requests, by a rename and in place: \
         {nothing} times nothing accepted, {after} times accepted and said to be \
         blocked again, {unseen} times blocked at the next look",
        moments.len()
    ));
}

/// The remaining race window of a save. A plain rename would lose the edit.
#[test]
fn a_writer_between_comparison_and_exchange_is_found() {
    let scratch = Scratch::adopted();
    let requests = requests("save");
    let at = |name| requests.iter().position(|request| request.name == name);
    let result = raced("save", &scratch, at("exchange").unwrap(), EDITS[0].1);
    let Err(Error::Conflict(conflict)) = result else {
        panic!("{result:?}");
    };
    assert_eq!(conflict.theirs, [id(&later())]);
    // Ours is in place, theirs was displaced. Neither is accepted.
    assert_eq!(scratch.live(), Some(second()));
    assert_eq!(scratch.accepted(), Some(accepted(1, &first())));
    scratch.assert_blocked(&[
        Block::ExternalChange(id(&second())),
        Block::Conflict(conflict),
    ]);
    let decision = put(&later(), holding(&second()));
    assert_eq!(scratch.decide(&decision).unwrap(), accepted(2, &later()));
    assert!(scratch.has(&second()));
    scratch.assert_ready("after the race");
}

/// A removal at any moment of a save is never undone by itself.
#[test]
fn a_removed_file_is_not_brought_back_unasked() {
    let requests = requests("save");
    in_lanes(requests.len(), |index| {
        let scratch = Scratch::adopted();
        let result = raced("save", &scratch, index, |file| {
            // Gone already where Windows has no name for a moment.
            let _ = fs::remove_file(file);
        });
        let at = format!("removed at {index} {}: {result:?}", requests[index]);
        assert_eq!(scratch.live(), None, "{at}");
        assert!(scratch.blocks().contains(&Block::FileMissing), "{at}");
        assert!(scratch.has(&first()), "{at}");
        scratch.settle(&at);
    });
}

/// Whether the system tells who can write to a displaced file.
const TELLS: bool = cfg!(not(target_os = "macos"));

/// A writer that opened the file before an operation, wherever the file goes.
struct Old(fs::File);

impl Old {
    fn new(scratch: &Scratch) -> Self {
        Self(
            fs::File::options()
                .write(true)
                .open(scratch.file())
                .unwrap(),
        )
    }

    fn write(&mut self) {
        use std::io::Seek;
        self.0.rewind().unwrap();
        self.0.set_len(0).unwrap();
        self.0.write_all(&later()).unwrap();
    }
}

test_each! { written_late_anywhere:
    late_save "save",
    late_take_theirs "take theirs",
    late_take_theirs_of_a_conflict "take theirs of a conflict",
    late_put_ours_of_a_conflict "put ours of a conflict",
    late_undo_theirs "undo theirs",
    late_new_registry "new registry",
    late_mend_the_copy "mend the copy",
}

/// The other writer had the file open before and writes at each request, into
/// the file or into what was displaced. The version is kept and blocks,
/// whether the system tells about that writer or not.
fn written_late_anywhere(mode: &str) {
    let requests = requests(mode);
    let moments = moments(&requests);
    let rested = AtomicUsize::new(0);
    in_lanes(moments.len() * 2, |round| {
        let (index, tells) = (moments[round / 2], round % 2 == 0);
        let scratch = prepared(mode);
        let mut old = Some(Old::new(&scratch));
        let mut count = 0;
        let hook = move |request: &Request| {
            if count == index {
                // Writes and closes the file.
                old.take().unwrap().write();
            }
            count += 1;
            match tells || request.name != "claim" {
                true => Reply::Go,
                false => Reply::Refuse(ErrorKind::Unsupported),
            }
        };
        let (vault, result) = hooked(hook, || attempt(mode, &scratch));
        let at = format!(
            "{mode}, the system tells: {tells}, late at {index} {}: {result:?}",
            requests[index]
        );
        drop(vault);
        let left = scratch.state().join("store");
        let mut left = files_below(&left).into_iter();
        let resting = |(path, _): (PathBuf, _)| path.to_string_lossy().contains("rest-");
        if left.any(resting) {
            rested.fetch_add(1, Ordering::Relaxed);
        }
        let blocks = scratch.blocks();
        assert!(!blocks.is_empty(), "{at}");
        assert!(
            scratch.live() == Some(later()) || scratch.has(&later()),
            "{at}: lost their version"
        );
        scratch.settle(&at);
        assert!(scratch.has(&later()), "{at}");
    });
    report(&format!(
        "{mode}: written through an old handle at each of {} requests, also where \
         the system does not tell: always kept, {} times in a resting file",
        moments.len(),
        rested.into_inner()
    ));
}

/// Save while another program has the file open, let the store look at it a
/// few times and then write.
fn written_after(looks: usize, tells: bool) -> Scratch {
    let scratch = Scratch::adopted();
    let mut old = Old::new(&scratch);
    let silent = move |request: &Request| match tells || request.name != "claim" {
        true => Reply::Go,
        false => Reply::Refuse(ErrorKind::Unsupported),
    };
    let mut vault = scratch.open();
    let edits = [set(ENTRY, "two".into())];
    let base = accepted(1, &first());
    let saved = hooked(silent, || vault.save(&key(), &base, &edits, NOW)).unwrap();
    // The system told of the writer.
    let open = matches!(saved.unfinished, Some(FileError::StillOpen));
    assert_eq!(open, tells && TELLS);
    for _ in 0..looks {
        // The save counts, and nothing blocks.
        assert_eq!(hooked(silent, || vault.status().blocks), []);
    }
    old.write();
    drop(old);
    scratch
}

fn assert_kept(scratch: &Scratch, at: &str) {
    let blocks = scratch.blocks();
    assert!(
        matches!(&blocks[..], [Block::Conflict(found)] if found.theirs == [id(&later())]),
        "{at}: {blocks:?}"
    );
    assert!(scratch.has(&later()), "{at}");
    // The owner can have it, and is not asked twice.
    let decision = put(&later(), holding(&second()));
    assert_eq!(scratch.decide(&decision).unwrap(), accepted(3, &later()));
    scratch.assert_ready(at);
}

/// While the system tells that a program has the displaced file open, the
/// file stays, however late that program writes.
#[test]
fn a_late_write_through_an_old_handle_is_kept() {
    // Where it does not tell, until the next look.
    for looks in if TELLS { 0..4 } else { 0..1 } {
        assert_kept(&written_after(looks, true), &format!("after {looks} looks"));
    }
    // And where it does not tell, until the file has rested.
    system::resting(std::time::Duration::from_secs(3600), || {
        for looks in 0..4 {
            let scratch = written_after(looks, false);
            system::resting(std::time::Duration::ZERO, || {
                assert_kept(&scratch, &format!("resting, after {looks} looks"));
            });
        }
    });
}

/// The loss that remains where the system does not tell: a program writes
/// after the displaced file has rested and was removed. See ../README.md.
#[test]
fn a_write_after_the_rest_is_lost_where_the_system_does_not_tell() {
    let scratch = written_after(1, false);
    assert_eq!(scratch.blocks(), []);
    assert!(!scratch.has(&later()));
    report(&format!(
        "write through an old handle after the rest: lost and not detected \
         where the system does not tell, which is {} here",
        if TELLS {
            "not the case"
        } else {
            "always the case"
        }
    ));
}

/// A program maps the file, closes it and writes through the memory.
#[test]
fn a_late_write_through_a_mapping_is_kept() {
    for looks in if TELLS { 0..3 } else { 0..1 } {
        let scratch = Scratch::adopted();
        let mut mapping = Mapping::new(&scratch.file());
        let mut vault = scratch.open();
        let edits = [set(ENTRY, "two".into())];
        let saved = vault.save(&key(), &accepted(1, &first()), &edits, NOW);
        saved.unwrap_or_else(|e| panic!("{e}"));
        for _ in 0..looks {
            assert_eq!(vault.status().blocks, []);
        }
        drop(vault);
        let mut changed = first();
        changed[0] ^= 0xff;
        mapping.write(changed[0]);
        drop(mapping);
        let blocks = scratch.blocks();
        assert!(
            matches!(&blocks[..], [Block::Conflict(_)]),
            "after {looks} looks: {blocks:?}"
        );
        assert!(scratch.has(&changed), "after {looks} looks");
        scratch.settle("mapped");
    }
}

/// The first byte of a file in shared memory. No handle stays open.
struct Mapping(*mut u8);

#[cfg(unix)]
impl Mapping {
    fn new(path: &Path) -> Self {
        use std::ffi::{c_int, c_long};
        use std::os::fd::AsRawFd;
        unsafe extern "C" {
            fn mmap(
                at: *mut u8,
                n: usize,
                rights: c_int,
                how: c_int,
                fd: c_int,
                from: c_long,
            ) -> *mut u8;
        }
        let file = fs::File::options()
            .read(true)
            .write(true)
            .open(path)
            .unwrap();
        // SAFETY: PROT_READ | PROT_WRITE and MAP_SHARED of an open file.
        let start = unsafe { mmap(std::ptr::null_mut(), 1, 3, 1, file.as_raw_fd(), 0) };
        assert_ne!(start.addr(), usize::MAX);
        Self(start)
    }
}

#[cfg(windows)]
impl Mapping {
    fn new(path: &Path) -> Self {
        use std::ffi::c_void;
        use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn CreateFileMappingW(
                file: *mut c_void,
                security: *const c_void,
                rights: u32,
                high: u32,
                low: u32,
                name: *const u16,
            ) -> *mut c_void;
            fn MapViewOfFile(
                section: *mut c_void,
                how: u32,
                high: u32,
                low: u32,
                n: usize,
            ) -> *mut c_void;
        }
        let file = fs::File::options()
            .read(true)
            .write(true)
            .open(path)
            .unwrap();
        let null = std::ptr::null();
        // SAFETY: PAGE_READWRITE and FILE_MAP_WRITE of an open file. The view
        // stays when both handles are closed.
        unsafe {
            let section = CreateFileMappingW(file.as_raw_handle(), null, 4, 0, 0, null.cast());
            assert!(!section.is_null());
            let section = OwnedHandle::from_raw_handle(section);
            let start = MapViewOfFile(section.as_raw_handle(), 2, 0, 0, 0);
            assert!(!start.is_null());
            Self(start.cast())
        }
    }
}

impl Mapping {
    fn write(&mut self, byte: u8) {
        // SAFETY: the page is mapped for writing until the drop.
        unsafe { self.0.write_volatile(byte) };
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            unsafe extern "C" {
                fn munmap(at: *mut u8, n: usize) -> std::ffi::c_int;
            }
            // SAFETY: unmapped once.
            unsafe { munmap(self.0, 1) };
        }
        #[cfg(windows)]
        {
            #[link(name = "kernel32")]
            unsafe extern "system" {
                fn UnmapViewOfFile(at: *const std::ffi::c_void) -> i32;
            }
            // SAFETY: unmapped once.
            unsafe { UnmapViewOfFile(self.0.cast()) };
        }
    }
}
