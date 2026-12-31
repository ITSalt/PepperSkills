//! Replaces the one encrypted file of a store so that no version is lost,
//! and keeps verified copies. This layer treats a file as opaque bytes.
use crate::os::{self, DatabaseLock, Writers};
use pepper_vault_codec::Refusal;
use std::cell::Cell;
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
    /// The directory for the backup is that of the file, where the backup would
    /// look like a conflict copy, or lies in the state directory.
    BackupNotApart,
    /// The backup failed, and this file may be left in its directory. It was not
    /// verified, and another writer may have changed it. Nothing removes it.
    BackupLeft {
        name: String,
        cause: Box<Error>,
    },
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
    /// These temporary files stay, each for its own reason. Every operation
    /// looks at them again.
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
            Self::BackupNotApart => {
                f.write_str("the backup needs another directory than the file and the state")
            }
            Self::BackupLeft { name, cause } => {
                write!(f, "no backup: {cause}; the file {name:?} may be left")
            }
            Self::OthersCanChange(reason) => write!(f, "another account can change it: {reason}"),
            Self::Rejected(refusal) => write!(f, "reread: {refusal}"),
            Self::Conflict(conflict) => write!(f, "conflict {conflict}"),
            Self::Unsettled => f.write_str("a conflict is open"),
            Self::Appeared => f.write_str("another writer put a file there"),
            Self::Damaged(id) => write!(f, "the copy {id} is damaged"),
            Self::Unconfirmed(cause) => write!(f, "replaced but not confirmed: {cause}"),
            Self::Resting(files) => {
                write!(f, "{} temporary files are left", files.len())?;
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

/// A file of a replacement, mostly the displaced one, that is still next to
/// the database.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resting {
    pub name: String,
    /// What it held at the last look. `None` if it could not be read.
    pub id: Option<Digest>,
    /// Another program is known to have it open.
    pub open: bool,
    /// Why it stays.
    pub reason: String,
}

impl fmt::Display for Resting {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.name)?;
        if let Some(id) = self.id {
            write!(f, " with {id}")?;
        }
        write!(f, ": {}", self.reason)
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
/// The file stays open, so that a removal can tell whether it is still this
/// one.
fn listed(path: &Path) -> Result<(Version, File)> {
    let (bytes, file) = os::patient(|| match os::read_open(path) {
        Err(Error::Io(error)) => Err(error),
        found => Ok(found),
    })??;
    Ok((Version::new(bytes), file))
}

fn named(path: &Path) -> String {
    let name = path.file_name().unwrap_or_default();
    name.to_string_lossy().into_owned()
}

/// Incomplete new content.
fn is_draft(path: &Path) -> bool {
    path.extension().is_some_and(|ending| ending == "tmp")
}

/// Write a closed draft, flush it and reread it.
fn write_draft(draft: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = os::create(draft)?;
    fill(&mut file, draft, bytes)?;
    drop(file);
    if os::read(draft)? != bytes {
        return Err(ErrorKind::InvalidData.into());
    }
    Ok(())
}

fn fill(file: &mut File, path: &Path, bytes: &[u8]) -> Result<()> {
    // In two parts, so that the tests see a half written file too.
    let (first, second) = bytes.split_at(bytes.len() / 2);
    os::write(file, path, first)?;
    os::write(file, path, second)?;
    Ok(os::flush(file, path)?)
}

/// Write a file of a private directory under a draft name, then give it its
/// own. Only the holder of the lock changes anything there. A `new` file never
/// replaces another: that nobody saw one is no proof that there is none.
fn publish(draft: &Path, path: &Path, bytes: &[u8], new: bool) -> Result<()> {
    let rename = if new { os::rename_new } else { os::rename };
    let result = write_draft(draft, bytes)
        .and_then(|()| Ok(rename(draft, path)?))
        .and_then(|()| Ok(os::flush_entry(path)?));
    if result.is_err() {
        // Report the first failure. The next operation removes leftovers.
        let _ = os::remove(draft);
    }
    result
}

fn publish_in(directory: &Path, name: &str, bytes: &[u8], new: bool) -> Result<()> {
    let draft = directory.join(format!("{name}.tmp"));
    publish(&draft, &directory.join(name), bytes, new)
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

/// Write a file with a new name into a directory of the owner, flush it and
/// reread it. `check` looks at what was reread.
///
/// Other programs write there too, without our lock. So nothing here replaces a
/// file, and nothing removes or renames one that has its public name: another
/// writer may have it open. Only the draft goes, whose name nobody else knows.
pub fn write_backup(directory: &Path, name: &str, bytes: &[u8], check: Check) -> Result<()> {
    let path = directory.join(name);
    let draft = directory.join(format!(".pv-{}.tmp", hex(&os::random()?)));
    // Open until the end, so that no other file gets its number.
    let mut made = os::create_portable(&draft)?;
    let mut left = Some(draft.as_path());
    let result = publish_backup(&mut made, &draft, &path, bytes, check, &mut left);
    result.map_err(|cause| {
        if left == Some(draft.as_path()) && os::remove_made(&draft, &made).is_ok() {
            left = None;
        }
        match left {
            Some(file) => Error::BackupLeft {
                name: named(file),
                cause: Box::new(cause),
            },
            None => cause,
        }
    })
}

/// `left` is the file that is there, or may be, if this fails.
fn publish_backup<'a>(
    made: &mut File,
    draft: &'a Path,
    path: &'a Path,
    bytes: &[u8],
    check: Check,
    left: &mut Option<&'a Path>,
) -> Result<()> {
    fill(made, draft, bytes)?;
    let reread = os::read(draft)?;
    if reread != bytes {
        return Err(ErrorKind::InvalidData.into());
    }
    check(&reread).map_err(Error::Rejected)?;
    match os::patient(|| os::rename_new(draft, path)) {
        Ok(()) => *left = Some(path),
        // Then write it under its own name, which has to be new as well. The
        // volume may have no room for both.
        Err(error) if os::cannot_rename_new(&error) => {
            os::remove_made(draft, made)?;
            *left = None;
            *made = os::create_portable(path).inspect_err(|error| {
                *left = (error.kind() != ErrorKind::AlreadyExists).then_some(path);
            })?;
            *left = Some(path);
            fill(made, path, bytes)?;
        }
        Err(error) => {
            // It may have gone through all the same.
            if !os::has_name(made, draft).unwrap_or(false) {
                *left = Some(path);
            }
            return Err(error.into());
        }
    }
    os::flush_entry(path)?;
    match listed(path)?.0.bytes == bytes {
        true => Ok(()),
        // Another writer was here, or the volume is damaged.
        false => Err(ErrorKind::InvalidData.into()),
    }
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

    /// Keep a version, or make a missing or damaged copy good again. `Ok`
    /// means that the whole version was read again from its copy just now.
    pub fn keep(&self, version: &Version) -> Result<()> {
        if self.sound(&version.id)? {
            return Ok(());
        }
        let publish = || {
            let name = format!("{}.kdbx", version.id);
            publish_in(&self.0, &name, &version.bytes, true)
        };
        match publish() {
            // It was there, and the look above missed it.
            Err(Error::Io(error)) if error.kind() == ErrorKind::AlreadyExists => {
                if self.sound(&version.id)? {
                    return Ok(());
                }
                publish()?;
            }
            published => published?,
        }
        match self.get(&version.id)? {
            Some(_) => Ok(()),
            None => Err(ErrorKind::NotFound.into()),
        }
    }

    /// Whether there is a sound copy, which is flushed then. Only one that was
    /// read and is damaged makes room. Any other answer leaves the name alone:
    /// a sound copy never loses it, or a crash would hide the version.
    fn sound(&self, id: &Digest) -> Result<bool> {
        match self.get(id) {
            Ok(Some(_)) => {
                // An interrupted earlier attempt may not have done that.
                os::flush_again(&self.path(id))?;
                Ok(true)
            }
            Ok(None) => Ok(false),
            Err(Error::Damaged(_)) => {
                self.put_aside(id)?;
                Ok(false)
            }
            Err(error) => Err(error),
        }
    }

    /// Nobody knows what a copy holds that is damaged or cannot be read. So it
    /// only loses its name.
    fn put_aside(&self, id: &Digest) -> Result<()> {
        let number = hex(&os::random()?);
        let place = self.0.join(format!("{id}-{number}.damaged"));
        let moved = os::patient(|| os::rename_new(&self.path(id), &place));
        Ok(moved.map_err(|error| {
            let text = format!("{id}.kdbx cannot be moved aside: {error}");
            io::Error::new(error.kind(), text)
        })?)
    }

    pub fn list(&self) -> Result<Vec<Digest>> {
        let names = os::list(&self.0)?;
        let ids = names.iter().filter_map(|name| name.strip_suffix(".kdbx"));
        Ok(ids.filter_map(Digest::parse).collect())
    }

    /// Remove a version that has a sound copy elsewhere, or that the owner
    /// has rejected. A file that was not read as this version only loses its
    /// name.
    pub fn remove(&self, id: &Digest) -> Result<()> {
        match self.get(id) {
            Ok(Some(_)) => os::remove(&self.path(id))?,
            _ => self.put_aside(id)?,
        }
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
    /// See `last_known`.
    last: Cell<Option<Digest>>,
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
    cleared: Cleared,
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

/// What a cleanup found and left. It goes on after a failure, so that each of
/// its answers stays.
#[derive(Default)]
struct Cleared {
    /// A version arrived in a temporary file. This is the whole conflict,
    /// whether its record could be written or not.
    conflict: Option<Conflict>,
    removed: Vec<Digest>,
    resting: Vec<Resting>,
    /// The state directory does not hold what was found.
    failed: Option<Error>,
}

impl Cleared {
    fn fail(&mut self, error: Error) {
        self.failed.get_or_insert(error);
    }

    fn unfinished(self) -> Option<Error> {
        let resting = (!self.resting.is_empty()).then_some(Error::Resting(self.resting));
        self.failed.or(resting)
    }
}

/// One cleanup and what it knows.
struct Cleanup<'a> {
    id: &'a str,
    /// Versions that need no decision, or are in the record of the conflict.
    known: Vec<Digest>,
    /// The version that this process wrote. Recovery does not know it.
    ours: Option<&'a Version>,
    /// The owner answers for the files with this content if nobody can tell
    /// who writes to them.
    dropped: Option<&'a Digest>,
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
            last: Cell::new(None),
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
                publish_in(&self.private, "target", expected, true)
            }
        }
    }

    /// The version in the file, or `None` if the file is gone.
    pub fn live(&self) -> Result<Option<Version>> {
        let live = existing(&self.target);
        if let Ok(Some(live)) = &live {
            self.last.set(Some(live.id));
        }
        live
    }

    /// The version that was last read from the file or put there. It outlives a
    /// file that cannot be read any more. `None` if an exchange failed and
    /// nobody could look whether it went through all the same.
    pub fn last_known(&self) -> Option<Digest> {
        self.last.get()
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
            // Nobody has seen what is in there now.
            (Ok(()), Ok(settled))
                if settled.cleared.resting.iter().any(|file| file.id.is_none()) =>
            {
                let files = settled.cleared.resting;
                Err(Error::Unconfirmed(Box::new(Error::Resting(files))))
            }
            (Ok(()), Ok(settled)) => match settled.live {
                Ok(Some(version)) if version.id == save.ours => Ok(Written {
                    version,
                    unfinished: settled.cleared.unfinished(),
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
        self.write_record(&format!("save-{}", save.id), &known, true)?;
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
        // What is known from here on, whatever fails below. After an error only
        // a look tells.
        self.last.set(placed.is_ok().then_some(save.ours));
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
        let mut all = Cleared::default();
        let mut add = |cleared: Result<Cleared>| match cleared {
            Ok(cleared) => {
                all.resting.extend(cleared.resting);
                cleared.failed.into_iter().for_each(|error| all.fail(error));
            }
            Err(error) => all.fail(error),
        };
        for id in self.records("save-")? {
            add(self.interrupted(id));
        }
        for id in records {
            add(Ok(self.clear(&id, None, None)));
        }
        match all.failed {
            None => Ok(all.resting),
            Some(error) => Err(error),
        }
    }

    /// Settle a replacement of which only the marker is known.
    fn interrupted(&self, id: String) -> Result<Cleared> {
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
        });
        Ok(settled?.cleared)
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
        let held = self.held(&save.id)?;
        // The exchange put the old file there and nowhere else.
        let slot = os::displaced(&slots.stage, &slots.displaced);
        let replaced = held.iter().find(|(path, _)| path == slot);
        let missing = replaced.is_none();
        let lost = match replaced {
            Some((_, Ok(_))) => None,
            Some((_, Err(error))) => Some(error.to_string()),
            None => Some("the replaced file is missing".to_owned()),
        };
        if let Some(reason) = &lost
            && save.exchanged
            && save.base.is_some()
        {
            // Nobody has read what was replaced.
            return Err(Error::Resting(vec![Resting {
                name: named(slot),
                id: None,
                open: false,
                reason: reason.clone(),
            }]));
        }
        let name = format!("conflict-{}", save.id);
        let recorded = os::exists(&self.private.join(&name))?;
        let mut conflict = save.conflict || recorded;
        let mut unseen = false;
        let mut found = save.seen.clone();
        // What cannot be read is named by the cleanup.
        found.extend(held.into_iter().filter_map(|(_, version)| version.ok()));
        // After the slots: this is the last look before the file counts as
        // written.
        let live = self.live();
        match &live {
            Ok(Some(live)) => {
                if live.id == save.ours && !save.exchanged {
                    // The process died before the flush of our content.
                    os::patient(|| os::flush_entry(&self.target))?;
                    // It was exchanged, and nobody has read what was replaced.
                    // The cleanup did not take it: the marker goes first.
                    unseen = lost.is_some() && save.base.is_some_and(|base| base != save.ours);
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
        // One that is there and cannot be read keeps the record by itself.
        if unseen && missing {
            known.push(UNSEEN);
        }
        let mut cleared = Cleared::default();
        match self.begin_cleanup(&save.id, &known, marked) {
            Ok(()) => cleared = self.clear(&save.id, save.seen.first(), None),
            Err(error) => cleared.fail(error),
        }
        Ok(Settled {
            live,
            conflict: cleared.conflict.take().or(outcome),
            cleared,
        })
    }

    /// Everything that was displaced is read and kept. Say so before any of it
    /// goes: with the marker still there, a displaced file that is missing was
    /// lost, not cleaned up. `marked` fingerprints are in the marker already.
    fn begin_cleanup(&self, id: &str, known: &[Digest], marked: usize) -> Result<()> {
        let marker = format!("save-{id}");
        if known.len() > marked {
            self.write_record(&marker, known, false)?;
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
    fn held(&self, id: &str) -> Result<Vec<(PathBuf, Result<Version>)>> {
        let mut paths = self.temporary(id)?;
        paths.retain(|path| !is_draft(path));
        let read = |path: PathBuf| {
            let version = listed(&path).map(|(version, _)| version);
            (path, version)
        };
        Ok(paths.into_iter().map(read).collect())
    }

    /// Remove the temporary files of a replacement, each only with the proofs
    /// that `dispose` asks for, and its record with the last of them. A file
    /// that has to stay does not stop the others.
    fn clear(&self, id: &str, ours: Option<&Version>, dropped: Option<&Digest>) -> Cleared {
        let mut cleared = Cleared::default();
        let result = self.record(&format!("rest-{id}")).and_then(|known| {
            let mut cleanup = Cleanup {
                id,
                known,
                ours,
                dropped,
            };
            self.clear_all(&mut cleanup, &mut cleared)
        });
        if let Err(error) = result {
            cleared.fail(error);
        }
        cleared
    }

    fn clear_all(&self, cleanup: &mut Cleanup, cleared: &mut Cleared) -> Result<()> {
        // Again after a removal: something may have come into the place.
        for _ in 0..4 {
            let paths = self.temporary(cleanup.id)?;
            cleared.resting.clear();
            for path in &paths {
                let left = self.dispose(path, cleanup, cleared);
                cleared.resting.extend(left);
            }
            if cleared.resting.len() == paths.len() {
                break;
            }
        }
        if cleared.resting.is_empty() {
            os::flush_removal(self.directory())?;
            let conflict = self.private.join(format!("conflict-{}", cleanup.id));
            if !cleanup.known.contains(&UNSEEN) || !os::exists(&conflict)? {
                os::remove(&self.private.join(format!("rest-{}", cleanup.id)))?;
                os::flush_removal(&self.private)?;
            }
        }
        Ok(())
    }

    /// Remove one temporary file, or say why it stays. This is the only way in
    /// which a file next to the database goes, and it asks for two proofs:
    ///
    /// - nobody can write to the file any more, or the owner answers for that;
    /// - `copies` holds exactly what is in it, read again from there.
    ///
    /// A claim is about a file and a removal is about a name. So the file gets
    /// a new random name in between. Nobody finds it by the old one any more,
    /// and what somebody has put there instead is moved, not removed.
    fn dispose(
        &self,
        path: &Path,
        cleanup: &mut Cleanup,
        cleared: &mut Cleared,
    ) -> Option<Resting> {
        let mut claim = os::claim(path);
        let mut place = path.to_owned();
        let holds = |id: &Digest| listed(path).is_ok_and(|(version, _)| version.id == *id);
        let drops = claim.writers == Writers::Unknown && cleanup.dropped.is_some_and(holds);
        // Without its new name it stays, whatever the second answer would be.
        let stays = if claim.writers == Writers::Nobody || drops {
            let moved = self.aside(cleanup.id, path).and_then(|new| {
                os::patient(|| os::rename_new(path, &new))?;
                Ok(new)
            });
            match moved {
                Ok(new) => {
                    place = new;
                    None
                }
                Err(error) => Some(error.to_string()),
            }
        } else {
            Some(claim.reason().to_owned())
        };
        let mut kept = None;
        let reason = loop {
            let (version, file) = match listed(&place) {
                Ok(found) => found,
                Err(error) => {
                    kept = None;
                    break error.to_string();
                }
            };
            if kept == Some(version.id) {
                // The same as in the copy, and nobody writes. The removal asks
                // that again by itself, and whether it is still this file.
                match claim.remove(&place, file, cleanup.dropped == Some(&version.id)) {
                    Ok(()) => {
                        cleared.removed.push(version.id);
                        return None;
                    }
                    Err(error) => break error.to_string(),
                }
            }
            kept = Some(version.id);
            if let Err(reason) = self.account(&place, &version, cleanup, cleared) {
                break reason;
            }
            if let Some(reason) = stays {
                break reason;
            }
            // Once more and in full: somebody may have asked for the old name
            // just before, or found the new one.
            match claim.ask(&place) {
                Writers::Nobody => (),
                Writers::Unknown if cleanup.dropped == Some(&version.id) => (),
                _ => break claim.reason().to_owned(),
            }
        };
        Some(Resting {
            name: named(&place),
            id: kept,
            // The last answer, also if something else is the reason.
            open: claim.writers == Writers::Somebody,
            reason,
        })
    }

    /// Keep the version in a temporary file. If it is a new one, record it as
    /// a conflict. An error is the reason why the file has to stay.
    fn account(
        &self,
        path: &Path,
        version: &Version,
        cleanup: &mut Cleanup,
        cleared: &mut Cleared,
    ) -> std::result::Result<(), String> {
        // After a crash a draft is a part of ours, most likely. Nothing says
        // so, but there is nothing to decide.
        let part = |ours: &Version| ours.bytes.starts_with(&version.bytes);
        if cleanup.known.contains(&version.id) || is_draft(path) && cleanup.ours.is_none_or(part) {
            let kept = self.copies.keep(version);
            return kept.map_err(|error| format!("no copy of it: {error}"));
        }
        let about = match cleanup.known[..] {
            [base, ours, ..] => [base, ours],
            [ours] => [ours; 2],
            [] => return Err("its record is empty".to_owned()),
        };
        // It is one from now on, whatever fails below.
        cleared.conflict = Some(Conflict {
            id: cleanup.id.to_owned(),
            base: about[0],
            ours: about[1],
            theirs: vec![version.id],
        });
        let recorded = self
            .copies
            .keep(version)
            .and_then(|()| self.record_conflict(cleanup.id, &about, vec![version.id]))
            .and_then(|conflict| {
                cleared.conflict = Some(conflict);
                cleanup.known.push(version.id);
                self.write_record(&format!("rest-{}", cleanup.id), &cleanup.known, false)
            });
        recorded.map_err(|error| {
            let reason = format!("a new version, and no record of it: {error}");
            cleared.fail(error);
            reason
        })
    }

    /// Remove the resting files with exactly this content. The owner takes the
    /// place of the proof that nobody can write to them. One that a program is
    /// known to have open stays. Returns whether there was any.
    pub fn discard(&self, version: &Digest) -> Result<bool> {
        let mut found = false;
        let mut left = Vec::new();
        let mut failed = None;
        for id in self.records("rest-")? {
            let cleared = self.clear(&id, None, Some(version));
            found |= cleared.removed.contains(version);
            left.extend(cleared.resting);
            let conflict = cleared.conflict.map(Error::Conflict);
            failed = failed.or(conflict).or(cleared.failed);
        }
        if let Some(error) = failed {
            return Err(error);
        }
        // Or else those that may hold it.
        let named = left.iter().any(|file| file.id.as_ref() == Some(version));
        left.retain(|file| file.id.as_ref() == named.then_some(version));
        match found && !named || left.is_empty() {
            true => Ok(found),
            false => Err(Error::Resting(left)),
        }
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
        let known = os::exists(&self.private.join(&name))?;
        if known {
            theirs.extend(self.record(&name)?.into_iter().skip(2));
        }
        theirs.sort_unstable();
        theirs.dedup();
        self.write_record(&name, &[&[base, ours], &theirs[..]].concat(), !known)?;
        Ok(Conflict {
            id: id.to_owned(),
            base,
            ours,
            theirs,
        })
    }

    fn write_record(&self, name: &str, digests: &[Digest], new: bool) -> Result<()> {
        let bytes: Vec<u8> = digests.iter().flat_map(|id| id.0).collect();
        publish_in(&self.private, name, &bytes, new)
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
