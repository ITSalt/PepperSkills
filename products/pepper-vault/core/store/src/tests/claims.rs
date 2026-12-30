//! What the system answers about writers of a file, and who else can change it.
use super::races::Mapping;
use super::*;
use crate::os::{Claim, Writers, claim};

fn writing(path: &Path) -> fs::File {
    fs::File::options().write(true).open(path).unwrap()
}

fn open(path: &Path) -> fs::File {
    fs::File::open(path).unwrap()
}

/// The child of the tests below: has the file open or mapped until it ends.
pub fn holder(mode: &str, scratch: &Scratch) {
    let _mapping = (mode == "map").then(|| Mapping::new(&scratch.file()));
    let _file = (mode == "write").then(|| writing(&scratch.file()));
    say("HELD");
    std::thread::park_timeout(std::time::Duration::from_secs(60));
}

/// Each way to write to a file that has lost its name, in this process and in
/// another one, before the file gets its new name and after it.
#[test]
fn the_system_tells_who_can_write() {
    system::asking_everybody(who_can_write);
}

fn who_can_write() {
    let scratch = Scratch::new();
    let file = scratch.file();
    let renamed = file.with_file_name("renamed");
    // On Windows only the removal finds memory that is mapped, and fails.
    let assert_held = |claim: &mut Claim, path: &Path, at: &str| {
        if cfg!(windows) && at.contains("map") {
            claim.remove(path, open(path), false).unwrap_err();
            assert_eq!(fs::read(path).unwrap(), first(), "{at}");
        } else {
            assert_eq!(claim.writers, Writers::Somebody, "{at}");
        }
    };
    let both = |held: bool, at: &str| {
        for path in [&renamed, &file] {
            let old = if path == &renamed { &file } else { &renamed };
            let mut now = claim(old);
            match held {
                true => assert_held(&mut now, old, at),
                false => assert_eq!(now.writers, Writers::Nobody, "{at}"),
            }
            if path == &renamed {
                fs::rename(&file, &renamed).unwrap();
            } else {
                fs::rename(&renamed, &file).unwrap();
            }
            if !held {
                // The claim follows the file, not the name.
                assert_eq!(now.ask(path), Writers::Nobody, "{at}, renamed");
            }
        }
    };
    both(false, "nobody");
    let reader = fs::File::open(&file).unwrap();
    both(false, "a reader");
    drop(reader);
    let writer = writing(&file);
    both(true, "an open file");
    drop(writer);
    let mapping = Mapping::new(&file);
    both(true, "a map without a handle");
    drop(mapping);
    both(false, "nobody again");
    for mode in ["write", "map"] {
        let mut running = Running::new(mode, &scratch, 0);
        running.wait("HELD");
        both(true, &format!("another process: {mode}"));
        running.kill();
        both(
            false,
            &format!("after the end of the other process: {mode}"),
        );
    }

    // Another file under the name that was claimed. The claimed one has the
    // same name in another directory.
    let elsewhere = scratch.root.join("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    let moved = elsewhere.join(file.file_name().unwrap());
    let mut claimed = claim(&file);
    assert_eq!(claimed.writers, Writers::Nobody);
    fs::rename(&file, &moved).unwrap();
    fs::write(&file, later()).unwrap();
    assert_ne!(claimed.ask(&file), Writers::Nobody);
    claimed.remove(&file, open(&file), false).unwrap_err();
    claimed.remove(&file, open(&file), true).unwrap_err();
    // The one that was claimed, but another one was read.
    let read = open(&file);
    claimed.remove(&moved, read, true).unwrap_err();
    assert_eq!(fs::read(&file).unwrap(), later());
    assert_eq!(claimed.ask(&moved), Writers::Nobody);
    claimed.remove(&moved, open(&moved), false).unwrap();
    drop(claimed);
    assert!(!moved.exists());

    let begin = std::time::Instant::now();
    for _ in 0..10 {
        assert_eq!(claim(&file).writers, Writers::Nobody);
    }
    report(&format!(
        "one question about the writers of a file takes {:?}",
        begin.elapsed() / 10
    ));
}

/// Other processes start and end all the time. They do not count as writers,
/// and a save next to them leaves nothing.
#[test]
fn passing_processes_are_no_writers() {
    let scratch = Scratch::adopted();
    let done = std::sync::atomic::AtomicBool::new(false);
    let passed = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            while !done.load(Ordering::Relaxed) {
                let mut other = match cfg!(windows) {
                    true => Command::new("cmd"),
                    false => Command::new("sh"),
                };
                other.args(if cfg!(windows) {
                    ["/c", "exit"]
                } else {
                    ["-c", ":"]
                });
                other.status().unwrap();
                passed.fetch_add(1, Ordering::Relaxed);
            }
        });
        let answers = system::asking_everybody(|| {
            let mut answers: Vec<_> = (0..40).map(|_| claim(&scratch.file()).writers).collect();
            for number in 0..5 {
                scratch.save(&format!("number {number}")).unwrap();
                let left = scratch.open().status().resting;
                answers.push(match left.is_empty() {
                    true => Writers::Nobody,
                    false => Writers::Unknown,
                });
            }
            answers
        });
        done.store(true, Ordering::Relaxed);
        let wrong = answers.iter().filter(|answer| **answer != Writers::Nobody);
        assert_eq!(wrong.count(), 0, "{answers:?}");
    });
    report(&format!(
        "{} processes came and went, and none counted as a writer",
        passed.into_inner()
    ));
}

/// Here the file can be opened by its old name while it is claimed.
#[test]
#[cfg(target_os = "macos")]
fn a_writer_that_comes_after_the_claim_is_found() {
    let scratch = Scratch::new();
    let file = scratch.file();
    let renamed = file.with_file_name("renamed");
    let mut claimed = claim(&file);
    let writer = writing(&file);
    fs::rename(&file, &renamed).unwrap();
    assert_eq!(claimed.ask(&renamed), Writers::Somebody);
    drop(writer);
    assert_eq!(claimed.ask(&renamed), Writers::Nobody);
    // Processes of others are not asked, so the rights must keep them out.
    chmod(&["o+w"], &renamed);
    assert_eq!(claimed.ask(&renamed), Writers::Unknown);
}

#[cfg(target_os = "macos")]
fn chmod(arguments: &[&str], path: &Path) {
    let mut chmod = Command::new("chmod");
    let status = chmod.args(arguments).arg(path).status().unwrap();
    assert!(status.success(), "{arguments:?}");
}

/// The lock of the database is the lock of one account on macOS. So a file
/// that another account can change is refused, whoever that would be.
#[test]
#[cfg(target_os = "macos")]
fn a_file_that_another_account_can_change_is_refused() {
    let scratch = Scratch::adopted();
    let shared = scratch.root.join("shared");
    let fresh = Place {
        file: scratch.file(),
        state: scratch.root.join("fresh"),
    };
    let me = Command::new("id").arg("-un").output().unwrap().stdout;
    let me = String::from_utf8(me).unwrap().trim().to_owned();
    let mode = "has a mode that lets others write";
    let list = "has an access list that lets others write";
    let everyone = |rights: &str| vec!["+a".to_owned(), format!("everyone {rights}")];
    let plain = |mode: &str| vec![mode.to_owned()];
    let (file, directory) = (scratch.file(), shared);
    let cases = [
        (&file, plain("g+w"), Some(format!("the file {mode}"))),
        (&file, plain("o+w"), Some(format!("the file {mode}"))),
        (
            &directory,
            plain("g+w"),
            Some(format!("the directory {mode}")),
        ),
        (
            &directory,
            plain("+t,o+w"),
            Some(format!("the directory {mode}")),
        ),
        (
            &file,
            everyone("allow write"),
            Some(format!("the file {list}")),
        ),
        (
            &file,
            everyone("allow append"),
            Some(format!("the file {list}")),
        ),
        (
            &file,
            everyone("allow writesecurity"),
            Some(format!("the file {list}")),
        ),
        (
            &directory,
            everyone("allow add_file"),
            Some(format!("the directory {list}")),
        ),
        (
            &directory,
            everyone("allow delete_child"),
            Some(format!("the directory {list}")),
        ),
        (&file, everyone("allow read"), None),
        (&file, everyone("deny delete"), None),
        (&directory, everyone("deny delete"), None),
        (&directory, everyone("allow list,search"), None),
        (
            &file,
            vec!["+a".into(), format!("user:{me} allow write")],
            None,
        ),
    ];
    for (path, change, reason) in cases {
        let at = format!("{} {change:?}", path.display());
        let mut vault = scratch.open();
        let change: Vec<_> = change.iter().map(String::as_str).collect();
        chmod(&change, path);
        let expected: Vec<_> = reason
            .clone()
            .map(Block::OthersCanChange)
            .into_iter()
            .collect();
        // Also while it is open already.
        assert_eq!(vault.status().blocks, expected, "{at}");
        if reason.is_some() {
            let blocked = |error| matches!(error, Some(Error::Blocked(_)));
            assert!(blocked(vault.read(&key()).err()), "{at}");
            assert!(blocked(vault.decide(&key(), &take(&first())).err()), "{at}");
        }
        drop(vault);
        assert_eq!(scratch.blocks(), expected, "{at}");
        let set_up = Vault::set_up(fresh.clone(), Toy::default(), &key());
        match (set_up.err(), &reason) {
            (Some(Error::File(FileError::OthersCanChange(found))), Some(reason)) => {
                assert_eq!(&found, reason, "{at}");
                assert!(!fresh.state.exists(), "{at}");
            }
            (None, None) => fs::remove_dir_all(&fresh.state).unwrap(),
            other => panic!("{at}: {other:?}"),
        }
        chmod(&["-N"], path);
        chmod(&["go-w,-t"], path);
    }
    // Somebody else's, whatever its mode is.
    assert_eq!(
        crate::os::others_can_change(Path::new("/etc/hosts")).unwrap(),
        Some("the directory belongs to another account".into())
    );
    scratch.assert_ready("closed again");
}
