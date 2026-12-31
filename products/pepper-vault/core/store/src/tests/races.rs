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
    change_key "change key",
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

/// A writer that opened the file before an operation, wherever the file goes.
pub struct Old(pub fs::File);

impl Old {
    pub fn new(scratch: &Scratch) -> Self {
        Self(
            fs::File::options()
                .write(true)
                .open(scratch.file())
                .unwrap(),
        )
    }

    pub fn write(&mut self) {
        use std::io::Seek;
        self.0.rewind().unwrap();
        self.0.set_len(0).unwrap();
        self.0.write_all(&later()).unwrap();
    }
}

test_each! { written_late_anywhere:
    late_save "save",
    late_change_key "change key",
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
        let old = Arc::new(Mutex::new(Some(Old::new(&scratch))));
        let mut count = 0;
        let writer = old.clone();
        let hook = move |request: &Request| {
            if count == index {
                // Writes and closes the file.
                writer.lock().unwrap().take().unwrap().write();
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
        // The operation ends earlier when the file stays.
        if let Some(mut old) = old.lock().unwrap().take() {
            old.write();
        }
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

/// Nobody can tell who has a file open.
pub fn silent(request: &Request) -> Reply {
    match request.name {
        "claim" => Reply::Refuse(ErrorKind::Unsupported),
        _ => Reply::Go,
    }
}

/// `silent`, or a system that tells.
fn telling(tells: bool) -> fn(&Request) -> Reply {
    match tells {
        true => |_| Reply::Go,
        false => silent,
    }
}

/// While a program has the displaced file open, or nobody can tell, the file
/// stays, however late that program writes and whatever the operation was.
#[test]
fn a_late_write_through_an_old_handle_is_kept() {
    system::asking_everybody(|| {
        for (mode, looks) in ["save", "undo theirs", "take theirs of a conflict"]
            .iter()
            .flat_map(|mode| [(*mode, 0), (*mode, 1), (*mode, 4)])
        {
            for tells in [true, false] {
                let at = format!("{mode}, the system tells: {tells}, after {looks} looks");
                let scratch = prepared(mode);
                let mut old = Old::new(&scratch);
                let displaced = scratch.live().unwrap();
                let (vault, result) = hooked(telling(tells), || attempt(mode, &scratch));
                // The file itself is accepted: nothing is displaced.
                let replaced = mode != "take theirs of a conflict";
                assert_eq!(result.unwrap(), replaced, "{at}");
                let mut vault = vault.unwrap();
                for _ in 0..looks {
                    // It counts, and nothing blocks.
                    let status = hooked(telling(tells), || vault.status());
                    assert_eq!(status.blocks, [], "{at}");
                    assert_eq!(status.resting.len(), usize::from(replaced), "{at}");
                    for file in status.resting {
                        assert_eq!((file.id, file.open), (Some(id(&displaced)), tells), "{at}");
                    }
                }
                old.write();
                let status = hooked(telling(tells), || vault.status());
                if replaced {
                    assert!(
                        matches!(&status.blocks[..], [Block::Conflict(found)]
                        if found.theirs.contains(&id(&later()))),
                        "{at}: {status:?}"
                    );
                    assert!(scratch.has(&later()), "{at}");
                }
                drop((vault, old));
                scratch.settle(&at);
                assert!(scratch.has(&later()), "{at}");
            }
        }
    });
}

/// Time is no proof. Only the owner can drop such a file, by its fingerprint.
#[test]
fn a_file_that_nobody_can_tell_about_stays_until_the_owner_drops_it() {
    let scratch = Scratch::adopted();
    hooked(silent, || {
        let mut vault = scratch.open();
        for number in 1..=3 {
            let base = vault.read(&key()).unwrap().accepted;
            let edits = [set(ENTRY, format!("number {number}"))];
            let saved = vault.save(&key(), &base, &edits, NOW).unwrap();
            let Some(FileError::Resting(left)) = saved.unfinished else {
                panic!("{:?}", saved.unfinished);
            };
            assert!(matches!(&left[..], [file] if file.id == Some(base.id) && !file.open));
            // One more with each save, and all of them are named.
            let status = vault.status();
            assert_eq!(status.blocks, []);
            assert_eq!(status.resting.len(), number);
        }
        match vault.discard(&id(&later())) {
            Err(Error::UnknownVersion(_)) => (),
            other => panic!("{other:?}"),
        }
        vault.discard(&id(&first())).unwrap();
        let status = vault.status();
        assert_eq!((status.blocks.len(), status.resting.len()), (0, 2));
        assert!(
            status
                .resting
                .iter()
                .all(|file| file.id != Some(id(&first())))
        );
    });
    assert!(scratch.has(&first()));
    // The system tells now, and nobody has them open.
    scratch.assert_ready("it tells again");
}

/// The owner cannot drop a file that a program is known to have open, nor
/// what came into its place after the look.
#[test]
fn a_dropped_file_is_the_one_that_the_owner_named() {
    let scratch = Scratch::adopted();
    let mut old = Old::new(&scratch);
    scratch.save("two").unwrap();
    let mut vault = scratch.open();
    match vault.discard(&id(&first())) {
        Err(Error::File(FileError::Resting(files))) => assert!(files[0].open),
        other => panic!("{other:?}"),
    }
    let mut old = Some(move || old.write());
    let hook = move |request: &Request| {
        if request.name == "rename-new"
            && let Some(mut write) = old.take()
        {
            write();
        }
        silent(request)
    };
    match hooked(hook, || vault.discard(&id(&first()))) {
        Err(Error::Conflict(conflict)) => assert_eq!(conflict.theirs, [id(&later())]),
        other => panic!("{other:?}"),
    }
    assert!(scratch.has(&later()));
    drop(vault);
    scratch.settle("refused twice");
}

/// Our temporary files next to the database, drafts among them.
pub fn temporary(file: &Path) -> Vec<PathBuf> {
    let shared = fs::read_dir(file.parent().unwrap()).unwrap();
    let mut found: Vec<_> = shared.map(|entry| entry.unwrap().path()).collect();
    found.retain(|path| {
        let name = path.file_name().unwrap().to_string_lossy();
        name.starts_with(".pv-")
    });
    found
}

/// Another program puts a whole version in the place of a temporary file: of
/// the draft, of the new version, or of the displaced file at every request of
/// its cleanup, the removal included: that looks at the name once more.
#[test]
fn a_version_in_the_place_of_a_temporary_file_is_kept() {
    let rounds = AtomicUsize::new(0);
    // In the last mode a file rests, and the next look is to remove it.
    for mode in ["save", "undo theirs", "restore", "resting"] {
        let resting = mode == "resting";
        let prepare = || {
            let scratch = prepared(if resting { "save" } else { mode });
            if resting {
                hooked(silent, || attempt("save", &scratch)).1.unwrap();
            }
            scratch
        };
        let run = |scratch: &Scratch, hook: Box<dyn FnMut(&Request) -> Reply>| {
            let step = || match resting {
                true => Ok(!scratch.open().status().resting.is_empty()),
                false => attempt(mode, scratch).1,
            };
            hooked(hook, step)
        };
        let scratch = prepare();
        let (sender, receiver) = std::sync::mpsc::channel();
        let file = scratch.file();
        let note = move |request: &Request| {
            let there = !temporary(&file).is_empty();
            sender.send((request.to_string(), there)).unwrap();
            Reply::Go
        };
        run(&scratch, Box::new(note)).unwrap();
        let steps: Vec<_> = receiver.try_iter().collect();
        in_lanes(steps.len(), |index| {
            let (step, there) = &steps[index];
            if !there {
                return;
            }
            let scratch = prepare();
            let (file, mut count) = (scratch.file(), 0);
            let hook = move |_: &Request| {
                if count == index {
                    replace_by_rename(&temporary(&file)[0], &later());
                }
                count += 1;
                Reply::Go
            };
            let result = run(&scratch, Box::new(hook));
            let at = format!("{mode}, at {index} {step}: {result:?}");
            assert!(!scratch.blocks().is_empty(), "{at}");
            let live = scratch.live() == Some(later());
            assert!(live || scratch.has(&later()), "{at}");
            assert_eq!(temporary(&scratch.file()), [] as [PathBuf; 0], "{at}");
            scratch.settle(&at);
            assert!(scratch.has(&later()), "{at}");
            rounds.fetch_add(1, Ordering::Relaxed);
        });
    }
    report(&format!(
        "a version in the place of a temporary file, at {} requests: always kept and blocked",
        rounds.into_inner()
    ));
}

/// A program asks to open the displaced file while the store holds it, and has
/// to wait. It gets the file afterwards, and writes to it. It asks at each
/// request between the claim and the removal, these two included.
#[test]
#[cfg(target_os = "linux")]
fn a_writer_that_waits_for_the_claim_keeps_the_file() {
    for mode in ["save", "undo theirs"] {
        let all = requests(mode);
        let ours = |name: &str| {
            let named = |request: &Request| request.to_string().starts_with(name);
            all.iter().position(named).unwrap()
        };
        let (claim, removal) = (ours("claim .pv-"), ours("remove .pv-"));
        let last_look = ours("read .pv-*-*.old") + 1;
        assert!(claim < last_look && last_look < removal);
        in_lanes(removal - claim, |round| {
            let index = claim + 1 + round;
            let scratch = prepared(mode);
            let (sender, receiver) = std::sync::mpsc::channel();
            let (file, mut count) = (scratch.file(), 0);
            let hook = move |_: &Request| {
                if count == index {
                    let place = temporary(&file).remove(0);
                    let sender = sender.clone();
                    std::thread::spawn(move || {
                        let file = fs::File::options().write(true).open(place).unwrap();
                        let mut old = Old(file);
                        old.write();
                        sender.send(()).unwrap();
                    });
                    // Until it waits in the system.
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
                count += 1;
                Reply::Go
            };
            let (_, result) = hooked(hook, || attempt(mode, &scratch));
            let at = format!("{mode}, asked at {index} {}", all[index]);
            assert!(result.unwrap(), "{at}: the file stays");
            receiver.recv().unwrap();
            let blocks = scratch.blocks();
            assert!(
                matches!(&blocks[..], [Block::Conflict(_)]),
                "{at}: {blocks:?}"
            );
            assert!(scratch.has(&later()), "{at}");
            scratch.settle(&at);
        });
    }
}

/// A program maps the file, closes it and writes through the memory.
#[test]
fn a_late_write_through_a_mapping_is_kept() {
    system::asking_everybody(|| {
        for looks in 0..3 {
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
    });
}

/// The first byte of a file in shared memory. No handle stays open.
pub struct Mapping(*mut u8);

#[cfg(unix)]
impl Mapping {
    pub fn new(path: &Path) -> Self {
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
    pub fn new(path: &Path) -> Self {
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
