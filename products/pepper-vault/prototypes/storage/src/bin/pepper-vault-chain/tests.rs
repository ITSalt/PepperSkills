//! The chain with a stand-in guard: what blocks it, what a conflict keeps,
//! which file a decision counts for, what is kept of a foreign version, and
//! what a kill or another writer at each step leaves. The stand-in knows
//! nothing of KDBX, so these tests run on every system. tests/chain.rs uses
//! the real guard.
//!
//! A kill is not a power loss: the system survives and keeps its cached
//! writes. durable/report.md says what that leaves open.
use crate::chain::{self, Block, Decision, Disk, Failure, Place, hex};
use crate::guard::{Guard, Key, Refusal, Reply};
use pepper_vault_durable::registry::Accepted;
use pepper_vault_durable::steps::HOOK;
use pepper_vault_durable::{Digest, Error as StoreError, digest};
use std::cell::{Cell, RefCell};
use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

const MAGIC: &[u8] = b"synthetic database\n";
const PASSWORD: &[u8] = b"synthetic-marker-passphrase";
const DIFFERENCE: &str = "difference changed value \"/synthetic\"";

/// Accepts what begins with the magic line, edits by appending the script.
#[derive(Default)]
struct Fake {
    /// Runs while the guard works on an edit, as another writer would.
    meanwhile: RefCell<Option<Box<dyn FnMut()>>>,
    /// Name another file than the one that is returned.
    lying: Cell<bool>,
    /// Runs when the guard is asked to compare, before it answers.
    asked: RefCell<Option<Box<dyn FnMut()>>>,
}

fn checked(key: &Key, file: &[u8]) -> Result<String, Refusal> {
    if !file.starts_with(MAGIC) {
        return Err(Refusal::new("signature"));
    }
    if key.password != PASSWORD {
        return Err(Refusal::new("authentication"));
    }
    Ok(format!("revision {}", hex(&digest(file))))
}

impl Guard for Fake {
    fn open(&self, key: &Key, file: &[u8]) -> Reply {
        Ok((
            vec![checked(key, file)?, "entry synthetic - 0".into()],
            Vec::new(),
        ))
    }

    fn read(&self, key: &Key, file: &[u8], _: &[u8; 16], _: &str) -> Reply {
        Ok((vec![checked(key, file)?], b"synthetic value".to_vec()))
    }

    fn edit(&self, key: &Key, file: &[u8], script: &[u8]) -> Reply {
        checked(key, file)?;
        if script == b"refuse" {
            return Err(Refusal {
                code: "edit-mismatch".into(),
                lines: vec![DIFFERENCE.into()],
            });
        }
        let new = [file, script, b"\n"].concat();
        if let Some(action) = self.meanwhile.borrow_mut().as_mut() {
            action();
        }
        let named = if self.lying.get() { file } else { &new };
        Ok((vec![checked(key, named)?, DIFFERENCE.into()], new))
    }

    fn compare(&self, key: &Key, first: &[u8], second: &[u8]) -> Reply {
        if let Some(action) = self.asked.borrow_mut().as_mut() {
            action();
        }
        checked(key, first)?;
        checked(key, second)?;
        let lines = if first == second {
            Vec::new()
        } else {
            vec![DIFFERENCE.into()]
        };
        Ok((lines, Vec::new()))
    }
}

fn key() -> Key {
    Key {
        password: PASSWORD.to_vec(),
        keyfile: Vec::new(),
    }
}

fn content(tag: &str) -> Vec<u8> {
    [MAGIC, tag.as_bytes(), b"\n"].concat()
}

fn first() -> Vec<u8> {
    content("first")
}

/// The first content after the stand-in's edit with this script.
fn edited(script: &str) -> Vec<u8> {
    [&first()[..], script.as_bytes(), b"\n"].concat()
}

fn foreign() -> Vec<u8> {
    content("foreign")
}

/// What yet another writer delivers after the owner has looked.
fn later() -> Vec<u8> {
    content("later")
}

/// A decision for this version and for a file that holds `replacing`.
fn decision(accept: &[u8], replacing: Option<Disk>) -> Decision {
    Decision {
        accept: digest(accept),
        replacing,
        new_registry: false,
    }
}

fn holding(bytes: &[u8]) -> Option<Disk> {
    Some(Disk::Version(digest(bytes)))
}

/// The lines of a comparison: both fingerprints, what was kept, the paths.
fn compared(first: &[u8], second: &[u8], shown: &[(&[u8], &str)], paths: &[&str]) -> Vec<String> {
    let mut lines = vec![
        format!("first {}", hex(&digest(first))),
        format!("second {}", hex(&digest(second))),
    ];
    lines.extend(
        shown
            .iter()
            .map(|(bytes, reading)| format!("shown {} {reading}", hex(&digest(bytes)))),
    );
    lines.extend(paths.iter().map(|path| path.to_string()));
    lines
}

fn refusal<T: std::fmt::Debug>(result: chain::Result<T>) -> Refusal {
    match result {
        Err(Failure::Refused(refusal)) => refusal,
        other => panic!("{other:?}"),
    }
}

/// Refused because the file is not what the decision is for, with the file
/// as it is now and the way on.
fn assert_changed<T: std::fmt::Debug>(result: chain::Result<T>, file: Option<&[u8]>) {
    let refusal = refusal(result);
    assert_eq!(refusal.code, "file-changed", "{refusal:?}");
    let now = file.map_or("-".to_owned(), |bytes| hex(&digest(bytes)));
    assert_eq!(refusal.lines[1], format!("file {now}"), "{refusal:?}");
    assert!(
        refusal.lines[2].starts_with("nothing-accepted: "),
        "{refusal:?}"
    );
    assert!(
        refusal.lines[3].starts_with("next: run status and compare again"),
        "{refusal:?}"
    );
}

struct Scratch(PathBuf);

impl Scratch {
    /// A directory with the first content in the file and no state yet.
    fn new() -> Self {
        let mut id = [0; 8];
        getrandom::fill(&mut id).unwrap();
        let path = std::env::temp_dir().join(format!("pv-chain-{:016x}", u64::from_le_bytes(id)));
        fs::create_dir(&path).unwrap();
        fs::create_dir(path.join("shared")).unwrap();
        let scratch = Self(path);
        fs::write(&scratch.place().file, first()).unwrap();
        scratch
    }

    /// The same after the setup: revision 1 is accepted.
    fn adopted() -> Self {
        let scratch = Self::new();
        assert_eq!(
            chain::init(&scratch.place(), &Fake::default(), &key())
                .unwrap()
                .revision,
            1
        );
        scratch
    }

    fn place(&self) -> Place {
        Place {
            file: self.0.join("shared").join("vault.kdbx"),
            state: self.0.join("state"),
        }
    }

    fn live(&self) -> Option<Vec<u8>> {
        match fs::read(self.place().file) {
            Ok(bytes) => Some(bytes),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => panic!("{error}"),
        }
    }

    /// The blocks right now. A killed process may hold the lock for a
    /// moment on Windows.
    fn blocks(&self) -> Vec<Block> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match chain::open(&self.place()) {
                Err(Block::Busy) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(10))
                }
                Err(block) => return vec![block],
                Ok(store) => return chain::assess(&self.place(), &store).blocks,
            }
        }
    }

    fn kept(&self, bytes: &[u8]) -> bool {
        let store = chain::open(&self.place()).unwrap();
        store
            .copy(&digest(bytes))
            .is_ok_and(|copy| copy.bytes() == bytes)
    }

    fn edit(&self, script: &str) -> chain::Result<chain::Saved> {
        chain::edit(&self.place(), &Fake::default(), &key(), script.as_bytes())
    }

    fn decide(&self, decision: &Decision) -> chain::Result<Accepted> {
        chain::reconcile(&self.place(), &Fake::default(), &key(), decision)
    }

    /// The owner looks at the file and decides for `version`: in place if
    /// the file holds it, else in the place of what the file holds now.
    fn seen(&self, version: &[u8]) -> Decision {
        let replacing = match self.live() {
            Some(live) if live == version => None,
            Some(live) => holding(&live),
            None => Some(Disk::Missing),
        };
        decision(version, replacing)
    }

    fn reconcile(&self, version: &[u8]) -> chain::Result<Accepted> {
        self.decide(&self.seen(version))
    }

    /// The accepted revision, if the registry is there and has one.
    fn accepted(&self) -> Option<(i64, Digest)> {
        let store = chain::open(&self.place()).unwrap();
        let row = chain::assess(&self.place(), &store).accepted?;
        Some((row.revision, row.digest))
    }

    fn waiting(&self, bytes: &[u8]) -> PathBuf {
        let name = hex(&digest(bytes)) + ".kdbx";
        self.place().state.join("shown").join(name)
    }

    fn shown(&self) -> Vec<(Digest, String)> {
        chain::shown(&self.place()).unwrap()
    }

    /// Every file below the scratch directory with its content.
    fn everything(&self) -> Vec<(PathBuf, Vec<u8>)> {
        fn walk(directory: &Path, found: &mut Vec<(PathBuf, Vec<u8>)>) {
            for entry in fs::read_dir(directory).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    walk(&path, found);
                } else {
                    found.push((path.clone(), fs::read(&path).unwrap()));
                }
            }
        }
        let mut found = Vec::new();
        walk(&self.0, &mut found);
        found.sort();
        found
    }

    /// Every use is refused with exactly these blocks, and nothing moves.
    fn assert_blocked(&self, expected: &[Block]) {
        assert_eq!(self.blocks(), expected);
        let (live, guard, key) = (self.live(), Fake::default(), key());
        let place = self.place();
        let refusals = [
            chain::edit(&place, &guard, &key, b"blocked").map(|_| ()),
            chain::show(&place, &guard, &key).map(|_| ()),
            chain::read(&place, &guard, &key, &[0; 16], "Title").map(|_| ()),
            chain::verify(&place, &guard, &key).map(|_| ()),
        ];
        for refusal in refusals {
            match refusal {
                Err(Failure::Blocked(blocks)) => assert_eq!(blocks, expected),
                other => panic!("{other:?}"),
            }
        }
        let (ready, lines) = chain::status(&place);
        assert!(!ready && lines[0] == "state blocked", "{lines:?}");
        assert_eq!(self.live(), live);
    }

    /// Usable again: an edit goes through and everything agrees.
    fn assert_ready(&self) {
        assert_eq!(self.blocks(), []);
        let before = self.live().unwrap();
        let saved = self.edit("after").unwrap();
        let after = [&before[..], b"after\n"].concat();
        assert_eq!(self.live().unwrap(), after);
        assert_eq!(saved.accepted.digest, digest(&after));
        assert!(self.kept(&before) && self.kept(&after));
        chain::verify(&self.place(), &Fake::default(), &key()).unwrap();
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Another program replacing the file by a rename, as most clients do.
fn foreign_rename(file: &Path) {
    let draft = file.with_file_name("foreign-draft");
    fs::write(&draft, foreign()).unwrap();
    fs::rename(draft, file).unwrap();
}

fn conflict(failure: chain::Result<chain::Saved>) -> pepper_vault_durable::Conflict {
    match failure {
        Err(Failure::Save(StoreError::Conflict(conflict))) => conflict,
        other => panic!("{:?}", other.map(|saved| saved.accepted)),
    }
}

/// Libtest hides print output of passing tests. Tables must stay in the CI log.
fn report(text: &str) {
    let text = format!("[{}] {text}\n", std::env::consts::OS);
    io::stderr().write_all(text.as_bytes()).unwrap();
}

#[test]
fn a_cycle_ends_in_an_accepted_revision() {
    let scratch = Scratch::new();
    let (place, guard, key) = (scratch.place(), Fake::default(), key());
    assert_eq!(
        chain::status(&place).1,
        ["state blocked", "blocked not-set-up"]
    );
    let accepted = chain::init(&place, &guard, &key).unwrap();
    assert_eq!((accepted.revision, accepted.digest), (1, digest(&first())));
    assert!(scratch.kept(&first()));
    assert_eq!(
        chain::show(&place, &guard, &key).unwrap(),
        ["entry synthetic - 0"]
    );
    assert_eq!(
        chain::read(&place, &guard, &key, &[0; 16], "Title").unwrap(),
        b"synthetic value"
    );

    let saved = scratch.edit("second").unwrap();
    assert_eq!(saved.lines, [DIFFERENCE]);
    assert_eq!(saved.unfinished, None);
    assert_eq!(
        (saved.accepted.revision, saved.accepted.digest),
        (2, digest(&edited("second")))
    );
    assert_eq!(scratch.live().unwrap(), edited("second"));
    assert!(scratch.kept(&first()) && scratch.kept(&edited("second")));

    let (ready, lines) = chain::status(&place);
    let new = hex(&digest(&edited("second")));
    assert!(ready);
    assert_eq!(
        lines[..4],
        [
            "state ready".into(),
            "revision 2".into(),
            format!("accepted {new}"),
            format!("file {new}")
        ]
    );
    assert_eq!(
        lines
            .iter()
            .filter(|line| line.starts_with("copy "))
            .count(),
        2
    );
    assert_eq!(
        chain::verify(&place, &guard, &key).unwrap(),
        [format!("verified 2 {new}"), "copies 2".into()]
    );

    // Two versions by their names.
    let old = hex(&digest(&first()));
    assert_eq!(
        chain::compare(&place, &guard, &key, "accepted", "live").unwrap(),
        compared(&edited("second"), &edited("second"), &[], &[])
    );
    assert_eq!(
        chain::compare(&place, &guard, &key, &old[..12], "live").unwrap(),
        compared(&first(), &edited("second"), &[], &[DIFFERENCE])
    );
    for (choice, code) in [
        ("0000000000", "unknown-version"),
        ("xyz", "unknown-version"),
        ("", "unknown-version"),
    ] {
        match chain::compare(&place, &guard, &key, choice, "live") {
            Err(Failure::Refused(refusal)) => assert_eq!(refusal.code, code),
            other => panic!("{other:?}"),
        }
    }
    // A second setup would forget the history.
    match chain::init(&place, &guard, &key) {
        Err(Failure::Refused(refusal)) => assert_eq!(refusal.code, "already-set-up"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn what_the_guard_refuses_is_not_written() {
    let scratch = Scratch::adopted();
    let place = scratch.place();
    let unchanged = || {
        assert_eq!(scratch.live().unwrap(), first());
        assert_eq!(chain::status(&place).1[..2], ["state ready", "revision 1"]);
        assert_eq!(chain::copies(&place).unwrap(), [digest(&first())]);
    };
    match scratch.edit("refuse") {
        Err(Failure::Refused(refusal)) => {
            assert_eq!(
                (refusal.code.as_str(), &refusal.lines[..]),
                ("edit-mismatch", &[DIFFERENCE.to_owned()][..])
            );
        }
        other => panic!("{:?}", other.map(|saved| saved.accepted)),
    }
    unchanged();
    // A reply that names another file than the one it carries.
    let guard = Fake::default();
    guard.lying.set(true);
    match chain::edit(&place, &guard, &key(), b"second") {
        Err(Failure::Refused(refusal)) => assert_eq!(refusal.code, "guard-reply"),
        other => panic!("{:?}", other.map(|saved| saved.accepted)),
    }
    unchanged();
    let wrong = Key {
        password: b"synthetic-other".to_vec(),
        keyfile: Vec::new(),
    };
    match chain::edit(&place, &Fake::default(), &wrong, b"second") {
        Err(Failure::Refused(refusal)) => assert_eq!(refusal.code, "authentication"),
        other => panic!("{:?}", other.map(|saved| saved.accepted)),
    }
    unchanged();
}

#[test]
fn nothing_is_set_up_for_a_refused_file() {
    let scratch = Scratch::new();
    let place = scratch.place();
    fs::write(&place.file, b"not a database").unwrap();
    match chain::init(&place, &Fake::default(), &key()) {
        Err(Failure::Refused(refusal)) => assert_eq!(refusal.code, "signature"),
        other => panic!("{other:?}"),
    }
    assert!(!place.state.exists());
    scratch.assert_blocked(&[Block::NotSetUp]);
}

#[test]
fn an_external_edit_blocks_until_the_owner_accepts_a_version() {
    let scratch = Scratch::adopted();
    scratch.edit("second").unwrap();
    foreign_rename(&scratch.place().file);
    scratch.assert_blocked(&[Block::ExternalChange]);
    // The owner looks at the difference and takes the foreign version.
    let place = scratch.place();
    assert_eq!(
        chain::compare(&place, &Fake::default(), &key(), "accepted", "live").unwrap(),
        compared(
            &edited("second"),
            &foreign(),
            &[(&foreign(), "readable")],
            &[DIFFERENCE]
        )
    );
    // The decision names the fingerprint that the comparison printed.
    let accepted = scratch.decide(&decision(&foreign(), None)).unwrap();
    assert_eq!(
        (accepted.revision, accepted.digest),
        (3, digest(&foreign()))
    );
    assert!(scratch.kept(&foreign()) && scratch.kept(&edited("second")));
    // Decided about: it waits no longer.
    assert_eq!(scratch.shown(), []);
    scratch.assert_ready();
}

#[test]
fn an_external_edit_can_be_undone_by_the_owner() {
    let scratch = Scratch::adopted();
    foreign_rename(&scratch.place().file);
    scratch.assert_blocked(&[Block::ExternalChange]);
    let accepted = scratch
        .decide(&decision(&first(), holding(&foreign())))
        .unwrap();
    // Nothing new was accepted: the same revision is in place again.
    assert_eq!((accepted.revision, accepted.digest), (1, digest(&first())));
    assert_eq!(scratch.live().unwrap(), first());
    // The foreign version is kept all the same.
    assert!(scratch.kept(&foreign()));
    scratch.assert_ready();
}

#[test]
fn a_file_that_the_guard_refuses_is_not_accepted() {
    let scratch = Scratch::adopted();
    fs::write(scratch.place().file, b"not a database").unwrap();
    assert_eq!(
        refusal(scratch.reconcile(b"not a database")).code,
        "signature"
    );
    scratch.assert_blocked(&[Block::ExternalChange]);
}

#[test]
fn a_known_old_version_blocks_under_its_revision() {
    let scratch = Scratch::adopted();
    scratch.edit("second").unwrap();
    scratch.edit("third").unwrap();
    for (bytes, revision) in [(first(), 1), (edited("second"), 2)] {
        fs::write(scratch.place().file, &bytes).unwrap();
        scratch.assert_blocked(&[Block::OldVersion(revision)]);
    }
    // Going back is the owner's decision and gives a new revision.
    let accepted = scratch.decide(&decision(&edited("second"), None)).unwrap();
    assert_eq!(
        (accepted.revision, accepted.digest),
        (4, digest(&edited("second")))
    );
    assert_eq!(scratch.blocks(), []);
    // What was replaced is an old version from now on.
    fs::write(
        scratch.place().file,
        [&edited("second")[..], b"third\n"].concat(),
    )
    .unwrap();
    scratch.assert_blocked(&[Block::OldVersion(3)]);
}

#[test]
fn a_removed_file_blocks_and_is_not_brought_back_unasked() {
    let scratch = Scratch::adopted();
    scratch.edit("second").unwrap();
    fs::remove_file(scratch.place().file).unwrap();
    scratch.assert_blocked(&[Block::FileMissing]);
    assert_eq!(scratch.live(), None);
    // A decision that does not say that the file is gone is for another file.
    assert_changed(scratch.decide(&decision(&edited("second"), None)), None);
    assert_eq!(scratch.live(), None);
    let accepted = scratch
        .decide(&decision(&edited("second"), Some(Disk::Missing)))
        .unwrap();
    assert_eq!(accepted.revision, 2);
    assert_eq!(scratch.live().unwrap(), edited("second"));
    scratch.assert_ready();
}

#[test]
fn a_missing_registry_blocks_until_the_owner_asks_for_a_new_one() {
    let scratch = Scratch::adopted();
    scratch.edit("second").unwrap();
    let place = scratch.place();
    fs::remove_file(place.state.join("registry.sqlite")).unwrap();
    scratch.assert_blocked(&[Block::RegistryMissing]);
    let mut anew = decision(&edited("second"), None);
    match scratch.decide(&anew) {
        Err(Failure::Blocked(blocks)) => assert_eq!(blocks, [Block::RegistryMissing]),
        other => panic!("{other:?}"),
    }
    anew.new_registry = true;
    let accepted = scratch.decide(&anew).unwrap();
    // The numbering starts again. The copies of earlier versions stay.
    assert_eq!(
        (accepted.revision, accepted.digest),
        (1, digest(&edited("second")))
    );
    assert!(scratch.kept(&first()));
    scratch.assert_ready();
}

#[test]
fn a_damaged_registry_blocks_and_is_not_replaced() {
    let scratch = Scratch::adopted();
    let place = scratch.place();
    let registry = place.state.join("registry.sqlite");
    let mut bytes = fs::read(&registry).unwrap();
    // The fingerprint inside the only row.
    let at = bytes
        .windows(32)
        .rposition(|window| window == digest(&first()))
        .unwrap();
    bytes[at] ^= 1;
    fs::write(&registry, &bytes).unwrap();
    let blocks = scratch.blocks();
    assert!(matches!(&blocks[..], [Block::Registry(_)]), "{blocks:?}");
    scratch.assert_blocked(&blocks);
    let mut anew = decision(&first(), None);
    anew.new_registry = true;
    match scratch.decide(&anew) {
        Err(Failure::Blocked(stops)) => assert_eq!(stops, blocks),
        other => panic!("{other:?}"),
    }
    assert_eq!(fs::read(&registry).unwrap(), bytes);
    // Only the owner removes it. Then the missing registry is the block.
    fs::remove_file(&registry).unwrap();
    scratch.assert_blocked(&[Block::RegistryMissing]);
}

#[test]
fn a_second_process_is_refused() {
    let scratch = Scratch::adopted();
    let held = chain::open(&scratch.place()).unwrap();
    match scratch.edit("second") {
        Err(Failure::Blocked(blocks)) => assert_eq!(blocks, [Block::Busy]),
        other => panic!("{:?}", other.map(|saved| saved.accepted)),
    }
    assert_eq!(
        chain::status(&scratch.place()).1,
        ["state blocked", "blocked busy"]
    );
    drop(held);
    scratch.assert_ready();
}

#[test]
fn another_state_directory_is_refused() {
    let scratch = Scratch::adopted();
    let place = scratch.place();
    let other = Place {
        file: place.file.with_file_name("other.kdbx"),
        state: place.state,
    };
    fs::write(&other.file, first()).unwrap();
    let blocks = match chain::open(&other) {
        Err(block) => vec![block],
        Ok(_) => panic!("opened"),
    };
    assert!(
        matches!(&blocks[..], [Block::Store(reason)] if reason == "WrongTarget"),
        "{blocks:?}"
    );
}

#[test]
fn independent_edits_keep_every_version() {
    let scratch = Scratch::adopted();
    let place = scratch.place();
    let guard = Fake::default();
    let file = place.file.clone();
    // Another writer saves while the guard still works on our edit.
    *guard.meanwhile.borrow_mut() = Some(Box::new(move || foreign_rename(&file)));
    let found = conflict(chain::edit(&place, &guard, &key(), b"second"));
    assert_eq!(
        (found.base, found.ours, &found.theirs[..]),
        (
            digest(&first()),
            digest(&edited("second")),
            &[digest(&foreign())][..]
        )
    );
    // Theirs is in place, ours was not written over it, nothing was accepted.
    assert_eq!(scratch.live().unwrap(), foreign());
    assert!(scratch.kept(&first()) && scratch.kept(&edited("second")) && scratch.kept(&foreign()));
    scratch.assert_blocked(&[Block::ExternalChange, Block::Conflict(found.clone())]);
    assert_eq!(chain::status(&place).1[1], "revision 1");

    // The owner compares and takes our version. Theirs stays as a copy.
    let ours = hex(&found.ours);
    assert_eq!(
        chain::compare(&place, &Fake::default(), &key(), &ours[..16], "live").unwrap(),
        compared(&edited("second"), &foreign(), &[], &[DIFFERENCE])
    );
    let accepted = scratch
        .decide(&decision(&edited("second"), holding(&foreign())))
        .unwrap();
    assert_eq!((accepted.revision, accepted.digest), (2, found.ours));
    assert_eq!(scratch.live().unwrap(), edited("second"));
    assert!(scratch.kept(&foreign()));
    scratch.assert_ready();
}

#[test]
fn a_writer_that_wins_the_race_is_kept_too() {
    let scratch = Scratch::adopted();
    let file = scratch.place().file;
    // Between the store's comparison and its exchange.
    let mut once = Some(move || foreign_rename(&file));
    HOOK.set(Some(Box::new(move |step| {
        if step == "compared"
            && let Some(action) = once.take()
        {
            action();
        }
    })));
    let found = conflict(scratch.edit("second"));
    HOOK.take();
    assert_eq!(found.theirs, [digest(&foreign())]);
    // Ours is in place, theirs was displaced. Neither is accepted.
    assert_eq!(scratch.live().unwrap(), edited("second"));
    assert!(scratch.kept(&first()) && scratch.kept(&edited("second")) && scratch.kept(&foreign()));
    scratch.assert_blocked(&[Block::ExternalChange, Block::Conflict(found.clone())]);
    // The owner takes theirs.
    let accepted = scratch
        .decide(&decision(&foreign(), holding(&edited("second"))))
        .unwrap();
    assert_eq!(
        (accepted.revision, accepted.digest),
        (2, digest(&foreign()))
    );
    assert_eq!(scratch.live().unwrap(), foreign());
    assert!(scratch.kept(&edited("second")));
    scratch.assert_ready();
}

#[test]
fn a_removal_against_a_change_is_left_to_the_owner() {
    let scratch = Scratch::adopted();
    let place = scratch.place();
    let guard = Fake::default();
    let file = place.file.clone();
    *guard.meanwhile.borrow_mut() = Some(Box::new(move || fs::remove_file(&file).unwrap()));
    let found = conflict(chain::edit(&place, &guard, &key(), b"second"));
    assert_eq!(
        (found.base, found.ours, &found.theirs[..]),
        (digest(&first()), digest(&edited("second")), &[][..])
    );
    // Neither side wins by itself: the file stays away and the change stays kept.
    for _ in 0..2 {
        scratch.assert_blocked(&[Block::FileMissing, Block::Conflict(found.clone())]);
        assert_eq!(scratch.live(), None);
        assert!(scratch.kept(&first()) && scratch.kept(&edited("second")));
    }
    assert_eq!(chain::status(&place).1[1], "revision 1");
    // The owner decides for the change.
    let accepted = scratch
        .decide(&decision(&edited("second"), Some(Disk::Missing)))
        .unwrap();
    assert_eq!((accepted.revision, accepted.digest), (2, found.ours));
    assert_eq!(scratch.live().unwrap(), edited("second"));
    scratch.assert_ready();
}

#[test]
fn a_removal_can_stand() {
    let scratch = Scratch::adopted();
    let guard = Fake::default();
    let file = scratch.place().file;
    *guard.meanwhile.borrow_mut() = Some(Box::new(move || fs::remove_file(&file).unwrap()));
    let found = conflict(chain::edit(&scratch.place(), &guard, &key(), b"second"));
    // Deciding for the removal means leaving it so. Nothing forces a file back.
    scratch.assert_blocked(&[Block::FileMissing, Block::Conflict(found)]);
    assert_eq!(scratch.live(), None);
}

#[test]
fn a_conflict_copy_blocks_and_is_never_touched() {
    let scratch = Scratch::adopted();
    let place = scratch.place();
    for name in [
        "vault (conflicted copy 2026-12-29).kdbx",
        "vault.sync-conflict-20261229-ABCDEFG.kdbx",
        "Vault 2.KDBX",
    ] {
        let copy = place.file.with_file_name(name);
        fs::write(&copy, foreign()).unwrap();
        scratch.assert_blocked(&[Block::ConflictCopy(name.into())]);
        // Even the owner's decision waits until the copy is out of the way.
        match scratch.reconcile(&first()) {
            Err(Failure::Blocked(blocks)) => assert_eq!(blocks, [Block::ConflictCopy(name.into())]),
            other => panic!("{other:?}"),
        }
        // Comparing with it is what the block is for.
        let other = format!("@{}", copy.display());
        assert_eq!(
            chain::compare(&place, &Fake::default(), &key(), "live", &other).unwrap(),
            compared(
                &first(),
                &foreign(),
                &[(&foreign(), "readable")],
                &[DIFFERENCE]
            )
        );
        assert_eq!(fs::read(&copy).unwrap(), foreign());
        assert_eq!(scratch.live().unwrap(), first());
        fs::remove_file(copy).unwrap();
    }
    // Other databases in the directory are not ours to judge.
    fs::write(place.file.with_file_name("other.kdbx"), foreign()).unwrap();
    fs::write(place.file.with_file_name("vault.txt"), b"synthetic").unwrap();
    scratch.assert_ready();
}

#[test]
fn a_conflict_copy_stops_the_setup() {
    let scratch = Scratch::new();
    let place = scratch.place();
    fs::write(place.file.with_file_name("vault (1).kdbx"), foreign()).unwrap();
    match chain::init(&place, &Fake::default(), &key()) {
        Err(Failure::Blocked(blocks)) => {
            assert_eq!(blocks, [Block::ConflictCopy("vault (1).kdbx".into())])
        }
        other => panic!("{other:?}"),
    }
    assert!(!place.state.exists());
}

// A decision counts for the exact version that the owner saw.

#[test]
fn a_decision_for_a_version_that_the_file_no_longer_holds_accepts_nothing() {
    let scratch = Scratch::adopted();
    let place = scratch.place();
    foreign_rename(&place.file);
    // The owner compares. The foreign version is kept before it is shown.
    assert_eq!(
        chain::compare(&place, &Fake::default(), &key(), "accepted", "live").unwrap(),
        compared(
            &first(),
            &foreign(),
            &[(&foreign(), "readable")],
            &[DIFFERENCE]
        )
    );
    assert_eq!(
        scratch.shown(),
        [(digest(&foreign()), "readable".to_owned())]
    );
    // Another writer delivers one more version before the owner decides.
    fs::write(&place.file, later()).unwrap();
    let before = scratch.everything();
    assert_changed(scratch.decide(&decision(&foreign(), None)), Some(&later()));
    // Nothing was accepted and nothing was written. The block stays.
    assert_eq!(scratch.everything(), before);
    assert_eq!(scratch.accepted(), Some((1, digest(&first()))));
    scratch.assert_blocked(&[Block::ExternalChange]);
    assert_eq!(scratch.live().unwrap(), later());
    // The decision for the compared version is still possible. It names
    // what it puts aside, and that is kept.
    let accepted = scratch
        .decide(&decision(&foreign(), holding(&later())))
        .unwrap();
    assert_eq!(
        (accepted.revision, accepted.digest),
        (2, digest(&foreign()))
    );
    assert_eq!(scratch.live().unwrap(), foreign());
    assert!(scratch.kept(&later()) && scratch.kept(&first()));
    assert_eq!(scratch.shown(), []);
    scratch.assert_ready();
}

/// Another writer replaces the file, then the decision arrives. It must
/// change nothing, and the file must stay what the other writer made it.
fn assert_stale(name: &str, scratch: &Scratch, decision: &Decision) {
    fs::write(scratch.place().file, later()).unwrap();
    let before = scratch.everything();
    let refusal = refusal(scratch.decide(decision));
    assert_eq!(refusal.code, "file-changed", "{name}");
    assert_eq!(
        refusal.lines[1],
        format!("file {}", hex(&digest(&later()))),
        "{name}"
    );
    assert_eq!(scratch.everything(), before, "{name}");
    let (ready, lines) = chain::status(&scratch.place());
    assert!(!ready && lines[0] == "state blocked", "{name}: {lines:?}");
}

#[test]
fn every_way_out_of_a_block_is_refused_for_a_file_that_the_owner_did_not_see() {
    // Put the accepted version back over a foreign one.
    let scratch = prepared("undo-theirs");
    assert_stale(
        "put back",
        &scratch,
        &decision(&first(), holding(&foreign())),
    );
    assert_eq!(scratch.blocks(), [Block::ExternalChange]);

    // Take a foreign version that was in place.
    let scratch = prepared("take-theirs");
    assert_stale("take", &scratch, &decision(&foreign(), None));

    // Take an old version that came back.
    let scratch = Scratch::adopted();
    scratch.edit("second").unwrap();
    fs::write(scratch.place().file, first()).unwrap();
    assert_eq!(scratch.blocks(), [Block::OldVersion(1)]);
    assert_stale("old version", &scratch, &decision(&first(), None));

    // Bring a removed file back, and a file is there again.
    let scratch = prepared("restore");
    assert_stale(
        "restore",
        &scratch,
        &decision(&first(), Some(Disk::Missing)),
    );
    assert_eq!(scratch.blocks(), [Block::ExternalChange]);

    // A new registry for the file as it was.
    let scratch = prepared("new-registry");
    let anew = Decision {
        new_registry: true,
        ..decision(&first(), None)
    };
    assert_stale("new registry", &scratch, &anew);
    assert!(!scratch.place().state.join("registry.sqlite").exists());
    assert_eq!(scratch.blocks(), [Block::RegistryMissing]);

    // After a conflict: theirs in place, or ours over theirs.
    let scratch = prepared("take-conflict");
    let open = scratch.blocks();
    assert!(
        matches!(&open[..], [Block::ExternalChange, Block::Conflict(_)]),
        "{open:?}"
    );
    assert_stale("theirs", &scratch, &decision(&foreign(), None));
    assert_stale(
        "ours",
        &scratch,
        &decision(&edited("second"), holding(&foreign())),
    );
    // The record of the conflict is still open.
    assert_eq!(scratch.blocks(), open);

    // A conflict copy that was compared and then moved away.
    let scratch = Scratch::adopted();
    let place = scratch.place();
    let copy = place.file.with_file_name("vault (1).kdbx");
    fs::write(&copy, foreign()).unwrap();
    let other = format!("@{}", copy.display());
    chain::compare(&place, &Fake::default(), &key(), "live", &other).unwrap();
    fs::remove_file(&copy).unwrap();
    assert_stale(
        "conflict copy",
        &scratch,
        &decision(&foreign(), holding(&first())),
    );
    // The compared content is kept, though its file is gone: the decision
    // for it works once it names the file as it is.
    let accepted = scratch
        .decide(&decision(&foreign(), holding(&later())))
        .unwrap();
    assert_eq!(accepted.digest, digest(&foreign()));
    assert_eq!(scratch.live().unwrap(), foreign());
    assert!(scratch.kept(&later()));
    scratch.assert_ready();

    // The file is not what the owner believes it to be, in every direction.
    let scratch = prepared("take-theirs");
    let before = scratch.everything();
    for (wrong, file) in [
        (decision(&foreign(), holding(&first())), Some(foreign())),
        (decision(&first(), None), Some(foreign())),
        (decision(&first(), Some(Disk::Missing)), Some(foreign())),
        (decision(&first(), holding(&later())), Some(foreign())),
    ] {
        assert_changed(scratch.decide(&wrong), file.as_deref());
        assert_eq!(scratch.everything(), before);
    }
    fs::remove_file(scratch.place().file).unwrap();
    assert_changed(
        scratch.decide(&decision(&first(), holding(&foreign()))),
        None,
    );
    assert_eq!(scratch.live(), None);
    // A version that nothing holds cannot be decided for.
    assert_eq!(
        refusal(scratch.decide(&decision(&later(), Some(Disk::Missing)))).code,
        "unknown-version"
    );
}

/// Another writer replaces the file while a decision is carried out, once at
/// every step. Up to the last look nothing is accepted. After it the decision
/// is recorded for the version it names, the command fails all the same and
/// the file is blocked as a new external change. The other writer's version
/// is never lost.
#[test]
fn a_file_replaced_during_a_decision_is_not_accepted_and_not_lost() {
    let mut table = Vec::new();
    for mode in [
        "take-theirs",
        "take-conflict",
        "undo-theirs",
        "restore",
        "new-registry",
    ] {
        let steps = steps(mode);
        let last = steps
            .iter()
            .position(|step| step == "chain-placed")
            .unwrap();
        for (index, step) in steps.iter().enumerate() {
            let scratch = prepared(mode);
            let before = scratch.accepted();
            let file = scratch.place().file;
            let mut count = 0;
            HOOK.set(Some(Box::new(move |_| {
                count += 1;
                if count == index + 1 {
                    let draft = file.with_file_name("later-draft");
                    fs::write(&draft, later()).unwrap();
                    fs::rename(draft, &file).unwrap();
                }
            })));
            let result = attempt(mode, &scratch);
            HOOK.take();
            let at = format!("{mode} {step}");
            assert!(
                scratch.live() == Some(later()) || scratch.kept(&later()),
                "{at}"
            );
            let blocks = scratch.blocks();
            assert!(!blocks.is_empty(), "{at}");
            if index <= last {
                match result {
                    Err(Failure::Refused(refusal)) => {
                        assert_eq!(refusal.code, "file-changed", "{at}")
                    }
                    Err(Failure::Save(StoreError::Conflict(_))) => (),
                    other => panic!("{at}: {other:?}"),
                }
                assert_eq!(scratch.accepted(), before, "{at}");
            } else {
                // Recorded for the version that the decision names, and
                // said so with a failure: the file is blocked again.
                let refusal = refusal(result);
                assert_eq!(refusal.code, "file-changed-after", "{at}");
                assert_eq!(
                    refusal.lines[2],
                    format!("file {}", hex(&digest(&later()))),
                    "{at}"
                );
                assert_eq!(scratch.live().unwrap(), later(), "{at}");
                assert_eq!(blocks, [Block::ExternalChange], "{at}");
                let named = if mode.starts_with("take") {
                    foreign()
                } else {
                    first()
                };
                assert_eq!(
                    scratch.accepted().map(|(_, id)| id),
                    Some(digest(&named)),
                    "{at}"
                );
            }
            // No draft of a restore is left next to the file.
            let names: Vec<_> = fs::read_dir(scratch.place().file.parent().unwrap())
                .unwrap()
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .filter(|name| name.contains("restore"))
                .collect();
            assert_eq!(names, [""; 0], "{at}");
            // The owner looks again, decides, and it is usable.
            let again = Decision {
                new_registry: true,
                ..scratch.seen(&first())
            };
            scratch
                .decide(&again)
                .unwrap_or_else(|failure| panic!("{at}: {failure:?}"));
            assert!(scratch.kept(&later()) || index > last, "{at}");
            scratch.assert_ready();
        }
        table.push(format!(
            "| {mode} | {} | {} | {} |",
            steps.len(),
            last + 1,
            steps.len() - last - 1
        ));
    }
    report(&format!(
        "file replaced at each step of a decision\n\
         | decision | steps | nothing accepted | recorded, then blocked again |\n|---|---|---|---|\n{}",
        table.join("\n")
    ));
}

#[test]
fn a_foreign_version_is_kept_before_it_is_shown() {
    let scratch = Scratch::adopted();
    let place = scratch.place();
    foreign_rename(&place.file);
    assert_eq!(scratch.shown(), []);
    // When the guard is asked, the copy is there. Then the file is replaced.
    let guard = Fake::default();
    let kept = std::rc::Rc::new(Cell::new(false));
    let (seen, copy, file) = (
        kept.clone(),
        scratch.waiting(&foreign()),
        place.file.clone(),
    );
    *guard.asked.borrow_mut() = Some(Box::new(move || {
        seen.set(fs::read(&copy).unwrap() == foreign());
        fs::write(&file, later()).unwrap();
    }));
    assert_eq!(
        chain::compare(&place, &guard, &key(), "accepted", "live").unwrap(),
        compared(
            &first(),
            &foreign(),
            &[(&foreign(), "readable")],
            &[DIFFERENCE]
        )
    );
    assert!(kept.get());
    // What was shown can be compared again and decided for, though the file
    // holds another version by now.
    let shown = hex(&digest(&foreign()));
    assert_eq!(
        chain::compare(&place, &Fake::default(), &key(), &shown[..12], "live").unwrap(),
        compared(
            &foreign(),
            &later(),
            &[(&foreign(), "readable"), (&later(), "readable")],
            &[DIFFERENCE]
        )
    );
    let lines = chain::status(&place).1;
    for bytes in [foreign(), later()] {
        let line = format!("shown {} readable", hex(&digest(&bytes)));
        assert!(lines.contains(&line), "{lines:?}");
    }
    scratch
        .decide(&decision(&foreign(), holding(&later())))
        .unwrap();
    // Both were decided about: the store holds them and none waits.
    assert!(scratch.kept(&foreign()) && scratch.kept(&later()));
    assert_eq!(scratch.shown(), []);
    scratch.assert_ready();
}

#[test]
fn a_version_that_the_guard_cannot_read_is_kept_as_bytes_and_named_so() {
    let scratch = Scratch::adopted();
    let place = scratch.place();
    let unreadable = b"not a database".to_vec();
    fs::write(&place.file, &unreadable).unwrap();
    let refused = refusal(chain::compare(
        &place,
        &Fake::default(),
        &key(),
        "accepted",
        "live",
    ));
    assert_eq!(refused.code, "signature");
    assert_eq!(
        refused.lines,
        compared(
            &first(),
            &unreadable,
            &[(&unreadable, "unreadable signature")],
            &[]
        )
    );
    assert_eq!(fs::read(scratch.waiting(&unreadable)).unwrap(), unreadable);
    let line = format!("shown {} unreadable signature", hex(&digest(&unreadable)));
    assert!(chain::status(&place).1.contains(&line));
    // It cannot become the database, and it is put aside only by a decision
    // that names it. Then the store keeps it.
    assert_eq!(
        refusal(scratch.decide(&decision(&unreadable, None))).code,
        "signature"
    );
    scratch
        .decide(&decision(&first(), holding(&unreadable)))
        .unwrap();
    assert!(scratch.kept(&unreadable));
    assert_eq!(scratch.shown(), []);

    // A wrong password reads nothing either. The note says why, and the
    // next comparison corrects it.
    foreign_rename(&place.file);
    let wrong = Key {
        password: b"synthetic-other".to_vec(),
        keyfile: Vec::new(),
    };
    let refused = refusal(chain::compare(
        &place,
        &Fake::default(),
        &wrong,
        "accepted",
        "live",
    ));
    assert_eq!(refused.code, "authentication");
    assert_eq!(
        scratch.shown(),
        [(digest(&foreign()), "unreadable authentication".to_owned())]
    );
    chain::compare(&place, &Fake::default(), &key(), "accepted", "live").unwrap();
    assert_eq!(
        scratch.shown(),
        [(digest(&foreign()), "readable".to_owned())]
    );
}

#[test]
fn the_versions_that_wait_are_limited_and_only_the_owner_drops_one() {
    let scratch = Scratch::adopted();
    let place = scratch.place();
    let version = |number: usize| content(&format!("foreign {number}"));
    let show = || chain::compare(&place, &Fake::default(), &key(), "accepted", "live");
    for number in 0..chain::SHOWN {
        fs::write(&place.file, version(number)).unwrap();
        show().unwrap();
    }
    assert_eq!(scratch.shown().len(), chain::SHOWN);
    // One more is not shown, and no other is removed to make room for it.
    fs::write(&place.file, version(chain::SHOWN)).unwrap();
    let before = scratch.everything();
    let refused = refusal(show());
    assert_eq!(refused.code, "shown-limit");
    assert_eq!(refused.lines.len(), chain::SHOWN + 2, "{refused:?}");
    assert!(
        refused.lines[..chain::SHOWN]
            .iter()
            .all(|line| line.starts_with("shown ") && line.ends_with(" readable")),
        "{refused:?}"
    );
    assert!(
        refused.lines[chain::SHOWN + 1].starts_with("next: "),
        "{refused:?}"
    );
    assert_eq!(scratch.everything(), before);
    // What is kept already can still be compared.
    let oldest = hex(&digest(&version(0)));
    chain::compare(&place, &Fake::default(), &key(), &oldest[..12], "accepted").unwrap();

    // Only a version that waits can be dropped, and only by its fingerprint.
    for other in [first(), later()] {
        assert_eq!(
            refusal(chain::forget(&place, &digest(&other))).code,
            "not-shown"
        );
    }
    assert!(scratch.kept(&first()));
    assert_eq!(
        chain::forget(&place, &digest(&version(0))).unwrap(),
        [format!("forgotten {oldest}")]
    );
    assert!(!scratch.waiting(&version(0)).exists());
    assert_eq!(scratch.shown().len(), chain::SHOWN - 1);
    show().unwrap();
    assert_eq!(scratch.shown().len(), chain::SHOWN);

    // A decision takes the version that it names out of the waiting ones.
    // The others were not decided about and stay.
    scratch
        .decide(&decision(&version(chain::SHOWN), None))
        .unwrap();
    let waiting: Vec<_> = scratch.shown().into_iter().map(|(id, _)| id).collect();
    let mut expected: Vec<_> = (1..chain::SHOWN)
        .map(|number| digest(&version(number)))
        .collect();
    expected.sort_unstable();
    assert_eq!(waiting, expected);
    for number in 1..chain::SHOWN {
        assert_eq!(
            fs::read(scratch.waiting(&version(number))).unwrap(),
            version(number)
        );
    }
    scratch.assert_ready();
}

#[test]
fn a_restore_drafts_under_a_name_of_its_own_file() {
    let scratch = prepared("restore");
    let place = scratch.place();
    // The draft of another database in the same directory.
    let other = place.file.with_file_name(".pv-other.kdbx.restore.tmp");
    fs::write(&other, b"synthetic other").unwrap();
    let names = std::rc::Rc::new(RefCell::new(Vec::new()));
    let (seen, directory) = (names.clone(), place.file.parent().unwrap().to_owned());
    HOOK.set(Some(Box::new(move |step| {
        if step == "chain-restore-drafted" {
            let mut found: Vec<_> = fs::read_dir(&directory)
                .unwrap()
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .collect();
            found.sort();
            *seen.borrow_mut() = found;
        }
    })));
    operation("restore", &scratch);
    HOOK.take();
    assert_eq!(
        *names.borrow(),
        [".pv-other.kdbx.restore.tmp", ".pv-vault.kdbx.restore.tmp"]
    );
    assert_eq!(fs::read(&other).unwrap(), b"synthetic other");
    assert_eq!(scratch.live().unwrap(), first());
}

// Kills at every step.

struct Running(Child, BufReader<std::process::ChildStdout>);

impl Running {
    fn new(mode: &str, scratch: &Scratch, step: usize) -> Self {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "tests::child", "--ignored", "--nocapture"])
            .env("CHAIN_CHILD", mode)
            .env("CHAIN_DIR", &scratch.0)
            .env("CHAIN_STEP", step.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let output = BufReader::new(child.stdout.take().unwrap());
        Self(child, output)
    }

    /// Wait for the next line that starts with `word`.
    fn wait(&mut self, word: &str) -> String {
        let mut line = String::new();
        while self.1.read_line(&mut line).unwrap() != 0 {
            if let Some(rest) = line.trim_end().strip_prefix(word) {
                return rest.trim().to_owned();
            }
            line.clear();
        }
        panic!("child ended before {word}");
    }

    /// SIGKILL or TerminateProcess.
    fn kill(mut self) {
        self.0.kill().unwrap();
        self.0.wait().unwrap();
    }
}

fn say(line: &str) {
    let mut output = io::stdout().lock();
    // One write per line, so that a kill never leaves half a line.
    output.write_all(format!("{line}\n").as_bytes()).unwrap();
    output.flush().unwrap();
}

/// The state before the operation that a mode interrupts.
fn prepared(mode: &str) -> Scratch {
    match mode {
        "setup" => Scratch::new(),
        "edit" => Scratch::adopted(),
        "take-theirs" | "undo-theirs" | "show-theirs" => {
            let scratch = Scratch::adopted();
            foreign_rename(&scratch.place().file);
            scratch
        }
        "new-registry" => {
            let scratch = Scratch::adopted();
            fs::remove_file(scratch.place().state.join("registry.sqlite")).unwrap();
            scratch
        }
        "take-conflict" => {
            let scratch = Scratch::adopted();
            let (guard, file) = (Fake::default(), scratch.place().file);
            *guard.meanwhile.borrow_mut() = Some(Box::new(move || foreign_rename(&file)));
            conflict(chain::edit(&scratch.place(), &guard, &key(), b"second"));
            scratch
        }
        "restore" => {
            let scratch = Scratch::adopted();
            fs::remove_file(scratch.place().file).unwrap();
            scratch
        }
        _ => panic!("unknown mode"),
    }
}

/// The operation of a mode on the state that `prepared` made. The decisions
/// are written out for that state: the owner has seen it.
fn attempt(mode: &str, scratch: &Scratch) -> chain::Result<()> {
    let (place, guard, key) = (scratch.place(), Fake::default(), key());
    let decide = |decision: Decision| chain::reconcile(&place, &guard, &key, &decision).map(|_| ());
    match mode {
        "setup" => chain::init(&place, &guard, &key).map(|_| ()),
        "edit" => chain::edit(&place, &guard, &key, b"second").map(|_| ()),
        "show-theirs" => chain::compare(&place, &guard, &key, "accepted", "live").map(|_| ()),
        "take-theirs" | "take-conflict" => decide(decision(&foreign(), None)),
        "undo-theirs" => decide(decision(&first(), holding(&foreign()))),
        "restore" => decide(decision(&first(), Some(Disk::Missing))),
        "new-registry" => decide(Decision {
            new_registry: true,
            ..decision(&first(), None)
        }),
        _ => panic!("unknown mode"),
    }
}

fn operation(mode: &str, scratch: &Scratch) {
    attempt(mode, scratch).unwrap();
}

/// Not a test. Other tests run it as a separate process to kill.
#[test]
#[ignore = "helper process"]
fn child() {
    let Ok(mode) = std::env::var("CHAIN_CHILD") else {
        return;
    };
    // Libtest prints the test name without a line end.
    say("");
    let scratch =
        std::mem::ManuallyDrop::new(Scratch(std::env::var_os("CHAIN_DIR").unwrap().into()));
    let last: usize = std::env::var("CHAIN_STEP").unwrap().parse().unwrap();
    let mut count = 0;
    HOOK.set(Some(Box::new(move |step| {
        count += 1;
        if count == last {
            say(&format!("AT {step}"));
            loop {
                std::thread::park();
            }
        }
    })));
    operation(&mode, &scratch);
}

/// The steps of the store, the registry and the chain in one operation.
fn steps(mode: &str) -> Vec<String> {
    let scratch = prepared(mode);
    let (sender, receiver) = std::sync::mpsc::channel();
    HOOK.set(Some(Box::new(move |step| {
        sender.send(step.to_owned()).unwrap()
    })));
    operation(mode, &scratch);
    HOOK.take();
    receiver.try_iter().collect()
}

/// The owner's decision after a kill.
#[derive(Clone, Copy)]
enum Way {
    /// What the file holds is the database.
    Keep,
    /// The first content is the database, whatever the file holds.
    Back,
}

/// Kill one process per step. After each kill the state must be usable or
/// blocked for one of the `allowed` reasons, the registry must be whole, the
/// accepted revision must have its verified copy, and the owner's decision
/// `way` must make it usable again.
fn kill_at_each_step(mode: &str, contents: &[Vec<u8>], allowed: &[Block], way: Way) {
    let steps = steps(mode);
    assert!(
        steps.iter().any(|step| step.starts_with("chain-")),
        "{steps:?}"
    );
    let rows = Mutex::new(Vec::new());
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some(step) = steps.get(index) else { break };
                    let scratch = prepared(mode);
                    let mut running = Running::new(mode, &scratch, index + 1);
                    assert_eq!(&running.wait("AT"), step);
                    running.kill();

                    // Opening finishes or undoes what the store had begun. On
                    // Windows the file has no name for a moment in between.
                    let blocks = scratch.blocks();
                    // Whole content or none: never a torn file.
                    let live = scratch.live();
                    assert!(
                        live.as_ref().is_none_or(|bytes| contents.contains(bytes)),
                        "{step}"
                    );
                    assert!(
                        blocks.iter().all(|block| allowed.contains(block)),
                        "{step}: {blocks:?}"
                    );
                    let place = scratch.place();
                    let mut accepted = "-".to_owned();
                    if blocks != [Block::NotSetUp] {
                        let store = chain::open(&place).unwrap();
                        let found = chain::assess(&place, &store);
                        if let Some(row) = &found.accepted {
                            // The accepted revision has its verified copy.
                            let copy = store
                                .copy(&row.digest)
                                .unwrap_or_else(|error| panic!("{step}: {error}"));
                            assert!(contents.contains(&copy.bytes().to_vec()), "{step}");
                            accepted = row.revision.to_string();
                            if blocks.is_empty() {
                                assert_eq!(copy.bytes(), &live.clone().unwrap()[..], "{step}");
                            }
                        }
                    }
                    let state = if blocks.is_empty() {
                        "ready".to_owned()
                    } else {
                        blocks
                            .iter()
                            .map(|block| block.to_string())
                            .collect::<Vec<_>>()
                            .join(", ")
                    };

                    // The way out is always the same decision of the owner.
                    let repair = if blocks == [Block::NotSetUp] {
                        chain::init(&place, &Fake::default(), &key()).unwrap();
                        "setup"
                    } else if blocks.is_empty() {
                        "-"
                    } else {
                        // The owner looks at the state after the kill and
                        // names what is there.
                        let version = match way {
                            Way::Keep => live.clone().unwrap(),
                            Way::Back => first(),
                        };
                        let decision = Decision {
                            new_registry: true,
                            ..scratch.seen(&version)
                        };
                        scratch
                            .decide(&decision)
                            .unwrap_or_else(|failure| panic!("{step}: {failure:?}"));
                        "reconcile"
                    };
                    scratch.assert_ready();
                    let file = match &live {
                        None => "missing",
                        Some(bytes) if *bytes == first() => "first",
                        Some(bytes) if *bytes == foreign() => "foreign",
                        Some(_) => "second",
                    };
                    let row = format!(
                        "| {} {step} | {file} | {accepted} | {state} | {repair} |",
                        index + 1
                    );
                    rows.lock().unwrap().push((index, row));
                }
            });
        }
    });
    let mut rows = rows.into_inner().unwrap();
    assert_eq!(rows.len(), steps.len());
    rows.sort();
    let lines: Vec<_> = rows.into_iter().map(|(_, line)| line).collect();
    report(&format!(
        "{mode}: killed at each of {} steps\n\
         | step | file | accepted revision | state | way out |\n|---|---|---|---|---|\n{}",
        lines.len(),
        lines.join("\n")
    ));
}

#[test]
fn a_kill_during_an_edit_leaves_it_usable_or_blocked() {
    kill_at_each_step(
        "edit",
        &[first(), edited("second")],
        &[Block::ExternalChange],
        Way::Keep,
    );
}

#[test]
fn a_kill_during_the_setup_leaves_it_usable_or_blocked() {
    let allowed = [Block::NotSetUp, Block::RegistryMissing, Block::NotAccepted];
    kill_at_each_step("setup", &[first()], &allowed, Way::Keep);
}

#[test]
fn a_kill_while_accepting_a_foreign_version_leaves_it_usable_or_blocked() {
    kill_at_each_step(
        "take-theirs",
        &[first(), foreign()],
        &[Block::ExternalChange],
        Way::Keep,
    );
}

#[test]
fn a_kill_while_undoing_a_foreign_version_leaves_it_usable_or_blocked() {
    kill_at_each_step(
        "undo-theirs",
        &[first(), foreign()],
        &[Block::ExternalChange],
        Way::Back,
    );
}

#[test]
fn a_kill_while_restoring_a_removed_file_leaves_it_usable_or_blocked() {
    kill_at_each_step("restore", &[first()], &[Block::FileMissing], Way::Back);
}

#[test]
fn a_kill_while_a_foreign_version_is_kept_and_shown_leaves_it_blocked() {
    // Nothing but the waiting copy is written: the block stays as it was.
    kill_at_each_step(
        "show-theirs",
        &[first(), foreign()],
        &[Block::ExternalChange],
        Way::Back,
    );
}
