//! What blocks the database, and which decisions count.
use super::*;

fn assert_changed(result: Outcome, expected: Disk, found: Disk) {
    match result {
        Err(Error::FileChanged {
            expected: named,
            file,
        }) => assert_eq!((named, file), (expected, found)),
        other => panic!("{other:?}"),
    }
}

type Found = Result<Comparison<<Toy as Codec>::Snapshot>, Error>;

fn compare(vault: &mut Vault<Toy>, first: Choice, second: Choice) -> Found {
    let key = key();
    let side = |choice| Side { choice, key: &key };
    vault.compare(side(first), side(second))
}

#[test]
fn a_cycle_ends_in_an_accepted_revision() {
    let scratch = Scratch::new();
    assert_eq!(scratch.blocks(), [Block::NotSetUp]);
    assert!(!scratch.state().exists());
    let (mut vault, opened) = Vault::set_up(scratch.place(), Toy::default(), &key()).unwrap();
    assert_eq!(opened.accepted, accepted(1, &first()));
    assert!(opened.unfinished.is_none());
    assert_eq!(opened.snapshot.entries.len(), 1);

    let base = vault.read(&key()).unwrap().accepted;
    let edits = [set(ENTRY, "two".into())];
    let saved = vault.save(&key(), &base, &edits, NOW).unwrap();
    assert_eq!(saved.accepted, accepted(2, &second()));
    assert_eq!(scratch.live(), Some(second()));
    let read = vault.read(&key()).unwrap();
    assert_eq!(read.accepted, saved.accepted);
    for snapshot in [&saved.snapshot, &read.snapshot] {
        let password = Toy::default().read(snapshot, ENTRY, "Password").unwrap();
        assert_eq!(password.expose(), b"two");
    }
    let status = vault.status();
    assert_eq!(status.blocks, []);
    assert_eq!(status.accepted, Some(saved.accepted));
    assert_eq!(status.file, Some(holding(&second())));
    assert_eq!(status.copies.len(), 2);
    assert_eq!(status.waiting, []);
    let verified = vault.verify(&key()).unwrap();
    assert_eq!(verified.good, status.copies);
    assert_eq!(verified.damaged, []);

    // Edits of a revision that is not the accepted one any more.
    match vault.save(&key(), &base, &edits, NOW).err() {
        Some(Error::Stale(now)) => assert_eq!(now, saved.accepted),
        other => panic!("{other:?}"),
    }
    assert_eq!(scratch.live(), Some(second()));
    drop(vault);
    // A second setup would forget the history.
    assert!(matches!(scratch.set_up(), Err(Error::AlreadySetUp)));
}

/// Encodes and checks correctly in memory, but finds something else in what
/// was reread from disk.
struct Doubtful {
    codec: Toy,
    /// Which check fails, counted from the one in memory.
    failing: usize,
    checks: std::cell::Cell<usize>,
}

impl Codec for Doubtful {
    type Snapshot = standin::Database;

    fn open(&self, file: &[u8], key: &Key) -> Result<Self::Snapshot, Refusal> {
        self.codec.open(file, key)
    }

    fn read_only(&self, snapshot: &Self::Snapshot) -> Option<ReadOnly> {
        self.codec.read_only(snapshot)
    }

    fn read(&self, snapshot: &Self::Snapshot, entry: Uuid, field: &str) -> Result<Secret, Refusal> {
        self.codec.read(snapshot, entry, field)
    }

    fn edit(
        &self,
        snapshot: &Self::Snapshot,
        edits: &[Edit],
        now: i64,
    ) -> Result<Self::Snapshot, Refusal> {
        self.codec.edit(snapshot, edits, now)
    }

    fn encode(&self, snapshot: &Self::Snapshot, key: &Key) -> Result<Vec<u8>, Refusal> {
        self.codec.encode(snapshot, key)
    }

    fn check(&self, file: &[u8], key: &Key, expected: &Self::Snapshot) -> Result<(), Refusal> {
        self.checks.set(self.checks.get() + 1);
        if self.checks.get() == self.failing {
            return Err(Refusal::new(Reason::Mismatch, "reread"));
        }
        self.codec.check(file, key, expected)
    }

    fn compare(
        &self,
        before: &Self::Snapshot,
        after: &Self::Snapshot,
    ) -> Result<Vec<Difference>, Refusal> {
        self.codec.compare(before, after)
    }
}

/// The codec looks at what was reread from disk before the exchange, and at
/// the file itself before anything is accepted.
#[test]
fn what_is_reread_from_disk_goes_through_the_codec() {
    let doubtful = |scratch: &Scratch, failing| {
        let codec = Doubtful {
            codec: Toy::default(),
            failing,
            checks: 0.into(),
        };
        Vault::open(scratch.place(), codec).unwrap()
    };
    let save = |vault: &mut Vault<Doubtful>| {
        let edits = [set(ENTRY, "two".into())];
        vault
            .save(&key(), &accepted(1, &first()), &edits, NOW)
            .err()
    };
    fn reread(error: &Error) -> bool {
        match error {
            Error::Refused(failure) => failure.step == Step::Reread,
            Error::Unaccepted { cause, .. } | Error::AfterAcceptance { cause, .. } => reread(cause),
            _ => false,
        }
    }
    // In memory, then the staged file: the file stays as it was.
    for (failing, step) in [(1, Step::Check), (2, Step::Reread)] {
        let scratch = Scratch::adopted();
        match save(&mut doubtful(&scratch, failing)) {
            Some(Error::Refused(failure)) => assert_eq!(failure.step, step),
            other => panic!("{other:?}"),
        }
        assert_eq!(scratch.live(), Some(first()));
        scratch.assert_ready("a refused check");
    }
    // The file after the exchange: written, not accepted, and blocked.
    let scratch = Scratch::adopted();
    match save(&mut doubtful(&scratch, 3)) {
        Some(Error::Unaccepted { written, cause }) => {
            assert_eq!(written, id(&second()));
            assert!(reread(&cause), "{cause:?}");
        }
        other => panic!("{other:?}"),
    }
    scratch.assert_blocked(&[Block::ExternalChange(id(&second()))]);
    assert_eq!(scratch.accepted(), Some(accepted(1, &first())));

    // A decision: the staged file, then the last look.
    for failing in [1, 2] {
        let scratch = prepared("undo theirs");
        let decision = put(&first(), holding(&foreign()));
        let mut vault = doubtful(&scratch, failing);
        let error = vault.decide(&key(), &decision).err().unwrap();
        assert!(reread(&error), "{error:?}");
        assert_eq!(scratch.live() == Some(foreign()), failing == 1);
        assert!(scratch.has(&first()));
    }
    let scratch = prepared("take theirs");
    let error = doubtful(&scratch, 1).decide(&key(), &take(&foreign()));
    assert!(reread(&error.err().unwrap()));
    scratch.assert_blocked(&[Block::ExternalChange(id(&foreign()))]);
}

#[test]
fn what_the_codec_refuses_is_not_written() {
    let scratch = Scratch::adopted();
    let before = scratch.everything();
    let mut vault = scratch.open();
    let base = accepted(1, &first());
    let wrong = standin::key("synthetic other");
    let edits = [set(ENTRY, "two".into())];
    for (key, edits, step) in [
        (&wrong, &edits[..], Step::Open),
        (&key(), &[], Step::Edit),
        (&key(), &[set(ENTRY, "x".repeat(300))], Step::Encode),
    ] {
        match vault.save(key, &base, edits, NOW).err() {
            Some(Error::Refused(failure)) => assert_eq!(failure.step, step),
            other => panic!("{other:?}"),
        }
    }
    assert!(vault.read(&wrong).is_err());
    drop(vault);
    assert_eq!(scratch.everything(), before);

    // Nothing is made for a file that the codec refuses, or for none.
    let scratch = Scratch::new();
    fs::write(scratch.file(), b"not a database").unwrap();
    assert!(matches!(scratch.set_up(), Err(Error::Refused(_))));
    fs::remove_file(scratch.file()).unwrap();
    assert!(matches!(scratch.set_up(), Err(Error::Blocked(_))));
    assert!(!scratch.state().exists());
}

// AC-2: each of these blocks, under its own name.

#[test]
fn a_foreign_version_blocks_until_the_owner_decides() {
    let scratch = Scratch::adopted();
    scratch.save("two").unwrap();
    scratch.deliver(&foreign());
    scratch.assert_blocked(&[Block::ExternalChange(id(&foreign()))]);
    let taken = scratch.decide(&take(&foreign())).unwrap();
    assert_eq!(taken, accepted(3, &foreign()));
    assert!(scratch.has(&second()));
    // Back to the accepted version: no new revision, and theirs is kept.
    scratch.deliver(&later());
    let back = scratch.decide(&put(&foreign(), holding(&later())));
    assert_eq!(back.unwrap(), accepted(3, &foreign()));
    assert_eq!(scratch.live(), Some(foreign()));
    assert!(scratch.has(&later()));
    scratch.assert_ready("after both decisions");
}

#[test]
fn an_old_version_blocks_under_its_revision() {
    let scratch = Scratch::adopted();
    scratch.save("two").unwrap();
    let third = scratch.save("three").unwrap();
    let third_bytes = scratch.live().unwrap();
    for (bytes, revision) in [(first(), 1), (second(), 2)] {
        scratch.deliver(&bytes);
        scratch.assert_blocked(&[Block::OldVersion(revision)]);
    }
    // Going back is the owner's decision and gives a new revision.
    assert_eq!(third.revision, 3);
    let back = scratch.decide(&take(&second())).unwrap();
    assert_eq!(back, accepted(4, &second()));
    scratch.deliver(&third_bytes);
    scratch.assert_blocked(&[Block::OldVersion(3)]);
}

#[test]
fn a_removed_file_blocks_and_can_be_brought_back() {
    let scratch = prepared("restore");
    scratch.assert_blocked(&[Block::FileMissing]);
    // A decision that does not say that the file is gone is for another one.
    let result = scratch.decide(&take(&first()));
    assert_changed(result, holding(&first()), Disk::Missing);
    assert_eq!(scratch.live(), None);
    let back = scratch.decide(&put(&first(), Disk::Missing)).unwrap();
    assert_eq!(back, accepted(1, &first()));
    assert_eq!(scratch.live(), Some(first()));
    scratch.assert_ready("restored");
    // Its whole directory is gone, like that of an unplugged volume.
    let shared = scratch.root.join("shared");
    fs::rename(&shared, scratch.root.join("elsewhere")).unwrap();
    assert_eq!(scratch.blocks(), [Block::DirectoryMissing]);
    assert!(!shared.exists());
}

#[test]
fn a_missing_registry_blocks_until_the_owner_asks_for_a_new_one() {
    let scratch = Scratch::adopted();
    scratch.save("two").unwrap();
    fs::remove_file(scratch.registry()).unwrap();
    scratch.assert_blocked(&[Block::RegistryMissing]);
    let mut decision = take(&second());
    match scratch.decide(&decision) {
        Err(Error::Blocked(blocks)) => assert_eq!(blocks, [Block::RegistryMissing]),
        other => panic!("{other:?}"),
    }
    assert!(!scratch.registry().exists());
    decision.new_registry = true;
    // The numbering starts again. The copies stay.
    assert_eq!(scratch.decide(&decision).unwrap(), accepted(1, &second()));
    assert!(scratch.has(&first()));
    scratch.assert_ready("a new registry");
}

#[test]
fn a_damaged_registry_blocks_and_is_not_replaced() {
    let scratch = Scratch::adopted();
    let mut bytes = fs::read(scratch.registry()).unwrap();
    let mark = id(&first()).0;
    let at = bytes
        .windows(32)
        .rposition(|window| window == mark)
        .unwrap();
    bytes[at] ^= 1;
    fs::write(scratch.registry(), &bytes).unwrap();
    let block = Block::Registry(RegistryError::Damaged);
    scratch.assert_blocked(std::slice::from_ref(&block));
    let anew = Decision {
        new_registry: true,
        ..take(&first())
    };
    match scratch.decide(&anew) {
        Err(Error::Blocked(blocks)) => assert_eq!(blocks, [block]),
        other => panic!("{other:?}"),
    }
    assert_eq!(fs::read(scratch.registry()).unwrap(), bytes);
}

/// RB-88: without the copy of the accepted revision there is no way back, so
/// the state is not ready.
#[test]
fn a_lost_copy_of_the_accepted_revision_blocks_and_can_be_mended() {
    type Harm = (fn(&Path), fn(Digest) -> Block);
    let harms: [Harm; 3] = [
        (|copy| fs::remove_file(copy).unwrap(), Block::CopyMissing),
        (
            |copy| fs::write(copy, b"damaged").unwrap(),
            Block::CopyDamaged,
        ),
        (
            |copy| fs::write(copy, foreign()).unwrap(),
            Block::CopyDamaged,
        ),
    ];
    for (harm, block) in harms {
        let scratch = Scratch::adopted();
        harm(&scratch.copy(&first()));
        scratch.assert_blocked(&[block(id(&first()))]);
        // The file still holds the version: the owner confirms it.
        let mended = scratch.decide(&take(&first())).unwrap();
        assert_eq!(mended, accepted(1, &first()));
        assert!(scratch.has(&first()));
        scratch.assert_ready("mended");

        // With the file gone too, only another version can be decided for.
        let scratch = Scratch::adopted();
        scratch.save("two").unwrap();
        harm(&scratch.copy(&second()));
        fs::remove_file(scratch.file()).unwrap();
        scratch.assert_blocked(&[block(id(&second())), Block::FileMissing]);
        match scratch.decide(&put(&second(), Disk::Missing)) {
            Err(Error::UnknownVersion(lost) | Error::DamagedCopy { id: lost, .. }) => {
                assert_eq!(lost, id(&second()));
            }
            other => panic!("{other:?}"),
        }
        let back = scratch.decide(&put(&first(), Disk::Missing)).unwrap();
        assert_eq!(back, accepted(3, &first()));
    }
    // A damaged copy of an earlier revision is named by verify.
    let scratch = Scratch::adopted();
    scratch.save("two").unwrap();
    fs::write(scratch.copy(&first()), b"damaged").unwrap();
    assert_eq!(scratch.blocks(), []);
    let verified = scratch.open().verify(&key()).unwrap();
    assert_eq!(verified.good, [id(&second())]);
    assert_eq!(verified.damaged, [id(&first())]);
    fs::remove_file(scratch.copy(&first())).unwrap();
    let verified = scratch.open().verify(&key()).unwrap();
    assert_eq!(verified.missing, [id(&first())]);
    assert_eq!(verified.damaged, []);
}

/// RB-93: the conflict is the only block. While the decision about it is not
/// carried out, nothing may look settled. `interruptions` and `faults` ask
/// the same of every step.
#[test]
fn a_conflict_stays_open_until_its_decision_is_carried_out() {
    let scratch = prepared("put ours of a conflict");
    let blocks = scratch.blocks();
    assert!(matches!(&blocks[..], [Block::Conflict(_)]), "{blocks:?}");
    scratch.assert_blocked(&blocks);
    let names: Vec<_> = requests("put ours of a conflict")
        .iter()
        .map(Request::to_string)
        .collect();
    let first_of = |name: &str| names.iter().position(|request| request == name);
    let last_of = |name: &str| names.iter().rposition(|request| request == name);
    let closed = first_of("remove conflict-*").unwrap();
    assert!(first_of("exchange vault.kdbx").unwrap() < closed);
    assert!(last_of("sqlite-delete registry.sqlite-journal").unwrap() < closed);
    let taken = scratch.decide(&put(&second(), holding(&first())));
    assert_eq!(taken.unwrap(), accepted(2, &second()));
    scratch.assert_ready("decided");
}

/// RB-94: no temporary name depends on the name of the file.
#[test]
fn a_file_with_the_longest_name_is_saved_and_brought_back() {
    let ascii = "x".repeat(250) + ".kdbx";
    // Two bytes for each letter, where the system counts bytes.
    let cyrillic = "ж".repeat(125) + ".kdbx";
    for name in [ascii, cyrillic] {
        let scratch = Scratch::named(&name);
        assert_eq!(scratch.set_up().unwrap(), accepted(1, &first()));
        assert_eq!(scratch.save("two").unwrap(), accepted(2, &second()));
        fs::remove_file(scratch.file()).unwrap();
        let back = scratch.decide(&put(&second(), Disk::Missing));
        assert_eq!(back.unwrap(), accepted(2, &second()));
        assert_eq!(scratch.live(), Some(second()));
        scratch.assert_ready("a long name");
    }
}

/// RB-95: a damaged waiting copy is made good again from the file, and named
/// if nothing else holds the version.
#[test]
fn a_damaged_waiting_copy_is_mended_or_named() {
    let scratch = prepared("take theirs");
    let mut vault = scratch.open();
    compare(&mut vault, Choice::Accepted, Choice::File).unwrap();
    let theirs = id(&foreign());
    let copy = scratch.waiting(&foreign());
    let waiting = |vault: &mut Vault<Toy>, copy| {
        assert_eq!(vault.status().waiting, [Waiting { id: theirs, copy }]);
    };
    waiting(&mut vault, WaitingCopy::Good);
    // It cannot be read for a moment. That is no damage.
    // The store has resolved its paths, so only the ends are the same.
    let hook = |request: &Request| match request.name == "open"
        && request
            .path
            .parent()
            .is_some_and(|parent| parent.ends_with("waiting"))
    {
        true => Reply::Refuse(ErrorKind::PermissionDenied),
        false => Reply::Go,
    };
    hooked(hook, || {
        waiting(
            &mut vault,
            WaitingCopy::Unreadable("permission denied".into()),
        );
    });
    fs::write(&copy, b"damaged").unwrap();
    waiting(&mut vault, WaitingCopy::Damaged);
    // The file still holds it.
    let compared = compare(&mut vault, Choice::Accepted, Choice::File).unwrap();
    assert_eq!(compared.second.id, theirs);
    assert!(compared.differences.is_ok_and(|found| !found.is_empty()));
    assert_eq!(fs::read(&copy).unwrap(), foreign());

    // Now nothing holds it any more.
    fs::write(&copy, b"damaged").unwrap();
    scratch.deliver(&later());
    for result in [
        compare(&mut vault, Choice::Known(theirs), Choice::File).map(|_| ()),
        vault
            .decide(&key(), &put(&foreign(), holding(&later())))
            .map(|_| ()),
    ] {
        match result {
            Err(error @ Error::DamagedCopy { id, waiting: true }) => {
                assert_eq!(id, theirs);
                let text = format!("the waiting copy {theirs} is damaged, forget it");
                assert_eq!(error.to_string(), text);
            }
            other => panic!("{other:?}"),
        }
    }
    vault.forget(&theirs).unwrap();
    assert!(!copy.exists());
    drop(vault);
    scratch.settle("forgotten");
}

#[test]
fn a_conflict_copy_blocks_and_is_never_touched() {
    let scratch = Scratch::adopted();
    for name in [
        "vault (conflicted copy 2026-12-29).kdbx",
        "vault.sync-conflict-20261229-ABCDEFG.kdbx",
        "Vault 2.KDBX",
    ] {
        let copy = scratch.file().with_file_name(name);
        fs::write(&copy, foreign()).unwrap();
        let block = Block::ConflictCopy(name.into());
        scratch.assert_blocked(std::slice::from_ref(&block));
        match scratch.decide(&take(&first())) {
            Err(Error::Blocked(blocks)) => assert_eq!(blocks, [block]),
            other => panic!("{other:?}"),
        }
        // Comparing with it is what the block is for.
        let mut vault = scratch.open();
        let found = compare(&mut vault, Choice::File, Choice::Other(copy.clone())).unwrap();
        assert_eq!(
            (found.first.id, found.second.id),
            (id(&first()), id(&foreign()))
        );
        assert_eq!(fs::read(&copy).unwrap(), foreign());
        assert_eq!(scratch.live(), Some(first()));
        fs::remove_file(copy).unwrap();
    }
    // Its content was kept when it was compared, so it can still be taken.
    let taken = scratch.decide(&put(&foreign(), holding(&first())));
    assert_eq!(taken.unwrap(), accepted(2, &foreign()));
    // Other files in the directory are not ours to judge.
    fs::write(scratch.file().with_file_name("other.kdbx"), foreign()).unwrap();
    fs::write(scratch.file().with_file_name("vault.txt"), b"synthetic").unwrap();
    scratch.assert_ready("without conflict copies");
    // A conflict copy also stops the setup.
    let scratch = Scratch::new();
    fs::write(scratch.file().with_file_name("vault (1).kdbx"), foreign()).unwrap();
    assert!(matches!(scratch.set_up(), Err(Error::Blocked(_))));
    assert!(!scratch.state().exists());
}

#[test]
fn a_decision_counts_only_for_the_file_that_the_owner_saw() {
    for (mode, decision) in [
        ("take theirs", take(&foreign())),
        ("undo theirs", put(&first(), holding(&foreign()))),
        ("restore", put(&first(), Disk::Missing)),
        ("take theirs of a conflict", take(&foreign())),
        ("put ours of a conflict", put(&second(), holding(&first()))),
        (
            "new registry",
            Decision {
                new_registry: true,
                ..take(&first())
            },
        ),
    ] {
        let scratch = prepared(mode);
        // Another writer delivers once more before the decision arrives.
        scratch.deliver(&later());
        let blocks = scratch.blocks();
        let before = scratch.everything();
        let expected = decision.replacing.unwrap_or(Disk::Version(decision.accept));
        assert_changed(scratch.decide(&decision), expected, holding(&later()));
        assert_eq!(scratch.everything(), before, "{mode}");
        assert_eq!(scratch.blocks(), blocks, "{mode}");
        // It counts once it names what is there, and that is kept.
        let again = Decision {
            replacing: Some(holding(&later())),
            ..decision
        };
        // Theirs was never compared here, so only a conflict has kept it.
        if mode == "take theirs" {
            assert!(matches!(
                scratch.decide(&again),
                Err(Error::UnknownVersion(_))
            ));
        } else {
            assert_eq!(scratch.decide(&again).unwrap().id, decision.accept);
            assert!(scratch.has(&later()), "{mode}");
            scratch.assert_ready(mode);
        }
    }
    // A file that the codec cannot open does not become the database, and it
    // is kept when it is put aside.
    let scratch = Scratch::adopted();
    let garbage = b"not a database";
    scratch.deliver(garbage);
    assert!(matches!(
        scratch.decide(&take(garbage)),
        Err(Error::Refused(_))
    ));
    scratch.assert_blocked(&[Block::ExternalChange(id(garbage))]);
    scratch.decide(&put(&first(), holding(garbage))).unwrap();
    assert!(scratch.has(garbage));
}

#[test]
fn a_foreign_version_is_kept_before_it_is_shown() {
    let scratch = prepared("take theirs");
    let mut vault = scratch.open();
    let found = compare(&mut vault, Choice::Accepted, Choice::File).unwrap();
    assert_eq!(
        (found.first.id, found.second.id),
        (id(&first()), id(&foreign()))
    );
    assert_eq!((found.first.refusal, found.second.refusal), (None, None));
    // Both are there to be shown, each on its side.
    let titles = found.snapshots.map(|snapshot| {
        let title = Toy::default().read(&snapshot.unwrap(), ENTRY, "Title");
        title.unwrap().expose().to_vec()
    });
    assert_eq!(titles, [b"first".to_vec(), b"foreign".to_vec()]);
    // The file is replaced, and the compared version can still be taken.
    scratch.deliver(&later());
    let theirs = Choice::Known(id(&foreign()));
    compare(&mut vault, theirs, Choice::File).unwrap();
    assert_eq!(vault.status().waiting.len(), 2);
    let taken = vault.decide(&key(), &put(&foreign(), holding(&later())));
    assert_eq!(taken.unwrap().accepted, accepted(2, &foreign()));
    // Both were decided about: the copies hold them and none waits.
    assert_eq!(vault.status().waiting, []);
    assert!(scratch.has(&foreign()) && scratch.has(&later()));

    // What the codec cannot open is kept as well, and says why.
    scratch.deliver(b"not a database");
    let found = compare(&mut vault, Choice::Accepted, Choice::File).unwrap();
    let refusal = found.second.refusal.unwrap();
    assert_eq!(found.differences.unwrap_err(), refusal);
    assert!(matches!(found.snapshots, [Some(_), None]));
    assert!(scratch.has(b"not a database"));
    // Each side has its own key.
    let other = standin::key("synthetic other");
    scratch.deliver(&base(&other, "", &[("Title", "foreign")]));
    let sides = [(Choice::Accepted, &key()), (Choice::File, &other)];
    let [first, second] = sides.map(|(choice, key)| Side { choice, key });
    let found = vault.compare(first, second).unwrap();
    assert_eq!(found.differences.unwrap().len(), 1);
}

#[test]
fn the_versions_that_wait_are_limited_and_only_the_owner_drops_one() {
    let scratch = Scratch::adopted();
    let mut vault = scratch.open();
    let version = |number: usize| database(&format!("foreign {number}"));
    for number in 0..WAITING {
        scratch.deliver(&version(number));
        compare(&mut vault, Choice::Accepted, Choice::File).unwrap();
    }
    scratch.deliver(&version(WAITING));
    let before = scratch.everything();
    match compare(&mut vault, Choice::Accepted, Choice::File) {
        Err(Error::WaitingFull(ids)) => assert_eq!(ids.len(), WAITING),
        other => panic!("{other:?}"),
    }
    assert_eq!(scratch.everything(), before);
    // What waits already can be compared and mended all the same.
    let oldest = id(&version(0));
    compare(&mut vault, Choice::Known(oldest), Choice::Accepted).unwrap();
    // Only what waits can be dropped, never a copy.
    for other in [first(), later()] {
        assert!(matches!(
            vault.forget(&id(&other)),
            Err(Error::UnknownVersion(_))
        ));
    }
    assert!(scratch.has(&first()));
    vault.forget(&oldest).unwrap();
    assert!(!scratch.has(&version(0)));
    compare(&mut vault, Choice::Accepted, Choice::File).unwrap();
    // A decision takes its version out of the waiting ones. The rest stays.
    vault.decide(&key(), &take(&version(WAITING))).unwrap();
    let waiting: BTreeSet<_> = vault.status().waiting.iter().map(|one| one.id).collect();
    let expected: BTreeSet<_> = (1..WAITING).map(|n| id(&version(n))).collect();
    assert_eq!(waiting, expected);
}

#[test]
fn the_state_belongs_to_one_file_and_lies_apart_from_it() {
    let scratch = Scratch::adopted();
    let other = Place {
        file: scratch.file().with_file_name("other.kdbx"),
        state: scratch.state(),
    };
    fs::write(&other.file, first()).unwrap();
    match Vault::open(other, Toy::default()).err() {
        Some(Error::Blocked(blocks)) => assert_eq!(blocks, [Block::OtherFile]),
        error => panic!("{error:?}"),
    }
    // Next to the file it would be synchronized with it.
    let scratch = Scratch::new();
    let before = scratch.everything();
    // The last one gets there through a directory that does not exist.
    for state in ["shared/state", "shared/deeper/state", "new/../shared/state"] {
        let place = Place {
            file: scratch.file(),
            state: scratch.root.join(state),
        };
        match Vault::set_up(place, Toy::default(), &key()).err() {
            Some(Error::File(FileError::StateNotApart)) => (),
            error => panic!("{error:?}"),
        }
    }
    assert_eq!(scratch.everything(), before);
    assert!(!scratch.root.join("shared/state").exists());
    assert!(!scratch.root.join("new").exists());
}

/// Messages name fingerprints and reasons, never a value.
#[test]
fn no_message_holds_a_value() {
    let scratch = Scratch::new();
    let marker = standin::MARKER;
    let secret = base(&standin::key(marker), "", &[("Title", marker)]);
    fs::write(scratch.file(), &secret).unwrap();
    let key = standin::key(marker);
    let (mut vault, opened) = Vault::set_up(scratch.place(), Toy::default(), &key).unwrap();
    let long = [set(ENTRY, marker.repeat(20))];
    let refused = vault
        .save(&key, &opened.accepted, &long, NOW)
        .err()
        .unwrap();
    scratch.deliver(&foreign());
    let blocked = vault.read(&key).err().unwrap();
    let side = |choice| Side { choice, key: &key };
    let compared = vault.compare(side(Choice::Accepted), side(Choice::File));
    let text = format!(
        "{refused} {refused:?} {blocked} {blocked:?} {compared:?} {:?}",
        vault.status()
    );
    assert!(!text.contains(marker), "{text}");
}
