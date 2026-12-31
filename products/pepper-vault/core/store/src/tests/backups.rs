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

/// Under the name of the backup is the whole version or nothing.
pub fn assert_whole_or_nothing(scratch: &Scratch, at: &str) {
    for (name, bytes) in made(scratch) {
        match name == NAME {
            true => assert!(bytes == first(), "{at}: torn"),
            false => assert!(is_draft(&name), "{at}: made {name}"),
        }
    }
}

fn is_draft(name: &str) -> bool {
    name.starts_with(".pv-") && name.ends_with(".tmp")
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
    assert_eq!(scratch.open().status().backup, Ok(None));
    let backup = Backup {
        time: NOW,
        id: id(&first()),
        phrase_changed: false,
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
    assert_eq!((status.blocks, status.backup), (vec![], Ok(Some(backup))));
    let next = scratch
        .open()
        .back_up(&key(), &scratch.backups(), NOW + 86400)
        .unwrap();
    assert_eq!(next.name, "vault 1970-01-02 00-16-40 UTC.kdbx");
    let now = scratch.open().status().backup.unwrap().unwrap();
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
    let taken = scratch.backups().join(NAME);
    fs::write(&taken, b"taken").unwrap();
    for volume in [able, unable] {
        match hooked(volume, || back_up(&scratch)) {
            Err(Error::File(FileError::Io(error))) => {
                assert_eq!(error.kind(), ErrorKind::AlreadyExists);
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(made(&scratch), [(NAME.to_owned(), b"taken".to_vec())]);
    }
    fs::remove_file(taken).unwrap();
    assert_eq!(scratch.open().status().backup, Ok(None));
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
    for (at, harms) in [
        ("write .pv-*.tmp", false),
        ("flush-file .pv-*.tmp", false),
        ("inspect .pv-*.tmp", true),
        ("flush-entry vault 1970-01-01 00-16-40 UTC.kdbx", false),
        ("inspect vault 1970-01-01 00-16-40 UTC.kdbx", true),
    ] {
        let scratch = ready();
        let mut done = false;
        let hook = move |request: &Request| {
            if done || request.to_string() != at {
                return Reply::Go;
            }
            done = true;
            if !harms {
                return Reply::Refuse(ErrorKind::StorageFull);
            }
            let mut bytes = fs::read(&request.path).unwrap();
            *bytes.last_mut().unwrap() ^= 1;
            fs::write(&request.path, bytes).unwrap();
            Reply::Go
        };
        let result = hooked(hook, || back_up(&scratch));
        assert!(matches!(result, Err(Error::File(_))), "{at}: {result:?}");
        // Under its own name it stays, and the owner is told so.
        assert_left(&scratch, &result, !at.contains(".pv-"), at);
        assert_eq!(scratch.open().status().backup, Ok(None), "{at}");
        scratch.assert_ready(at);
    }
}

/// Whether the failure left the file of the backup, and named it.
fn assert_left(scratch: &Scratch, failed: &Result<BackedUp, Error>, left: bool, at: &str) {
    let names: Vec<_> = made(scratch).into_iter().map(|(name, _)| name).collect();
    match failed {
        Err(Error::File(FileError::BackupLeft { name, .. })) if left => {
            assert_eq!(
                (&**name, &names[..]),
                (NAME, &[NAME.to_owned()][..]),
                "{at}"
            );
        }
        Err(_) if !left => assert_eq!(names, [""; 0], "{at}"),
        other => panic!("{at}: {other:?}"),
    }
}

type Volume = fn(&Request) -> Reply;
type Way = fn(&Path);

fn able(_: &Request) -> Reply {
    Reply::Go
}

/// A volume that cannot rename without replacing.
fn unable(request: &Request) -> Reply {
    match request.name == "rename-new" && request.path.parent().unwrap().ends_with("backups") {
        true => Reply::Refuse(ErrorKind::Unsupported),
        false => Reply::Go,
    }
}

/// F-1: another writer uses the same name at every request of a backup, also of
/// one that fails. Its file is never replaced and never
/// removed, and a success means that the backup is there.
#[test]
fn another_writer_keeps_its_file() {
    let rename: Way = |file| replace_by_rename(file, b"another writer");
    let in_place: Way = |file| fs::write(file, b"another writer").unwrap();
    // While our file is written under its own name, a program that writes into
    // it writes into ours.
    let ways: [(Volume, Way); 3] = [(able, rename), (able, in_place), (unable, rename)];
    let (mut kept, mut done) = (0, 0);
    for (volume, write) in ways {
        for fails in [false, true] {
            let own = |request: &Request| request.path.file_name().is_some_and(|name| name == NAME);
            // The last step before the answer.
            let answer = move |request: &Request| match fails
                && request.name == "flush-entry"
                && own(request)
            {
                true => Reply::Refuse(ErrorKind::Other),
                false => volume(request),
            };
            let (sender, receiver) = std::sync::mpsc::channel();
            let note = move |request: &Request| {
                sender.send(request.clone()).unwrap();
                answer(request)
            };
            let scratch = ready();
            assert_eq!(hooked(note, || back_up(&scratch)).is_err(), fails);
            let requests: Vec<_> = receiver.try_iter().collect();
            for (index, moment) in requests.iter().enumerate() {
                if moment.only_asks() {
                    continue;
                }
                let scratch = ready();
                let file = scratch.backups().join(NAME);
                let mut count = 0;
                let hook = move |request: &Request| {
                    if count == index {
                        write(&file);
                    }
                    count += 1;
                    answer(request)
                };
                let result = hooked(hook, || back_up(&scratch));
                let at = format!("fails: {fails}, at {index} {moment}: {result:?}");
                let there = fs::read(scratch.backups().join(NAME));
                assert_eq!(there.unwrap(), b"another writer", "{at}");
                let opens = |request: &Request| request.name == "open" && own(request);
                match result {
                    // It came after the last look had opened ours.
                    Ok(_) => {
                        assert!(!requests[index..].iter().any(opens), "{at}");
                        done += 1;
                    }
                    Err(_) => kept += 1,
                }
            }
        }
    }
    assert!(kept > 100 && done > 0, "{kept} {done}");
}

/// F-1: another writer opens the new backup before a step after the publication
/// fails, and writes through its handle at any later moment.
#[test]
fn an_open_handle_keeps_what_it_writes() {
    for failing in ["flush-entry", "inspect", "read"] {
        for moment in 0..12 {
            let scratch = ready();
            let theirs = Arc::new(Mutex::new(None));
            let handle = theirs.clone();
            let mut since = None;
            let hook = move |request: &Request| {
                let own = request.path.file_name().is_some_and(|name| name == NAME);
                let mut handle = handle.lock().unwrap();
                if since.is_none() && own && request.name == failing {
                    let file = fs::File::options().write(true).open(&request.path);
                    *handle = Some(file.unwrap());
                    since = Some(0);
                    return Reply::Refuse(ErrorKind::Other);
                }
                if since == Some(moment)
                    && let Some(mut file) = handle.take()
                {
                    file.write_all(b"theirs").unwrap();
                }
                since = since.map(|count| count + 1);
                Reply::Go
            };
            let result = hooked(hook, || back_up(&scratch));
            // The backup has given its answer already.
            if let Some(mut file) = theirs.lock().unwrap().take() {
                file.write_all(b"theirs").unwrap();
            }
            let at = format!("{failing}, {moment} requests later: {result:?}");
            assert_left(&scratch, &result, true, &at);
            assert!(made(&scratch)[0].1.starts_with(b"theirs"), "{at}");
        }
    }
}

/// Without that rename the backup is written under its own name.
#[test]
fn a_volume_that_cannot_rename_gets_a_backup_too() {
    let scratch = ready();
    hooked(unable, || back_up(&scratch)).unwrap();
    assert_there(&scratch);
    // A part of it stays after a failure. Nothing goes that is not proved.
    let scratch = ready();
    let mut writes = 0;
    let hook = move |request: &Request| {
        let own = request.path.file_name().is_some_and(|name| name == NAME);
        writes += usize::from(own && request.name == "write");
        match writes == 2 {
            true => Reply::Refuse(ErrorKind::StorageFull),
            false => unable(request),
        }
    };
    let refused = hooked(hook, || back_up(&scratch));
    assert_left(&scratch, &refused, true, "half written");
    let left = made(&scratch);
    assert!(matches!(&left[..], [(name, bytes)] if name == NAME && first().starts_with(bytes)));
    assert_eq!(scratch.open().status().backup, Ok(None));
}

/// F-4 and S-53: a record that cannot be read is no missing one, and the
/// database works without it.
#[test]
fn an_unreadable_record_of_a_backup_is_named_and_blocks_nothing() {
    for change in [
        "UPDATE backup SET time = time + 1",
        "UPDATE backup SET digest = x'00'",
        "UPDATE backup SET phrase_changed = 7",
        "DELETE FROM backup",
    ] {
        let scratch = ready();
        back_up(&scratch).unwrap();
        let connection = rusqlite::Connection::open(scratch.registry()).unwrap();
        connection.execute(change, []).unwrap();
        connection.close().unwrap();
        let status = scratch.open().status();
        assert_eq!(status.backup, Err(RegistryError::Damaged), "{change}");
        assert_eq!(status.blocks, [], "{change}");
        scratch.save("two").unwrap();
        scratch.open().change_key(&key(), &new_key()).unwrap();
        assert!(scratch.open().status().backup.is_err());
        // The next backup makes it good again.
        let mut vault = scratch.open();
        let done = vault.back_up(&new_key(), &scratch.backups(), NOW + 1);
        drop(vault);
        assert_eq!(done.as_ref().unwrap().unrecorded, None);
        let backup = scratch.open().status().backup;
        assert_eq!(backup, Ok(Some(done.unwrap().backup)));
        scratch.assert_ready(change);
    }
    // A read that fails at any time is an error or a block, never "none".
    let scratch = ready();
    back_up(&scratch).unwrap();
    let mut failed = 0;
    for index in 0.. {
        let mut count = 0;
        let last = Arc::new(AtomicUsize::new(0));
        let seen = last.clone();
        let hook = move |request: &Request| {
            count += usize::from(request.name == "sqlite-read");
            seen.store(count, Ordering::Relaxed);
            match request.name == "sqlite-read" && count == index + 1 {
                true => Reply::Refuse(ErrorKind::Other),
                false => Reply::Go,
            }
        };
        let mut vault = scratch.open();
        let status = hooked(hook, || vault.status());
        match status.backup {
            Ok(backup) => assert!(backup.is_some(), "{index}"),
            Err(_) => failed += 1,
        }
        if last.load(Ordering::Relaxed) <= index {
            break;
        }
    }
    assert!(failed > 0);
}

/// S-51 and S-50: the store says when the phrase of the database has changed,
/// also when a version from another device has brought the former one back.
#[test]
fn a_change_of_the_phrase_is_said() {
    let scratch = ready();
    back_up(&scratch).unwrap();
    let changed = || {
        scratch
            .open()
            .status()
            .backup
            .unwrap()
            .unwrap()
            .phrase_changed
    };
    scratch.save("two").unwrap();
    assert!(!changed());
    let opened = scratch.open().change_key(&key(), &new_key()).unwrap();
    assert!(opened.phrase_changed);
    assert!(changed());
    scratch
        .open()
        .back_up(&new_key(), &scratch.backups(), NOW + 1)
        .unwrap();
    assert!(!changed());

    // The other device still had the former phrase.
    let decide = |key: &Key, version: &[u8]| {
        scratch.deliver(version);
        let opened = scratch.open().decide(key, &take(version)).unwrap();
        opened.phrase_changed
    };
    assert!(!decide(&new_key(), &locked(&new_key(), "same phrase")));
    assert!(!changed());
    assert!(decide(&key(), &foreign()));
    assert!(changed());
    assert!(!decide(&key(), &later()));
    scratch.open().change_key(&key(), &new_key()).unwrap();
    assert_eq!(scratch.phrase(), Some(Phrase::New));
    scratch.assert_ready("changed again");
}

/// F-3: from the exchange on nothing can be read or written any more. The answer
/// still names the version that has taken the place.
#[test]
fn the_exchange_is_not_forgotten() {
    let requests = requests("change key");
    let exchange = requests.iter().position(|r| r.name == "exchange").unwrap();
    // The accepted revision is read and opened by then.
    let marker = |request: &Request| request.to_string() == "create save-*.tmp";
    let key_known = requests.iter().position(marker).unwrap();
    for (index, request) in requests.iter().enumerate().skip(key_known) {
        for kind in [ErrorKind::PermissionDenied, ErrorKind::NotFound] {
            let scratch = Scratch::adopted();
            let mut count = 0;
            let hook = move |_: &Request| {
                count += 1;
                match count > index {
                    true => Reply::Refuse(kind),
                    false => Reply::Go,
                }
            };
            let failed = hooked(hook, || scratch.open().change_key(&key(), &new_key())).err();
            let at = format!("{kind} from {index} {request} on: {failed:?}");
            let expected = match index.cmp(&exchange) {
                std::cmp::Ordering::Less => Some(Phrase::Former),
                // Nobody knows whether it was carried out.
                std::cmp::Ordering::Equal => None,
                std::cmp::Ordering::Greater => Some(Phrase::New),
            };
            match failed {
                Some(KeyError::Failed { opens, .. }) => assert_eq!(opens, expected, "{at}"),
                None => assert!(requests[index..].iter().all(Request::only_looks), "{at}"),
                Some(KeyError::SamePhrase) => panic!("{at}"),
            }
            if index != exchange {
                assert_eq!(scratch.phrase(), expected, "{at}");
            }
        }
    }
}

/// F-2: nothing is written, and the reason is its own.
#[test]
fn the_same_phrase_is_refused() {
    let scratch = Scratch::adopted();
    let before = scratch.everything();
    let refused = scratch.open().change_key(&key(), &key()).err().unwrap();
    assert!(matches!(refused, KeyError::SamePhrase), "{refused:?}");
    assert_eq!(scratch.everything(), before);
    // Another key file is another key.
    let other = Key {
        key_file: None,
        ..key()
    };
    scratch.open().change_key(&key(), &other).unwrap();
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
    assert!(
        matches!(&refused, KeyError::Failed { opens: None, cause }
            if matches!(&**cause, Error::Refused(failure) if failure.step == Step::Open
                && failure.refusal.reason == Reason::Authentication)),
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
