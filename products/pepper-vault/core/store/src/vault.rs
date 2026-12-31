//! From an accepted revision to the next one, and what blocks the way.
//!
//! This module only orders the steps of the codec, the files and the
//! registry. It refuses to go on when the file, the registry and the copy of
//! the accepted revision do not tell one story.
use crate::files::{
    Check, Conflict, Digest, Error as FileError, Files, Resting, Version, existing, write_backup,
};
use crate::os;
use crate::prepare::{Failure, Prepared, Step, encrypted, prepare, writable};
use crate::registry::{Accepted, Backup, Error as RegistryError, Registry};
use pepper_vault_codec::{Codec, Difference, Edit, Key, Refusal};
use std::fmt;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

/// How many foreign versions may wait for the owner's decision at a time.
/// Each takes up to `LIMIT` bytes of the state directory.
pub const WAITING: usize = 4;

/// One database file and its state directory.
///
/// The state must lie outside synchronization and belongs to this file
/// alone. Relative paths are resolved once, when the vault is opened. To give
/// one file always the same state directory is the caller's duty: writers
/// with different ones exclude each other, but each knows only the revisions
/// that it accepted itself.
#[derive(Clone, Debug)]
pub struct Place {
    pub file: PathBuf,
    pub state: PathBuf,
}

impl Place {
    /// The same place with the paths that they mean now. Both are resolved
    /// against one look at the working directory: it can change at any time.
    fn resolved(&self) -> std::result::Result<Self, FileError> {
        let name = self.file.file_name().ok_or(FileError::NotRegular)?;
        let here = match self.file.is_absolute() && self.state.is_absolute() {
            true => PathBuf::new(),
            false => os::working_directory()?,
        };
        let (file, state) = (here.join(&self.file), here.join(&self.state));
        // On Windows "C:name" means another directory for each drive.
        if !file.is_absolute() || !state.is_absolute() {
            return Err(ErrorKind::InvalidInput.into());
        }
        let parent = os::absolute(file.parent().unwrap_or(&file));
        let parent = parent.map_err(|error| match error.kind() {
            ErrorKind::NotFound => FileError::NoDirectory,
            _ => FileError::Io(error),
        })?;
        Ok(Self {
            file: parent.join(os::spelled(&parent.join(name))?),
            state: os::resolve(&state)?,
        })
    }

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
    /// Another account of this computer can change the file, for this reason.
    /// The lock does not reach it on this system.
    OthersCanChange(String),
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
            Self::OthersCanChange(reason) => {
                write!(f, "another account can change the file: {reason}")
            }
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
    /// Nothing was accepted: the file is not what the decision is for, or no
    /// longer what was written. Look and compare again, then decide with the
    /// new fingerprints.
    FileChanged {
        expected: Disk,
        file: Disk,
    },
    /// This revision is recorded, and the file was changed while it was
    /// written. It is blocked again.
    ChangedAfter {
        accepted: Accepted,
        file: Disk,
    },
    /// The registry holds this revision, and another step failed: the last
    /// flush of the registry, the copy, the closing of a decided conflict or
    /// a look at the file. The next look tells whether something blocks.
    AfterAcceptance {
        accepted: Accepted,
        cause: Box<Error>,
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
    /// The file holds this version, and the registry failed so that nobody
    /// knows whether it says so. The next look tells.
    Uncertain {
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
            Self::Uncertain { written, cause } => {
                write!(f, "written, and perhaps accepted: {written}: {cause}")
            }
            Self::AfterAcceptance { accepted, cause } => {
                write!(f, "accepted {}, but not completed: {cause}", accepted.id)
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

/// One of the two phrases of a change, each with its key file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phrase {
    Former,
    New,
}

/// Why a change of the phrase did not go through.
#[derive(Debug)]
pub enum KeyError {
    /// The new phrase, with its key file, opens the database already. Nothing
    /// was done.
    SamePhrase,
    Failed {
        /// The phrase of the version that the file holds. If it cannot be read
        /// now, of the one that was last read from it or put there.
        ///
        /// `None` if neither of the two opens it, as after a wrong former phrase
        /// or when another writer was faster, or if nobody knows what it holds:
        /// it was never read, or the exchange itself failed and nobody could
        /// look.
        opens: Option<Phrase>,
        cause: Box<Error>,
    },
}

impl fmt::Display for KeyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (opens, cause) = match self {
            Self::SamePhrase => return f.write_str("the new phrase is the present one"),
            Self::Failed { opens, cause } => (opens, cause),
        };
        let opens = match opens {
            Some(Phrase::Former) => "the former phrase opens the file",
            Some(Phrase::New) => "the new phrase opens the file",
            None => "it is not known that one of the phrases opens the file",
        };
        write!(f, "{cause}; {opens}")
    }
}

impl std::error::Error for KeyError {}

/// The owner's decision. It names every version that it touches by its whole
/// fingerprint: the one that becomes the database and, when that is not the
/// file itself, what the file held when the owner looked. It closes the
/// conflicts that it names and no other.
#[derive(Clone, Debug)]
pub struct Decision {
    pub accept: Digest,
    pub replacing: Option<Disk>,
    /// The open conflicts as the owner saw them. If there is another one now,
    /// or one of them has a version more, the decision does not count.
    pub conflicts: Vec<Conflict>,
    /// Make a missing registry anew. The numbering starts again.
    pub new_registry: bool,
}

impl Decision {
    /// What the file must be for this decision to count.
    fn expects(&self) -> Disk {
        self.replacing.unwrap_or(Disk::Version(self.accept))
    }
}

/// The accepted database, decrypted. After a save or a decision it means that
/// the new version is flushed, that everything it displaced was read and is
/// kept, that the registry holds the revision, and that the last look found
/// the file, the registry and the copy in agreement.
pub struct Opened<S> {
    pub accepted: Accepted,
    pub snapshot: S,
    /// Temporary files that are still there, and why. The next operation
    /// looks at them again.
    pub unfinished: Option<FileError>,
    /// The key does not open the revision that was accepted before, or that one
    /// could not be read. **The whole database is under another phrase now.**
    /// After a decision for a version from another device this can be the phrase
    /// from before a change: `change_key` brings the new one back.
    pub phrase_changed: bool,
}

/// A backup that was reread from its directory and opened.
#[derive(Debug, PartialEq, Eq)]
pub struct BackedUp {
    /// The new file in the directory that the owner chose.
    pub name: String,
    pub backup: Backup,
    /// The backup is good, and the registry could not remember it.
    pub unrecorded: Option<RegistryError>,
}

/// The kept copies, after each was read.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Verified {
    /// Sound, and the key opens them.
    pub good: Vec<Digest>,
    /// Sound: each still is the version that it is named after. The key does not
    /// open them. `Reason::Authentication` means another phrase or key file, as
    /// for every copy from before a change of the phrase.
    pub refused: Vec<(Digest, Refusal)>,
    pub damaged: Vec<Digest>,
    /// Accepted once, and no copy is there.
    pub missing: Vec<Digest>,
}

/// A foreign version that waits for a decision.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Waiting {
    pub id: Digest,
    pub copy: WaitingCopy,
}

/// The state of the copy of a waiting version.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WaitingCopy {
    Good,
    /// Nothing can be decided for it any more. `forget` drops it.
    Damaged,
    /// It could not be read now, for this reason. It may be good.
    Unreadable(String),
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
    /// Displaced files that are still next to the database. They do not block.
    /// `discard` drops one that no program is known to have open.
    pub resting: Vec<Resting>,
    /// The last verified backup, `None` if there was none yet. An error means
    /// that nobody can tell. It is no block by itself.
    pub backup: std::result::Result<Option<Backup>, RegistryError>,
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

pub struct Comparison<S> {
    pub first: Compared,
    pub second: Compared,
    /// A refusal if a side did not open or the comparison did not end.
    pub differences: std::result::Result<Vec<Difference>, Refusal>,
    /// Both versions decrypted, in the order of the sides: for showing where
    /// they differ. `None` where `refusal` says why.
    pub snapshots: [Option<S>; 2],
}

/// Without the snapshots: nothing of a database is printed.
impl<S> fmt::Debug for Comparison<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Comparison")
            .field("first", &self.first)
            .field("second", &self.second)
            .field("differences", &self.differences)
            .finish_non_exhaustive()
    }
}

/// What `assess` found.
struct Assessment {
    registry: Option<Registry>,
    accepted: Option<Accepted>,
    live: Option<Version>,
    conflicts: Vec<Conflict>,
    resting: Vec<Resting>,
    backup: std::result::Result<Option<Backup>, RegistryError>,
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

/// The registry holds the revision, and this step failed.
fn after<E: Into<Error>>(accepted: Accepted) -> impl Fn(E) -> Error {
    move |cause| Error::AfterAcceptance {
        accepted,
        cause: Box::new(cause.into()),
    }
}

/// The date and time of the Unix time `now`, fit for a file name on every
/// system.
fn utc(now: i64) -> String {
    let (days, second) = (now.div_euclid(86400), now.rem_euclid(86400));
    // Years from March, so that a leap day is the last one. 400 of them have
    // 146097 days, and day 0 is 719468 days after the first of March of year 0.
    let days = days + 719_468;
    let (era, day) = (days.div_euclid(146_097), days.rem_euclid(146_097));
    let year = (day - day / 1460 + day / 36524 - day / 146_096) / 365;
    let day = day - (365 * year + year / 4 - year / 100);
    let month = (5 * day + 2) / 153;
    let date = day - (153 * month + 2) / 5 + 1;
    let month = if month < 10 { month + 3 } else { month - 9 };
    let year = year + era * 400 + i64::from(month <= 2);
    let (hour, minute, second) = (second / 3600, second / 60 % 60, second % 60);
    format!("{year:04}-{month:02}-{date:02} {hour:02}-{minute:02}-{second:02} UTC")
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
        let place = place.resolved()?;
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
        let check = |bytes: &[u8]| vault.codec.check(bytes, key, &snapshot);
        let accepted = vault.accept(None, None, &read, &check, false)?;
        vault.last_look(accepted)?;
        let opened = Opened {
            accepted,
            snapshot,
            unfinished: None,
            phrase_changed: false,
        };
        Ok((vault, opened))
    }

    /// Take the lock. The database may be blocked all the same: see `status`.
    pub fn open(place: Place, codec: C) -> Result<Self> {
        let blocked = |error| {
            Error::Blocked(vec![match error {
                FileError::Busy => Block::Busy,
                FileError::OtherFile => Block::OtherFile,
                FileError::StateNotApart => Block::StateNotApart,
                FileError::OthersCanChange(reason) => Block::OthersCanChange(reason),
                FileError::NoDirectory => Block::DirectoryMissing,
                error => state(error),
            }])
        };
        let place = place.resolved().map_err(blocked)?;
        // Opening the files makes the state directory. Only the setup may.
        if !place.begun().map_err(|error| blocked(error.into()))? {
            return Err(Error::Blocked(vec![Block::NotSetUp]));
        }
        let files = Files::open(&place.file, &place.state).map_err(blocked)?;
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
        // The rights can change while the vault is open.
        match self.files.exposed() {
            Ok(None) => (),
            Ok(Some(reason)) => blocks.push(Block::OthersCanChange(reason)),
            Err(error) => blocks.push(Block::FileUnreadable(error.to_string())),
        }
        let resting = self.files.recover().unwrap_or_else(|error| {
            blocks.push(state(error));
            Vec::new()
        });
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
        let backup = match &registry {
            Ok(registry) => registry.backup(),
            Err(error) => Err(error.clone()),
        };
        let mut registry = registry.ok();
        if let Some(accepted) = &accepted {
            // Without its copy there is no way back to the accepted revision
            // once the file changes.
            match self.files.copies.get(&accepted.id) {
                Ok(Some(_)) => (),
                Ok(None) => blocks.push(Block::CopyMissing(accepted.id)),
                Err(FileError::Damaged(id)) => blocks.push(Block::CopyDamaged(id)),
                Err(error) => {
                    blocks.push(Block::State(format!("{}.kdbx: {error}", accepted.id)));
                }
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
            resting,
            backup,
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
            copy: match self.files.waiting.get(&id) {
                Ok(Some(_)) => WaitingCopy::Good,
                Err(FileError::Damaged(_)) => WaitingCopy::Damaged,
                Ok(None) => WaitingCopy::Unreadable("it is gone".into()),
                Err(error) => WaitingCopy::Unreadable(error.to_string()),
            },
        });
        Status {
            backup: found.backup,
            accepted: found.accepted,
            file: (found.live.is_some() || !unreadable).then(|| Disk::of(&found.live)),
            copies,
            waiting: waiting.collect(),
            resting: found.resting,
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
            phrase_changed: false,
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
        let state = self.ready()?;
        if state.accepted != *base {
            return Err(Error::Stale(state.accepted));
        }
        let prepared =
            prepare(&self.codec, key, &state.live.bytes, edits, now).map_err(Error::Refused)?;
        self.put(key, state, prepared, false)
    }

    /// Encrypt the accepted revision with another key and accept the result as
    /// the next one. The content stays the same. `former` has to open it, and
    /// `new` must not: a success means that the former phrase opens it no more.
    ///
    /// Copies and versions on other devices keep the former key: see `verify`
    /// and `compare`.
    pub fn change_key(
        &mut self,
        former: &Key,
        new: &Key,
    ) -> std::result::Result<Opened<C::Snapshot>, KeyError> {
        let mut known = Vec::new();
        match self.rekey(former, new, &mut known) {
            Ok(Some(opened)) => Ok(opened),
            Ok(None) => Err(KeyError::SamePhrase),
            Err(cause) => Err(KeyError::Failed {
                opens: self.opens(former, new, &known),
                cause: Box::new(cause),
            }),
        }
    }

    /// `None` if both keys open the accepted revision. Notes in `known` which
    /// phrase opens which version.
    fn rekey(
        &self,
        former: &Key,
        new: &Key,
        known: &mut Vec<(Digest, Phrase)>,
    ) -> Result<Option<Opened<C::Snapshot>>> {
        let state = self.ready()?;
        let live = &state.live;
        let snapshot = writable(&self.codec, former, &live.bytes).map_err(Error::Refused)?;
        known.push((live.id, Phrase::Former));
        // Only the codec can tell: two key files may hold one key.
        if self.codec.open(&live.bytes, new).is_ok() {
            return Ok(None);
        }
        let prepared = encrypted(&self.codec, new, snapshot).map_err(Error::Refused)?;
        known.push((Digest::of(prepared.file()), Phrase::New));
        self.put(new, state, prepared, true).map(Some)
    }

    /// Which phrase opens the file after a change that failed.
    fn opens(&self, former: &Key, new: &Key, known: &[(Digest, Phrase)]) -> Option<Phrase> {
        let live = self.files.live().ok().flatten();
        // What the last look or the exchange has shown is not forgotten when the
        // file cannot be read any more.
        let id = self.files.last_known()?;
        let known = known.iter().find(|(version, _)| *version == id);
        if let Some((_, phrase)) = known {
            return Some(*phrase);
        }
        // Another writer's.
        let fits = |key| self.codec.open(&live.as_ref()?.bytes, key).ok();
        if fits(new).is_some() {
            return Some(Phrase::New);
        }
        fits(former).map(|_| Phrase::Former)
    }

    /// Put a new version in the place of the accepted one and accept it.
    fn put(
        &self,
        key: &Key,
        state: Ready,
        prepared: Prepared<C::Snapshot>,
        phrase_changed: bool,
    ) -> Result<Opened<C::Snapshot>> {
        let check = |bytes: &[u8]| self.codec.check(bytes, key, prepared.snapshot());
        let live = Some(&state.live);
        let written = self.files.replace(live, prepared.file(), &[], &check)?;
        let accepted = self.accept(
            Some(state.registry),
            Some(state.accepted),
            &written.version,
            &check,
            phrase_changed,
        )?;
        self.last_look(accepted)?;
        Ok(Opened {
            accepted,
            snapshot: prepared.into_snapshot(),
            unfinished: written.unfinished,
            phrase_changed,
        })
    }

    /// Accept the version that was read from the file: keep a copy, look at
    /// the file again, record the revision. The caller then takes the
    /// `last_look`.
    ///
    /// `check` finds the expected snapshot in what was reread. Without a
    /// `registry` a new one is made. An accepted version that is in place
    /// again is not recorded anew.
    fn accept(
        &self,
        registry: Option<Registry>,
        current: Option<Accepted>,
        version: &Version,
        check: Check,
        phrase_changed: bool,
    ) -> Result<Accepted> {
        let written = version.id;
        // The accepted version may be in place again.
        let again = current.filter(|current| current.id == written);
        let failed = |cause: Error| match again {
            Some(accepted) => after(accepted)(cause),
            None => Error::Unaccepted {
                written,
                cause: Box::new(cause),
            },
        };
        // Writing the copy takes the longest, so it is not done after the
        // look.
        let kept = self.files.copies.keep(version);
        kept.map_err(|error| failed(error.into()))?;
        let expected = Disk::Version(written);
        match self.files.live() {
            Ok(Some(live)) if live.id == written => {
                check(&live.bytes).map_err(|refusal| failed(refused(Step::Reread)(refusal)))?
            }
            Ok(other) => {
                let file = Disk::of(&other);
                return Err(Error::FileChanged { expected, file });
            }
            Err(error) => return Err(failed(error.into())),
        }
        // After this look only the state directory is written.
        if let Some(accepted) = again {
            return Ok(accepted);
        }
        let registry = match registry {
            Some(registry) => registry,
            // Not before: a decision that does not count makes no registry.
            None => {
                Registry::create(&self.place.registry()).map_err(|error| failed(error.into()))?
            }
        };
        self.record(registry, current, written, phrase_changed)
    }

    /// Record the next revision. An error of the registry does not tell
    /// whether the commit went through, so look.
    fn record(
        &self,
        mut registry: Registry,
        current: Option<Accepted>,
        written: Digest,
        phrase_changed: bool,
    ) -> Result<Accepted> {
        let cause = match registry.accept(current.as_ref(), written, phrase_changed) {
            Ok(accepted) => return Ok(accepted),
            Err(cause) => cause,
        };
        drop(registry);
        let path = self.place.registry();
        let next = Accepted {
            revision: current.map_or(0, |current| current.revision) + 1,
            id: written,
        };
        let found = Registry::open(&path).and_then(|registry| registry.accepted());
        match found {
            // It did, but a flush may be missing. To repeat it proves
            // nothing: a system may report a lost write only once.
            Ok(Some(found)) if found == next => Err(after(next)(cause)),
            Ok(_) => Err(Error::Unaccepted {
                written,
                cause: Box::new(cause.into()),
            }),
            Err(_) => Err(Error::Uncertain {
                written,
                cause: Box::new(cause.into()),
            }),
        }
    }

    /// The last step of everything that accepts a revision. A writer that
    /// comes after it is found by the next operation. Say what is known now,
    /// not a success.
    fn last_look(&self, accepted: Accepted) -> Result<()> {
        let live = self.files.live().map_err(after(accepted))?;
        match Disk::of(&live) {
            file if file == Disk::Version(accepted.id) => Ok(()),
            file => Err(Error::ChangedAfter { accepted, file }),
        }
    }

    /// Write the accepted revision into a directory that the owner chose, as a
    /// new file named after the database and `now`, in Unix seconds. `Ok` means
    /// that it was flushed, reread from there and opened with `key`, and that it
    /// holds what the database holds.
    pub fn back_up(&mut self, key: &Key, directory: &Path, now: i64) -> Result<BackedUp> {
        let mut state = self.ready()?;
        let snapshot = self.codec.open(&state.live.bytes, key);
        let snapshot = snapshot.map_err(refused(Step::Open))?;
        let directory = os::absolute(directory).map_err(|error| match error.kind() {
            ErrorKind::NotFound => FileError::NoDirectory,
            _ => FileError::Io(error),
        })?;
        if self.place.file.parent() == Some(&*directory) || directory.starts_with(&self.place.state)
        {
            return Err(FileError::BackupNotApart.into());
        }
        let stem = self.place.file.file_stem().unwrap_or_default();
        let name = format!("{} {}.kdbx", stem.to_string_lossy(), utc(now));
        let check = |bytes: &[u8]| self.codec.check(bytes, key, &snapshot);
        write_backup(&directory, &name, &state.live.bytes, &check)?;
        let backup = Backup {
            time: now,
            id: state.accepted.id,
            phrase_changed: false,
        };
        Ok(BackedUp {
            name,
            backup,
            unrecorded: state.registry.backed_up(&backup).err(),
        })
    }

    /// Whether `file_key` opens this backup, and how it differs from the
    /// accepted revision, which comes first. The file is only read. Works while
    /// blocked, as long as the accepted revision or its copy is there. After a
    /// change of the phrase the two keys may differ.
    pub fn check_backup(
        &mut self,
        key: &Key,
        file: &Path,
        file_key: &Key,
    ) -> Result<Comparison<C::Snapshot>> {
        let found = self.assess();
        let accepted = self.choose(&found, &Choice::Accepted)?;
        let backup = existing(file)?.ok_or(FileError::from(ErrorKind::NotFound))?;
        Ok(self.compared([&accepted, &backup], [key, file_key]))
    }

    /// Check the file, the registry and every kept copy against each other.
    /// A lost or damaged copy of an earlier version is no block: it is named
    /// here. Opening every copy takes one derivation of the key for each.
    pub fn verify(&mut self, key: &Key) -> Result<Verified> {
        let state = self.ready()?;
        self.codec
            .open(&state.live.bytes, key)
            .map_err(refused(Step::Open))?;
        let copies = self.files.copies.list()?;
        let mut missing: Vec<_> = state.registry.rows()?;
        missing.retain(|(_, row)| !copies.contains(&row.id));
        let mut found = Verified {
            missing: missing.into_iter().map(|(_, row)| row.id).collect(),
            ..Verified::default()
        };
        found.missing.sort_unstable();
        found.missing.dedup();
        for id in copies {
            // Compares the fingerprint of the content with the name.
            match self.files.copies.get(&id) {
                Ok(Some(version)) => match self.codec.open(&version.bytes, key) {
                    Ok(_) => found.good.push(id),
                    Err(refusal) => found.refused.push((id, refusal)),
                },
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
    pub fn compare(&mut self, first: Side, second: Side) -> Result<Comparison<C::Snapshot>> {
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
        let [before, after] = &versions;
        Ok(self.compared([before, after], [first.key, second.key]))
    }

    /// Open two versions, each with its key, and compare them.
    fn compared(&self, versions: [&Version; 2], keys: [&Key; 2]) -> Comparison<C::Snapshot> {
        let open = |side: usize| self.codec.open(&versions[side].bytes, keys[side]);
        let (before, after) = (open(0), open(1));
        let compared = |version: &Version, opened: &std::result::Result<_, Refusal>| Compared {
            id: version.id,
            refusal: opened.as_ref().err().copied(),
        };
        Comparison {
            first: compared(versions[0], &before),
            second: compared(versions[1], &after),
            differences: match (&before, &after) {
                (Ok(before), Ok(after)) => self.codec.compare(before, after),
                (Err(refusal), _) | (_, Err(refusal)) => Err(*refusal),
            },
            snapshots: [before.ok(), after.ok()],
        }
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

    /// Drop a displaced file that stays next to the database because the system
    /// cannot tell whether a program still writes to it. The owner answers for
    /// that: what is written to it later is lost. What it holds now has a copy.
    /// A file that a program is known to have open is refused, and so is any
    /// other content. If only files that cannot be read are left, they are
    /// named.
    pub fn discard(&mut self, id: &Digest) -> Result<()> {
        self.files.recover()?;
        match self.files.discard(id)? {
            true => Ok(()),
            false => Err(Error::UnknownVersion(*id)),
        }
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
    /// stays. The same holds for a conflict that the decision does not name.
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
            | Block::OthersCanChange(_)
            | Block::State(_)
            | Block::FileUnreadable(_) => true,
            // The look above may have found it just now.
            Block::Conflict(conflict) => !decision.conflicts.contains(conflict),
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
        // Another version may come with another phrase, and then the whole
        // database gets it.
        let former = found.accepted.filter(|row| row.id != decision.accept);
        let phrase_changed = former.is_some_and(|former| {
            let copy = self.files.copies.get(&former.id).ok().flatten();
            copy.is_none_or(|copy| self.codec.open(&copy.bytes, key).is_err())
        });
        let accept = Disk::Version(decision.accept);
        let check = |bytes: &[u8]| self.codec.check(bytes, key, &snapshot);
        let mut unfinished = None;
        if file != accept {
            let live = found.live.as_ref();
            // The files are compared once more with what the owner saw, and
            // what is displaced is kept.
            match self
                .files
                .replace(live, &chosen.bytes, &decision.conflicts, &check)
            {
                Ok(written) => unfinished = written.unfinished,
                Err(FileError::Appeared) => {
                    let file = Disk::of(&self.files.live()?);
                    return Err(Error::FileChanged { expected, file });
                }
                Err(error) => return Err(error.into()),
            }
        }
        let accepted = self.accept(
            found.registry,
            found.accepted,
            &chosen,
            &check,
            phrase_changed,
        )?;
        // Only now is the decision carried out. An interruption before this
        // leaves the conflict open, so the state never looks settled. All of
        // them are named in the decision.
        for conflict in &found.conflicts {
            self.files.close(conflict).map_err(after(accepted))?;
        }
        // The copies hold what was accepted and what was displaced. The next
        // comparison repeats this if it fails here.
        if let Err(Error::File(error)) = self.settle_waiting() {
            unfinished = unfinished.or(Some(error));
        }
        self.last_look(accepted)?;
        Ok(Opened {
            accepted,
            snapshot,
            unfinished,
            phrase_changed,
        })
    }
}
