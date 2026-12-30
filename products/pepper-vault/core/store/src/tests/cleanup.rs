//! No file next to the database goes before its exact content was read again
//! from its copy, and nothing that a cleanup finds is lost to an error.
use super::races::{Old, silent, temporary};
use super::*;

fn name(path: &Path) -> String {
    path.file_name().unwrap().to_string_lossy().into_owned()
}

/// Both files of the state directory's `copies` that a cleanup relies on, and
/// the ones next to the database, looked at right before each of them goes.
#[test]
fn nothing_goes_without_a_sound_copy() {
    let removals = Arc::new(AtomicUsize::new(0));
    for mode in [
        "save",
        "take theirs of a conflict",
        "put ours of a conflict",
        "undo theirs",
        "restore",
        "mend the copy",
        "recover",
        "resting",
    ] {
        // Also a draft that is written half or whole, and never used.
        for refused in [
            "",
            "write .pv-*.tmp",
            "flush-file .pv-*.tmp",
            "exchange vault.kdbx",
        ] {
            let scratch = prepared(if mode == "resting" { "save" } else { mode });
            if mode == "resting" {
                hooked(silent, || attempt("save", &scratch)).1.unwrap();
            }
            let (copies, count) = (scratch.state().join("copies"), removals.clone());
            let mut halves = 0;
            let hook = move |request: &Request| {
                let (text, place) = (request.to_string(), &request.path);
                // Only a record may replace another.
                assert!(request.name != "rename" || !text.contains("kdbx"), "{text}");
                if request.name == "remove" && name(place).starts_with(".pv-") {
                    let there = fs::read(place).unwrap();
                    let copy = copies.join(format!("{}.kdbx", id(&there)));
                    assert_eq!(fs::read(copy).unwrap(), there, "{mode}, {refused}");
                    count.fetch_add(1, Ordering::Relaxed);
                }
                halves += usize::from(text == refused);
                // The second half of a draft.
                match text == refused && (request.name != "write" || halves == 2) {
                    true => Reply::Refuse(ErrorKind::StorageFull),
                    false => Reply::Go,
                }
            };
            let (vault, _) = hooked(hook, || {
                let (vault, result) = match mode {
                    "resting" => (Some(scratch.open()), Ok(false)),
                    _ => attempt(mode, &scratch),
                };
                (vault.map(|mut vault| vault.status()), result)
            });
            drop(vault);
            scratch.assert_clean(mode);
            scratch.settle(mode);
        }
    }
    let removals = removals.load(Ordering::Relaxed);
    assert!(removals > 20);
    report(&format!(
        "{removals} temporary files removed, each with a sound copy"
    ));
}

/// That a version is in the record says nothing about its copy.
#[test]
fn a_lost_copy_is_made_again_before_the_file_goes() {
    let harms: [fn(&Path); 2] = [
        |copy| fs::remove_file(copy).unwrap(),
        |copy| fs::write(copy, b"damaged").unwrap(),
    ];
    for harm in harms {
        // The version that was replaced.
        let scratch = Scratch::adopted();
        hooked(silent, || scratch.save("two")).unwrap();
        harm(&scratch.copy(&first()));
        // No copy can be made: the file stays and says so.
        let full = |request: &Request| match request.to_string().as_str() {
            "write *.kdbx.tmp" => Reply::Refuse(ErrorKind::StorageFull),
            _ => Reply::Go,
        };
        let status = hooked(full, || scratch.open().status());
        assert_eq!(status.blocks, []);
        let [file] = &status.resting[..] else {
            panic!("{status:?}");
        };
        assert_eq!((file.id, file.open), (Some(id(&first())), false));
        assert!(file.reason.starts_with("no copy of it: "), "{file}");
        assert_eq!(scratch.blocks(), []);
        assert!(scratch.has(&first()));
        scratch.assert_ready("copied again");

        // One that arrived late and is in the record of a conflict.
        let scratch = prepared("undo theirs");
        let mut old = Old::new(&scratch);
        attempt("undo theirs", &scratch).1.unwrap();
        old.write();
        let conflict = scratch.blocks();
        assert!(matches!(&conflict[..], [Block::Conflict(_)]));
        harm(&scratch.copy(&later()));
        drop(old);
        assert_eq!(scratch.blocks(), conflict);
        assert!(scratch.has(&later()));
        assert_eq!(temporary(&scratch.file()), [] as [PathBuf; 0]);
        scratch.settle("late");
    }
}

test_each! { written_late_and_refused:
    late_and_refused_save "save",
    late_and_refused_undo_theirs "undo theirs",
    late_and_refused_put_ours_of_a_conflict "put ours of a conflict",
}

/// A version arrives through an old handle when the cleanup begins. Then each
/// later request is refused, once or always. The version is found all the
/// same, or the file was not seen: no answer is a success.
fn written_late_and_refused(mode: &str) {
    let run = |refused: Option<(usize, bool)>| {
        let scratch = prepared(mode);
        let mut old = Some(Old::new(&scratch));
        let (sender, receiver) = std::sync::mpsc::channel();
        let (mut count, mut same) = (0, None);
        let hook = move |request: &Request| {
            // Those of the displaced file, not of one that the look at the
            // beginning finds.
            if request.name == "claim"
                && let Some(mut old) = old.take()
            {
                old.write();
            }
            if old.is_some() {
                return Reply::Go;
            }
            let text = request.to_string();
            sender.send(request.clone()).unwrap();
            count += 1;
            let hit = match refused {
                Some((index, _)) if count == index + 1 => {
                    same = Some(text);
                    true
                }
                Some((_, always)) => always && same == Some(text),
                None => false,
            };
            match hit {
                true => Reply::Refuse(ErrorKind::PermissionDenied),
                false => Reply::Go,
            }
        };
        let (vault, result) = hooked(hook, || attempt(mode, &scratch));
        (
            scratch,
            vault,
            result,
            receiver.try_iter().collect::<Vec<_>>(),
        )
    };
    let requests = run(None).3;
    assert!(requests.len() > 20, "{requests:?}");
    in_lanes(requests.len() * 2, |round| {
        let (index, always) = (round / 2, round % 2 == 1);
        let (scratch, vault, result, _) = run(Some((index, always)));
        let request = &requests[index];
        let at = format!("{mode}, refused {always} at {index} {request}: {result:?}");
        assert!(
            matches!(
                &result,
                Err(Error::Conflict(_) | Error::File(FileError::Unconfirmed(_)))
            ),
            "{at}"
        );
        let status = vault.unwrap().status();
        let found = |block: &Block| match block {
            Block::Conflict(found) => found.theirs.contains(&id(&later())),
            _ => false,
        };
        assert!(status.blocks.iter().any(found), "{at}, then {status:?}");
        assert!(scratch.has(&later()), "{at}");
        scratch.settle(&at);
    });
    report(&format!(
        "{mode}: a late write, and each of {} later requests refused once and always: \
         never a success",
        requests.len()
    ));
}

/// One file cannot be read: for its rights, or something else is in its place.
/// It is named with the reason and blocks nothing, and the others go on.
#[test]
fn an_unreadable_file_stops_nothing() {
    for harm in ["refused", "a directory", "a link"] {
        if harm == "a link" && cfg!(windows) {
            continue;
        }
        let scratch = Scratch::adopted();
        hooked(silent, || {
            scratch.save("two").unwrap();
            scratch.save("three").unwrap();
        });
        let mut files = temporary(&scratch.file()).into_iter();
        let bad = files.find(|path| fs::read(path).unwrap() == first());
        let bad = bad.unwrap();
        let (number, aside) = (name(&bad)[..20].to_owned(), scratch.root.join("aside"));
        if harm != "refused" {
            fs::rename(&bad, &aside).unwrap();
        }
        match harm {
            "a directory" => fs::create_dir(&bad).unwrap(),
            #[cfg(unix)]
            "a link" => std::os::unix::fs::symlink(&aside, &bad).unwrap(),
            _ => (),
        }
        let refuse = harm == "refused";
        let unreadable = move |request: &Request| {
            let bad = name_starts(request, &number);
            match request.name {
                "open" if refuse && bad => Reply::Refuse(ErrorKind::PermissionDenied),
                // The other one could go otherwise.
                "claim" => Reply::Refuse(ErrorKind::Unsupported),
                _ => Reply::Go,
            }
        };
        hooked(unreadable, || {
            let mut vault = scratch.open();
            let status = vault.status();
            assert_eq!(status.blocks, [], "{harm}");
            assert_eq!(status.resting.len(), 2, "{harm}");
            let named = |file: &&Resting| file.id.is_none();
            let file = status.resting.iter().find(named).unwrap();
            assert_eq!(file.name, name(&bad), "{harm}");
            let reason = match refuse {
                true => "permission denied",
                false => "not a regular file",
            };
            assert_eq!(file.to_string(), format!("{}: {reason}", name(&bad)));
            let base = vault.read(&key()).unwrap().accepted;
            vault.discard(&id(&second())).unwrap();
            assert_eq!(vault.status().resting.len(), 1, "{harm}");
            // It may be this one: nobody can say.
            match vault.discard(&id(&first())) {
                Err(Error::File(FileError::Resting(files))) => {
                    assert_eq!(files[..], *std::slice::from_ref(file))
                }
                other => panic!("{harm}: {other:?}"),
            }
            let edits = [set(ENTRY, "four".into())];
            let saved = vault.save(&key(), &base, &edits, NOW).unwrap();
            let decided = vault.decide(&key(), &take(&scratch.live().unwrap()));
            assert_eq!(decided.unwrap().accepted, saved.accepted, "{harm}");
        });
        if !refuse {
            assert!(fs::symlink_metadata(&bad).is_ok(), "{harm}: it was removed");
            match harm {
                "a directory" => fs::remove_dir(&bad).unwrap(),
                _ => fs::remove_file(&bad).unwrap(),
            }
            assert_eq!(fs::read(&aside).unwrap(), first(), "{harm}");
            fs::rename(&aside, &bad).unwrap();
        }
        scratch.assert_ready(harm);
    }
}

fn name_starts(request: &Request, start: &str) -> bool {
    let name = request.path.file_name().unwrap_or_default();
    name.to_string_lossy().starts_with(start)
}

/// A link takes the place of the file right before the exchange. Nobody can
/// read what was replaced, so nothing is accepted. The owner decides, and the
/// link stays with its name.
#[test]
#[cfg(unix)]
fn a_replaced_link_is_no_success() {
    let scratch = Scratch::adopted();
    let (file, target) = (scratch.file(), scratch.root.join("target"));
    let to = target.clone();
    let hook = move |request: &Request| {
        if request.name == "exchange" {
            fs::rename(&file, &to).unwrap();
            std::os::unix::fs::symlink(&to, &file).unwrap();
        }
        Reply::Go
    };
    let (vault, result) = hooked(hook, || attempt("save", &scratch));
    let link = temporary(&scratch.file()).remove(0);
    match result {
        Err(Error::File(FileError::Unconfirmed(cause))) => match *cause {
            FileError::Resting(files) => assert_eq!(files[0].name, name(&link)),
            other => panic!("{other}"),
        },
        other => panic!("{other:?}"),
    }
    let status = vault.unwrap().status();
    let conflict = |block: &Block| matches!(block, Block::Conflict(_));
    assert!(status.blocks.iter().any(conflict), "{status:?}");
    assert!(matches!(&status.resting[..], [file] if file.id.is_none()));
    let accepted = scratch.decide(&take(&second())).unwrap();
    assert_eq!(accepted.id, id(&second()));
    let status = scratch.open().status();
    assert_eq!((status.blocks.len(), status.resting.len()), (0, 1));
    assert_eq!(fs::read_link(&link).unwrap(), target);
    assert_eq!(fs::read(&target).unwrap(), first());
    fs::remove_file(link).unwrap();
    scratch.settle("a link");
}

/// Another writer puts the old version back right after the exchange, and the
/// conflict cannot be recorded.
#[test]
fn a_conflict_without_a_record_is_no_success() {
    let scratch = Scratch::adopted();
    let (file, mut done) = (scratch.file(), false);
    let hook = move |request: &Request| {
        let text = request.to_string();
        if text == "flush-entry vault.kdbx" && !done {
            replace_by_rename(&file, &first());
            done = true;
        }
        match done && text == "write conflict-*.tmp" {
            true => Reply::Refuse(ErrorKind::StorageFull),
            false => Reply::Go,
        }
    };
    let (vault, result) = hooked(hook, || attempt("save", &scratch));
    assert!(
        matches!(&result, Err(Error::File(FileError::Unconfirmed(_)))),
        "{result:?}"
    );
    drop(vault);
    scratch.settle("no record");
}

/// A lease says something only on a volume that this computer alone writes
/// to. The kinds are invented, the leases are real.
#[test]
#[cfg(target_os = "linux")]
fn only_a_local_volume_can_tell() {
    use crate::os::{Writers, claim};
    let local = [
        0xef53,
        0x5846_5342,
        0x9123_683e,
        0xf2f5_2010,
        0x2fc1_2fc1,
        0xca45_1a4e,
        0x0102_1994,
        0x794c_7630,
        0x2011_bab0,
        0x4d44,
        0x7366_746e,
    ];
    let shared = [
        ("nfs", 0x6969),
        ("smb2", 0xfe53_4d42),
        ("cifs", 0xff53_4d42),
        ("ceph", 0x00c3_6400),
        ("fuse", 0x6573_5546),
        ("9p", 0x0102_1997),
        ("vboxsf", 0x786f_4256),
        ("gfs2", 0x0116_1970),
        ("ocfs2", 0x7461_636f),
        ("unknown", 0x1234_5678),
    ];
    let scratch = Scratch::adopted();
    let file = scratch.file();
    for kind in local {
        let answer = system::on_volume(kind, || claim(&file).writers);
        assert_eq!(answer, Writers::Nobody, "{kind:x}");
    }
    for (name, kind) in shared {
        let answer = system::on_volume(kind, || claim(&file).writers);
        assert_eq!(answer, Writers::Unknown, "{name}");
    }
    system::on_volume(0x6969, || {
        scratch.save("two").unwrap();
        let status = scratch.open().status();
        assert_eq!((status.blocks.len(), status.resting.len()), (0, 1));
        assert_eq!(status.resting[0].reason, "nobody can tell who has it open");
    });
    scratch.assert_ready("local again");
}

/// HFS+ keeps times in whole seconds. So a file does not show that a program
/// has just changed it, and stays until the owner drops it.
#[test]
#[cfg(target_os = "macos")]
fn coarse_times_prove_nothing() {
    use crate::os::{Writers, claim};
    let scratch = Scratch::adopted();
    let file = scratch.file();
    assert_eq!(claim(&file).writers, Writers::Nobody);
    system::on_volume("msdos", || {
        assert_eq!(claim(&file).writers, Writers::Unknown);
    });
    let mut vault = scratch.open();
    system::on_volume("hfs", || {
        let edits = [set(ENTRY, "two".into())];
        let base = accepted(1, &first());
        vault.save(&key(), &base, &edits, NOW).unwrap();
        let status = vault.status();
        let [file] = &status.resting[..] else {
            panic!("{status:?}");
        };
        assert_eq!((status.blocks.len(), file.open), (0, false));
        assert!(file.reason.contains("whole seconds"), "{file}");
        // The same length within the same second.
        let place = temporary(&scratch.file()).remove(0);
        assert_eq!(first().len(), later().len());
        fs::write(&place, later()).unwrap();
        // The look before it keeps the new version, and the old one is gone.
        match vault.discard(&id(&first())) {
            Err(Error::UnknownVersion(_)) => (),
            other => panic!("{other:?}"),
        }
        match &vault.status().blocks[..] {
            [Block::Conflict(found)] => assert_eq!(found.theirs, [id(&later())]),
            other => panic!("{other:?}"),
        }
        assert!(scratch.has(&later()));
        vault.discard(&id(&later())).unwrap();
        assert_eq!(temporary(&scratch.file()), [] as [PathBuf; 0]);
    });
    drop(vault);
    scratch.settle("coarse times");
}

/// The first answer about the writers is unclear and the second is not. The
/// file has its old name then, which others know. So it stays for now.
#[test]
fn only_a_renamed_file_goes() {
    use crate::os::Writers::{Nobody, Unknown};
    for mode in ["save", "undo theirs"] {
        let scratch = prepared(mode);
        let displaced = scratch.live().unwrap();
        let answers = [Unknown, Nobody, Nobody, Nobody];
        let (vault, result) = system::answering(&answers, || attempt(mode, &scratch));
        assert!(result.unwrap(), "{mode}: the file stays");
        drop(vault);
        let [file] = &temporary(&scratch.file())[..] else {
            panic!("{mode}: it is gone");
        };
        assert_eq!(fs::read(file).unwrap(), displaced, "{mode}");
        assert_eq!(name(file).matches('-').count(), 1, "{mode}: {file:?}");
        scratch.assert_ready(mode);
    }
}

/// Every whole version in the state directory, whatever its name is.
fn somewhere(scratch: &Scratch, bytes: &[u8]) -> bool {
    let files = files_below(&scratch.state());
    files.iter().any(|(_, content)| content == bytes)
}

/// Do `action` once for each of its requests, which is answered with "not
/// found" although the file is there.
fn missing_once(
    prepare: impl Fn() -> Scratch + Sync,
    action: impl Fn(&Scratch) -> Result<(), Error> + Sync,
    check: impl Fn(&Scratch, Result<(), Error>, &str) + Sync,
) {
    let run = |missing: usize| {
        let scratch = prepare();
        let (sender, receiver) = std::sync::mpsc::channel();
        let mut count = 0;
        let hook = move |request: &Request| {
            sender.send(request.to_string()).unwrap();
            count += 1;
            match count - 1 == missing {
                true => Reply::Refuse(ErrorKind::NotFound),
                false => Reply::Go,
            }
        };
        let result = hooked(hook, || action(&scratch));
        (scratch, result, receiver.try_iter().collect::<Vec<_>>())
    };
    let requests = run(usize::MAX).2;
    assert!(requests.len() > 9, "{requests:?}");
    in_lanes(requests.len() + 1, |index| {
        let (scratch, result, _) = run(index);
        let request = requests.get(index).map_or("nothing", String::as_str);
        let at = format!("not found at {index} {request}: {result:?}");
        check(&scratch, result, &at);
    });
}

/// A copy, a waiting copy, a conflict record and the name of the database are
/// there, and one look says that they are not. Nothing takes their place.
#[test]
fn a_file_that_was_not_seen_is_not_replaced() {
    // The copy of the accepted version holds another one.
    missing_once(
        || {
            let scratch = Scratch::adopted();
            fs::write(scratch.copy(&first()), later()).unwrap();
            scratch
        },
        |scratch| scratch.decide(&take(&first())).map(|_| ()),
        |scratch, result, at| {
            assert!(somewhere(scratch, &later()), "{at}");
            assert!(result.is_err() || scratch.has(&first()), "{at}");
        },
    );
    // So does the waiting copy that the owner drops.
    for held in [later(), foreign()] {
        missing_once(
            || {
                let scratch = prepared("take theirs");
                attempt("compare", &scratch).1.unwrap();
                fs::write(scratch.waiting(&foreign()), &held).unwrap();
                scratch
            },
            |scratch| scratch.try_open()?.forget(&id(&foreign())),
            |scratch, result, at| {
                assert!(held == foreign() || somewhere(scratch, &later()), "{at}");
                let there = scratch.waiting(&foreign()).exists();
                assert!(result.is_err() || !there, "{at}");
            },
        );
    }
    // A conflict that grows keeps the versions that it has.
    missing_once(
        || {
            let scratch = Scratch::adopted();
            let mut old = Old::new(&scratch);
            hooked(silent, || scratch.save("two")).unwrap();
            old.write();
            hooked(silent, || scratch.blocks());
            fs::write(&temporary(&scratch.file())[0], foreign()).unwrap();
            scratch
        },
        |scratch| {
            scratch.blocks();
            Ok(())
        },
        |scratch, _, at| {
            scratch.blocks();
            let theirs = &scratch.conflicts()[0].theirs;
            assert!(theirs.contains(&id(&later())), "{at}: {theirs:?}");
            assert!(theirs.contains(&id(&foreign())), "{at}: {theirs:?}");
        },
    );
    // The state directory of another database.
    let other = |scratch: &Scratch| Place {
        file: scratch.file().with_file_name("other.kdbx"),
        state: scratch.state(),
    };
    missing_once(
        || {
            let scratch = Scratch::adopted();
            fs::write(other(&scratch).file, second()).unwrap();
            scratch
        },
        |scratch| Vault::open(other(scratch), Toy::default()).map(|_| ()),
        |scratch, result, at| {
            assert!(result.is_err(), "{at}");
            assert_eq!(scratch.blocks(), [], "{at}");
        },
    );
}

/// The owner drops a waiting copy that cannot be read. Its place is free then,
/// and what is in it only loses its name.
#[test]
fn an_unreadable_waiting_copy_can_be_dropped() {
    for harm in ["refused", "a directory", "stuck"] {
        let scratch = prepared("take theirs");
        attempt("compare", &scratch).1.unwrap();
        let (theirs, copy) = (id(&foreign()), scratch.waiting(&foreign()));
        if harm == "a directory" {
            fs::remove_file(&copy).unwrap();
            fs::create_dir(&copy).unwrap();
            fs::write(copy.join("inside"), later()).unwrap();
        }
        let hook = move |request: &Request| {
            let place = request.path.parent();
            if !place.is_some_and(|place| place.ends_with("waiting")) {
                return Reply::Go;
            }
            match request.name {
                "open" => Reply::Refuse(ErrorKind::PermissionDenied),
                "rename-new" if harm == "stuck" => Reply::Refuse(ErrorKind::PermissionDenied),
                _ => Reply::Go,
            }
        };
        let mut vault = scratch.open();
        let result = hooked(hook, || vault.forget(&theirs));
        if harm == "stuck" {
            let text = result.unwrap_err().to_string();
            let expected = format!("{theirs}.kdbx cannot be moved aside: permission denied");
            assert!(text.contains(&expected), "{text}");
            assert!(copy.exists());
        } else {
            result.unwrap();
            assert_eq!(vault.status().waiting, [], "{harm}");
            assert!(!copy.exists(), "{harm}");
            let inside = if harm == "refused" {
                foreign()
            } else {
                later()
            };
            assert!(somewhere(&scratch, &inside), "{harm}");
        }
    }
}

/// ReplaceFile writes over a file with the name of its backup, so each try
/// needs an answer that nothing is there. The call is invented, and so is the
/// scanner that holds the file for a while.
#[test]
fn a_replacement_is_not_tried_over_a_backup() {
    use crate::os::replace_with_backup;
    let scratch = Scratch::new();
    let backup = scratch.root.join("backup");
    let held = || io::Error::other("a sharing violation");
    // `appears`: the try during which the other file arrives.
    let run = |backup: &Path, appears: usize, succeeds: usize| {
        let mut tries = 0;
        let replace = || {
            assert!(!backup.exists(), "try {tries}");
            tries += 1;
            if tries == appears {
                fs::write(backup, later()).unwrap();
            }
            match tries == succeeds {
                true => Ok(()),
                false => Err(held()),
            }
        };
        let result = replace_with_backup(backup, replace, |error| error.kind() == ErrorKind::Other);
        (result.map_err(|error| error.kind()), tries)
    };
    assert_eq!(run(&backup, 0, 1), (Ok(()), 1));
    assert_eq!(run(&backup, 0, 3), (Ok(()), 3));
    // All tries, and then the error of the last one.
    assert_eq!(run(&backup, 0, 0), (Err(ErrorKind::Other), 21));
    for appears in [1, 2, 20] {
        let expected = (Err(ErrorKind::AlreadyExists), appears);
        assert_eq!(run(&backup, appears, 0), expected);
        assert_eq!(fs::read(&backup).unwrap(), later());
        fs::remove_file(&backup).unwrap();
    }
    // No answer is not the answer that nothing is there.
    let nameless = scratch.root.join("back\0up");
    assert_eq!(run(&nameless, 0, 1), (Err(ErrorKind::InvalidInput), 0));
}

/// Nothing keeps a program from opening the displaced file by its new name.
/// The second question finds it, or the look after that what it has written.
/// The removal asks once more, and sees that the file has changed.
#[test]
#[cfg(target_os = "macos")]
fn a_writer_of_the_renamed_file_is_found() {
    for (moment, closes) in [
        ("claim .pv-*-*.old", false),
        ("claim .pv-*-*.old", true),
        ("remove .pv-*-*.old", false),
        ("remove .pv-*-*.old", true),
    ] {
        let at = format!("{moment}, closes: {closes}");
        let scratch = Scratch::adopted();
        let (sender, receiver) = std::sync::mpsc::channel();
        let (file, mut done) = (scratch.file(), false);
        let hook = move |request: &Request| {
            if request.to_string() == moment && !done {
                done = true;
                let place = temporary(&file).remove(0);
                let file = fs::File::options().write(true).open(place).unwrap();
                let mut old = Old(file);
                match closes {
                    true => old.write(),
                    false => sender.send(old).unwrap(),
                }
            }
            Reply::Go
        };
        let (_, result) = hooked(hook, || attempt("save", &scratch));
        if closes && moment.starts_with("claim") {
            assert!(
                matches!(result, Err(Error::Conflict(_))),
                "{at}: {result:?}"
            );
        } else {
            assert!(result.unwrap(), "{at}: the file stays");
        }
        if !closes {
            let mut old = receiver.recv().unwrap();
            let status = scratch.open().status();
            assert!(matches!(&status.resting[..], [file] if file.open), "{at}");
            old.write();
        }
        let blocks = scratch.blocks();
        // A refused save also leaves a version that was not accepted.
        let found = |block: &Block| match block {
            Block::Conflict(found) => found.theirs == [id(&later())],
            _ => false,
        };
        assert!(blocks.iter().any(found), "{at}: {blocks:?}");
        assert!(scratch.has(&later()), "{at}");
        scratch.settle(&at);
    }
}

/// A program has the resting file open, and the file cannot be read for the
/// status or its copy cannot be made. Both are said.
#[test]
fn a_writer_is_named_whatever_else_fails() {
    for (refused, kind) in [
        ("open", ErrorKind::PermissionDenied),
        ("write", ErrorKind::StorageFull),
    ] {
        let scratch = Scratch::adopted();
        let old = Old::new(&scratch);
        scratch.save("two").unwrap();
        fs::remove_file(scratch.copy(&first())).unwrap();
        let hook = move |request: &Request| {
            let name = name(&request.path);
            let refused = match refused {
                "open" => request.name == "open" && name.starts_with(".pv-"),
                _ => request.name == "write" && name.ends_with(".kdbx.tmp"),
            };
            match refused {
                true => Reply::Refuse(kind),
                false => Reply::Go,
            }
        };
        let status = hooked(hook, || scratch.open().status());
        assert_eq!(status.blocks, [], "{refused}");
        let [file] = &status.resting[..] else {
            panic!("{refused}: {status:?}");
        };
        assert!(file.open, "{refused}: {file:?}");
        assert!(file.reason.contains(&kind.to_string()), "{file}");
        drop(old);
        scratch.assert_ready(refused);
    }
}

/// The owner drops a file by its fingerprint where nobody can tell who writes
/// to it. At each request another whole version takes its name, by a rename or
/// as a new file that may get the same number. That one stays.
#[test]
fn only_the_file_that_was_read_is_dropped() {
    let prepare = || {
        let scratch = Scratch::adopted();
        let vault = hooked(silent, || {
            scratch.save("two").unwrap();
            scratch.open()
        });
        (vault, scratch)
    };
    let dropped = |vault: &mut Vault<Toy>| vault.discard(&id(&first()));
    let (sender, receiver) = std::sync::mpsc::channel();
    let (mut vault, scratch) = prepare();
    let file = scratch.file();
    let note = move |request: &Request| {
        let there = !temporary(&file).is_empty();
        sender.send((request.to_string(), there)).unwrap();
        silent(request)
    };
    hooked(note, || dropped(&mut vault)).unwrap();
    let steps: Vec<_> = receiver.try_iter().collect();
    let last = steps
        .iter()
        .rposition(|(step, _)| step.starts_with("read .pv-"));
    assert!(steps[last.unwrap()].1, "{steps:?}");
    in_lanes(steps.len() * 2, |round| {
        let (index, renamed) = (round / 2, round % 2 == 0);
        let (step, there) = &steps[index];
        if !there {
            return;
        }
        let (mut vault, scratch) = prepare();
        let (file, mut count) = (scratch.file(), 0);
        let hook = move |request: &Request| {
            if count == index {
                let place = temporary(&file).remove(0);
                if !renamed {
                    fs::remove_file(&place).unwrap();
                }
                replace_by_rename(&place, &later());
            }
            count += 1;
            silent(request)
        };
        let result = hooked(hook, || dropped(&mut vault));
        let at = format!("at {index} {step}, renamed {renamed}: {result:?}");
        drop(vault);
        let blocks = scratch.blocks();
        let found = |block: &Block| match block {
            Block::Conflict(found) => found.theirs == [id(&later())],
            _ => false,
        };
        assert!(blocks.iter().any(found), "{at}: {blocks:?}");
        assert!(scratch.has(&later()), "{at}");
        scratch.settle(&at);
    });
}

/// The copy of the accepted version is there, and one look says that it is
/// not. It keeps its name: neither a kill at a later step nor a full disk
/// hides the version, and the owner can still restore it.
#[test]
fn a_copy_that_was_not_seen_keeps_its_name() {
    let text = format!("{}.kdbx", id(&first()));
    let of_it = move |request: &Request| request.name == "open" && name(&request.path) == text;
    let all = requests("save");
    let looks: Vec<_> = (0..all.len()).filter(|index| of_it(&all[*index])).collect();
    assert!(looks.len() > 1, "{all:?}");
    let restored = |scratch: &Scratch, at: &str| {
        assert_eq!(fs::read(scratch.copy(&first())).unwrap(), first(), "{at}");
        scratch.deliver(&foreign());
        let decided = scratch.decide(&put(&first(), holding(&foreign())));
        assert_eq!(
            decided.unwrap_or_else(|e| panic!("{at}: {e}")).id,
            id(&first())
        );
        scratch.assert_ready(at);
    };
    // The disk is full as soon as another draft would be made for it.
    for look in &looks {
        let scratch = Scratch::adopted();
        let (look, mut count, draft) = (*look, 0, format!("{}.kdbx.tmp", id(&first())));
        let mut tried = false;
        let hook = move |request: &Request| {
            count += 1;
            tried |= request.name == "rename-new" && request.path.ends_with(&draft[..68 + 1]);
            match () {
                () if count == look + 1 => Reply::Refuse(ErrorKind::NotFound),
                () if tried && request.path.ends_with(&draft) => {
                    Reply::Refuse(ErrorKind::StorageFull)
                }
                () => Reply::Go,
            }
        };
        let (vault, result) = hooked(hook, || attempt("save", &scratch));
        drop(vault);
        restored(&scratch, &format!("full, not seen at {look}: {result:?}"));
    }
    // The second look is the one before the exchange.
    let look = looks[1];
    let scratch = Scratch::adopted();
    let (sender, receiver) = std::sync::mpsc::channel();
    let mut count = 0;
    let hook = move |request: &Request| {
        count += 1;
        sender.send(request.clone()).unwrap();
        match count == look + 1 {
            true => Reply::Refuse(ErrorKind::NotFound),
            false => Reply::Go,
        }
    };
    hooked(hook, || attempt("save", &scratch)).1.unwrap();
    let steps: Vec<_> = receiver.try_iter().collect();
    let stops: Vec<_> = (look + 1..steps.len())
        .filter(|index| !steps[*index].only_looks())
        .collect();
    in_lanes(stops.len(), |round| {
        let scratch = Scratch::adopted();
        let stop = stops[round];
        let mut running = Running::missing("save", &scratch, stop + 1, look + 1);
        let request = running.wait("AT");
        assert_eq!(request, steps[stop].to_string());
        running.kill();
        restored(&scratch, &format!("killed at {request}"));
    });
    report(&format!(
        "a copy that was not seen: killed before each of {} later changes, and {} times \
         on a full disk: always restored",
        stops.len(),
        looks.len()
    ));
}

/// On HFS+ a program that has the file open counts, and so does a change that
/// the file shows. The owner cannot drop it then.
#[test]
#[cfg(target_os = "macos")]
fn coarse_times_hide_no_known_writer() {
    let held = "another program has it open";
    let longer = database("a title of another length");
    assert_ne!(longer.len(), first().len());
    for already in [true, false] {
        let scratch = Scratch::adopted();
        let mut old = already.then(|| Old::new(&scratch));
        system::on_volume("hfs", || {
            scratch.save("two").unwrap();
            let mut vault = scratch.open();
            let status = vault.status();
            assert_eq!((status.blocks.len(), status.resting.len()), (0, 1));
            assert_eq!(status.resting[0].open, already, "{status:?}");
            let (file, late) = (scratch.file(), longer.clone());
            let hook = move |request: &Request| {
                if request.to_string() == "remove .pv-*-*.old" {
                    assert!(!already, "it was open all the time");
                    // Writes and closes it, right before the last question.
                    fs::write(temporary(&file).remove(0), &late).unwrap();
                }
                Reply::Go
            };
            match hooked(hook, || vault.discard(&id(&first()))) {
                Err(Error::File(FileError::Resting(files))) => {
                    assert_eq!((files.len(), files[0].open), (1, true), "{files:?}");
                    assert_eq!(files[0].reason, held);
                }
                other => panic!("open already {already}: {other:?}"),
            }
        });
        let late = match &mut old {
            Some(old) => {
                old.write();
                later()
            }
            None => longer.clone(),
        };
        drop(old);
        let blocks = scratch.blocks();
        assert!(
            matches!(&blocks[..], [Block::Conflict(found)] if found.theirs == [id(&late)]),
            "{blocks:?}"
        );
        assert!(scratch.has(&late));
        scratch.settle("a known writer");
    }
}

/// A program asks to open the file right before its removal and waits for the
/// claim. The last answer keeps the file, in a save and also when the owner
/// drops it, and the result says so.
#[test]
#[cfg(target_os = "linux")]
fn the_last_answer_at_the_removal_is_named() {
    for discards in [false, true] {
        let scratch = Scratch::adopted();
        if discards {
            hooked(silent, || scratch.save("two")).unwrap();
        }
        let mut vault = match discards {
            true => hooked(silent, || scratch.open()),
            false => scratch.open(),
        };
        let (sender, receiver) = std::sync::mpsc::channel();
        let (file, mut looked) = (scratch.file(), false);
        let hook = move |request: &Request| {
            // Nobody can tell at the look before the drop. It would end there.
            if discards && request.name == "claim" && !looked {
                looked = true;
                return Reply::Refuse(ErrorKind::Unsupported);
            }
            if request.to_string() == "remove .pv-*-*.old" {
                let (place, sender) = (temporary(&file).remove(0), sender.clone());
                std::thread::spawn(move || {
                    let file = fs::File::options().write(true).open(place).unwrap();
                    Old(file).write();
                    sender.send(()).unwrap();
                });
                // Until it waits in the system.
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            Reply::Go
        };
        let left = hooked(hook, || match discards {
            true => vault.discard(&id(&first())).err(),
            false => {
                let edits = [set(ENTRY, "two".into())];
                let saved = vault.save(&key(), &accepted(1, &first()), &edits, NOW);
                saved.unwrap().unfinished.map(Error::File)
            }
        });
        receiver.recv().unwrap();
        let Some(Error::File(FileError::Resting(files))) = left else {
            panic!("discards {discards}: {left:?}");
        };
        assert_eq!((files.len(), files[0].open), (1, true), "{files:?}");
        assert_eq!(files[0].id, Some(id(&first())));
        assert_eq!(files[0].reason, "another program has it open");
        drop(vault);
        let blocks = scratch.blocks();
        assert!(matches!(&blocks[..], [Block::Conflict(_)]), "{blocks:?}");
        assert!(scratch.has(&later()));
        scratch.settle("a writer waits at the removal");
    }
}

/// The copy of the accepted version is refused when it is read: by the save,
/// also after its name was found taken, or for the status. The answer is that
/// error, the status names the file, and the copy keeps its name.
#[test]
fn a_refused_copy_keeps_its_name() {
    let copy = format!("{}.kdbx", id(&first()));
    // The look that makes room for the new version is the second one.
    for (missed, refused) in [(None, 1), (Some(1), 2)] {
        let scratch = Scratch::adopted();
        let (mut looks, name_of_it) = (0, copy.clone());
        let hook = move |request: &Request| {
            if request.name != "open" || name(&request.path) != name_of_it {
                return Reply::Go;
            }
            looks += 1;
            match looks - 1 {
                look if Some(look) == missed => Reply::Refuse(ErrorKind::NotFound),
                look if look == refused => Reply::Refuse(ErrorKind::PermissionDenied),
                _ => Reply::Go,
            }
        };
        let (_, result) = hooked(hook, || attempt("save", &scratch));
        match result {
            Err(Error::File(FileError::Io(error))) => {
                assert_eq!(error.kind(), ErrorKind::PermissionDenied, "{missed:?}")
            }
            other => panic!("{missed:?}: {other:?}"),
        }
        assert_eq!(scratch.live().unwrap(), first());
        assert_eq!(fs::read(scratch.copy(&first())).unwrap(), first());
        scratch.assert_ready("a refused copy");
    }
    let scratch = Scratch::adopted();
    let name_of_it = copy.clone();
    let hook = move |request: &Request| match request.name {
        "open" if name(&request.path) == name_of_it => Reply::Refuse(ErrorKind::PermissionDenied),
        _ => Reply::Go,
    };
    let status = hooked(hook, || scratch.open().status());
    let reason = format!("{copy}: permission denied");
    assert_eq!(status.blocks, [Block::State(reason)]);
    assert_eq!(fs::read(scratch.copy(&first())).unwrap(), first());
    scratch.assert_ready("a refused copy in the status");
}
