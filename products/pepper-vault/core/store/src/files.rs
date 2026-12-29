//! Replaces the one encrypted file of a store so that no version is lost,
//! and keeps verified copies. This layer treats a file as opaque bytes.
use crate::os::{self, DatabaseLock, Writers};
use pepper_vault_codec::Refusal;
use std::fmt;
use std::fs::File;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// First profile limit from S2. Applies to every file read by this crate.
pub const LIMIT: u64 = 64 << 20;

/// How long to wait for another process to finish.
const PATIENCE: Duration = Duration::from_secs(2);

/// The SHA-256 fingerprint of one encrypted version. It names that version
/// wherever the owner decides about it.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Digest(pub [u8; 32]);

impl Digest {
    pub fn of(bytes: &[u8]) -> Self {
        use sha2::Digest as _;
        Self(sha2::Sha256::digest(bytes).into())
    }

    /// Reads all 64 hexadecimal digits. A shorter beginning is no name.
    pub fn parse(digits: &str) -> Option<Self> {
        let mut id = [0; 32];
        if digits.len() != 64 || !digits.bytes().all(|digit| digit.is_ascii_hexdigit()) {
            return None;
        }
        for (index, byte) in id.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&digits[2 * index..][..2], 16).ok()?;
        }
        Some(Self(id))
    }
}

impl fmt::Display for Digest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&hex(&self.0))
    }
}

impl fmt::Debug for Digest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self}")
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Why the files were not read or replaced.
#[derive(Debug)]
pub enum Error {
    /// Another local writer holds the lock.
    Busy,
    /// The content is in the cloud only. Nothing was downloaded.
    Evicted,
    /// A link, a directory or a device instead of a regular file.
    NotRegular,
    TooLarge,
    /// The directory of the file is gone, for example an unplugged volume.
    NoDirectory,
    /// The state directory belongs to another file.
    OtherFile,
    /// The state directory lies in the directory of the file, which is the
    /// synchronized one.
    StateNotApart,
    /// Another account of this computer can change the file, for this reason.
    /// Its lock would not be seen here.
    OthersCanChange(String),
    /// The bytes reread from disk are not what the codec was to find.
    Rejected(Refusal),
    /// Another writer changed or removed the file. Every observed version is
    /// kept, and saving stays blocked until the owner has decided.
    Conflict(Conflict),
    /// Another writer was seen before the exchange, or a conflict grew.
    Unsettled,
    /// A file is in the place that was to be empty. It was left alone.
    Appeared,
    /// A kept copy does not hold the version that it is named after.
    Damaged(Digest),
    /// The file was replaced or may have been, and a step that has to follow
    /// failed: the flush, or the look at the file or at what it displaced.
    /// Nothing is accepted.
    Unconfirmed(Box<Error>),
    /// These replaced files stay under temporary names, because nothing proves
    /// that nobody can write to them. Every operation looks at them again.
    Resting(Vec<Resting>),
    /// The file was not changed. Temporary files may remain until the next
    /// operation.
    Io(io::Error),
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<ErrorKind> for Error {
    fn from(kind: ErrorKind) -> Self {
        Self::Io(kind.into())
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Busy => f.write_str("another writer works on this file"),
            Self::Evicted => f.write_str("the content is not on this device"),
            Self::NotRegular => f.write_str("not a regular file"),
            Self::TooLarge => f.write_str("larger than the limit"),
            Self::NoDirectory => f.write_str("the directory of the file is missing"),
            Self::OtherFile => f.write_str("the state directory belongs to another file"),
            Self::StateNotApart => {
                f.write_str("the state directory lies in the directory of the file")
            }
            Self::OthersCanChange(reason) => write!(f, "another account can change it: {reason}"),
            Self::Rejected(refusal) => write!(f, "reread: {refusal}"),
            Self::Conflict(conflict) => write!(f, "conflict {conflict}"),
            Self::Unsettled => f.write_str("a conflict is open"),
            Self::Appeared => f.write_str("another writer put a file there"),
            Self::Damaged(id) => write!(f, "the copy {id} is damaged"),
            Self::Unconfirmed(cause) => write!(f, "replaced but not confirmed: {cause}"),
            Self::Resting(files) => {
                write!(f, "{} replaced files are left", files.len())?;
                for file in files {
                    write!(f, "; {file}")?;
                }
                Ok(())
            }
            Self::Io(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for Error {}

type Result<T> = std::result::Result<T, Error>;

/// Versions that met while a save ran. All of them are kept.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Conflict {
    pub id: String,
    pub base: Digest,
    pub ours: Digest,
    /// Versions from other writers. Empty if the file was removed or went
    /// back to one of the two versions above.
    pub theirs: Vec<Digest>,
}

impl fmt::Display for Conflict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} base={} ours={}", self.id, self.base, self.ours)?;
        for version in &self.theirs {
            write!(f, " theirs={version}")?;
        }
        Ok(())
    }
}

/// A file that a replacement displaced and that is still next to the database.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resting {
    pub name: String,
    /// What it held at the last look.
    pub id: Digest,
    /// Another program has it open. Otherwise nobody can tell.
    pub open: bool,
}

impl fmt::Display for Resting {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let reason = match self.open {
            true => "another program has it open",
            false => "nobody can tell who has it open",
        };
        write!(f, "{} with {}: {reason}", self.name, self.id)
    }
}

/// Bytes as read from disk together with their fingerprint.
#[derive(Clone, PartialEq)]
pub struct Version {
    pub bytes: Vec<u8>,
    pub id: Digest,
}

impl Version {
    pub fn new(bytes: Vec<u8>) -> Self {
        let id = Digest::of(&bytes);
        Self { bytes, id }
    }
}

fn read(path: &Path) -> Result<Version> {
    Ok(Version::new(os::read(path)?))
}

/// The version at this path, or `None` if there is no file.
pub fn existing(path: &Path) -> Result<Option<Version>> {
    match read(path) {
        Ok(version) => Ok(Some(version)),
        Err(Error::Io(error)) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// The version in a temporary file that was just listed. That it is gone now
/// is a failure, not an answer. On Windows a scanner may hold it for a moment.
fn listed(path: &Path) -> Result<Version> {
    os::patient(|| match read(path) {
        Err(Error::Io(error)) => Err(error),
        found => Ok(found),
    })?
}

/// Incomplete new content.
fn is_draft(path: &Path) -> bool {
    path.extension().is_some_and(|ending| ending == "tmp")
}

/// Write a closed draft, flush it and reread it.
fn write_draft(draft: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = os::create(draft)?;
    // In two parts, so that the tests see a half written file too.
    let (first, second) = bytes.split_at(bytes.len() / 2);
    os::write(&mut file, draft, first)?;
    os::write(&mut file, draft, second)?;
    os::flush(&file, draft)?;
    drop(file);
    if os::read(draft)? != bytes {
        return Err(ErrorKind::InvalidData.into());
    }
    Ok(())
}

/// Write a file of a private directory under a draft name, then give it its
/// own. Only the holder of the lock changes anything there.
fn publish(draft: &Path, path: &Path, bytes: &[u8]) -> Result<()> {
    let result = write_draft(draft, bytes)
        .and_then(|()| Ok(os::rename(draft, path)?))
        .and_then(|()| Ok(os::flush_entry(path)?));
    if result.is_err() {
        // Report the first failure. The next operation removes leftovers.
        let _ = os::remove(draft);
    }
    result
}

fn publish_in(directory: &Path, name: &str, bytes: &[u8]) -> Result<()> {
    let draft = directory.join(format!("{name}.tmp"));
    publish(&draft, &directory.join(name), bytes)
}

/// Remove drafts of a killed or failed `publish_in`. The lock is held, so
/// nobody writes them any more.
fn remove_drafts(directory: &Path) -> Result<()> {
    for name in os::list(directory)? {
        if name.ends_with(".tmp") {
            os::remove(&directory.join(name))?;
        }
    }
    Ok(())
}

/// Encrypted versions in a private directory, each under its fingerprint.
pub struct Copies(PathBuf);

impl Copies {
    fn open(directory: PathBuf) -> Result<Self> {
        os::private_directory(&directory)?;
        Ok(Self(directory))
    }

    fn path(&self, id: &Digest) -> PathBuf {
        self.0.join(format!("{id}.kdbx"))
    }

    /// A copy whose content still has its fingerprint. `None` if there is
    /// no copy, `Damaged` if it holds anything else.
    pub fn get(&self, id: &Digest) -> Result<Option<Version>> {
        match existing(&self.path(id)) {
            Ok(Some(version)) if version.id != *id => Err(Error::Damaged(*id)),
            Err(Error::TooLarge | Error::NotRegular) => Err(Error::Damaged(*id)),
            other => other,
        }
    }

    /// Keep a version, or make a missing or damaged copy good again.
    pub fn keep(&self, version: &Version) -> Result<()> {
        match self.get(&version.id) {
            // An interrupted earlier attempt may not have flushed it.
            Ok(Some(_)) => Ok(os::flush_again(&self.path(&version.id))?),
            Ok(None) | Err(Error::Damaged(_)) => {
                publish_in(&self.0, &format!("{}.kdbx", version.id), &version.bytes)
            }
            Err(error) => Err(error),
        }
    }

    pub fn list(&self) -> Result<Vec<Digest>> {
        let names = os::list(&self.0)?;
        let ids = names.iter().filter_map(|name| name.strip_suffix(".kdbx"));
        Ok(ids.filter_map(Digest::parse).collect())
    }

    pub fn remove(&self, id: &Digest) -> Result<()> {
        os::remove(&self.path(id))?;
        Ok(os::flush_removal(&self.0)?)
    }
}

/// Look at a complete version that was reread from disk.
pub type Check<'a> = &'a dyn Fn(&[u8]) -> std::result::Result<(), Refusal>;

/// A replacement that went through: the file is flushed and holds the new
/// version, and what it displaced was read and is the expected one.
pub struct Written {
    /// Read back from the file.
    pub version: Version,
    /// Why the cleanup did not end. The next operation repeats it.
    pub unfinished: Option<Error>,
}

/// The single local writer of one file.
pub struct Files {
    target: PathBuf,
    /// Holds the lock, the markers of unfinished replacements, the records of
    /// resting files and the conflict records.
    private: PathBuf,
    /// Accepted and displaced versions. Nothing removes one.
    pub copies: Copies,
    /// Foreign versions that wait for the owner's decision.
    pub waiting: Copies,
    // The system releases both locks when the process dies. The first one
    // belongs to the file, whatever the state directory is.
    _database: DatabaseLock,
    // Of the state directory. Never delete the lock file: a second writer
    // could then lock a new one next to the held one.
    _state: File,
}

/// One replacement, as its marker describes it.
struct Save {
    id: String,
    /// `None` if the file was gone and is brought back.
    base: Option<Digest>,
    ours: Digest,
    /// Versions observed by this process, including our own.
    seen: Vec<Version>,
    conflict: bool,
    /// The files were exchanged and flushed. Recovery cannot know.
    exchanged: bool,
}

/// What the directory holds after `settle`.
struct Settled {
    /// The file, or why it cannot be read.
    live: Result<Option<Version>>,
    conflict: Option<Conflict>,
    /// A cleanup failed, or displaced files stay.
    unfinished: Option<Error>,
}

/// Temporary names next to the file. They do not depend on its name, which
/// may be as long as the file system allows.
struct Slots {
    /// Incomplete new content.
    draft: PathBuf,
    /// Complete new content. After an exchange on Unix, the displaced file.
    stage: PathBuf,
    /// The displaced file on Windows.
    displaced: PathBuf,
}

/// What a cleanup found and left.
#[derive(Default)]
struct Cleared {
    /// A version arrived in a displaced file. This is the whole conflict.
    conflict: Option<Conflict>,
    resting: Vec<Resting>,
}

/// In the record of a cleanup: the displaced file was not there to be read. It
/// may only have been invisible, so it is looked for while the conflict about
/// it is open.
const UNSEEN: Digest = Digest([0; 32]);

impl Files {
    /// Where the state directory records which file it belongs to.
    fn binding(state: &Path) -> PathBuf {
        state.join("store").join("target")
    }

    pub fn bound(state: &Path) -> io::Result<bool> {
        os::exists(&Self::binding(state))
    }

    /// Take the locks. `recover` then finishes what a killed process left.
    /// Both paths are resolved: see `Place::resolved`.
    pub fn open(file: &Path, state: &Path) -> Result<Self> {
        let parent = file.parent().ok_or(Error::NotRegular)?;
        // Before anything is made in a directory that may be synchronized.
        if state.starts_with(parent) {
            return Err(Error::StateNotApart);
        }
        // The lock does not reach another account everywhere.
        if let Some(reason) = os::others_can_change(file)? {
            return Err(Error::OthersCanChange(reason));
        }
        // Before anything is made or changed at all.
        let database = Self::wait(|| os::lock_database(file))?;
        os::private_directory(state)?;
        let private = state.join("store");
        os::private_directory(&private)?;
        let path = private.join("lock");
        let lock = os::open_lock(&path)?;
        Self::wait(|| Ok(os::try_lock(&lock, &path)?.then_some(())))?;
        let files = Self {
            target: file.to_owned(),
            private,
            copies: Copies::open(state.join("copies"))?,
            waiting: Copies::open(state.join("waiting"))?,
            _database: database,
            _state: lock,
        };
        files.bind(&Self::binding(state))?;
        Ok(files)
    }

    /// A released lock can look taken for some milliseconds: a process that
    /// another thread is just starting holds a copy of its descriptor until
    /// it runs its own program, and Windows releases the lock of a killed
    /// one late. So a second writer is reported after a short wait only.
    fn wait<T>(attempt: impl Fn() -> io::Result<Option<T>>) -> Result<T> {
        let deadline = Instant::now() + PATIENCE;
        loop {
            if let Some(lock) = attempt()? {
                return Ok(lock);
            }
            if Instant::now() >= deadline {
                return Err(Error::Busy);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn bind(&self, binding: &Path) -> Result<()> {
        let expected = self.target.as_os_str().as_encoded_bytes();
        match existing(binding)? {
            Some(bound) if bound.bytes == expected => Ok(()),
            Some(_) => Err(Error::OtherFile),
            None => {
                remove_drafts(&self.private)?;
                publish_in(&self.private, "target", expected)
            }
        }
    }

    /// The version in the file, or `None` if the file is gone.
    pub fn live(&self) -> Result<Option<Version>> {
        existing(&self.target)
    }

    /// Why another account can change the file, if the lock would miss it.
    pub fn exposed(&self) -> Result<Option<String>> {
        Ok(os::others_can_change(&self.target)?)
    }

    /// Other files that a synchronization client may have put next to ours.
    /// The naming differs between clients, so the rule is wide: the same
    /// beginning up to the last dot and the same ending.
    pub fn siblings(file: &Path) -> io::Result<Vec<String>> {
        let name = file.file_name().unwrap_or_default().to_string_lossy();
        let name = name.to_lowercase();
        let (stem, ending) = name.rsplit_once('.').unwrap_or((&name, ""));
        let mut names = os::list(file.parent().unwrap_or(file))?;
        names.retain(|other| {
            let other = other.to_lowercase();
            // Our own temporary names begin with ".pv-".
            other != name && other.starts_with(stem) && other.ends_with(ending)
        });
        Ok(names)
    }

    /// Middle parts of private names with this beginning.
    fn records(&self, prefix: &str) -> Result<Vec<String>> {
        let names = os::list(&self.private)?;
        let ids = names.iter().filter_map(|name| name.strip_prefix(prefix));
        Ok(ids
            .filter(|id| !id.ends_with(".tmp"))
            .map(str::to_owned)
            .collect())
    }

    /// The fingerprints in a marker, or in the record of a conflict or of a
    /// resting file.
    fn record(&self, name: &str) -> Result<Vec<Digest>> {
        let bytes = os::read(&self.private.join(name))?;
        let (digests, rest) = bytes.as_chunks::<32>();
        if digests.is_empty() || !rest.is_empty() {
            return Err(ErrorKind::InvalidData.into());
        }
        Ok(digests.iter().copied().map(Digest).collect())
    }

    pub fn conflicts(&self) -> Result<Vec<Conflict>> {
        let read = |id: String| match self.record(&format!("conflict-{id}"))?.as_slice() {
            [base, ours, theirs @ ..] => Ok(Conflict {
                id,
                base: *base,
                ours: *ours,
                theirs: theirs.to_vec(),
            }),
            _ => Err(ErrorKind::InvalidData.into()),
        };
        self.records("conflict-")?.into_iter().map(read).collect()
    }

    /// Drop the block of a conflict that the owner has decided. The copies
    /// stay.
    pub fn close(&self, conflict: &Conflict) -> Result<()> {
        os::remove(&self.private.join(format!("conflict-{}", conflict.id)))?;
        Ok(os::flush_removal(&self.private)?)
    }

    /// Replace the version `base` with `new` unless another writer changed
    /// the file. With `None` the file must be gone and is brought back.
    ///
    /// `check` looks at the staged content after it was reread from disk.
    /// Only the owner's decision may pass open conflicts, and only those that
    /// the owner has `reviewed` with every version in them.
    pub fn replace(
        &self,
        base: Option<&Version>,
        new: &[u8],
        reviewed: &[Conflict],
        check: Check,
    ) -> Result<Written> {
        // Finish what an earlier replacement could not clean up, for example
        // while a scanner held a temporary file.
        self.recover()?;
        let mut open = self.conflicts()?.into_iter();
        if let Some(new) = open.find(|conflict| !reviewed.contains(conflict)) {
            return Err(Error::Conflict(new));
        }
        if new.len() as u64 > LIMIT {
            return Err(Error::TooLarge);
        }
        if let Some(base) = base {
            self.copies.keep(base)?;
        }
        let ours = Version::new(new.to_vec());
        let mut save = Save {
            id: hex(&os::random()?),
            base: base.map(|version| version.id),
            ours: ours.id,
            seen: vec![ours],
            conflict: false,
            exchanged: false,
        };
        let exchanged = self.exchange(&mut save, new, check);
        match (exchanged, self.settle(&save)) {
            (_, Ok(settled)) if settled.conflict.is_some() => {
                Err(settled.conflict.map_or(Error::Unsettled, Error::Conflict))
            }
            (Ok(()), Ok(settled)) => match settled.live {
                Ok(Some(version)) if version.id == save.ours => Ok(Written {
                    version,
                    unfinished: settled.unfinished,
                }),
                // Only for a file that was brought back: otherwise both are
                // a conflict.
                Ok(Some(_)) => Err(Error::Appeared),
                Ok(None) => Err(Error::Unconfirmed(Box::new(ErrorKind::NotFound.into()))),
                Err(cause) => Err(Error::Unconfirmed(cause.into())),
            },
            (Ok(()), Err(cause)) => Err(Error::Unconfirmed(cause.into())),
            // Another writer was seen before the exchange and the record of
            // it could not be written.
            (Err(Error::Unsettled), Err(cause)) => Err(cause),
            // Report the first failure.
            (Err(error), _) => Err(error),
        }
    }

    /// Put the new version in the place of the file and flush it. `settle`
    /// then looks at the result.
    fn exchange(&self, save: &mut Save, new: &[u8], check: Check) -> Result<()> {
        // The marker names the slots, so recovery touches only our own files
        // in a directory shared with other programs.
        let known: Vec<_> = save.base.into_iter().chain([save.ours]).collect();
        self.write_record(&format!("save-{}", save.id), &known)?;
        let slots = self.slots(&save.id);
        // Neither name is ours alone: never write over what has it, and leave
        // a failed draft to the cleanup.
        write_draft(&slots.draft, new)?;
        os::patient(|| os::rename_new(&slots.draft, &slots.stage))?;
        os::flush_entry(&slots.stage)?;
        let staged = read(&slots.stage)?;
        if staged.id != save.ours {
            return Err(ErrorKind::InvalidData.into());
        }
        check(&staged.bytes).map_err(Error::Rejected)?;
        let live = self.live()?;
        if live.as_ref().map(|live| live.id) != save.base {
            if save.base.is_none() {
                return Err(Error::Appeared);
            }
            save.conflict = true;
            save.seen.extend(live);
            return Err(Error::Unsettled);
        }
        // Another writer can still win this race. The exchange keeps the
        // displaced file, and settle() compares it with the base. A file
        // that is brought back never takes the place of another.
        let placed = match save.base {
            Some(_) => os::exchange(&self.target, &slots.stage, &slots.displaced),
            None => os::rename_new(&slots.stage, &self.target),
        };
        if let Err(error) = placed {
            return Err(match self.live() {
                _ if error.kind() == ErrorKind::AlreadyExists => Error::Appeared,
                Ok(live) if live.as_ref().map(|live| live.id) == save.base => error.into(),
                // It went through all the same, or nobody knows.
                _ => Error::Unconfirmed(Box::new(error.into())),
            });
        }
        // Not repeated: a system may report a lost write only once.
        os::patient(|| os::flush_entry(&self.target))
            .map_err(|error| Error::Unconfirmed(Box::new(error.into())))?;
        save.exchanged = true;
        Ok(())
    }

    /// Finish or undo what a crash or a failed cleanup left, and look at the
    /// displaced files again. Returns those that stay.
    pub fn recover(&self) -> Result<Vec<Resting>> {
        for directory in [&self.private, &self.copies.0, &self.waiting.0] {
            remove_drafts(directory)?;
        }
        // Not those that settle() is about to make.
        let records = self.records("rest-")?;
        let mut resting = Vec::new();
        for id in self.records("save-")? {
            let (base, ours) = match self.record(&format!("save-{id}"))?.as_slice() {
                [ours] => (None, *ours),
                [base, ours, ..] => (Some(*base), *ours),
                [] => return Err(ErrorKind::InvalidData.into()),
            };
            let settled = self.settle(&Save {
                id,
                base,
                ours,
                seen: Vec::new(),
                conflict: false,
                exchanged: false,
            })?;
            match settled.unfinished {
                None => (),
                Some(Error::Resting(files)) => resting.extend(files),
                Some(error) => return Err(error),
            }
        }
        for id in records {
            resting.extend(self.clear(&id, None)?.resting);
        }
        Ok(resting)
    }

    /// Bring the directory to a state without our temporary files. Content
    /// that is neither the base nor ours belongs to another writer: keep it.
    ///
    /// An error means that something was not seen or not kept, and the marker
    /// stays. After that, only the cleanup is left.
    fn settle(&self, save: &Save) -> Result<Settled> {
        let slots = self.slots(&save.id);
        // ReplaceFile stopped between its two renames. Undo the first one.
        // Without the stage, the replacement had completed and somebody
        // removed the file later: do not bring it back.
        if os::exists(&slots.displaced)? && os::exists(&slots.stage)? && !os::exists(&self.target)?
        {
            // Until this succeeds the file has no name, so wait for a
            // program that holds it for a moment.
            match os::patient(|| os::rename_new(&slots.displaced, &self.target)) {
                Err(error) if error.kind() != ErrorKind::AlreadyExists => return Err(error.into()),
                _ => (),
            }
            os::patient(|| os::flush_entry(&self.target))?;
        }
        let held = self.hold(&save.id)?;
        if save.exchanged && save.base.is_some() && held.is_empty() {
            // The exchange put it there. Nobody has read what it was.
            return Err(ErrorKind::NotFound.into());
        }
        let name = format!("conflict-{}", save.id);
        let recorded = os::exists(&self.private.join(&name))?;
        let mut conflict = save.conflict || recorded;
        let mut unseen = false;
        let mut found = save.seen.clone();
        found.extend(held.iter().cloned());
        // After the slots: this is the last look before the file counts as
        // written.
        let live = self.live();
        match &live {
            Ok(Some(live)) => {
                if live.id == save.ours && !save.exchanged {
                    // The process died before the flush of our content.
                    os::patient(|| os::flush_entry(&self.target))?;
                    // It was exchanged, and what it displaced is not there.
                    // The cleanup did not take it: the marker goes first.
                    unseen = held.is_empty() && save.base.is_some_and(|base| base != save.ours);
                }
                // Also if it went back to the base.
                conflict |= unseen || save.exchanged && live.id != save.ours;
                found.push(live.clone());
            }
            Ok(None) => conflict = true,
            // Evicted or replaced by something else. The caller says so. The
            // slots alone decide what may be removed.
            Err(_) => (),
        }
        let foreign = |id: &Digest| Some(*id) != save.base && *id != save.ours;
        conflict |= found.iter().any(|version| foreign(&version.id));
        let mut known: Vec<_> = save.base.into_iter().chain([save.ours]).collect();
        let marked = known.len();
        let mut outcome = None;
        // A file that was brought back displaced nothing. Whatever is in its
        // place now is there for the owner to see.
        if save.base.is_some() && conflict {
            for version in &found {
                self.copies.keep(version)?;
            }
            let theirs = found.iter().map(|version| version.id).filter(foreign);
            let conflict = self.record_conflict(&save.id, &known, theirs.collect())?;
            known.extend(&conflict.theirs);
            outcome = Some(conflict);
        }
        if unseen {
            known.push(UNSEEN);
        }
        let cleaned = self
            .begin_cleanup(&save.id, &known, marked)
            .and_then(|()| self.clear(&save.id, save.seen.first()));
        let unfinished = match cleaned {
            Ok(cleared) => {
                outcome = cleared.conflict.or(outcome);
                (!cleared.resting.is_empty()).then_some(Error::Resting(cleared.resting))
            }
            Err(error) => Some(error),
        };
        Ok(Settled {
            live,
            conflict: outcome,
            unfinished,
        })
    }

    /// Everything that was displaced is read and kept. Say so before any of it
    /// goes: with the marker still there, a displaced file that is missing was
    /// lost, not cleaned up. `marked` fingerprints are in the marker already.
    fn begin_cleanup(&self, id: &str, known: &[Digest], marked: usize) -> Result<()> {
        let marker = format!("save-{id}");
        if known.len() > marked {
            self.write_record(&marker, known)?;
        }
        let record = self.private.join(format!("rest-{id}"));
        os::rename(&self.private.join(marker), &record)?;
        Ok(os::flush_entry(&record)?)
    }

    /// All files next to the database whose names begin with this number. We
    /// made the number, so they are ours, or somebody put them in our place.
    fn temporary(&self, id: &str) -> Result<Vec<PathBuf>> {
        let start = format!(".pv-{id}");
        let mut names = os::list(self.directory())?;
        names.retain(|name| name.starts_with(&start));
        Ok(names
            .iter()
            .map(|name| self.target.with_file_name(name))
            .collect())
    }

    /// Read what our temporary names hold. A draft is not a version yet.
    fn hold(&self, id: &str) -> Result<Vec<Version>> {
        let mut paths = self.temporary(id)?;
        paths.retain(|path| !is_draft(path));
        paths.iter().map(|path| listed(path)).collect()
    }

    /// Remove the temporary files of a replacement, each only with the proof
    /// that `dispose` asks for, and its record with the last of them.
    ///
    /// This is the only way in which a file next to the database goes. `ours`
    /// is the version that this process wrote. Recovery does not know it.
    fn clear(&self, id: &str, ours: Option<&Version>) -> Result<Cleared> {
        let record = format!("rest-{id}");
        let mut known = self.record(&record)?;
        let mut cleared = Cleared::default();
        // Again after a removal: something may have come into the place.
        for _ in 0..4 {
            let paths = self.temporary(id)?;
            cleared.resting.clear();
            for path in &paths {
                let left = self.dispose(id, path, &mut known, ours, &mut cleared.conflict)?;
                cleared.resting.extend(left);
            }
            if cleared.resting.len() == paths.len() {
                break;
            }
        }
        if cleared.resting.is_empty() {
            os::flush_removal(self.directory())?;
            let conflict = self.private.join(format!("conflict-{id}"));
            if !known.contains(&UNSEEN) || !os::exists(&conflict)? {
                os::remove(&self.private.join(&record))?;
                os::flush_removal(&self.private)?;
            }
        }
        Ok(cleared)
    }

    /// Remove one temporary file if nobody can write to it any more, or say
    /// why it stays. A version in it that is not `known` is kept first and is
    /// a conflict.
    ///
    /// A claim is about a file and a removal is about a name. So the file gets
    /// a new random name in between. Nobody finds it by the old one any more,
    /// and what somebody has put there instead is moved, not removed.
    fn dispose(
        &self,
        id: &str,
        path: &Path,
        known: &mut Vec<Digest>,
        ours: Option<&Version>,
        conflict: &mut Option<Conflict>,
    ) -> Result<Option<Resting>> {
        let claim = os::claim(path);
        let mut place = path.to_owned();
        let mut writers = claim.writers;
        if writers == Writers::Nobody {
            place = self.aside(id, path)?;
            os::patient(|| os::rename_new(path, &place))?;
            // Again: somebody may have asked for the old name just before.
            writers = claim.ask(&place);
        }
        let mut version = listed(&place)?;
        self.account(id, &place, &version, known, ours, conflict)?;
        if writers == Writers::Nobody {
            // The claim still holds, and for the file with this name.
            if claim.still(&place) {
                os::patient(|| os::remove(&place))?;
                return Ok(None);
            }
            writers = Writers::Unknown;
            version = listed(&place)?;
            self.account(id, &place, &version, known, ours, conflict)?;
        }
        let name = place.file_name().unwrap_or_default().to_string_lossy();
        Ok(Some(Resting {
            name: name.into_owned(),
            id: version.id,
            open: writers == Writers::Somebody,
        }))
    }

    /// Keep a version from a temporary file unless it is known, and record it.
    fn account(
        &self,
        id: &str,
        path: &Path,
        version: &Version,
        known: &mut Vec<Digest>,
        ours: Option<&Version>,
        conflict: &mut Option<Conflict>,
    ) -> Result<()> {
        let part = |ours: &Version| ours.bytes.starts_with(&version.bytes);
        let draft = is_draft(path);
        if known.contains(&version.id)
            || draft && (version.bytes.is_empty() || ours.is_some_and(part))
        {
            return Ok(());
        }
        self.copies.keep(version)?;
        // After a crash a draft is a part of ours, most likely. Nothing says
        // so, therefore it is kept, but there is nothing to decide.
        if !draft || ours.is_some() {
            let about = match known[..] {
                [base, ours, ..] => [base, ours],
                [ours] => [ours; 2],
                [] => return Err(ErrorKind::InvalidData.into()),
            };
            *conflict = Some(self.record_conflict(id, &about, vec![version.id])?);
        }
        known.push(version.id);
        self.write_record(&format!("rest-{id}"), known)
    }

    /// Remove the resting files with exactly this content. The owner takes the
    /// place of the proof that nobody can write to them. One that a program is
    /// known to have open stays. Returns whether there was any.
    pub fn discard(&self, version: &Digest) -> Result<bool> {
        let mut found = false;
        for id in self.records("rest-")? {
            for path in self.temporary(&id)? {
                if listed(&path)?.id != *version {
                    continue;
                }
                if os::claim(&path).writers == Writers::Somebody {
                    let name = path.file_name().unwrap_or_default().to_string_lossy();
                    return Err(Error::Resting(vec![Resting {
                        name: name.into_owned(),
                        id: *version,
                        open: true,
                    }]));
                }
                let place = self.aside(&id, &path)?;
                os::patient(|| os::rename_new(&path, &place))?;
                if listed(&place)?.id != *version {
                    // Something else came into its place just now.
                    let conflict = self.clear(&id, None)?.conflict;
                    return Err(conflict.map_or(Error::Unsettled, Error::Conflict));
                }
                os::patient(|| os::remove(&place))?;
                found = true;
            }
            self.clear(&id, None)?;
        }
        Ok(found)
    }

    /// Write or extend the record of a conflict about `[base, ours]`.
    fn record_conflict(
        &self,
        id: &str,
        about: &[Digest],
        mut theirs: Vec<Digest>,
    ) -> Result<Conflict> {
        let [base, ours] = *about else {
            return Err(ErrorKind::InvalidData.into());
        };
        let name = format!("conflict-{id}");
        if os::exists(&self.private.join(&name))? {
            theirs.extend(self.record(&name)?.into_iter().skip(2));
        }
        theirs.sort_unstable();
        theirs.dedup();
        self.write_record(&name, &[&[base, ours], &theirs[..]].concat())?;
        Ok(Conflict {
            id: id.to_owned(),
            base,
            ours,
            theirs,
        })
    }

    fn write_record(&self, name: &str, digests: &[Digest]) -> Result<()> {
        let bytes: Vec<u8> = digests.iter().flat_map(|id| id.0).collect();
        publish_in(&self.private, name, &bytes)
    }

    fn directory(&self) -> &Path {
        self.target.parent().unwrap_or(&self.target)
    }

    /// A new random name for a temporary file. The number stays in it, so that
    /// recovery finds the file whatever happens next.
    fn aside(&self, id: &str, path: &Path) -> Result<PathBuf> {
        let ending = if is_draft(path) { "tmp" } else { "old" };
        let number = hex(&os::random()?);
        Ok(self
            .target
            .with_file_name(format!(".pv-{id}-{number}.{ending}")))
    }

    fn slots(&self, id: &str) -> Slots {
        let slot = |suffix| self.target.with_file_name(format!(".pv-{id}.{suffix}"));
        Slots {
            draft: slot("tmp"),
            stage: slot("new"),
            displaced: slot("old"),
        }
    }
}
