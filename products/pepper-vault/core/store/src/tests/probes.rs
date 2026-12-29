//! Single cases in which an answer once said something else than the disk, or
//! a writer was overlooked. The matrices ask the same at every request.
use super::*;

fn save(vault: &mut Vault<Toy>) -> Outcome {
    let edits = [set(ENTRY, "two".into())];
    let saved = vault.save(&key(), &accepted(1, &first()), &edits, NOW);
    saved.map(|opened| opened.accepted)
}

/// Do `action` right before the request `name` with this number, from 0.
fn before_request(
    name: &'static str,
    number: usize,
    action: impl FnOnce() + 'static,
) -> impl FnMut(&Request) -> Reply {
    let (mut count, mut action) = (0, Some(action));
    move |request| {
        if request.to_string() == name {
            if count == number
                && let Some(action) = action.take()
            {
                action();
            }
            count += 1;
        }
        Reply::Go
    }
}

/// Another state directory for the same file: a second configuration, or one
/// that was copied or brought back from a backup.
#[test]
fn the_lock_belongs_to_the_database() {
    let scratch = Scratch::adopted();
    let copied = scratch.root.join("copied");
    copy_closed(&scratch.state(), &copied);
    let fresh = scratch.root.join("fresh");
    let place = |state: &Path| Place {
        file: scratch.file(),
        state: state.to_owned(),
    };
    let refused = || {
        match Vault::open(place(&copied), Toy::default()).err() {
            Some(Error::Blocked(blocks)) => assert_eq!(blocks, [Block::Busy]),
            other => panic!("a second writer with a copied state: {other:?}"),
        }
        match Vault::set_up(place(&fresh), Toy::default(), &key()).err() {
            Some(Error::File(FileError::Busy)) => (),
            other => panic!("a second writer with a fresh state: {other:?}"),
        }
    };
    let mut running = Running::new("hold", &scratch, 0);
    running.wait("HELD");
    let before = scratch.everything();
    refused();
    assert_eq!(scratch.everything(), before);
    assert!(!fresh.exists());
    running.kill();

    // The first one dies in the middle of a save, and the lock with it.
    let exchange = position("save", "exchange vault.kdbx");
    let mut running = Running::new("save", &scratch, exchange + 1);
    running.wait("AT exchange");
    let during = scratch.everything();
    refused();
    assert_eq!(scratch.everything(), during);
    running.kill();
    drop(Vault::open(place(&copied), Toy::default()).unwrap_or_else(|e| panic!("{e}")));
    scratch.assert_ready("after the first writer");
}

/// The same database by another path: through a link to its directory and,
/// where the system does not count them as different, in another spelling.
#[test]
fn another_path_is_the_same_database() {
    // One letter as a whole, and as a letter with an accent.
    let scratch = Scratch::named("Vault \u{e9}.kdbx");
    scratch.set_up().unwrap();
    let link = scratch.root.join("link");
    let shared = scratch.root.join("shared");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&shared, &link).unwrap();
    #[cfg(windows)]
    {
        let mut shell = Command::new("cmd");
        shell.args(["/c", "mklink", "/J"]).arg(&link).arg(&shared);
        assert!(shell.output().unwrap().status.success());
    }
    let mut paths = vec![link.join(&scratch.name)];
    if cfg!(any(windows, target_os = "macos")) {
        paths.push(scratch.root.join("SHARED").join("vAULT \u{e9}.KDBX"));
    }
    if cfg!(target_os = "macos") {
        paths.push(shared.join("Vault e\u{301}.kdbx"));
    }
    let fresh = scratch.root.join("fresh");
    for file in paths {
        let at = file.display().to_string();
        let first = scratch.open();
        let place = |state| Place {
            file: file.clone(),
            state,
        };
        match Vault::open(place(scratch.state()), Toy::default()).err() {
            Some(Error::Blocked(blocks)) => assert_eq!(blocks, [Block::Busy], "{at}"),
            other => panic!("{at}: {other:?}"),
        }
        match Vault::set_up(place(fresh.clone()), Toy::default(), &key()).err() {
            Some(Error::File(FileError::Busy)) => assert!(!fresh.exists(), "{at}"),
            other => panic!("{at}: {other:?}"),
        }
        drop(first);
        // Its state directory knows the file under this path as well.
        let mut again = Vault::open(place(scratch.state()), Toy::default());
        let blocks = again.as_mut().map(|vault| vault.status().blocks);
        assert!(
            matches!(&blocks, Ok(blocks) if blocks.is_empty()),
            "{at}: {:?}",
            blocks.err()
        );
    }
    #[cfg(windows)]
    fs::remove_dir(&link).unwrap();
}

/// A request that must succeed is refused as long as the save runs. The state
/// directory works.
#[test]
fn a_flush_that_fails_is_no_success() {
    let scratch = Scratch::adopted();
    let mut vault = scratch.open();
    let hook = |request: &Request| match request.to_string() == "flush-entry vault.kdbx" {
        true => Reply::Refuse(ErrorKind::Other),
        false => Reply::Go,
    };
    let result = hooked(hook, || save(&mut vault));
    assert!(
        matches!(&result, Err(Error::File(FileError::Unconfirmed(_)))),
        "{result:?}"
    );
    let status = vault.status();
    assert_eq!(status.accepted, Some(accepted(1, &first())));
    assert_eq!(status.blocks, [Block::ExternalChange(id(&second()))]);
}

/// The displaced file cannot be read, and it is another writer's.
#[test]
fn an_unread_displaced_file_is_no_success() {
    let scratch = prepared("undo theirs");
    let file = scratch.file();
    let mut vault = scratch.open();
    let mut exchanged = false;
    let hook = move |request: &Request| {
        if request.name == "exchange" {
            replace_by_rename(&file, &later());
            exchanged = true;
        }
        let slot = request.path.to_string_lossy().contains(".pv-");
        match exchanged && slot && ["inspect", "open", "read"].contains(&request.name) {
            true => Reply::Refuse(ErrorKind::PermissionDenied),
            false => Reply::Go,
        }
    };
    let decision = put(&first(), holding(&foreign()));
    let result = hooked(hook, || vault.decide(&key(), &decision)).map(|opened| opened.accepted);
    assert!(
        matches!(&result, Err(Error::File(FileError::Unconfirmed(_)))),
        "{result:?}"
    );
    let blocks = vault.status().blocks;
    assert!(
        matches!(&blocks[..], [Block::Conflict(found)] if found.theirs.contains(&id(&later()))),
        "{blocks:?}"
    );
    assert!(scratch.has(&later()));
}

/// Another writer puts the replaced version back at each look at the file
/// after the exchange.
#[test]
fn a_file_that_goes_back_is_no_success() {
    let all: Vec<_> = requests("save").iter().map(Request::to_string).collect();
    let (before, after) = all.split_at(position("save", "exchange vault.kdbx"));
    let looks = |part: &[String]| {
        part.iter()
            .filter(|name| *name == "open vault.kdbx")
            .count()
    };
    assert!(looks(after) >= 3);
    for number in looks(before)..looks(&all) {
        let scratch = Scratch::adopted();
        let mut vault = scratch.open();
        let file = scratch.file();
        let back = move || replace_by_rename(&file, &first());
        let hook = before_request("open vault.kdbx", number, back);
        let result = hooked(hook, || save(&mut vault));
        let status = vault.status();
        let at = format!("look {number}: {result:?}, {:?}", status.blocks);
        match result {
            Err(Error::Conflict(_) | Error::FileChanged { .. }) => {
                assert_eq!(status.accepted, Some(accepted(1, &first())), "{at}");
            }
            Err(Error::ChangedAfter { accepted, file }) => {
                assert_eq!(file, holding(&first()), "{at}");
                assert_eq!(status.accepted, Some(accepted), "{at}");
                assert_eq!(status.blocks, [Block::OldVersion(1)], "{at}");
            }
            _ => panic!("{at}"),
        }
        assert!(scratch.has(&second()), "{at}");
    }
}

/// SQLite reports an error for a commit that went through.
#[test]
fn a_commit_that_went_through_is_not_denied() {
    for number in [0, 1] {
        let scratch = Scratch::adopted();
        let mut vault = scratch.open();
        let mut count = 0;
        let hook = move |request: &Request| {
            if request.name != "sqlite-delete" {
                return Reply::Go;
            }
            count += 1;
            match count == number + 1 {
                true => Reply::Late(ErrorKind::Other),
                false => Reply::Go,
            }
        };
        let result = hooked(hook, || save(&mut vault));
        let status = vault.status();
        match &result {
            Ok(accepted) => {
                assert_eq!(status.accepted, Some(*accepted));
                assert_eq!(status.blocks, []);
            }
            // Only the row of the replaced revision went through.
            Err(Error::Unaccepted { .. }) => {
                assert_eq!(status.accepted, Some(accepted(1, &first())), "{result:?}");
            }
            Err(Error::AfterAcceptance { accepted, .. }) => {
                assert_eq!(status.accepted, Some(*accepted));
                assert_eq!(status.blocks, []);
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(matches!(result, Err(Error::Unaccepted { .. })), number == 0);
    }
}

/// The working directory changes while a vault is open, and a twin with the
/// same relative names is there.
#[test]
fn a_place_does_not_depend_on_the_working_directory() {
    let (scratch, twin) = (Scratch::adopted(), Scratch::adopted());
    let mut child = Command::new(std::env::current_exe().unwrap());
    child
        .args(["--exact", "tests::child", "--ignored", "--nocapture"])
        .env("STORE_CHILD", "wander")
        .env("STORE_DIR", &twin.root)
        .env("STORE_STEP", "0")
        .current_dir(&scratch.root);
    let output = child.output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(scratch.accepted(), Some(accepted(2, &second())));
    assert_eq!(twin.accepted(), Some(accepted(1, &first())));
    assert_eq!(twin.live(), Some(first()));
    scratch.assert_ready("wandered");
    twin.assert_ready("the twin");

    // The first setup, with a state directory of one relative name.
    let scratch = Scratch::new();
    child
        .env("STORE_CHILD", "relative")
        .current_dir(&scratch.root);
    let output = child.output().unwrap();
    assert!(output.status.success(), "{output:?}");
    scratch.assert_ready("a relative state directory");
}

/// The child of the test above.
pub fn relative(mode: &str, twin: &Scratch) {
    let place = Place {
        file: "shared/vault.kdbx".into(),
        state: "state".into(),
    };
    if mode == "relative" {
        Vault::set_up(place, Toy::default(), &key()).unwrap_or_else(|e| panic!("{e}"));
        return;
    }
    let mut vault = Vault::open(place, Toy::default()).unwrap_or_else(|e| panic!("{e}"));
    std::env::set_current_dir(&twin.root).unwrap();
    assert_eq!(save(&mut vault).unwrap(), accepted(2, &second()));
}
