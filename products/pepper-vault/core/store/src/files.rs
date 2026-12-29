//! Replaces the one encrypted file of a store so that no version is lost,
//! and keeps verified copies. This layer treats a file as opaque bytes.
use crate::os;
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
    /// The bytes reread from disk are not what the codec was to find.
    Rejected(Refusal),
    /// Another writer changed or removed the file. Every observed version is
    /// kept, and saving stays blocked until the owner has decided.
    Conflict(Conflict),
    /// An earlier save left a conflict.
    Unsettled,
    /// A file is in the place that was to be empty. It was left alone.
    Appeared,
    /// A kept copy does not hold the version that it is named after.
    Damaged(Digest),
    /// The file was replaced, but not confirmed. What it holds is not known.
    Unconfirmed(Box<Error>),
    /// The file was not changed. Temporary files may remain until the next
    /// operation.
    Io(io::Error),
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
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
            Self::Rejected(refusal) => write!(f, "reread: {refusal}"),
            Self::Conflict(conflict) => write!(f, "conflict {conflict}"),
            Self::Unsettled => f.write_str("a conflict is open"),
            Self::Appeared => f.write_str("another writer put a file there"),
            Self::Damaged(id) => write!(f, "the copy {id} is damaged"),
            Self::Unconfirmed(cause) => write!(f, "replaced but not confirmed: {cause}"),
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

/// Write a closed draft, flush it, reread it and give it its final name.
fn publish(draft: &Path, path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = os::create(draft)?;
    let result = (|| {
        // In two parts, so that the tests see a half written file too.
        let (first, second) = bytes.split_at(bytes.len() / 2);
        os::write(&mut file, draft, first)?;
        os::write(&mut file, draft, second)?;
        os::flush(&file, draft)?;
        drop(file);
        if os::read(draft)? != bytes {
            return Err(Error::Io(ErrorKind::InvalidData.into()));
        }
        os::rename(draft, path)?;
        Ok(os::flush_entry(path)?)
    })();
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

/// What is in the file after a replacement, read back from it.
pub struct Written {
    pub version: Version,
    /// Why a flush or the cleanup failed. The next operation repeats it.
    pub unfinished: Option<Error>,
}

/// The single local writer of one file.
pub struct Files {
    target: PathBuf,
    /// Holds the lock, the markers of unfinished replacements and the
    /// conflict records.
    private: PathBuf,
    /// Accepted and displaced versions. Nothing removes one.
    pub copies: Copies,
    /// Foreign versions that wait for the owner's decision.
    pub waiting: Copies,
    // Released by the system when the process dies. Never delete the lock
    // file: a second writer could then lock a new one next to the held one.
    _lock: File,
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
    /// The file was flushed after the exchange. Recovery cannot know.
    flushed: bool,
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

impl Files {
    /// Where the state directory records which file it belongs to.
    fn binding(state: &Path) -> PathBuf {
        state.join("store").join("target")
    }

    pub fn bound(state: &Path) -> io::Result<bool> {
        os::exists(&Self::binding(state))
    }

    /// Take the lock. `recover` then finishes what a killed process left.
    pub fn open(file: &Path, state: &Path) -> Result<Self> {
        let name = file.file_name().ok_or(Error::NotRegular)?;
        let parent = match file.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent,
            _ => Path::new("."),
        };
        let parent = os::absolute(parent).map_err(|error| match error.kind() {
            ErrorKind::NotFound => Error::NoDirectory,
            _ => Error::Io(error),
        })?;
        // Before anything is made in a directory that may be synchronized.
        let mut above = state;
        while !above.as_os_str().is_empty() && !os::exists(above)? {
            above = above.parent().unwrap_or(Path::new(""));
        }
        let above = match above.as_os_str().is_empty() {
            true => os::absolute(Path::new("."))?,
            false => os::absolute(above)?,
        };
        if above.starts_with(&parent) {
            return Err(Error::StateNotApart);
        }
        os::private_directory(state)?;
        let state = os::absolute(state)?;
        let private = state.join("store");
        os::private_directory(&private)?;
        let lock = Self::lock(&private.join("lock"))?;
        let files = Self {
            target: parent.join(name),
            private,
            copies: Copies::open(state.join("copies"))?,
            waiting: Copies::open(state.join("waiting"))?,
            _lock: lock,
        };
        files.bind(&Self::binding(&state))?;
        Ok(files)
    }

    /// A released lock can look taken for some milliseconds: a process that
    /// another thread is just starting holds a copy of its descriptor until
    /// it runs its own program, and Windows releases the lock of a killed
    /// one late. So a second writer is reported after a short wait only.
    fn lock(path: &Path) -> Result<File> {
        let lock = os::open_lock(path)?;
        let deadline = Instant::now() + PATIENCE;
        while !os::try_lock(&lock, path)? {
            if Instant::now() >= deadline {
                return Err(Error::Busy);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        Ok(lock)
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

    /// Other files that a synchronization client may have put next to ours.
    /// The naming differs between clients, so the rule is wide: the same
    /// beginning up to the last dot and the same ending.
    pub fn siblings(file: &Path) -> io::Result<Vec<String>> {
        let name = file.file_name().unwrap_or_default().to_string_lossy();
        let name = name.to_lowercase();
        let (stem, ending) = name.rsplit_once('.').unwrap_or((&name, ""));
        let directory = match file.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent,
            _ => Path::new("."),
        };
        let mut names = os::list(directory)?;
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

    /// The fingerprints in a marker or a conflict record.
    fn record(&self, name: &str) -> Result<Vec<Digest>> {
        let bytes = os::read(&self.private.join(name))?;
        let (digests, rest) = bytes.as_chunks::<32>();
        if digests.is_empty() || !rest.is_empty() {
            return Err(Error::Io(ErrorKind::InvalidData.into()));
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
            _ => Err(Error::Io(ErrorKind::InvalidData.into())),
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
    /// Only the owner's decision may pass an open conflict (`decided`).
    pub fn replace(
        &self,
        base: Option<&Version>,
        new: &[u8],
        decided: bool,
        check: Check,
    ) -> Result<Written> {
        // Finish what an earlier replacement could not clean up, for example
        // while a scanner held a temporary file.
        self.recover()?;
        if !decided && !self.conflicts()?.is_empty() {
            return Err(Error::Unsettled);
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
            flushed: false,
        };
        let replaced = self.exchange(&mut save, new, check);
        match (replaced, self.settle(&save)) {
            (_, Ok(Some(conflict))) => Err(Error::Conflict(conflict)),
            (Ok(version), settled) => Ok(Written {
                version,
                unfinished: settled.err(),
            }),
            // Another writer was seen before the exchange and the record of
            // it could not be written.
            (Err(Error::Unsettled), Err(cause)) => Err(cause),
            // Report the first failure.
            (Err(error), _) => Err(error),
        }
    }

    fn exchange(&self, save: &mut Save, new: &[u8], check: Check) -> Result<Version> {
        // The marker names the slots, so recovery touches only our own files
        // in a directory shared with other programs.
        let mut marker = save.base.map_or(Vec::new(), |base| base.0.to_vec());
        marker.extend(save.ours.0);
        publish_in(&self.private, &format!("save-{}", save.id), &marker)?;
        let slots = self.slots(&save.id);
        publish(&slots.draft, &slots.stage, new)?;
        let staged = read(&slots.stage)?;
        if staged.id != save.ours {
            return Err(Error::Io(ErrorKind::InvalidData.into()));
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
                // It went through all the same.
                Ok(Some(live)) if live.id == save.ours => {
                    Error::Unconfirmed(Box::new(error.into()))
                }
                _ if error.kind() == ErrorKind::AlreadyExists => Error::Appeared,
                _ => error.into(),
            });
        }
        // The names have changed, so a failed flush no longer means that
        // nothing was written. Reread first, then settle() repeats the flush
        // and reports it.
        save.flushed = os::patient(|| os::flush_entry(&self.target)).is_ok();
        match self.live() {
            Ok(Some(live)) if live.id == save.ours => Ok(live),
            Ok(_) if save.base.is_none() => Err(Error::Appeared),
            Ok(live) => {
                save.conflict = true;
                save.seen.extend(live);
                // Unless settle() records the conflict. If it cannot, the
                // next operation does.
                Err(Error::Unconfirmed(Error::Unsettled.into()))
            }
            Err(error) => Err(Error::Unconfirmed(error.into())),
        }
    }

    /// Finish or undo what a crash or a failed cleanup left.
    pub fn recover(&self) -> Result<()> {
        for directory in [&self.private, &self.copies.0, &self.waiting.0] {
            remove_drafts(directory)?;
        }
        for id in self.records("save-")? {
            let (base, ours) = match self.record(&format!("save-{id}"))?.as_slice() {
                [ours] => (None, *ours),
                [base, ours] => (Some(*base), *ours),
                _ => return Err(Error::Io(ErrorKind::InvalidData.into())),
            };
            self.settle(&Save {
                id,
                base,
                ours,
                seen: Vec::new(),
                conflict: false,
                flushed: false,
            })?;
        }
        Ok(())
    }

    /// Bring the directory to a state without our temporary files. Content
    /// that is neither the base nor ours belongs to another writer: keep it.
    fn settle(&self, save: &Save) -> Result<Option<Conflict>> {
        let slots = self.slots(&save.id);
        os::remove(&slots.draft)?;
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
        let name = format!("conflict-{}", save.id);
        let recorded = os::exists(&self.private.join(&name))?;
        let mut conflict = save.conflict || recorded;
        let mut found = save.seen.clone();
        match self.live() {
            Ok(Some(live)) => {
                // Our content is in place, but its flush failed or the
                // process died before it.
                if live.id == save.ours && !save.flushed {
                    os::patient(|| os::flush_entry(&self.target))?;
                }
                found.push(live);
            }
            Ok(None) => conflict = true,
            // Evicted or replaced by something else. The next look reports
            // it. The slots alone decide what may be removed.
            Err(_) => (),
        }
        for slot in [&slots.stage, &slots.displaced] {
            found.extend(existing(slot)?);
        }
        let foreign = |id: &Digest| Some(*id) != save.base && *id != save.ours;
        conflict |= found.iter().any(|version| foreign(&version.id));
        let mut outcome = None;
        // A file that was brought back displaced nothing. Whatever is in its
        // place now is there for the owner to see.
        if let Some(base) = save.base.filter(|_| conflict) {
            for version in &found {
                self.copies.keep(version)?;
            }
            let mut theirs = Vec::new();
            if recorded {
                theirs.extend(self.record(&name)?.into_iter().skip(2));
            }
            theirs.extend(found.iter().map(|version| version.id));
            theirs.retain(foreign);
            theirs.sort_unstable();
            theirs.dedup();
            let record = [&[base, save.ours], &theirs[..]].concat();
            let bytes: Vec<u8> = record.iter().flat_map(|id| id.0).collect();
            publish_in(&self.private, &name, &bytes)?;
            outcome = Some(Conflict {
                id: save.id.clone(),
                base,
                ours: save.ours,
                theirs,
            });
        }
        os::patient(|| os::remove(&slots.stage))?;
        os::patient(|| os::remove(&slots.displaced))?;
        os::flush_removal(self.target.parent().unwrap_or(&self.target))?;
        os::remove(&self.private.join(format!("save-{}", save.id)))?;
        os::flush_removal(&self.private)?;
        Ok(outcome)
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
