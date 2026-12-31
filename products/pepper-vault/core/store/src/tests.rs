//! The store with a stand-in codec and invented data, on real files.
//!
//! `system` sees every request to the system. So the tests list the steps of
//! an operation themselves and then kill the process, let another writer
//! replace the file or refuse the request at each of them. A kill is not a
//! power loss: the system survives and keeps its cached writes.
use crate::*;
use pepper_vault_codec::{Codec, Difference, Edit, Key, ReadOnly, Reason, Refusal, Secret, Uuid};
use standin::{ENTRY, Toy, base, set};
use std::collections::BTreeSet;
use std::fs;
use std::io::{self, BufRead, BufReader, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use system::{Reply, Request, hooked};

mod backups;
mod claims;
mod cleanup;
mod decisions;
mod faults;
mod interruptions;
mod probes;
mod races;
mod registry;
mod rights;
#[path = "../tests/standin/mod.rs"]
mod standin;
pub mod system;

const NOW: i64 = 1000;

fn key() -> Key {
    standin::key("synthetic passphrase")
}

fn new_key() -> Key {
    standin::key("another synthetic passphrase")
}

fn database(title: &str) -> Vec<u8> {
    locked(&key(), title)
}

fn locked(key: &Key, title: &str) -> Vec<u8> {
    base(key, "", &[("Title", title), ("Password", "one")])
}

/// The first version after a change of the phrase.
fn rekeyed() -> Vec<u8> {
    locked(&new_key(), "first")
}

fn first() -> Vec<u8> {
    database("first")
}

/// The first version after the edit of `save`.
fn second() -> Vec<u8> {
    let edits = [set(ENTRY, "two".into())];
    let prepared = prepare(&Toy::default(), &key(), &first(), &edits, NOW);
    prepared.unwrap_or_else(|e| panic!("{e}")).file().to_vec()
}

fn foreign() -> Vec<u8> {
    database("foreign")
}

/// What yet another writer delivers after the owner has looked.
fn later() -> Vec<u8> {
    database("later")
}

fn id(bytes: &[u8]) -> Digest {
    Digest::of(bytes)
}

fn accepted(revision: i64, bytes: &[u8]) -> Accepted {
    Accepted {
        revision,
        id: id(bytes),
    }
}

/// A decision for a file that holds the version itself.
fn take(version: &[u8]) -> Decision {
    Decision {
        accept: id(version),
        replacing: None,
        conflicts: Vec::new(),
        new_registry: false,
    }
}

fn put(version: &[u8], replacing: Disk) -> Decision {
    Decision {
        replacing: Some(replacing),
        ..take(version)
    }
}

fn holding(bytes: &[u8]) -> Disk {
    Disk::Version(id(bytes))
}

type Outcome = Result<Accepted, Error>;

struct Scratch {
    root: PathBuf,
    name: String,
}

impl Scratch {
    /// A directory with the first version in the file and no state yet.
    fn new() -> Self {
        Self::named("vault.kdbx")
    }

    fn named(name: &str) -> Self {
        system::watch_sqlite();
        let mut number = [0; 8];
        getrandom::fill(&mut number).unwrap();
        let number = u64::from_le_bytes(number);
        let root = std::env::temp_dir().join(format!("pv-store-{number:016x}"));
        fs::create_dir(&root).unwrap();
        fs::create_dir(root.join("shared")).unwrap();
        let name = name.to_owned();
        let scratch = Self { root, name };
        fs::write(scratch.file(), first()).unwrap();
        scratch
    }

    /// The same after the setup: revision 1 is accepted.
    fn adopted() -> Self {
        let scratch = Self::new();
        assert_eq!(scratch.set_up().unwrap(), accepted(1, &first()));
        scratch
    }

    fn file(&self) -> PathBuf {
        self.root.join("shared").join(&self.name)
    }

    fn state(&self) -> PathBuf {
        self.root.join("state")
    }

    fn registry(&self) -> PathBuf {
        self.state().join("registry.sqlite")
    }

    fn copy(&self, bytes: &[u8]) -> PathBuf {
        self.state().join(format!("copies/{}.kdbx", id(bytes)))
    }

    fn waiting(&self, bytes: &[u8]) -> PathBuf {
        self.state().join(format!("waiting/{}.kdbx", id(bytes)))
    }

    fn place(&self) -> Place {
        Place {
            file: self.file(),
            state: self.state(),
        }
    }

    /// Where the backups go. A backup that was killed leaves its files there.
    fn backups(&self) -> PathBuf {
        self.root.join("backups")
    }

    /// The one of the two keys that opens the file now.
    fn phrase(&self) -> Option<Phrase> {
        let live = self.live()?;
        let fits = |key: &Key| Toy::default().open(&live, key).is_ok();
        let new = fits(&new_key()).then_some(Phrase::New);
        new.or(fits(&key()).then_some(Phrase::Former))
    }

    fn key(&self) -> Key {
        match self.phrase() {
            Some(Phrase::New) => new_key(),
            _ => key(),
        }
    }

    fn set_up(&self) -> Outcome {
        Vault::set_up(self.place(), Toy::default(), &key()).map(|(_, opened)| opened.accepted)
    }

    fn try_open(&self) -> Result<Vault<Toy>, Error> {
        Vault::open(self.place(), Toy::default())
    }

    fn open(&self) -> Vault<Toy> {
        self.try_open().unwrap_or_else(|e| panic!("{e}"))
    }

    fn blocks(&self) -> Vec<Block> {
        match self.try_open() {
            Ok(mut vault) => vault.status().blocks,
            Err(Error::Blocked(blocks)) => blocks,
            Err(error) => panic!("{error}"),
        }
    }

    fn accepted(&self) -> Option<Accepted> {
        self.try_open().ok()?.status().accepted
    }

    fn save(&self, password: &str) -> Outcome {
        let mut vault = self.try_open()?;
        let key = self.key();
        let base = vault.read(&key)?.accepted;
        let edits = [set(ENTRY, password.into())];
        Ok(vault.save(&key, &base, &edits, NOW)?.accepted)
    }

    /// The owner looks at the conflicts and decides about all of them.
    fn decide(&self, decision: &Decision) -> Outcome {
        let mut vault = self.try_open()?;
        vault.status();
        let decision = Decision {
            conflicts: self.conflicts(),
            ..decision.clone()
        };
        Ok(vault.decide(&self.key(), &decision)?.accepted)
    }

    /// The recorded conflicts, read without the store.
    fn conflicts(&self) -> Vec<Conflict> {
        let mut found = Vec::new();
        for (path, bytes) in files_below(&self.state().join("store")) {
            let name = path.file_name().unwrap().to_str().unwrap();
            let Some(id) = name.strip_prefix("conflict-") else {
                continue;
            };
            if id.ends_with(".tmp") {
                continue;
            }
            let digests: Vec<_> = bytes.as_chunks().0.iter().copied().map(Digest).collect();
            found.push(Conflict {
                id: id.to_owned(),
                base: digests[0],
                ours: digests[1],
                theirs: digests[2..].to_vec(),
            });
        }
        found
    }

    fn live(&self) -> Option<Vec<u8>> {
        match fs::read(self.file()) {
            Ok(bytes) => Some(bytes),
            Err(error) if error.kind() == ErrorKind::NotFound => None,
            Err(error) => panic!("{error}"),
        }
    }

    /// Another program replaces the file by a rename, as most clients do.
    fn deliver(&self, bytes: &[u8]) {
        replace_by_rename(&self.file(), bytes);
    }

    /// Whole versions in the state directory.
    fn kept(&self) -> BTreeSet<Digest> {
        let mut found = BTreeSet::new();
        for directory in ["copies", "waiting"] {
            for (path, bytes) in files_below(&self.state().join(directory)) {
                if path.file_stem().unwrap().to_str() == Some(&id(&bytes).to_string()) {
                    found.insert(id(&bytes));
                }
            }
        }
        found
    }

    fn has(&self, bytes: &[u8]) -> bool {
        self.kept().contains(&id(bytes))
    }

    fn everything(&self) -> Vec<(PathBuf, Vec<u8>)> {
        files_below(&self.root)
    }

    fn assert_clean(&self, at: &str) {
        let mut all = self.everything();
        all.retain(|(path, _)| !path.starts_with(self.backups()));
        for (path, _) in all {
            let name = path.file_name().unwrap().to_str().unwrap();
            assert!(
                ![".pv-", "save-", "rest-"]
                    .iter()
                    .any(|start| name.starts_with(start))
                    && !name.ends_with(".tmp"),
                "{at}: left {name}"
            );
        }
    }

    /// Every use is refused with exactly these blocks, and nothing moves.
    fn assert_blocked(&self, expected: &[Block]) {
        assert_eq!(self.blocks(), expected);
        let before = self.everything();
        let mut vault = self.open();
        let edits = [set(ENTRY, "blocked".into())];
        let refusals = [
            vault.read(&key()).err(),
            vault
                .save(&key(), &accepted(1, &first()), &edits, NOW)
                .err(),
            vault.verify(&key()).err(),
        ];
        for refusal in refusals {
            match refusal {
                Some(Error::Blocked(blocks)) => assert_eq!(blocks, expected),
                other => panic!("{other:?}"),
            }
        }
        drop(vault);
        assert_eq!(self.everything(), before);
    }

    /// Usable: a change goes through and everything agrees.
    fn assert_ready(&self, at: &str) {
        assert_eq!(self.blocks(), [], "{at}");
        let before = self.live().unwrap();
        let saved = self.save("after").unwrap_or_else(|e| panic!("{at}: {e}"));
        let after = self.live().unwrap();
        assert_eq!(saved.id, id(&after), "{at}");
        assert!(self.has(&before) && self.has(&after), "{at}");
        let found = self.open().verify(&self.key());
        let found = found.unwrap_or_else(|e| panic!("{at}: {e}"));
        assert!(found.good.len() >= 2, "{at}");
        assert!(found.good.contains(&id(&before)), "{at}");
        // The operation that begins with a damaged copy.
        assert!(found.damaged.is_empty() || at.starts_with("mend the copy"));
        self.assert_clean(at);
    }

    /// The owner looks at what is there now and makes it usable: the version
    /// in the file is the database, or else the first one.
    fn settle(&self, at: &str) {
        let blocks = self.blocks();
        if blocks == [Block::NotSetUp] {
            self.set_up().unwrap_or_else(|e| panic!("{at}: {e}"));
        } else if !blocks.is_empty() {
            let decision = Decision {
                new_registry: true,
                ..match self.live() {
                    Some(live) => take(&live),
                    None => put(&first(), Disk::Missing),
                }
            };
            self.decide(&decision)
                .unwrap_or_else(|e| panic!("{at}: {e}"));
        }
        self.assert_ready(at);
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn files_below(directory: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut found = Vec::new();
    for entry in fs::read_dir(directory).into_iter().flatten() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(files_below(&path));
        } else if path.file_name().unwrap() != "lock" {
            // Windows refuses to read a locked file.
            found.push((path.clone(), fs::read(&path).unwrap()));
        }
    }
    found.sort();
    found
}

/// A copy of a state directory that is as closed as the original.
fn copy_closed(from: &Path, to: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut fs::DirBuilder::new(), 0o700)
        .create(to)
        .unwrap();
    #[cfg(windows)]
    fs::create_dir(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let path = entry.unwrap().path();
        let copy = to.join(path.file_name().unwrap());
        match path.is_dir() {
            true => copy_closed(&path, &copy),
            false => drop(fs::copy(&path, &copy).unwrap()),
        }
    }
}

fn replace_by_rename(file: &Path, bytes: &[u8]) {
    let draft = file.with_file_name("foreign-draft");
    fs::write(&draft, bytes).unwrap();
    if fs::rename(&draft, file).is_err() {
        // Windows refuses it while the file is open.
        fs::write(file, bytes).unwrap();
        fs::remove_file(draft).unwrap();
    }
}

/// Libtest hides print output of passing tests. Tables must stay in the CI log.
fn report(text: &str) {
    let text = format!("[{}] {text}\n", std::env::consts::OS);
    io::stderr().write_all(text.as_bytes()).unwrap();
}

/// One test for each operation of a list, so that they run side by side.
macro_rules! test_each {
    ($run:ident: $($name:ident $mode:literal,)+) => {
        $(#[test]
        fn $name() {
            $run($mode);
        })+
    };
}
use test_each;

/// A save that another writer overtakes. The conflict is recorded.
fn overtaken(scratch: &Scratch) {
    let file = scratch.file();
    let mut vault = scratch.open();
    let edits = [set(ENTRY, "two".into())];
    let mut once = Some(move || replace_by_rename(&file, &foreign()));
    let staged = move |request: &Request| {
        if request.to_string() == "write .pv-*.tmp"
            && let Some(deliver) = once.take()
        {
            deliver();
        }
        Reply::Go
    };
    let result = hooked(staged, || {
        vault.save(&key(), &accepted(1, &first()), &edits, NOW)
    });
    match result.err() {
        Some(Error::Conflict(conflict)) => {
            assert_eq!(conflict.base, id(&first()));
            assert_eq!(conflict.ours, id(&second()));
            assert_eq!(conflict.theirs, [id(&foreign())]);
        }
        other => panic!("{other:?}"),
    }
    drop(vault);
    scratch.assert_clean("overtaken");
}

/// The state before the operation of a mode.
fn prepared(mode: &str) -> Scratch {
    if mode == "set up" {
        return Scratch::new();
    }
    let scratch = Scratch::adopted();
    match mode {
        "save" | "change key" => (),
        "back up" => backups::prepare(&scratch),
        "take theirs" | "undo theirs" | "compare" => scratch.deliver(&foreign()),
        "take theirs of a conflict" => overtaken(&scratch),
        "put ours of a conflict" => {
            // The conflict is the only block.
            overtaken(&scratch);
            scratch.deliver(&first());
        }
        "restore" => fs::remove_file(scratch.file()).unwrap(),
        "new registry" => fs::remove_file(scratch.registry()).unwrap(),
        "mend the copy" => fs::write(scratch.copy(&first()), b"damaged").unwrap(),
        "recover" => {
            // Another writer wins the race against the exchange, and then
            // nothing works any more, as after a crash.
            let file = scratch.file();
            let mut vault = scratch.open();
            let edits = [set(ENTRY, "two".into())];
            let mut dead = false;
            let crash = move |request: &Request| {
                if dead {
                    return Reply::Refuse(ErrorKind::Other);
                }
                if request.name == "exchange" {
                    replace_by_rename(&file, &foreign());
                    dead = true;
                }
                Reply::Go
            };
            let base = accepted(1, &first());
            hooked(crash, || vault.save(&key(), &base, &edits, NOW).err()).unwrap();
        }
        _ => panic!("unknown mode"),
    }
    scratch
}

/// What the database is after the operation of a mode.
fn wanted(mode: &str) -> Vec<u8> {
    match mode {
        "save" | "put ours of a conflict" => second(),
        "change key" => rekeyed(),
        "take theirs" | "take theirs of a conflict" => foreign(),
        _ => first(),
    }
}

/// The operation of a mode on the state that `prepared` made. The decisions
/// are written out for that state: the owner has seen it, and nothing that
/// comes after.
/// Returns whether it said that a cleanup is unfinished.
fn attempt(mode: &str, scratch: &Scratch) -> (Option<Vault<Toy>>, Result<bool, Error>) {
    let key = key();
    let conflicts = scratch.conflicts();
    if mode == "set up" {
        return match Vault::set_up(scratch.place(), Toy::default(), &key) {
            Ok((vault, _)) => (Some(vault), Ok(false)),
            Err(error) => (None, Err(error)),
        };
    }
    let mut vault = match scratch.try_open() {
        Ok(vault) => vault,
        Err(error) => return (None, Err(error)),
    };
    let decision = match mode {
        "save" => {
            let edits = [set(ENTRY, "two".into())];
            let saved = vault.save(&key, &accepted(1, &first()), &edits, NOW);
            return (Some(vault), saved.map(|opened| opened.unfinished.is_some()));
        }
        "change key" => {
            let changed = vault.change_key(&key, &new_key());
            let changed = changed.map(|opened| opened.unfinished.is_some());
            return (
                Some(vault),
                changed.map_err(|error| checked(error, scratch)),
            );
        }
        "back up" => {
            let backed_up = vault.back_up(&key, &scratch.backups(), NOW);
            return (Some(vault), backed_up.map(|done| done.unrecorded.is_some()));
        }
        "compare" => {
            let side = |choice| Side { choice, key: &key };
            let compared = vault.compare(side(Choice::Accepted), side(Choice::File));
            return (Some(vault), compared.map(|_| false));
        }
        "recover" => {
            vault.status();
            return (Some(vault), Ok(false));
        }
        "take theirs" | "take theirs of a conflict" => take(&foreign()),
        "put ours of a conflict" => put(&second(), holding(&first())),
        "undo theirs" => put(&first(), holding(&foreign())),
        "restore" => put(&first(), Disk::Missing),
        "new registry" => Decision {
            new_registry: true,
            ..take(&first())
        },
        "mend the copy" => take(&first()),
        _ => panic!("unknown mode"),
    };
    let decision = Decision {
        conflicts,
        ..decision
    };
    let decided = vault.decide(&key, &decision);
    (
        Some(vault),
        decided.map(|opened| opened.unfinished.is_some()),
    )
}

/// The answer of a failed change names the phrase that opens the file, or that
/// opens it again once it can be read. Only where nobody has seen the file at
/// all, or the exchange itself failed and nobody could look, there is none.
/// `the_exchange_is_not_forgotten` holds the second case to that request.
fn checked(error: KeyError, scratch: &Scratch) -> Error {
    let KeyError::Failed { opens, cause } = error else {
        panic!("{error}");
    };
    let nobody_knows = matches!(
        *cause,
        Error::Blocked(_) | Error::File(FileError::Unconfirmed(_))
    );
    if opens.is_some() || !nobody_knows {
        assert_eq!(opens, scratch.phrase(), "{cause}");
    }
    *cause
}

/// The requests of a whole operation, in order.
fn requests(mode: &str) -> Vec<Request> {
    let scratch = prepared(mode);
    let (sender, receiver) = std::sync::mpsc::channel();
    let note = move |request: &Request| {
        sender.send(request.clone()).unwrap();
        Reply::Go
    };
    let (_, result) = hooked(note, || attempt(mode, &scratch));
    result.unwrap_or_else(|e| panic!("{mode}: {e}"));
    receiver.try_iter().collect()
}

/// Where a request is in a whole operation.
fn position(mode: &str, name: &str) -> usize {
    let all = requests(mode);
    all.iter().position(|r| r.to_string() == name).unwrap()
}

/// The answer of an operation and the next look at the disk tell one story,
/// whatever was refused or interrupted in between.
fn assert_agrees(
    mode: &str,
    result: &Result<bool, Error>,
    before: &Before,
    now: &Status,
    scratch: &Scratch,
    at: &str,
) {
    let at = format!("{at}, then {now:?}");
    let live = scratch.live().map(|live| id(&live));
    let wanted = id(&wanted(mode));
    match result {
        Ok(_) if ["compare", "recover"].contains(&mode) => (),
        Ok(_) => {
            assert_eq!(now.blocks, [], "{at}");
            assert_eq!(now.accepted.unwrap().id, wanted, "{at}");
            assert_eq!(live, Some(wanted), "{at}");
        }
        Err(Error::Unaccepted { written, .. }) => {
            assert_eq!((*written, live), (wanted, Some(wanted)), "{at}");
            assert_eq!(now.accepted, before.accepted, "{at}");
            assert!(!now.blocks.is_empty(), "{at}");
        }
        Err(Error::Uncertain { written, .. }) => {
            assert_eq!((*written, live), (wanted, Some(wanted)), "{at}");
            let next = now.accepted.map(|row| row.id) == Some(wanted);
            assert!(next || now.accepted == before.accepted, "{at}");
        }
        Err(Error::AfterAcceptance { accepted, .. } | Error::ChangedAfter { accepted, .. }) => {
            assert_eq!(accepted.id, wanted, "{at}");
            assert_eq!(now.accepted, Some(*accepted), "{at}");
        }
        Err(Error::Conflict(conflict)) => {
            assert!(now.blocks.contains(&Block::Conflict(conflict.clone())));
            assert_eq!(now.accepted, before.accepted, "{at}");
        }
        // The file may have been replaced. Nothing is accepted.
        Err(Error::File(FileError::Unconfirmed(_))) => {
            assert_eq!(now.accepted, before.accepted, "{at}");
        }
        // The file seemed to be gone at a look, before the exchange or after.
        // Nothing is accepted.
        Err(Error::FileChanged {
            file: Disk::Missing,
            ..
        }) => {
            assert_eq!(now.accepted, before.accepted, "{at}");
            assert!([before.live, Some(wanted)].contains(&live), "{at}");
        }
        // Nothing happened.
        Err(_) if mode == "recover" => (),
        Err(_) => {
            assert_eq!(now.accepted, before.accepted, "{at}");
            assert_eq!(live, before.live, "{at}");
        }
    }
}

/// What an interruption of any kind must leave, whatever the step was: each
/// version that was kept, the accepted one among them, and a state that is
/// either consistent or blocked.
struct Before {
    kept: BTreeSet<Digest>,
    live: Option<Digest>,
    accepted: Option<Accepted>,
    blocks: Vec<Block>,
}

impl Before {
    fn of(mode: &str, scratch: &Scratch) -> Self {
        // To look at an interrupted save would finish it.
        let looks = mode != "recover";
        Self {
            kept: scratch.kept(),
            live: scratch.live().map(|live| id(&live)),
            accepted: looks.then(|| scratch.accepted()).flatten(),
            blocks: if looks { scratch.blocks() } else { vec![] },
        }
    }

    /// Returns the blocks for the table.
    fn assert_kept(&self, mode: &str, scratch: &Scratch, at: &str) -> Vec<Block> {
        // Opening finishes or undoes what was begun. On Windows the file has
        // no name for a moment in between.
        let blocks = scratch.blocks();
        let live = scratch.live().map(|live| id(&live));
        let mut held = scratch.kept();
        assert!(held.is_superset(&self.kept), "{at}: lost a copy");
        let known = [self.live, Some(id(&wanted(mode))), Some(id(&later()))];
        // A whole version, or no file where there was none.
        if mode != "recover" {
            assert!(known.contains(&live), "{at}: the file is {live:?}");
        }
        held.extend(live);
        if self.live != Some(id(&later())) && live != Some(id(&later())) {
            assert!(self.live.is_none_or(|id| held.contains(&id)), "{at}");
        }
        let accepted = scratch.accepted();
        if let Some(accepted) = accepted {
            // Unless its copy was damaged before and then another writer
            // replaced the file, which was the only one left.
            let theirs = live == Some(id(&later())) && mode == "mend the copy";
            assert!(
                held.contains(&accepted.id) || theirs,
                "{at}: lost the accepted one"
            );
        }
        if blocks.is_empty() {
            let accepted = accepted.unwrap();
            assert_eq!(live, Some(accepted.id), "{at}");
            // A block goes away only when the decision was carried out.
            if !self.blocks.is_empty() {
                assert_eq!(accepted.id, id(&wanted(mode)), "{at}");
            }
        }
        if blocks != [Block::NotSetUp] {
            scratch.assert_clean(at);
        }
        blocks
    }
}

/// Run the rounds in several threads.
fn in_lanes(rounds: usize, action: impl Fn(usize) + Sync) {
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..2 {
            scope.spawn(|| {
                loop {
                    let round = next.fetch_add(1, Ordering::Relaxed);
                    if round >= rounds {
                        break;
                    }
                    action(round);
                }
            });
        }
    });
}

struct Running(Child, BufReader<std::process::ChildStdout>);

impl Running {
    fn new(mode: &str, scratch: &Scratch, step: usize) -> Self {
        Self::missing(mode, scratch, step, 0)
    }

    /// The request with the number `missing` is answered with "not found".
    fn missing(mode: &str, scratch: &Scratch, step: usize, missing: usize) -> Self {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "tests::child", "--ignored", "--nocapture"])
            .env("STORE_CHILD", mode)
            .env("STORE_DIR", &scratch.root)
            .env("STORE_STEP", step.to_string())
            .env("STORE_MISSING", missing.to_string())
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

/// Not a test. Other tests run it as a separate process to kill.
#[test]
#[ignore = "helper process"]
fn child() {
    let Ok(mode) = std::env::var("STORE_CHILD") else {
        return;
    };
    system::watch_sqlite();
    // Libtest prints the test name without a line end.
    say("");
    let scratch = std::mem::ManuallyDrop::new(Scratch {
        root: std::env::var_os("STORE_DIR").unwrap().into(),
        name: "vault.kdbx".into(),
    });
    let number = |name| std::env::var(name).map_or(0, |text| text.parse().unwrap());
    let (last, missing): (usize, usize) = (number("STORE_STEP"), number("STORE_MISSING"));
    if mode == "hold" {
        let _vault = scratch.open();
        say("HELD");
        std::thread::park_timeout(std::time::Duration::from_secs(60));
        return;
    }
    if ["write", "map"].contains(&mode.as_str()) {
        claims::holder(&mode, &scratch);
        return;
    }
    if ["wander", "relative", "during"].contains(&mode.as_str()) {
        probes::relative(&mode, &scratch);
        return;
    }
    #[cfg(unix)]
    if mode == "limited" {
        rights::limited(&scratch);
        return;
    }
    let mut count = 0;
    let stop = move |request: &Request| {
        count += 1;
        if count == last {
            say(&format!("AT {request}"));
            loop {
                std::thread::park();
            }
        }
        if count == missing {
            return Reply::Refuse(ErrorKind::NotFound);
        }
        Reply::Go
    };
    let (_vault, result) = hooked(stop, || attempt(&mode, &scratch));
    result.unwrap_or_else(|e| panic!("{e}"));
    // The operation is complete, and the process dies without cleaning up.
    say("AT end");
    loop {
        std::thread::park();
    }
}
