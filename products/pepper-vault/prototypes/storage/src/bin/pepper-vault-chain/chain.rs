//! From an open database to an accepted revision, and what blocks the way.
//!
//! The file is replaced by the durable store, the accepted revisions live in
//! its registry and every look into a database is the guard's. This module
//! only orders those steps and refuses to go on when the file, the registry
//! and the kept copies do not tell one story. See compat/chain-report.txt.
use crate::guard::{Guard, Key, Refusal};
use pepper_vault_durable::registry::{Accepted, Blocked, Registry};
use pepper_vault_durable::{
    Conflict, Digest, Error as StoreError, LIMIT, Snapshot, Store, digest, os,
};
use std::fmt;
use std::fs;
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The row of the current revision. Replaced revisions are `vault@N`.
const NAME: &str = "vault";

/// How many foreign versions may wait for the owner's decision at a time.
/// Each takes up to `LIMIT` bytes of the state directory.
pub const SHOWN: usize = 4;

/// The way on after a decision that did not count.
const AGAIN: &str =
    "next: run status and compare again, then decide with the fingerprints that they print";

/// Interruption points, shared with the store. Only tests have the hook.
#[cfg(test)]
pub(crate) use pepper_vault_durable::steps::step;
#[cfg(not(test))]
fn step(_: &str) {}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// One database file and its state directory outside synchronization.
pub struct Place {
    pub file: PathBuf,
    pub state: PathBuf,
}

impl Place {
    fn registry(&self) -> PathBuf {
        self.state.join("registry.sqlite")
    }

    fn private(&self) -> PathBuf {
        self.state.join("store")
    }

    /// Foreign versions that the owner was shown and has not decided about.
    fn shown(&self) -> PathBuf {
        self.state.join("shown")
    }
}

/// What the owner saw in the place of the file and lets go of.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Disk {
    Version(Digest),
    Missing,
}

/// The owner's decision. It names every version that it touches by its whole
/// fingerprint: the one that becomes the database and, when that is not the
/// file itself, what the file held when the owner looked.
pub struct Decision {
    pub accept: Digest,
    pub replacing: Option<Disk>,
    /// Make a missing registry anew.
    pub new_registry: bool,
}

impl Decision {
    /// What the file must hold for this decision to count.
    fn expects(&self) -> Disk {
        self.replacing.unwrap_or(Disk::Version(self.accept))
    }
}

/// Why nothing may use the file until the owner has reconciled it.
#[derive(Clone, Debug, PartialEq)]
pub enum Block {
    NotSetUp,
    /// Another process works on this file.
    Busy,
    Store(String),
    RegistryMissing,
    Registry(String),
    /// The setup did not finish: the registry has no revision yet.
    NotAccepted,
    FileMissing,
    FileUnreadable(String),
    /// The file is not the accepted revision. An interrupted save of this
    /// program looks the same: it was written, but never accepted.
    ExternalChange,
    /// The file is this earlier accepted revision again.
    OldVersion(i64),
    Conflict(Conflict),
    /// Another file with the same beginning and ending of the name.
    ConflictCopy(String),
}

impl fmt::Display for Block {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotSetUp => write!(f, "not-set-up"),
            Self::Busy => write!(f, "busy"),
            Self::Store(reason) => write!(f, "store {reason}"),
            Self::RegistryMissing => write!(f, "registry-missing"),
            Self::Registry(reason) => write!(f, "registry-unusable {reason}"),
            Self::NotAccepted => write!(f, "not-accepted"),
            Self::FileMissing => write!(f, "file-missing"),
            Self::FileUnreadable(reason) => write!(f, "file-unreadable {reason}"),
            Self::ExternalChange => write!(f, "external-change"),
            Self::OldVersion(revision) => write!(f, "old-version {revision}"),
            Self::Conflict(conflict) => {
                let theirs: Vec<_> = conflict.theirs.iter().map(|id| hex(id)).collect();
                write!(
                    f,
                    "conflict {} base={} ours={} theirs={}",
                    conflict.id,
                    hex(&conflict.base),
                    hex(&conflict.ours),
                    if theirs.is_empty() {
                        "-".into()
                    } else {
                        theirs.join(",")
                    }
                )
            }
            Self::ConflictCopy(name) => write!(f, "conflict-copy {name:?}"),
        }
    }
}

#[derive(Debug)]
pub enum Failure {
    Blocked(Vec<Block>),
    Refused(Refusal),
    /// The save did not go through. A conflict keeps every version.
    Save(StoreError),
    /// The file holds this content, but the registry does not say so.
    /// The next command finds the file blocked.
    Unaccepted(Digest, String),
    Other(String),
}

impl Failure {
    fn refused(code: &str) -> Self {
        Self::Refused(Refusal::new(code))
    }

    /// Lines for the owner. No value and no content is ever in them.
    pub fn lines(&self) -> Vec<String> {
        match self {
            Self::Blocked(blocks) => blocks.iter().map(|block| format!("blocked {block}")).collect(),
            Self::Refused(refusal) => {
                let mut lines = vec![format!("refused {}", refusal.code)];
                lines.extend(refusal.lines.iter().cloned());
                lines
            }
            Self::Save(StoreError::Conflict(conflict)) => vec![
                format!("{}", Block::Conflict(conflict.clone())),
                "not-accepted: another writer changed or removed the file. Every version is kept, none is chosen."
                    .into(),
                AGAIN.into(),
            ],
            Self::Save(error @ StoreError::Unconfirmed(_)) => vec![format!("unconfirmed {error}")],
            Self::Save(error) => vec![format!("not-written {error}")],
            Self::Unaccepted(written, cause) => vec![
                format!("written-not-accepted {} {cause}", hex(written)),
                AGAIN.into(),
            ],
            Self::Other(reason) => vec![format!("failed {reason}")],
        }
    }
}

impl From<Refusal> for Failure {
    fn from(refusal: Refusal) -> Self {
        Self::Refused(refusal)
    }
}

impl From<io::Error> for Failure {
    fn from(error: io::Error) -> Self {
        Self::Other(error.to_string())
    }
}

impl From<StoreError> for Failure {
    fn from(error: StoreError) -> Self {
        Self::Other(error.to_string())
    }
}

impl From<Blocked> for Failure {
    fn from(error: Blocked) -> Self {
        Self::Other(format!("registry {error}"))
    }
}

pub type Result<T> = std::result::Result<T, Failure>;

/// What the disk says right now.
pub struct Assessment {
    pub registry: Option<Registry>,
    pub accepted: Option<Accepted>,
    pub live: Option<Snapshot>,
    pub blocks: Vec<Block>,
}

/// How long to wait for another process of this program to finish. A killed
/// one may also keep its lock for a moment on Windows.
const PATIENCE: Duration = Duration::from_secs(2);

/// Take the lock. This also finishes or undoes an interrupted replacement.
pub fn open(place: &Place) -> std::result::Result<Store, Block> {
    // Opening a store creates it. Only the setup may do that.
    if !place.private().join("target").is_file() {
        return Err(Block::NotSetUp);
    }
    let deadline = Instant::now() + PATIENCE;
    loop {
        match Store::open(&place.file, &place.private()) {
            Ok(store) => return Ok(store),
            Err(StoreError::Busy) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10))
            }
            Err(StoreError::Busy) => return Err(Block::Busy),
            Err(error) => return Err(Block::Store(error.to_string())),
        }
    }
}

/// Other files that a synchronization client may have put next to ours.
/// The naming differs between clients, so the rule is wide: the same
/// beginning up to the last dot and the same ending.
fn siblings(file: &Path) -> io::Result<Vec<String>> {
    let name = file
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase();
    let (stem, ending) = name.rsplit_once('.').unwrap_or((&name, ""));
    let directory = match file.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    let mut found = Vec::new();
    for entry in fs::read_dir(directory)? {
        let other = entry?.file_name().to_string_lossy().into_owned();
        let lower = other.to_lowercase();
        // The store's own temporary names begin with ".pv-".
        if lower != name && lower.starts_with(stem) && lower.ends_with(ending) {
            found.push(other);
        }
    }
    found.sort();
    Ok(found)
}

/// Fingerprints of the copies that the store keeps.
pub fn copies(place: &Place) -> io::Result<Vec<Digest>> {
    let mut found = Vec::new();
    for entry in fs::read_dir(place.private())? {
        let name = entry?.file_name().to_string_lossy().into_owned();
        if let Some(digits) = name.strip_suffix(".kdbx")
            && let Some(id) = unhex(digits)
        {
            found.push(id);
        }
    }
    found.sort_unstable();
    Ok(found)
}

fn remove(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// The foreign versions that wait for a decision, each with what the guard
/// made of it: `unread`, `readable` or `unreadable CODE`.
///
/// compare keeps a version that neither the store nor this directory holds
/// before it shows anything of it, so that a decision for it stays possible
/// after another writer has replaced the file. No more than `SHOWN` wait at
/// a time. One leaves this directory in two ways only: a decision accepts or
/// displaces it, and then the store holds it, or the owner drops it by name.
pub fn shown(place: &Place) -> io::Result<Vec<(Digest, String)>> {
    let entries = match fs::read_dir(place.shown()) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut found = Vec::new();
    for entry in entries {
        let name = entry?.file_name().to_string_lossy().into_owned();
        if let Some(id) = name.strip_suffix(".kdbx").and_then(unhex) {
            let note = fs::read_to_string(place.shown().join(hex(&id) + ".txt"));
            // Written by this program. Still, only a short code is printed.
            let reading: String = note
                .unwrap_or_default()
                .lines()
                .next()
                .unwrap_or_default()
                .chars()
                .filter(|c| c.is_ascii_lowercase() || *c == ' ' || *c == '-')
                .take(48)
                .collect();
            found.push((
                id,
                if reading.is_empty() {
                    "unread".into()
                } else {
                    reading
                },
            ));
        }
    }
    found.sort_unstable();
    Ok(found)
}

/// Write a new file, flush it and read it back.
fn drafted(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = os::create(path)?;
    file.write_all(bytes)?;
    os::sync_file(&file, path)?;
    drop(file);
    if fs::read(path)? != bytes {
        return Err(ErrorKind::InvalidData.into());
    }
    Ok(())
}

/// Keep the bytes of a foreign version: written, flushed, reread, named.
fn keep_shown(place: &Place, bytes: &[u8], id: &Digest) -> io::Result<()> {
    let directory = place.shown();
    os::private_directory(&directory)?;
    // The lock is held, so a draft here is what a killed process left.
    for entry in fs::read_dir(&directory)? {
        let entry = entry?;
        if entry.file_name().to_string_lossy().ends_with(".tmp") {
            remove(&entry.path())?;
        }
    }
    let path = directory.join(hex(id) + ".kdbx");
    let draft = directory.join(hex(id) + ".tmp");
    let kept = drafted(&draft, bytes).and_then(|()| {
        step("chain-shown-drafted");
        fs::rename(&draft, &path)?;
        step("chain-shown-named");
        os::sync_entry(&path)
    });
    if kept.is_err() {
        let _ = fs::remove_file(&draft);
    }
    kept
}

fn note_shown(place: &Place, id: &Digest, reading: &str) -> io::Result<()> {
    let path = place.shown().join(hex(id) + ".txt");
    let draft = place.shown().join(hex(id) + ".txt.tmp");
    fs::write(&draft, reading)?;
    fs::rename(&draft, &path)
}

fn shown_copy(place: &Place, id: &Digest) -> io::Result<Option<Vec<u8>>> {
    let mut bytes = Vec::new();
    match fs::File::open(place.shown().join(hex(id) + ".kdbx")) {
        Ok(file) => file.take(LIMIT + 1).read_to_end(&mut bytes)?,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if digest(&bytes) != *id {
        return Err(ErrorKind::InvalidData.into());
    }
    Ok(Some(bytes))
}

/// The note first: bytes without a note are still listed and can be dropped
/// again, a note without bytes would be nothing.
fn drop_shown(place: &Place, id: &Digest) -> io::Result<()> {
    remove(&place.shown().join(hex(id) + ".txt"))?;
    remove(&place.shown().join(hex(id) + ".kdbx"))?;
    os::sync_removal(&place.shown())
}

/// Drop the waiting copies that the store holds as well. Nothing is lost by
/// that: the store never removes a copy.
fn settle_shown(place: &Place, store: &Store) -> io::Result<()> {
    for (id, _) in shown(place)? {
        if store.copy(&id).is_ok() {
            drop_shown(place, &id)?;
        }
    }
    Ok(())
}

/// The bytes of a version that the store or the waiting copies hold.
fn kept(place: &Place, store: &Store, id: &Digest) -> Result<Option<Vec<u8>>> {
    match store.copy(id) {
        Ok(copy) => Ok(Some(copy.bytes().to_vec())),
        Err(StoreError::Io(error)) if error.kind() == ErrorKind::NotFound => {
            Ok(shown_copy(place, id)?)
        }
        Err(error) => Err(error.into()),
    }
}

/// A whole fingerprint as status and compare print it.
pub fn unhex(digits: &str) -> Option<Digest> {
    let mut id = [0; 32];
    if digits.len() != 64 || !digits.is_ascii() {
        return None;
    }
    for (byte, pair) in id.iter_mut().zip(digits.as_bytes().chunks(2)) {
        *byte = u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()?;
    }
    Some(id)
}

/// The earlier revision with this fingerprint, if the registry knows one.
fn earlier(
    registry: &Registry,
    accepted: &Accepted,
    id: &Digest,
) -> std::result::Result<Option<i64>, Blocked> {
    let mut found = None;
    for name in registry.stores()? {
        if let Some(number) = name
            .strip_prefix(NAME)
            .and_then(|rest| rest.strip_prefix('@'))
            && let Ok(revision) = number.parse::<i64>()
            && revision < accepted.revision
            && registry
                .accepted(&name)?
                .is_some_and(|row| row.digest == *id)
        {
            found = found.max(Some(revision));
        }
    }
    Ok(found)
}

pub fn assess(place: &Place, store: &Store) -> Assessment {
    let mut blocks = Vec::new();
    let mut registry = match Registry::open(&place.registry()) {
        Ok(registry) => Some(registry),
        Err(Blocked::Missing) => {
            blocks.push(Block::RegistryMissing);
            None
        }
        Err(error) => {
            blocks.push(Block::Registry(error.to_string()));
            None
        }
    };
    let mut accepted = None;
    if let Some(open) = &registry {
        match open.accepted(NAME) {
            Ok(Some(row)) => accepted = Some(row),
            Ok(None) => blocks.push(Block::NotAccepted),
            Err(error) => {
                blocks.push(Block::Registry(error.to_string()));
                registry = None;
            }
        }
    }
    let live = match store.read() {
        Ok(live) => Some(live),
        Err(StoreError::Io(error)) if error.kind() == ErrorKind::NotFound => {
            blocks.push(Block::FileMissing);
            None
        }
        Err(error) => {
            blocks.push(Block::FileUnreadable(error.to_string()));
            None
        }
    };
    if let (Some(registry), Some(accepted), Some(live)) = (&registry, &accepted, &live)
        && live.digest() != accepted.digest
    {
        blocks.push(match earlier(registry, accepted, &live.digest()) {
            Ok(Some(revision)) => Block::OldVersion(revision),
            Ok(None) => Block::ExternalChange,
            Err(error) => Block::Registry(error.to_string()),
        });
    }
    match store.conflicts() {
        Ok(conflicts) => blocks.extend(conflicts.into_iter().map(Block::Conflict)),
        Err(error) => blocks.push(Block::Store(error.to_string())),
    }
    match siblings(&place.file) {
        Ok(names) => blocks.extend(names.into_iter().map(Block::ConflictCopy)),
        Err(error) => blocks.push(Block::FileUnreadable(error.to_string())),
    }
    Assessment {
        registry,
        accepted,
        live,
        blocks,
    }
}

/// The parts of a usable state. Anything else is a block.
struct Ready {
    store: Store,
    registry: Registry,
    accepted: Accepted,
    live: Snapshot,
}

fn ready(place: &Place) -> Result<Ready> {
    let store = open(place).map_err(|block| Failure::Blocked(vec![block]))?;
    let found = assess(place, &store);
    match found {
        Assessment {
            registry: Some(registry),
            accepted: Some(accepted),
            live: Some(live),
            blocks,
        } if blocks.is_empty() => Ok(Ready {
            store,
            registry,
            accepted,
            live,
        }),
        found => Err(Failure::Blocked(found.blocks)),
    }
}

/// Lines for the owner: the state, the revision and what is kept.
pub fn status(place: &Place) -> (bool, Vec<String>) {
    let store = match open(place) {
        Ok(store) => store,
        Err(block) => {
            return (
                false,
                vec!["state blocked".into(), format!("blocked {block}")],
            );
        }
    };
    let found = assess(place, &store);
    let mut lines = vec![format!(
        "state {}",
        if found.blocks.is_empty() {
            "ready"
        } else {
            "blocked"
        }
    )];
    if let Some(accepted) = &found.accepted {
        lines.push(format!("revision {}", accepted.revision));
        lines.push(format!("accepted {}", hex(&accepted.digest)));
    }
    match &found.live {
        Some(live) => lines.push(format!("file {}", hex(&live.digest()))),
        None => lines.push("file -".into()),
    }
    lines.extend(found.blocks.iter().map(|block| format!("blocked {block}")));
    for id in copies(place).unwrap_or_default() {
        lines.push(format!("copy {}", hex(&id)));
    }
    for (id, reading) in shown(place).unwrap_or_default() {
        lines.push(format!("shown {} {reading}", hex(&id)));
    }
    (found.blocks.is_empty(), lines)
}

/// The guard must have opened exactly these bytes.
fn opened(guard: &dyn Guard, key: &Key, file: &[u8]) -> Result<Vec<String>> {
    let (mut lines, _) = guard.open(key, file)?;
    if lines.first() != Some(&format!("revision {}", hex(&digest(file)))) {
        return Err(Failure::refused("guard-reply"));
    }
    lines.remove(0);
    Ok(lines)
}

/// Keep a copy of what is about to be accepted, then record it. The row of
/// the replaced revision is written first, so that it is known later.
fn accept(
    store: &Store,
    registry: &mut Registry,
    current: Option<&Accepted>,
    snapshot: &Snapshot,
) -> Result<Accepted> {
    let failed = |cause: String| Failure::Unaccepted(snapshot.digest(), cause);
    store
        .keep(snapshot)
        .map_err(|error| failed(error.to_string()))?;
    step("chain-copy-kept");
    let recorded = (|| {
        if let Some(current) = current {
            let name = format!("{NAME}@{}", current.revision);
            let seen = registry.accepted(&name)?;
            if seen.as_ref().map(|row| row.digest) != Some(current.digest) {
                registry.accept(&name, seen.map_or(0, |row| row.revision), current.digest)?;
            }
            step("chain-history-recorded");
        }
        registry.accept(
            NAME,
            current.map_or(0, |row| row.revision),
            snapshot.digest(),
        )
    })();
    let revision = recorded.map_err(|error: Blocked| failed(format!("registry {error}")))?;
    step("chain-accepted");
    Ok(Accepted {
        revision,
        digest: snapshot.digest(),
    })
}

/// Replace the live file through the store and reread what it holds.
fn replace(store: &Store, live: &Snapshot, new: &[u8]) -> Result<(Snapshot, Option<String>)> {
    let (old, wanted) = (live.digest(), digest(new));
    // The guard has already read both. The store rereads them from disk.
    let check = |bytes: &[u8]| [old, wanted].contains(&digest(bytes));
    match store.save(live, new, &check) {
        Ok(written) => Ok((written, None)),
        // Written and confirmed, only the cleanup is left for the next opening.
        Err(StoreError::Unfinished { written, cause }) if written == wanted => {
            let found = store.read().map_err(Failure::Save)?;
            if found.digest() != wanted {
                return Err(Failure::Unaccepted(wanted, "changed after the save".into()));
            }
            Ok((found, Some(cause.to_string())))
        }
        Err(error) => Err(Failure::Save(error)),
    }
}

pub struct Saved {
    pub accepted: Accepted,
    /// Paths that the guard found changed.
    pub lines: Vec<String>,
    /// A cleanup that the next opening repeats.
    pub unfinished: Option<String>,
}

/// Adopt an existing database: the first accepted revision.
pub fn init(place: &Place, guard: &dyn Guard, key: &Key) -> Result<Accepted> {
    // A setup that died before the store was bound to the file starts again.
    if place.private().join("target").is_file() || place.registry().exists() {
        return Err(Failure::refused("already-set-up"));
    }
    if !siblings(&place.file)?.is_empty() {
        return Err(Failure::Blocked(
            siblings(&place.file)?
                .into_iter()
                .map(Block::ConflictCopy)
                .collect(),
        ));
    }
    // Nothing is created for a file that the guard refuses.
    let mut bytes = Vec::new();
    fs::File::open(&place.file)?
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > LIMIT {
        return Err(Failure::refused("file-limit"));
    }
    opened(guard, key, &bytes)?;
    fs::create_dir_all(&place.state)?;
    let store = Store::open(&place.file, &place.private())?;
    step("chain-store-made");
    let live = store.read()?;
    if live.digest() != digest(&bytes) {
        return Err(Failure::refused("changed-during-setup"));
    }
    let mut registry = Registry::create(&place.registry())?;
    step("chain-registry-made");
    accept(&store, &mut registry, None, &live)
}

pub fn show(place: &Place, guard: &dyn Guard, key: &Key) -> Result<Vec<String>> {
    let state = ready(place)?;
    opened(guard, key, state.live.bytes())
}

pub fn read(
    place: &Place,
    guard: &dyn Guard,
    key: &Key,
    entry: &[u8; 16],
    field: &str,
) -> Result<Vec<u8>> {
    let state = ready(place)?;
    Ok(guard.read(key, state.live.bytes(), entry, field)?.1)
}

/// Apply one edit script and accept the result as the next revision.
pub fn edit(place: &Place, guard: &dyn Guard, key: &Key, script: &[u8]) -> Result<Saved> {
    let mut state = ready(place)?;
    step("chain-ready");
    let (mut lines, new) = guard.edit(key, state.live.bytes(), script)?;
    // The guard names the file that it checked. Take no other.
    if lines.first() != Some(&format!("revision {}", hex(&digest(&new)))) {
        return Err(Failure::refused("guard-reply"));
    }
    lines.remove(0);
    step("chain-edited");
    let (written, unfinished) = replace(&state.store, &state.live, &new)?;
    step("chain-written");
    let accepted = accept(
        &state.store,
        &mut state.registry,
        Some(&state.accepted),
        &written,
    )?;
    Ok(Saved {
        accepted,
        lines,
        unfinished,
    })
}

/// Check the live file, the registry and every kept copy against each other.
pub fn verify(place: &Place, guard: &dyn Guard, key: &Key) -> Result<Vec<String>> {
    let state = ready(place)?;
    opened(guard, key, state.live.bytes())?;
    let kept = copies(place)?;
    for id in &kept {
        // Reads the copy and compares its fingerprint with its name.
        state.store.copy(id)?;
    }
    if state.store.copy(&state.accepted.digest)?.bytes() != state.live.bytes() {
        return Err(Failure::refused("copy-mismatch"));
    }
    Ok(vec![
        format!(
            "verified {} {}",
            state.accepted.revision,
            hex(&state.accepted.digest)
        ),
        format!("copies {}", kept.len()),
    ])
}

/// One side of a comparison.
struct Version {
    bytes: Vec<u8>,
    id: Digest,
    /// Neither the store nor the waiting copies hold it yet.
    new: bool,
}

/// `live`, `accepted`, the beginning of a fingerprint or `@PATH` for any
/// other file, such as a conflict copy.
fn version(place: &Place, store: &Store, found: &Assessment, choice: &str) -> Result<Version> {
    let fresh = |bytes: Vec<u8>| -> Result<Version> {
        let id = digest(&bytes);
        let new = kept(place, store, &id)?.is_none();
        Ok(Version { bytes, id, new })
    };
    let live = || match &found.live {
        Some(live) => fresh(live.bytes().to_vec()),
        None => Err(Failure::refused("file-missing")),
    };
    if let Some(path) = choice.strip_prefix('@') {
        let mut bytes = Vec::new();
        fs::File::open(path)?
            .take(LIMIT + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > LIMIT {
            return Err(Failure::refused("file-limit"));
        }
        return fresh(bytes);
    }
    match choice {
        "live" => live(),
        "accepted" => {
            let accepted = found
                .accepted
                .as_ref()
                .ok_or(Failure::refused("not-accepted"))?;
            Ok(Version {
                bytes: store.copy(&accepted.digest)?.bytes().to_vec(),
                id: accepted.digest,
                new: false,
            })
        }
        prefix if prefix.len() >= 8 && prefix.bytes().all(|c| c.is_ascii_hexdigit()) => {
            let prefix = prefix.to_ascii_lowercase();
            let mut ids = copies(place)?;
            ids.extend(shown(place)?.into_iter().map(|(id, _)| id));
            ids.extend(found.live.as_ref().map(Snapshot::digest));
            ids.sort_unstable();
            ids.dedup();
            ids.retain(|id| hex(id).starts_with(&prefix));
            match (ids.as_slice(), &found.live) {
                ([id], Some(found)) if found.digest() == *id => live(),
                ([id], _) => Ok(Version {
                    bytes: kept(place, store, id)?.ok_or(Failure::refused("unknown-version"))?,
                    id: *id,
                    new: false,
                }),
                ([], _) => Err(Failure::refused("unknown-version")),
                _ => Err(Failure::refused("ambiguous-version")),
            }
        }
        _ => Err(Failure::refused("unknown-version")),
    }
}

/// Differences between two versions as paths, for the owner. Works while
/// blocked.
///
/// The first two lines are the whole fingerprints of what was compared: a
/// decision names them, not a word that may mean another file a moment
/// later. A version that is new here is kept before anything of it is
/// shown, also when the guard cannot read it.
pub fn compare(
    place: &Place,
    guard: &dyn Guard,
    key: &Key,
    first: &str,
    second: &str,
) -> Result<Vec<String>> {
    let store = open(place).map_err(|block| Failure::Blocked(vec![block]))?;
    let found = assess(place, &store);
    let sides = [
        version(place, &store, &found, first)?,
        version(place, &store, &found, second)?,
    ];
    settle_shown(place, &store)?;
    let waiting = shown(place)?;
    let mut new: Vec<&Version> = sides.iter().filter(|side| side.new).collect();
    new.dedup_by_key(|side| side.id);
    if waiting.len() + new.len() > SHOWN {
        let mut lines: Vec<String> = waiting
            .iter()
            .map(|(id, reading)| format!("shown {} {reading}", hex(id)))
            .collect();
        lines.push(
            "not-shown: too many foreign versions wait for a decision. None is removed unasked."
                .into(),
        );
        lines.push(
            "next: decide about one with reconcile, or drop one with forget FINGERPRINT".into(),
        );
        return Err(Failure::Refused(Refusal {
            code: "shown-limit".into(),
            lines,
        }));
    }
    for side in new {
        keep_shown(place, &side.bytes, &side.id)?;
        step("chain-shown-kept");
    }
    let reply = guard.compare(key, &sides[0].bytes, &sides[1].bytes);
    let mut lines = vec![
        format!("first {}", hex(&sides[0].id)),
        format!("second {}", hex(&sides[1].id)),
    ];
    // What the guard makes of each waiting version, for status as well.
    let waiting = shown(place)?;
    let mut judged = Vec::new();
    for side in &sides {
        if judged.contains(&side.id) || !waiting.iter().any(|(id, _)| *id == side.id) {
            continue;
        }
        // A comparison that went through has read both sides.
        let reading = match reply
            .as_ref()
            .map(|_| ())
            .or_else(|_| opened(guard, key, &side.bytes).map(|_| ()))
        {
            Ok(()) => "readable".to_owned(),
            Err(Failure::Refused(refusal)) => format!("unreadable {}", refusal.code),
            Err(_) => "unreadable guard".to_owned(),
        };
        note_shown(place, &side.id, &reading)?;
        lines.push(format!("shown {} {reading}", hex(&side.id)));
        judged.push(side.id);
    }
    step("chain-shown-read");
    match reply {
        Ok((differences, _)) => {
            lines.extend(differences);
            Ok(lines)
        }
        Err(mut refusal) => {
            lines.append(&mut refusal.lines);
            refusal.lines = lines;
            Err(Failure::Refused(refusal))
        }
    }
}

/// The owner's decision to drop a foreign version that waits. The store's
/// copies are not reached by this: an accepted or displaced version stays.
pub fn forget(place: &Place, id: &Digest) -> Result<Vec<String>> {
    let _lock = open(place).map_err(|block| Failure::Blocked(vec![block]))?;
    if !shown(place)?.iter().any(|(known, _)| known == id) {
        return Err(Failure::refused("not-shown"));
    }
    drop_shown(place, id)?;
    Ok(vec![format!("forgotten {}", hex(id))])
}

/// Bring back a file that is gone. Fails if a file is there again.
fn restore(place: &Place, bytes: &[u8]) -> io::Result<()> {
    // A name of this file alone: two databases may share a directory.
    let name = place.file.file_name().unwrap_or_default().to_string_lossy();
    let draft = place.file.with_file_name(format!(".pv-{name}.restore.tmp"));
    remove(&draft)?;
    let placed = drafted(&draft, bytes).and_then(|()| {
        step("chain-restore-drafted");
        os::rename_new(&draft, &place.file)?;
        os::sync_entry(&place.file)
    });
    if placed.is_err() {
        let _ = fs::remove_file(&draft);
    }
    placed
}

/// Nothing was decided: the file is not what the decision is for. The lines
/// name what the decision expected in the place of the file and what is there.
fn changed(expected: Disk, file: Option<Digest>) -> Failure {
    let name = |disk: Option<Digest>| disk.map_or("-".to_owned(), |id| hex(&id));
    Failure::Refused(Refusal {
        code: "file-changed".into(),
        lines: vec![
            format!(
                "expected {}",
                name(match expected {
                    Disk::Version(id) => Some(id),
                    Disk::Missing => None,
                })
            ),
            format!("file {}", name(file)),
            "nothing-accepted: the file is not what this decision is for. It may have changed since you compared."
                .into(),
            AGAIN.into(),
            "hint: a decision that puts another version in the place of the file names the file too: --replacing FINGERPRINT, or --replacing missing when it is gone"
                .into(),
        ],
    })
}

/// The file right now, or `None` for a file that is gone.
fn look(store: &Store) -> Result<Option<Snapshot>> {
    match store.read() {
        Ok(live) => Ok(Some(live)),
        Err(StoreError::Io(error)) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(Failure::Other(format!("file-unreadable {error}"))),
    }
}

/// The owner's decision after comparing: this exact version is the database.
///
/// A decision counts for the file that the owner saw and for no other.
/// Without `replacing` the file must hold the accepted version itself. With
/// it the file must hold the named version, or be gone, and the accepted
/// version is put in its place. If the file is anything else when the
/// decision arrives, when the store exchanges the files or at the last look
/// before the registry is written, nothing is accepted and the block stays.
/// If it changes while the registry is written, the decision stands for the
/// version that it names, the command still fails and says so, and the next
/// command finds the file blocked as an external change.
///
/// The guard must open the version. A missing registry is made anew only on
/// request, a damaged one and a conflict copy are left for the owner to move
/// away first.
pub fn reconcile(
    place: &Place,
    guard: &dyn Guard,
    key: &Key,
    decision: &Decision,
) -> Result<Accepted> {
    let store = open(place).map_err(|block| Failure::Blocked(vec![block]))?;
    let found = assess(place, &store);
    let stops: Vec<Block> = found
        .blocks
        .iter()
        .filter(|block| match block {
            Block::RegistryMissing => !decision.new_registry,
            Block::Registry(_)
            | Block::ConflictCopy(_)
            | Block::Store(_)
            | Block::FileUnreadable(_) => true,
            _ => false,
        })
        .cloned()
        .collect();
    if !stops.is_empty() {
        return Err(Failure::Blocked(stops));
    }
    let disk = found.live.as_ref().map(Snapshot::digest);
    if disk.map_or(Disk::Missing, Disk::Version) != decision.expects() {
        return Err(changed(decision.expects(), disk));
    }
    let in_place = disk == Some(decision.accept);
    let chosen = match &found.live {
        Some(live) if in_place => live.bytes().to_vec(),
        _ => kept(place, &store, &decision.accept)?.ok_or(Failure::refused("unknown-version"))?,
    };
    opened(guard, key, &chosen)?;
    step("chain-chosen");
    if let (true, Some(live)) = (in_place, &found.live) {
        // The copy of what is about to be accepted. Writing it takes the
        // longest, so it is done before the last look, not after it.
        store.keep(live)?;
    }
    let close = || -> Result<()> {
        for conflict in store.conflicts()? {
            store.acknowledge(&conflict)?;
        }
        step("chain-conflicts-closed");
        Ok(())
    };
    match &found.live {
        _ if in_place => (),
        // The store compares the file with what the owner saw once more,
        // exchanges the two and keeps what it displaced.
        Some(live) => {
            close()?;
            replace(&store, live, &chosen)?;
        }
        None => {
            close()?;
            match restore(place, &chosen) {
                Err(error) if error.kind() == ErrorKind::AlreadyExists => {
                    let file = look(&store)?.map(|live| live.digest());
                    return Err(changed(decision.expects(), file));
                }
                other => other?,
            }
        }
    }
    step("chain-placed");
    // The last look. After it only the state directory is written.
    let placed = match look(&store)? {
        Some(live) if live.digest() == decision.accept => live,
        other => {
            return Err(changed(
                Disk::Version(decision.accept),
                other.map(|live| live.digest()),
            ));
        }
    };
    // Not before: a decision that does not count makes no registry and
    // closes no conflict of a file that it leaves as it is.
    let mut registry = match found.registry {
        Some(registry) => registry,
        None => Registry::create(&place.registry())?,
    };
    step("chain-registry-ready");
    if in_place {
        close()?;
    }
    let accepted = match found.accepted {
        // Nothing new to record: the accepted revision is in place again.
        Some(accepted) if accepted.digest == placed.digest() => accepted,
        accepted => accept(&store, &mut registry, accepted.as_ref(), &placed)?,
    };
    // Decided: the store holds what was accepted and what was displaced, so
    // their waiting copies can go. compare repeats this if it fails here.
    let _ = settle_shown(place, &store);
    // A writer that came between the last look and the registry is found by
    // the next command in any case. Say it now, not with a success.
    let after = look(&store)?.map(|live| live.digest());
    if after != Some(accepted.digest) {
        return Err(Failure::Refused(Refusal {
            code: "file-changed-after".into(),
            lines: vec![
                format!("revision {}", accepted.revision),
                format!("accepted {}", hex(&accepted.digest)),
                format!("file {}", after.map_or("-".to_owned(), |id| hex(&id))),
                "blocked-again: the decision is recorded for the version that it names, and the file was replaced or removed while it was written."
                    .into(),
                AGAIN.into(),
            ],
        }));
    }
    Ok(accepted)
}
