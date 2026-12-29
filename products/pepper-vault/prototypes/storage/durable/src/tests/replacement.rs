use super::*;

type Edit = fn(&Path);

/// Save while `edit` runs at the given step. Returns the reported versions.
fn conflicting(at: &'static str, edit: Edit) -> (Scratch, Vec<Digest>) {
    let scratch = Scratch::with_old();
    let store = scratch.open();
    let base = store.read().unwrap();
    let target = scratch.target();
    hook_once(at, move || edit(&target));
    let result = store.save(&base, &new(), &whole);
    HOOK.take();
    let Err(Error::Conflict(conflict)) = result else {
        panic!("{at}: {result:?}");
    };
    assert_eq!(conflict.base, digest(&old()));
    assert_eq!(conflict.ours, digest(&new()));
    assert_eq!(store.conflicts().unwrap(), std::slice::from_ref(&conflict));
    assert!(scratch.has_copy(&old()) && scratch.has_copy(&new()));
    scratch.assert_clean();
    // The block survives a restart and ends only on request.
    drop(store);
    let store = scratch.open();
    fs::write(scratch.target(), old()).unwrap();
    let base = store.read().unwrap();
    assert!(matches!(
        store.save(&base, &new(), &whole),
        Err(Error::Unsettled)
    ));
    store.acknowledge(&conflict).unwrap();
    store.save(&base, &new(), &whole).unwrap();
    (scratch, conflict.theirs)
}

const EDITS: [(&str, Edit); 3] = [
    ("rename over", foreign_rename),
    ("write in place", |target| {
        fs::write(target, foreign()).unwrap()
    }),
    ("remove", |target| fs::remove_file(target).unwrap()),
];

#[test]
fn an_edit_before_the_comparison_is_refused() {
    for (name, edit) in EDITS {
        let scratch = Scratch::with_old();
        let store = scratch.open();
        let base = store.read().unwrap();
        edit(&scratch.target());
        let before = scratch.live();
        let result = store.save(&base, &new(), &whole);
        assert!(matches!(result, Err(Error::Conflict(_))), "{name}");
        assert_eq!(scratch.live(), before, "{name}: overwrote the other writer");
        let (scratch, theirs) = conflicting("stage-durable", edit);
        let removed = name == "remove";
        assert_eq!(theirs.is_empty(), removed, "{name}");
        assert_eq!(scratch.has_copy(&foreign()), !removed, "{name}");
    }
}

/// The remaining race window. A plain rename would lose the edit here.
#[test]
fn an_edit_between_comparison_and_exchange_is_detected() {
    for (name, edit) in EDITS {
        let (scratch, theirs) = conflicting("compared", edit);
        let removed = name == "remove";
        assert_eq!(theirs.is_empty(), removed, "{name}");
        assert_eq!(scratch.has_copy(&foreign()), !removed, "{name}");
        report(&format!(
            "edit after comparison, {name}: conflict reported, versions kept"
        ));
    }
    let scratch = Scratch::with_old();
    let stage = scratch.shared().join("stage");
    fs::write(&stage, new()).unwrap();
    foreign_rename(&scratch.target());
    fs::rename(&stage, scratch.target()).unwrap();
    assert_eq!(scratch.live(), "new");
    report("edit after comparison, plain rename for contrast: edit lost without a sign");
}

#[test]
fn an_edit_right_after_the_exchange_is_detected() {
    let (scratch, theirs) = conflicting("exchanged", foreign_rename);
    assert_eq!(theirs, [digest(&foreign())]);
    assert!(scratch.has_copy(&foreign()));
    // A client that restores the old version undoes a save. Report it.
    let (_, theirs) = conflicting("exchanged", |target| fs::write(target, old()).unwrap());
    assert!(theirs.is_empty());
}

/// The loss that remains: a writer still holds the displaced file open and
/// writes after we have read it.
#[test]
fn a_late_write_through_an_old_handle_is_lost() {
    let scratch = Scratch::with_old();
    let store = scratch.open();
    let base = store.read().unwrap();
    let mut writer = File::options().write(true).open(scratch.target()).unwrap();
    hook_once("settle-kept", move || {
        writer.write_all(&foreign()).unwrap();
    });
    store.save(&base, &new(), &whole).unwrap();
    HOOK.take();
    assert_eq!(scratch.live(), "new");
    assert!(!scratch.has_copy(&foreign()));
    report("write through an old handle after the check: lost, not detected");
}

/// A second save in the same process would take the temporary files of the
/// first one for leftovers.
#[test]
fn one_save_at_a_time() {
    let scratch = Scratch::with_old();
    let store = std::sync::Arc::new(scratch.open());
    let base = store.read().unwrap();
    let (second, snapshot) = (store.clone(), base.clone());
    hook_once("compared", move || {
        let result = second.save(&snapshot, &foreign(), &whole);
        assert!(matches!(result, Err(Error::Busy)));
    });
    store.save(&base, &new(), &whole).unwrap();
    HOOK.take();
    assert_eq!(scratch.live(), "new");
    scratch.assert_clean();
}

#[test]
fn a_refused_check_changes_nothing() {
    let scratch = Scratch::with_old();
    let store = scratch.open();
    let base = store.read().unwrap();
    let result = store.save(&base, b"synthetic, but not whole", &whole);
    assert!(matches!(result, Err(Error::Rejected)));
    let result = store.save(&base, &new(), &|bytes| bytes != old());
    assert!(matches!(result, Err(Error::Rejected)));
    assert_eq!(scratch.live(), "old");
    scratch.assert_clean();
}

/// Replace the file for a second while another thread keeps reading it.
fn observe(name: &str, mut replace: impl FnMut(&Path) -> io::Result<()>) -> [usize; 4] {
    let scratch = Scratch::with_old();
    let target = scratch.target();
    let stop = AtomicBool::new(false);
    let (mut done, mut failed) = (0, 0);
    let counts = std::thread::scope(|scope| {
        let reader = scope.spawn(|| {
            // Read, missing, torn, refused.
            let mut counts = [0; 4];
            while !stop.load(Ordering::Relaxed) {
                counts[match classify(&target) {
                    "missing" => 1,
                    "TORN" => 2,
                    "unreadable" => 3,
                    _ => 0,
                }] += 1;
            }
            counts
        });
        let end = Instant::now() + Duration::from_secs(1);
        while Instant::now() < end {
            match replace(&target) {
                Ok(()) => done += 1,
                Err(_) => failed += 1,
            }
        }
        stop.store(true, Ordering::Relaxed);
        reader.join().unwrap()
    });
    let [read, missing, torn, refused] = counts;
    report(&format!(
        "{name}: {done} replacements, {failed} errors. Reader: {read} whole, \
         {missing} missing, {torn} torn, {refused} refused"
    ));
    assert!(done > 0 && read > 0 && torn == 0);
    counts
}

#[test]
#[cfg(unix)]
fn readers_never_miss_the_file() {
    let mut first = true;
    let counts = observe("exchange", |target| {
        let stage = target.with_file_name("stage");
        if std::mem::take(&mut first) {
            fs::write(&stage, new())?;
        }
        os::exchange(target, &stage, &stage)
    });
    assert_eq!(counts[1..], [0; 3]);
}

#[cfg(windows)]
pub mod windows {
    use super::*;
    use crate::os::{replace_file, succeeded, wide};
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_SHARE_READ, FILE_SHARE_WRITE, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
        MoveFileExW,
    };

    fn move_file(target: &Path, stage: &Path) -> io::Result<()> {
        let (target, stage) = (wide(target), wide(stage));
        // SAFETY: strings end with zero and outlive the call.
        succeeded(unsafe {
            MoveFileExW(
                stage.as_ptr(),
                target.as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        })
    }

    /// The displaced file becomes the next replacement, so the loop spends
    /// nearly all its time inside ReplaceFile.
    fn rotate(target: &Path, turn: &mut usize) -> io::Result<()> {
        let slot = |number: usize| target.with_file_name(format!("slot{}", number % 2));
        let result = replace_file(target, &slot(*turn), &slot(*turn + 1));
        if result.is_ok() {
            *turn += 1;
        }
        result
    }

    pub fn replace_loop(scratch: &Scratch) {
        let mut turn = 0;
        say("READY");
        loop {
            let _ = rotate(&scratch.target(), &mut turn);
        }
    }

    #[test]
    fn measure_readers() {
        let mut turn = 0;
        let mut first = true;
        observe("ReplaceFile with backup", |target| {
            if std::mem::take(&mut first) {
                fs::write(target.with_file_name("slot0"), new())?;
            }
            rotate(target, &mut turn)
        });
        observe("MoveFileEx", |target| {
            let stage = target.with_file_name("stage");
            fs::write(&stage, new())?;
            move_file(target, &stage)
        });
    }

    #[test]
    fn measure_kills_inside_replace_file() {
        const ROUNDS: usize = 120;
        let absent = AtomicUsize::new(0);
        in_lanes(ROUNDS, |round| {
            let scratch = Scratch::with_old();
            let slots = [0, 1].map(|n| scratch.shared().join(format!("slot{n}")));
            fs::write(&slots[0], new()).unwrap();
            let mut running = Running::new("replace-loop", &scratch, 0);
            running.wait("READY");
            pause(round, Duration::from_millis(40));
            running.kill();
            let live = scratch.live();
            let mut kept = [live, classify(&slots[0]), classify(&slots[1])];
            kept.sort();
            // Both contents survive under some name in every state.
            assert_eq!(kept, ["missing", "new", "old"]);
            absent.fetch_add(usize::from(live == "missing"), Ordering::Relaxed);
        });
        report(&format!(
            "ReplaceFile, {ROUNDS} kills: file absent {} times, content never lost",
            absent.into_inner()
        ));
    }

    /// Another program creates the file while ReplaceFile runs.
    #[test]
    fn measure_a_competing_creator() {
        let scratch = Scratch::with_old();
        let (target, stage) = (scratch.target(), scratch.shared().join("stage"));
        let displaced = scratch.shared().join("displaced");
        let stop = AtomicBool::new(false);
        let mut outcomes = std::collections::BTreeMap::<_, usize>::new();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                while !stop.load(Ordering::Relaxed) {
                    if let Ok(mut file) = File::create_new(&target) {
                        let _ = file.write_all(&foreign());
                    }
                }
            });
            let end = Instant::now() + Duration::from_secs(3);
            while Instant::now() < end {
                let _ = fs::remove_file(&displaced);
                fs::write(&stage, new()).unwrap();
                let code = replace_file(&target, &stage, &displaced)
                    .map_or_else(|error| error.raw_os_error().unwrap(), |()| 0);
                let state = (stage.exists(), displaced.exists());
                *outcomes.entry((code, state)).or_default() += 1;
            }
            stop.store(true, Ordering::Relaxed);
        });
        report(&format!(
            "ReplaceFile against a competing creator, \
             (error, (stage exists, displaced exists)): {outcomes:?}"
        ));
    }

    #[test]
    fn measure_error_states() {
        let hold = |path: &Path| {
            File::options()
                .read(true)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                .open(path)
                .unwrap()
        };
        let mut rows = String::new();
        for condition in [
            "none",
            "file held without delete sharing",
            "stage held without delete sharing",
            "file read-only",
            "file missing",
            "backup name taken by a directory",
        ] {
            for call in ["ReplaceFile", "MoveFileEx"] {
                let scratch = Scratch::with_old();
                let target = scratch.target();
                let stage = scratch.shared().join("stage");
                let displaced = scratch.shared().join("displaced");
                fs::write(&stage, new()).unwrap();
                let mut held = None;
                let mut permissions = fs::metadata(&target).unwrap().permissions();
                match condition {
                    "file held without delete sharing" => held = Some(hold(&target)),
                    "stage held without delete sharing" => held = Some(hold(&stage)),
                    "file read-only" => {
                        permissions.set_readonly(true);
                        fs::set_permissions(&target, permissions.clone()).unwrap();
                    }
                    "file missing" => fs::remove_file(&target).unwrap(),
                    "backup name taken by a directory" => fs::create_dir(&displaced).unwrap(),
                    _ => (),
                }
                let result = match call {
                    "ReplaceFile" => replace_file(&target, &stage, &displaced),
                    _ => move_file(&target, &stage),
                };
                drop(held);
                let state = [&target, &stage, &displaced].map(|path| classify(path));
                // A failed call never leaves the name empty here, and
                // ReplaceFile never drops the old content.
                if condition != "file missing" {
                    assert!(
                        result.is_ok() || state[0] == "old",
                        "{condition}: {state:?}"
                    );
                    assert!(call != "ReplaceFile" || state.contains(&"old"));
                }
                let code = result.map_or_else(
                    |error| error.raw_os_error().unwrap().to_string(),
                    |()| "success".into(),
                );
                rows += &format!(
                    "\n| {condition} | {call} | {code} | {} | {} | {} |",
                    state[0], state[1], state[2]
                );
                if condition == "file read-only" {
                    for path in [&target, &displaced] {
                        if let Ok(meta) = fs::metadata(path) {
                            let mut permissions = meta.permissions();
                            #[allow(clippy::permissions_set_readonly_false)]
                            permissions.set_readonly(false);
                            fs::set_permissions(path, permissions).unwrap();
                        }
                    }
                }
            }
        }
        report(&format!(
            "replacement calls\n| condition | call | error | file | stage | backup |\n\
             |---|---|---|---|---|---|{rows}"
        ));
    }

    /// A writer that does not share deletion blocks the replacement.
    #[test]
    fn a_held_file_is_left_alone() {
        let scratch = Scratch::with_old();
        let store = scratch.open();
        let base = store.read().unwrap();
        let held = File::options()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .open(scratch.target())
            .unwrap();
        let result = store.save(&base, &new(), &whole);
        assert!(matches!(result, Err(Error::Io(_))), "{result:?}");
        assert_eq!(scratch.live(), "old");
        scratch.assert_clean();
        drop(held);
        store.save(&base, &new(), &whole).unwrap();
    }
}
