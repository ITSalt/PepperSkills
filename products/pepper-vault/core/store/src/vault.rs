//! From an accepted revision to the next one, and what blocks the way.
//!
//! This module only orders the steps of the codec, the files and the
//! registry. It refuses to go on when the file, the registry and the copy of
//! the accepted revision do not tell one story.
use crate::files::{Conflict, Digest, Error as FileError, Files, Version, existing};
use crate::os;
use crate::prepare::{Failure, Step, prepare};
use crate::registry::{Accepted, Error as RegistryError, Registry};
use pepper_vault_codec::{Codec, Difference, Edit, Key, Refusal};
use std::fmt;
use std::path::PathBuf;

/// How many foreign versions may wait for the owner's decision at a time.
/// Each takes up to `LIMIT` bytes of the state directory.
pub const WAITING: usize = 4;

/// One database file and its state directory.
///
/// The state must lie outside synchronization and belongs to this file
/// alone. To give one file always the same state directory is the caller's
/// duty: writers with different ones do not exclude each other.
#[derive(Clone, Debug)]
pub struct Place {
    pub file: PathBuf,
    pub state: PathBuf,
}

impl Place {
    fn registry(&self) -> PathBuf {
        self.state.join("registry.sqlite")
    }

    /// A setup has begun here. One that died before the state was bound to
    /// the file starts again.
    fn begun(&self) -> std::io::Result<bool> {
        Ok(Files::bound(&self.state)? || os::exists(&self.registry())?)
    }
}

/// What is in the place of the file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Disk {
    Version(Digest),
    Missing,
}

impl Disk {
    fn of(live: &Option<Version>) -> Self {
        live.as_ref()
            .map_or(Self::Missing, |live| Self::Version(live.id))
    }
}

impl fmt::Display for Disk {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Version(id) => write!(f, "{id}"),
            Self::Missing => f.write_str("missing"),
        }
    }
}

/// Why nothing may use the database until the owner has decided.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Block {
    NotSetUp,
    /// Another process works on this file.
    Busy,
    /// The state directory belongs to another file.
    OtherFile,
    /// The state directory lies in the synchronized one.
    StateNotApart,
    /// The directory of the file is gone.
    DirectoryMissing,
    /// The state directory cannot be read, or an interrupted replacement
    /// cannot be finished.
    State(String),
    RegistryMissing,
    /// Damaged, of an unknown schema or not available.
    Registry(RegistryError),
    /// The setup did not finish: the registry has no revision yet.
    NotAccepted,
    /// The accepted revision has no copy to go back to.
    CopyMissing(Digest),
    CopyDamaged(Digest),
    FileMissing,
    FileUnreadable(String),
    /// The file is not the accepted revision. An interrupted save of this
    /// program looks the same: it was written, but never accepted.
    ExternalChange(Digest),
    /// The file is this earlier accepted revision again.
    OldVersion(i64),
    Conflict(Conflict),
    /// Another file with the same beginning and ending of the name.
    ConflictCopy(String),
}

impl fmt::Display for Block {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotSetUp => f.write_str("not set up"),
            Self::Busy => f.write_str("another process works on this file"),
            Self::OtherFile => f.write_str("the state belongs to another file"),
            Self::StateNotApart => f.write_str("the state lies in the directory of the file"),
            Self::DirectoryMissing => f.write_str("the directory of the file is missing"),
            Self::State(reason) => write!(f, "the state cannot be used: {reason}"),
            Self::RegistryMissing => f.write_str("the registry is missing"),
            Self::Registry(reason) => write!(f, "the registry cannot be used: {reason}"),
            Self::NotAccepted => f.write_str("no revision is accepted"),
            Self::CopyMissing(id) => write!(f, "the copy of the accepted {id} is missing"),
            Self::CopyDamaged(id) => write!(f, "the copy of the accepted {id} is damaged"),
            Self::FileMissing => f.write_str("the file is missing"),
            Self::FileUnreadable(reason) => write!(f, "the file cannot be read: {reason}"),
            Self::ExternalChange(id) => write!(f, "the file was changed to {id}"),
            Self::OldVersion(revision) => write!(f, "the file is the old revision {revision}"),
            Self::Conflict(conflict) => write!(f, "conflict {conflict}"),
            Self::ConflictCopy(name) => write!(f, "conflict copy {name:?}"),
        }
    }
}

/// Why an operation did not go through.
#[derive(Debug)]
pub enum Error {
    /// Nothing was done. The owner has to decide first.
    Blocked(Vec<Block>),
    /// The codec refused, and the file was not changed.
    Refused(Failure),
    /// The edits were made for another revision than the accepted one.
    Stale(Accepted),
    /// Nothing was accepted: the file is not what the decision is for. Look
    /// and compare again, then decide with the new fingerprints.
    FileChanged {
        expected: Disk,
        file: Disk,
    },
    /// The decision is recorded for the version that it names, and the file
    /// was changed while it was written. It is blocked again.
    ChangedAfter {
        accepted: Accepted,
        file: Disk,
    },
    /// Another writer changed or removed the file. Every version is kept,
    /// none is chosen.
    Conflict(Conflict),
    /// The file holds this version, but the registry does not say so. The
    /// next look finds the file blocked.
    Unaccepted {
        written: Digest,
        cause: Box<Error>,
    },
    AlreadySetUp,
    /// No copy of this version is kept.
    UnknownVersion(Digest),
    /// The only copy of this version is damaged. If it waits for a decision,
    /// `forget` drops it.
    DamagedCopy {
        id: Digest,
        waiting: bool,
    },
    /// Too many foreign versions wait. Decide about one or `forget` it. None
    /// is removed unasked.
    WaitingFull(Vec<Digest>),
    File(FileError),
    Registry(RegistryError),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Blocked(blocks) => {
                f.write_str("blocked")?;
                for block in blocks {
                    write!(f, "; {block}")?;
                }
                Ok(())
            }
            Self::Refused(failure) => write!(f, "{failure}"),
            Self::Stale(accepted) => write!(f, "revision {} is accepted now", accepted.revision),
            Self::FileChanged { expected, file } => {
                write!(
                    f,
                    "nothing accepted: expected {expected}, the file is {file}"
                )
            }
            Self::ChangedAfter { accepted, file } => {
                write!(f, "accepted {}, but the file is {file}", accepted.id)
            }
            Self::Conflict(conflict) => write!(f, "nothing accepted: conflict {conflict}"),
            Self::Unaccepted { written, cause } => {
                write!(f, "written but not accepted: {written}: {cause}")
            }
            Self::AlreadySetUp => f.write_str("already set up"),
            Self::UnknownVersion(id) => write!(f, "no copy of {id}"),
            Self::DamagedCopy { id, waiting: true } => {
                write!(f, "the waiting copy {id} is damaged, forget it")
            }
            Self::DamagedCopy { id, waiting: false } => write!(f, "the copy {id} is damaged"),
            Self::WaitingFull(ids) => write!(f, "{} versions wait for a decision", ids.len()),
            Self::File(error) => write!(f, "{error}"),
            Self::Registry(error) => write!(f, "registry: {error}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<FileError> for Error {
    fn from(error: FileError) -> Self {
        match error {
            FileError::Conflict(conflict) => Self::Conflict(conflict),
            FileError::Rejected(refusal) => Self::Refused(Failure {
                step: Step::Reread,
                refusal,
            }),
            error => Self::File(error),
        }
    }
}

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        Self::File(error.into())
    }
}

impl From<RegistryError> for Error {
    fn from(error: RegistryError) -> Self {
        Self::Registry(error)
    }
}

type Result<T> = std::result::Result<T, Error>;

/// The owner's decision. It names every version that it touches by its whole
/// fingerprint: the one that becomes the database and, when that is not the
/// file itself, what the file held when the owner looked.
#[derive(Clone, Copy, Debug)]
pub struct Decision {
    pub accept: Digest,
    pub replacing: Option<Disk>,
    /// Make a missing registry anew. The numbering starts again.
    pub new_registry: bool,
}

impl Decision {
    /// What the file must be for this decision to count.
    fn expects(&self) -> Disk {
        self.replacing.unwrap_or(Disk::Version(self.accept))
    }
}

/// The accepted database, decrypted.
pub struct Opened<S> {
    pub accepted: Accepted,
    pub snapshot: S,
    /// Everything is written and accepted, but a flush or the cleanup failed.
    /// The next operation repeats it.
    pub unfinished: Option<FileError>,
}

/// The kept copies, after each was read.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Verified {
    pub good: Vec<Digest>,
    pub damaged: Vec<Digest>,
}

/// A foreign version that waits for a decision.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Waiting {
    pub id: Digest,
    /// Nothing can be decided for it any more. `forget` drops it.
    pub damaged: bool,
}

/// What the disk says right now. No password is needed for it.
#[derive(Debug)]
pub struct Status {
    /// Empty if the database can be used.
    pub blocks: Vec<Block>,
    pub accepted: Option<Accepted>,
    /// `None` if the file cannot be read.
    pub file: Option<Disk>,
    /// Every version that the store keeps. Nothing removes one.
    pub copies: Vec<Digest>,
    pub waiting: Vec<Waiting>,
}

/// One version to compare.
#[derive(Clone, Debug)]
pub enum Choice {
    /// What the file holds.
    File,
    Accepted,
    /// The file, a copy or a waiting version, by its fingerprint.
    Known(Digest),
    /// Any other file, such as a conflict copy. It is only read.
    Other(PathBuf),
}

/// One side of a comparison with the key that opens it.
pub struct Side<'a> {
    pub choice: Choice,
    pub key: &'a Key,
}

/// The fingerprint is what a decision about this version names.
#[derive(Debug, PartialEq, Eq)]
pub struct Compared {
    pub id: Digest,
    /// Why the codec could not open it.
    pub refusal: Option<Refusal>,
}

#[derive(Debug)]
pub struct Comparison {
    pub first: Compared,
    pub second: Compared,
    /// A refusal if a side did not open or the comparison did not end.
    pub differences: std::result::Result<Vec<Difference>, Refusal>,
}

/// What `assess` found.
struct Assessment {
    registry: Option<Registry>,
    accepted: Option<Accepted>,
    live: Option<Version>,
    conflicts: Vec<Conflict>,
    blocks: Vec<Block>,
}

/// The parts of a usable state. Anything else is a block.
struct Ready {
    registry: Registry,
    accepted: Accepted,
    live: Version,
}

fn refused(step: Step) -> impl Fn(Refusal) -> Error {
    move |refusal| Error::Refused(Failure { step, refusal })
}

fn state(error: impl fmt::Display) -> Block {
    Block::State(error.to_string())
}

/// The single local writer of one database. It holds the lock while it
/// lives. Every operation begins by finishing or undoing what an interrupted
/// one left, and looks at the disk anew.
pub struct Vault<C> {
    codec: C,
    place: Place,
    files: Files,
}

impl<C: Codec> Vault<C> {
    /// Adopt an existing database: the first accepted revision.
    pub fn set_up(place: Place, codec: C, key: &Key) -> Result<(Self, Opened<C::Snapshot>)> {
        if place.begun()? {
            return Err(Error::AlreadySetUp);
        }
        let copies = Files::siblings(&place.file)?;
        if !copies.is_empty() {
            let blocks = copies.into_iter().map(Block::ConflictCopy);
            return Err(Error::Blocked(blocks.collect()));
        }
        // Nothing is made for a file that the codec refuses.
        let read = existing(&place.file)?.ok_or(Error::Blocked(vec![Block::FileMissing]))?;
        let snapshot = codec.open(&read.bytes, key).map_err(refused(Step::Open))?;
        let files = Files::open(&place.file, &place.state)?;
        let vault = Self {
            codec,
            place,
            files,
        };
        // The lock is held now. Another process may have been faster.
        if os::exists(&vault.place.registry())? {
            return Err(Error::AlreadySetUp);
        }
        let live = vault.placed(Disk::Version(read.id), key, &snapshot)?;
        let mut registry = Registry::create(&vault.place.registry())?;
        let accepted = vault.accept(&mut registry, None, &live)?;
        let opened = Opened {
            accepted,
            snapshot,
            unfinished: None,
        };
        Ok((vault, opened))
    }

    /// Take the lock. The database may be blocked all the same: see `status`.
    pub fn open(place: Place, codec: C) -> Result<Self> {
        let blocked = |block| Error::Blocked(vec![block]);
        // Opening the files makes the state directory. Only the setup may.
        if !place.begun().map_err(|error| blocked(state(error)))? {
            return Err(blocked(Block::NotSetUp));
        }
        let files = Files::open(&place.file, &place.state);
        let files = files.map_err(|error| {
            blocked(match error {
                FileError::Busy => Block::Busy,
                FileError::OtherFile => Block::OtherFile,
                FileError::StateNotApart => Block::StateNotApart,
                FileError::NoDirectory => Block::DirectoryMissing,
                error => state(error),
            })
        })?;
        // A failure is found again and named by the next operation.
        let _ = files.recover();
        Ok(Self {
            codec,
            place,
            files,
        })
    }

    fn assess(&self) -> Assessment {
        let mut blocks = Vec::new();
        if let Err(error) = self.files.recover() {
            blocks.push(state(error));
        }
        let mut accepted = None;
        let registry = Registry::open(&self.place.registry()).and_then(|registry| {
            accepted = registry.accepted()?;
            Ok(registry)
        });
        match &registry {
            Ok(_) if accepted.is_none() => blocks.push(Block::NotAccepted),
            Ok(_) => (),
            Err(RegistryError::Missing) => blocks.push(Block::RegistryMissing),
            Err(error) => blocks.push(Block::Registry(error.clone())),
        }
        let mut registry = registry.ok();
        if let Some(accepted) = &accepted {
            // Without its copy there is no way back to the accepted revision
            // once the file changes.
            match self.files.copies.get(&accepted.id) {
                Ok(Some(_)) => (),
                Ok(None) => blocks.push(Block::CopyMissing(accepted.id)),
                Err(FileError::Damaged(id)) => blocks.push(Block::CopyDamaged(id)),
                Err(error) => blocks.push(state(error)),
            }
        }
        let live = match self.files.live() {
            Ok(live) => {
                if live.is_none() {
                    blocks.push(Block::FileMissing);
                }
                live
            }
            Err(error) => {
                blocks.push(Block::FileUnreadable(error.to_string()));
                None
            }
        };
        if let (Some(known), Some(accepted), Some(live)) = (&registry, &accepted, &live)
            && live.id != accepted.id
        {
            match known.earlier(accepted, &live.id) {
                Ok(Some(revision)) => blocks.push(Block::OldVersion(revision)),
                Ok(None) => blocks.push(Block::ExternalChange(live.id)),
                Err(error) => {
                    blocks.push(Block::Registry(error));
                    registry = None;
                }
            }
        }
        let conflicts = self.files.conflicts().unwrap_or_else(|error| {
            blocks.push(state(error));
            Vec::new()
        });
        blocks.extend(conflicts.iter().cloned().map(Block::Conflict));
        match Files::siblings(&self.place.file) {
            Ok(names) => blocks.extend(names.into_iter().map(Block::ConflictCopy)),
            Err(error) => blocks.push(Block::FileUnreadable(error.to_string())),
        }
        Assessment {
            registry,
            accepted,
            live,
            conflicts,
            blocks,
        }
    }

    fn ready(&self) -> Result<Ready> {
        match self.assess() {
            Assessment {
                registry: Some(registry),
                accepted: Some(accepted),
                live: Some(live),
                blocks,
                ..
            } if blocks.is_empty() => Ok(Ready {
                registry,
                accepted,
                live,
            }),
            found => Err(Error::Blocked(found.blocks)),
        }
    }

    pub fn status(&mut self) -> Status {
        let found = self.assess();
        let mut blocks = found.blocks;
        let unreadable = blocks
            .iter()
            .any(|block| matches!(block, Block::FileUnreadable(_)));
        let copies = self.files.copies.list().unwrap_or_else(|error| {
            blocks.push(state(error));
            Vec::new()
        });
        let waiting = self.files.waiting.list().unwrap_or_else(|error| {
            blocks.push(state(error));
            Vec::new()
        });
        let waiting = waiting.into_iter().map(|id| Waiting {
            id,
            damaged: !matches!(self.files.waiting.get(&id), Ok(Some(_))),
        });
        Status {
            accepted: found.accepted,
            file: (found.live.is_some() || !unreadable).then(|| Disk::of(&found.live)),
            copies,
            waiting: waiting.collect(),
            blocks,
        }
    }

    /// Open the accepted database. Anything else in the file is a block.
    pub fn read(&mut self, key: &Key) -> Result<Opened<C::Snapshot>> {
        let state = self.ready()?;
        let snapshot = self.codec.open(&state.live.bytes, key);
        Ok(Opened {
            accepted: state.accepted,
            snapshot: snapshot.map_err(refused(Step::Open))?,
            unfinished: None,
        })
    }

    /// Apply the edits to the accepted revision and accept the result as the
    /// next one. `base` is the revision that the owner edited. `now` is the
    /// time of the change in Unix seconds.
    pub fn save(
        &mut self,
        key: &Key,
        base: &Accepted,
        edits: &[Edit],
        now: i64,
    ) -> Result<Opened<C::Snapshot>> {
        let mut state = self.ready()?;
        if state.accepted != *base {
            return Err(Error::Stale(state.accepted));
        }
        let prepared =
            prepare(&self.codec, key, &state.live.bytes, edits, now).map_err(Error::Refused)?;
        let check = |bytes: &[u8]| self.codec.check(bytes, key, prepared.snapshot());
        let live = Some(&state.live);
        let written = self.files.replace(live, prepared.file(), false, &check)?;
        let version = written.version;
        // The file itself, reread after the exchange.
        let unaccepted = |cause: Error| Error::Unaccepted {
            written: version.id,
            cause: Box::new(cause),
        };
        check(&version.bytes).map_err(|refusal| unaccepted(refused(Step::Reread)(refusal)))?;
        let accepted = self.accept(&mut state.registry, Some(&state.accepted), &version)?;
        Ok(Opened {
            accepted,
            snapshot: prepared.into_snapshot(),
            unfinished: written.unfinished,
        })
    }

    /// Keep a copy of what is about to be accepted, then record it.
    fn accept(
        &self,
        registry: &mut Registry,
        current: Option<&Accepted>,
        version: &Version,
    ) -> Result<Accepted> {
        let recorded = self
            .files
            .copies
            .keep(version)
            .map_err(Error::from)
            .and_then(|()| Ok(registry.accept(current, version.id)?));
        recorded.map_err(|cause| Error::Unaccepted {
            written: version.id,
            cause: Box::new(cause),
        })
    }

    /// The last look at the file before something is accepted: it must hold
    /// the expected version, and the codec must find the snapshot in it.
    fn placed(&self, expected: Disk, key: &Key, snapshot: &C::Snapshot) -> Result<Version> {
        let live = self.files.live()?;
        match live {
            Some(live) if Disk::Version(live.id) == expected => {
                let checked = self.codec.check(&live.bytes, key, snapshot);
                checked.map_err(refused(Step::Reread))?;
                Ok(live)
            }
            other => Err(Error::FileChanged {
                expected,
                file: Disk::of(&other),
            }),
        }
    }

    /// Check the file, the registry and every kept copy against each other.
    /// A damaged copy of an earlier version is no block: it is named here.
    pub fn verify(&mut self, key: &Key) -> Result<Verified> {
        self.read(key)?;
        let mut found = Verified::default();
        for id in self.files.copies.list()? {
            // Compares the fingerprint of the content with the name.
            match self.files.copies.get(&id) {
                Ok(Some(_)) => found.good.push(id),
                Ok(None) | Err(FileError::Damaged(_)) => found.damaged.push(id),
                Err(error) => return Err(error.into()),
            }
        }
        Ok(found)
    }

    /// A version that a copy or a waiting version still holds.
    fn kept(&self, id: &Digest) -> Result<Version> {
        let mut failure = Error::UnknownVersion(*id);
        for (copies, waiting) in [(&self.files.copies, false), (&self.files.waiting, true)] {
            match copies.get(id) {
                Ok(Some(version)) => return Ok(version),
                Ok(None) => (),
                Err(FileError::Damaged(id)) => failure = Error::DamagedCopy { id, waiting },
                Err(error) => return Err(error.into()),
            }
        }
        Err(failure)
    }

    fn choose(&self, found: &Assessment, choice: &Choice) -> Result<Version> {
        let missing = || Error::Blocked(vec![Block::FileMissing]);
        match choice {
            Choice::File => found.live.clone().ok_or_else(missing),
            Choice::Other(path) => existing(path)?.ok_or_else(missing),
            Choice::Accepted => match &found.accepted {
                Some(accepted) => self.choose(found, &Choice::Known(accepted.id)),
                None => Err(Error::Blocked(found.blocks.clone())),
            },
            Choice::Known(id) => match &found.live {
                Some(live) if live.id == *id => Ok(live.clone()),
                _ => self.kept(id),
            },
        }
    }

    /// Drop the waiting versions that the copies hold as well. Nothing is
    /// lost by that: nothing removes a copy.
    fn settle_waiting(&self) -> Result<()> {
        for id in self.files.waiting.list()? {
            if let Ok(Some(_)) = self.files.copies.get(&id) {
                self.files.waiting.remove(&id)?;
            }
        }
        Ok(())
    }

    /// Compare two versions for the owner. Works while blocked.
    ///
    /// A version that is kept nowhere yet is kept among the waiting ones
    /// before anything of it is shown, also when the codec cannot open it. A
    /// decision for it then stays possible after another writer has replaced
    /// the file.
    pub fn compare(&mut self, first: Side, second: Side) -> Result<Comparison> {
        let found = self.assess();
        let versions = [
            self.choose(&found, &first.choice)?,
            self.choose(&found, &second.choice)?,
        ];
        self.settle_waiting()?;
        let mut new = Vec::new();
        for version in &versions {
            match self.kept(&version.id) {
                Ok(_) => (),
                // A damaged copy is made good again from what is at hand.
                Err(Error::UnknownVersion(_) | Error::DamagedCopy { .. }) => new.push(version),
                Err(error) => return Err(error),
            }
        }
        let mut waiting = self.files.waiting.list()?;
        waiting.extend(new.iter().map(|version| version.id));
        waiting.sort_unstable();
        waiting.dedup();
        if !new.is_empty() && waiting.len() > WAITING {
            return Err(Error::WaitingFull(self.files.waiting.list()?));
        }
        for version in new {
            self.files.waiting.keep(version)?;
        }
        let [before, after] = [(&versions[0], first.key), (&versions[1], second.key)]
            .map(|(version, key)| self.codec.open(&version.bytes, key));
        let compared = |version: &Version, opened: &std::result::Result<_, Refusal>| Compared {
            id: version.id,
            refusal: opened.as_ref().err().copied(),
        };
        Ok(Comparison {
            first: compared(&versions[0], &before),
            second: compared(&versions[1], &after),
            differences: before.and_then(|before| self.codec.compare(&before, &after?)),
        })
    }

    /// Drop a foreign version that waits. This reaches no copy of a version
    /// that was accepted or displaced.
    pub fn forget(&mut self, id: &Digest) -> Result<()> {
        self.files.recover()?;
        if !self.files.waiting.list()?.contains(id) {
            return Err(Error::UnknownVersion(*id));
        }
        Ok(self.files.waiting.remove(id)?)
    }

    /// The owner's decision after comparing: this exact version is the
    /// database. It also brings the accepted revision back, and makes its
    /// lost copy good again.
    ///
    /// A decision counts for the file that the owner saw and for no other.
    /// Without `replacing` the file must hold the accepted version itself.
    /// With it the file must hold the named version, or be gone, and the
    /// accepted version is put in its place. If the file is anything else
    /// when the decision arrives, when the files are exchanged or at the last
    /// look before the registry is written, nothing is accepted and the block
    /// stays.
    ///
    /// The codec must open the version. A missing registry is made anew only
    /// on request. A damaged one and a conflict copy are left for the owner
    /// to move away first.
    pub fn decide(&mut self, key: &Key, decision: &Decision) -> Result<Opened<C::Snapshot>> {
        let found = self.assess();
        let mut stops = found.blocks.clone();
        stops.retain(|block| match block {
            Block::RegistryMissing => !decision.new_registry,
            Block::Registry(_)
            | Block::ConflictCopy(_)
            | Block::State(_)
            | Block::FileUnreadable(_) => true,
            _ => false,
        });
        if !stops.is_empty() {
            return Err(Error::Blocked(stops));
        }
        let file = Disk::of(&found.live);
        let expected = decision.expects();
        if file != expected {
            return Err(Error::FileChanged { expected, file });
        }
        let chosen = self.choose(&found, &Choice::Known(decision.accept))?;
        let snapshot = self.codec.open(&chosen.bytes, key);
        let snapshot = snapshot.map_err(refused(Step::Open))?;
        let accept = Disk::Version(decision.accept);
        let mut unfinished = None;
        if file == accept {
            // The copy of what is about to be accepted. Writing it takes the
            // longest, so it is done before the last look, not after it.
            self.files.copies.keep(&chosen)?;
        } else {
            let check = |bytes: &[u8]| self.codec.check(bytes, key, &snapshot);
            let live = found.live.as_ref();
            // The files are compared once more with what the owner saw, and
            // what is displaced is kept.
            let written = self.files.replace(live, &chosen.bytes, true, &check);
            unfinished = match written {
                Ok(written) => written.unfinished,
                Err(FileError::Appeared) => {
                    let file = Disk::of(&self.files.live()?);
                    return Err(Error::FileChanged { expected, file });
                }
                Err(error) => return Err(error.into()),
            };
        }
        // After this look only the state directory is written.
        let placed = self.placed(accept, key, &snapshot)?;
        // Not before: a decision that does not count makes no registry.
        let mut registry = match found.registry {
            Some(registry) => registry,
            None => Registry::create(&self.place.registry())?,
        };
        let accepted = match found.accepted {
            // Nothing new to record: the accepted revision is in place again.
            Some(accepted) if accepted.id == placed.id => {
                self.files.copies.keep(&placed)?;
                accepted
            }
            current => self.accept(&mut registry, current.as_ref(), &placed)?,
        };
        // Only now is the decision carried out. An interruption before this
        // leaves the conflict open, so the state never looks settled.
        for conflict in &found.conflicts {
            self.files.close(conflict)?;
        }
        // The copies hold what was accepted and what was displaced. The next
        // comparison repeats this if it fails here.
        let settled = self.settle_waiting();
        // A writer that came after the last look is found by the next
        // operation in any case. Say it now, not with a success.
        let file = Disk::of(&self.files.live()?);
        if file != accept {
            return Err(Error::ChangedAfter { accepted, file });
        }
        if let Err(Error::File(error)) = settled {
            unfinished = unfinished.or(Some(error));
        }
        Ok(Opened {
            accepted,
            snapshot,
            unfinished,
        })
    }
}
