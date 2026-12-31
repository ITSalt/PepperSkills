//! Backups and the change of the phrase, beyond what every request shows.
use super::*;

/// The name at `NOW`.
const NAME: &str = "vault 1970-01-01 00-16-40 UTC.kdbx";
const THEIRS: [&str; 2] = ["vault.kdbx", "vault 1970-01-01 00-16-39 UTC.kdbx"];

/// The directory of the owner with files that are not ours.
pub fn prepare(scratch: &Scratch) {
    fs::create_dir(scratch.backups()).unwrap();
    for name in THEIRS {
        fs::write(scratch.backups().join(name), b"theirs").unwrap();
    }
}

fn ready() -> Scratch {
    let scratch = Scratch::adopted();
    prepare(&scratch);
    scratch
}

/// Everything in the directory but the files of the owner, which are intact.
fn made(scratch: &Scratch) -> Vec<(String, Vec<u8>)> {
    let mut found: Vec<_> = files_below(&scratch.backups())
        .into_iter()
        .map(|(path, bytes)| {
            let name = path.file_name().unwrap().to_str().unwrap();
            (name.to_owned(), bytes)
        })
        .collect();
    for name in THEIRS {
        assert!(found.contains(&(name.to_owned(), b"theirs".to_vec())));
    }
    found.retain(|(name, _)| !THEIRS.contains(&&**name));
    found
}

/// Under the name of the backup is the whole version, an empty file or none.
pub fn assert_whole_or_nothing(scratch: &Scratch, at: &str) {
    for (name, bytes) in made(scratch) {
        match name.strip_prefix(NAME) {
            Some("") => assert!(bytes.is_empty() || bytes == first(), "{at}: torn"),
            Some(".tmp") => (),
            _ => panic!("{at}: made {name}"),
        }
    }
}

pub fn assert_there(scratch: &Scratch) {
    assert_eq!(made(scratch), [(NAME.to_owned(), first())]);
}

/// The answer after a restart: compare the file with each of the two phrases.
pub fn assert_one_phrase(scratch: &Scratch, at: &str) {
    let (new, former) = (new_key(), key());
    let side = |key| Side {
        choice: Choice::File,
        key,
    };
    let found = scratch.open().compare(side(&new), side(&former)).unwrap();
    let expected = match scratch.phrase() {
        Some(Phrase::New) => [None, Some(Reason::Authentication)],
        Some(Phrase::Former) => [Some(Reason::Authentication), None],
        None => panic!("{at}: neither phrase opens it"),
    };
    let reason = |side: Compared| side.refusal.map(|refusal| refusal.reason);
    assert_eq!(
        [reason(found.first), reason(found.second)],
        expected,
        "{at}"
    );
}

fn back_up(scratch: &Scratch) -> Result<BackedUp, Error> {
    scratch
        .open()
        .back_up(&scratch.key(), &scratch.backups(), NOW)
}

#[test]
fn a_backup_is_a_database_of_its_own() {
    let scratch = ready();
    assert_eq!(scratch.open().status().backup, None);
    let backup = Backup {
        time: NOW,
        id: id(&first()),
    };
    let done = back_up(&scratch).unwrap();
    let expected = BackedUp {
        name: NAME.into(),
        backup,
        unrecorded: None,
    };
    assert_eq!(done, expected);
    assert_there(&scratch);
    // Known after a restart and after later revisions, until the next one.
    scratch.save("two").unwrap();
    let status = scratch.open().status();
    assert_eq!((status.blocks, status.backup), (vec![], Some(backup)));
    let next = scratch
        .open()
        .back_up(&key(), &scratch.backups(), NOW + 86400)
        .unwrap();
    assert_eq!(next.name, "vault 1970-01-02 00-16-40 UTC.kdbx");
    let now = scratch.open().status().backup.unwrap();
    assert_eq!((now.time, now.id), (NOW + 86400, id(&second())));
    // Another computer: only the file and no state.
    let place = Place {
        file: scratch.backups().join(NAME),
        state: scratch.root.join("elsewhere"),
    };
    let (_, opened) = Vault::set_up(place, Toy::default(), &key()).unwrap();
    assert_eq!(opened.accepted, accepted(1, &first()));
    scratch.assert_ready("backed up");
}

#[test]
fn a_backup_never_takes_the_place_of_a_file() {
    let scratch = ready();
    for name in [NAME.to_owned(), format!("{NAME}.tmp")] {
        let taken = scratch.backups().join(&name);
        fs::write(&taken, b"taken").unwrap();
        match back_up(&scratch) {
            Err(Error::File(FileError::Io(error))) => {
                assert_eq!(error.kind(), ErrorKind::AlreadyExists);
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(made(&scratch), [(name, b"taken".to_vec())]);
        fs::remove_file(taken).unwrap();
    }
    assert_eq!(scratch.open().status().backup, None);
    // In these places it would block the database or mix with the state.
    for directory in ["shared", "state", "state/copies", "shared/../shared"] {
        let directory = scratch.root.join(directory);
        let before = scratch.everything();
        let refused = scratch.open().back_up(&key(), &directory, NOW);
        assert!(
            matches!(refused, Err(Error::File(FileError::BackupNotApart))),
            "{refused:?}"
        );
        assert_eq!(scratch.everything(), before);
    }
    let missing = scratch.root.join("missing");
    let refused = scratch.open().back_up(&key(), &missing, NOW);
    assert!(matches!(refused, Err(Error::File(FileError::NoDirectory))));
    let refused = scratch.open().back_up(&new_key(), &scratch.backups(), NOW);
    assert!(matches!(refused, Err(Error::Refused(_))), "{refused:?}");
    assert_eq!(made(&scratch), []);
}

/// No space, and bytes that change on the way to the disk.
#[test]
fn a_backup_that_was_not_written_whole_is_no_success() {
    let draft = format!("{NAME}.tmp");
    for (at, name, harm) in [
        ("write", &*draft, None),
        ("flush-file", &draft, None),
        ("inspect", &draft, Some(&*draft)),
        ("inspect", NAME, Some(NAME)),
    ] {
        let scratch = ready();
        let harmed = harm.map(|name| scratch.backups().join(name));
        let name = name.to_owned();
        let mut done = false;
        let hook = move |request: &Request| {
            if done || request.name != at || request.path.file_name().unwrap() != &*name {
                return Reply::Go;
            }
            done = true;
            let Some(harmed) = &harmed else {
                return Reply::Refuse(ErrorKind::StorageFull);
            };
            let mut bytes = fs::read(harmed).unwrap();
            *bytes.last_mut().unwrap() ^= 1;
            fs::write(harmed, bytes).unwrap();
            Reply::Go
        };
        let result = hooked(hook, || back_up(&scratch));
        assert!(matches!(result, Err(Error::File(_))), "{at}: {result:?}");
        assert_eq!(made(&scratch), [], "{at}");
        assert_eq!(scratch.open().status().backup, None, "{at}");
        scratch.assert_ready(at);
    }
}

/// What the owner learns about a given backup, also when the file is gone.
#[test]
fn a_backup_is_compared_with_the_accepted_revision() {
    let scratch = ready();
    back_up(&scratch).unwrap();
    let file = scratch.backups().join(NAME);
    let check = |key: &Key, file_key: &Key| {
        let mut vault = scratch.open();
        let found = vault.check_backup(key, &file, file_key).unwrap();
        // It takes no place among the versions that wait.
        assert_eq!(vault.status().waiting, []);
        found
    };
    let same = check(&key(), &key());
    assert_eq!(
        (same.first.id, same.second.id),
        (id(&first()), id(&first()))
    );
    assert_eq!(same.differences, Ok(vec![]));
    scratch.save("two").unwrap();
    assert!(!check(&key(), &key()).differences.unwrap().is_empty());
    fs::remove_file(scratch.file()).unwrap();
    assert!(!check(&key(), &key()).differences.unwrap().is_empty());
    let refusal = check(&key(), &new_key()).second.refusal.unwrap();
    assert_eq!(refusal.reason, Reason::Authentication);
    fs::write(&file, &first()[..40]).unwrap();
    let refusal = check(&key(), &key()).second.refusal.unwrap();
    assert_eq!(refusal.reason, Reason::Damaged);
}

#[test]
fn a_wrong_former_phrase_changes_nothing() {
    let scratch = Scratch::adopted();
    let before = scratch.everything();
    let wrong = standin::key("wrong");
    let refused = scratch.open().change_key(&wrong, &new_key()).err().unwrap();
    assert_eq!(refused.opens, None);
    assert!(
        matches!(&*refused.cause, Error::Refused(failure)
            if failure.step == Step::Open && failure.refusal.reason == Reason::Authentication),
        "{refused:?}"
    );
    assert_eq!(scratch.everything(), before);
}

#[test]
fn the_date_of_a_backup() {
    let scratch = ready();
    for (now, name) in [
        (0, "1970-01-01 00-00-00"),
        (951_782_400, "2000-02-29 00-00-00"),
        (951_868_799, "2000-02-29 23-59-59"),
        (951_868_800, "2000-03-01 00-00-00"),
        (1_798_761_599, "2026-12-31 23-59-59"),
        (1_798_761_600, "2027-01-01 00-00-00"),
        (4_107_542_400, "2100-03-01 00-00-00"),
    ] {
        let done = scratch.open().back_up(&key(), &scratch.backups(), now);
        assert_eq!(done.unwrap().name, format!("vault {name} UTC.kdbx"));
    }
}
