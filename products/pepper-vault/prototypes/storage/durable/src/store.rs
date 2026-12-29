use crate::{Digest, digest, os, step};
use std::fs::{self, File, TryLockError};
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// First profile limit from S2. Applies to every file read by this layer.
pub const LIMIT: u64 = 64 << 20;

#[derive(Debug)]
pub enum Error {
    /// Another local writer holds the lock.
    Busy,
    /// The content is in the cloud only. Nothing was downloaded.
    Evicted,
    /// A link, a directory or a device instead of a regular file.
    NotRegular,
    TooLarge,
    /// The private directory belongs to another file.
    WrongTarget,
    /// The caller's check refused the old or the new content.
    Rejected,
    /// Another writer changed or removed the file. Every observed version is
    /// kept, and saving stays blocked until the conflict is acknowledged.
    Conflict(Conflict),
    /// An earlier save left a conflict. Check `conflicts` before saving.
    Unsettled,
    /// The file was replaced, but rereading it failed, or it changed again
    /// before the cleanup failed. What it holds is not known.
    Unconfirmed(io::Error),
    /// The file holds the new content with this fingerprint, confirmed by
    /// rereading it. A flush or the removal of temporary files failed
    /// afterwards for the given reason. The next save or opening repeats
    /// that work. Do not write the content again.
    Unfinished {
        written: Digest,
        cause: Box<Error>,
    },
    /// Failed before the replacement. The file was not changed. Temporary
    /// files may remain until the next save or opening.
    Io(io::Error),
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Clone, Debug, PartialEq)]
pub struct Conflict {
    pub id: String,
    pub base: Digest,
    pub ours: Digest,
    /// Versions from other writers. Empty if the file was removed or went
    /// back to one of the two versions above.
    pub theirs: Vec<Digest>,
}

/// Bytes as read from disk together with their fingerprint.
#[derive(Clone, Debug, PartialEq)]
pub struct Snapshot {
    bytes: Vec<u8>,
    digest: Digest,
}

impl Snapshot {
    fn new(bytes: Vec<u8>) -> Self {
        let digest = digest(&bytes);
        Self { bytes, digest }
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub fn digest(&self) -> Digest {
        self.digest
    }
}

/// The single local writer of one file.
///
/// `private` is a directory for this file only, outside synchronization. It
/// holds the lock, verified copies, markers of unfinished saves and conflict
/// records. Mapping one file to one directory is the caller's duty: writers
/// with different directories do not exclude each other.
#[derive(Debug)]
pub struct Store {
    target: PathBuf,
    private: PathBuf,
    // Released by the OS when the process dies. Never delete the lock file:
    // a second writer could then lock a new file next to the held one.
    _lock: File,
    /// One save at a time in this process. A second one would take the
    /// temporary files of the first for leftovers.
    saving: Mutex<()>,
}

struct Save {
    id: String,
    base: Digest,
    ours: Digest,
    /// Versions observed by this process, including our own.
    seen: Vec<Snapshot>,
    conflict: bool,
    /// The file was flushed after the exchange. Recovery cannot know.
    flushed: bool,
}

struct Slots {
    /// Incomplete new content.
    draft: PathBuf,
    /// Complete new content. After an exchange on Unix, the displaced file.
    stage: PathBuf,
    /// The displaced file on Windows.
    displaced: PathBuf,
}

fn suffixed(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn remove(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Read a local regular file. Never triggers a download from the cloud.
fn read(path: &Path) -> Result<Snapshot> {
    let _guard = os::NoDownload::new()?;
    let state = os::inspect(path).map_err(os::evicted_or)?;
    if state.evicted {
        return Err(Error::Evicted);
    }
    if !state.regular {
        return Err(Error::NotRegular);
    }
    let file = File::open(path).map_err(os::evicted_or)?;
    if !file.metadata()?.is_file() {
        return Err(Error::NotRegular);
    }
    let mut bytes = Vec::new();
    file.take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(os::evicted_or)?;
    if bytes.len() as u64 > LIMIT {
        return Err(Error::TooLarge);
    }
    Ok(Snapshot::new(bytes))
}

fn existing(result: Result<Snapshot>) -> Result<Option<Snapshot>> {
    match result {
        Ok(snapshot) => Ok(Some(snapshot)),
        Err(Error::Io(error)) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Write a closed draft, flush it, reread it and give it its final name.
fn publish(draft: &Path, path: &Path, bytes: &[u8], label: &str) -> io::Result<()> {
    let at = |stage: &str| step(&format!("{label}-{stage}"));
    let mut file = os::create(draft)?;
    let result = (|| {
        at("created");
        let (first, second) = bytes.split_at(bytes.len() / 2);
        file.write_all(first)?;
        at("partial");
        file.write_all(second)?;
        at("written");
        os::sync_file(&file, draft)?;
        at("synced");
        drop(file);
        if fs::read(draft)? != bytes {
            return Err(ErrorKind::InvalidData.into());
        }
        fs::rename(draft, path)?;
        at("renamed");
        os::sync_entry(path)?;
        at("durable");
        Ok(())
    })();
    if result.is_err() {
        // Report the first failure. Opening the store removes leftovers.
        let _ = remove(draft);
    }
    result
}

impl Store {
    /// Take the lock and finish or undo an interrupted save.
    pub fn open(target: &Path, private: &Path) -> Result<Self> {
        let name = target.file_name().ok_or(Error::NotRegular)?;
        let parent = match target.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent,
            _ => Path::new("."),
        };
        let target = fs::canonicalize(parent)?.join(name);
        os::private_directory(private)?;
        let private = fs::canonicalize(private)?;
        let lock = File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(private.join("lock"))?;
        lock.try_lock().map_err(|error| match error {
            TryLockError::WouldBlock => Error::Busy,
            TryLockError::Error(error) => Error::Io(error),
        })?;
        let store = Self {
            target,
            private,
            _lock: lock,
            saving: Mutex::new(()),
        };
        store.bind()?;
        store.recover()?;
        Ok(store)
    }

    fn bind(&self) -> Result<()> {
        for name in self.names("", ".tmp")? {
            remove(&self.private.join(name + ".tmp"))?;
        }
        let path = self.private.join("target");
        let expected = self.target.as_os_str().as_encoded_bytes();
        match existing(read(&path))? {
            Some(bound) if bound.bytes == expected => Ok(()),
            Some(_) => Err(Error::WrongTarget),
            None => Ok(self.publish_private("target", expected, "target")?),
        }
    }

    pub fn read(&self) -> Result<Snapshot> {
        read(&self.target)
    }

    /// A verified copy kept by this store.
    pub fn copy(&self, id: &Digest) -> Result<Snapshot> {
        let snapshot = read(&self.copy_path(id))?;
        if snapshot.digest != *id {
            return Err(Error::Io(ErrorKind::InvalidData.into()));
        }
        Ok(snapshot)
    }

    pub fn conflicts(&self) -> Result<Vec<Conflict>> {
        self.names("conflict-", "")?
            .into_iter()
            .map(|id| {
                let bytes = read(&self.private.join(format!("conflict-{id}")))?.bytes;
                let mut digests = bytes.as_chunks::<32>().0.to_vec().into_iter();
                match (digests.next(), digests.next()) {
                    (Some(base), Some(ours)) if bytes.len().is_multiple_of(32) => Ok(Conflict {
                        id,
                        base,
                        ours,
                        theirs: digests.collect(),
                    }),
                    _ => Err(Error::Io(ErrorKind::InvalidData.into())),
                }
            })
            .collect()
    }

    /// Drop the block after the owner has resolved the conflict or the caller
    /// has recorded it elsewhere. The copies stay.
    pub fn acknowledge(&self, conflict: &Conflict) -> Result<()> {
        remove(&self.private.join(format!("conflict-{}", conflict.id)))?;
        Ok(os::sync_removal(&self.private)?)
    }

    /// Replace `base` with `new` unless another writer changed the file.
    ///
    /// `check` validates complete content reread from disk, for example by
    /// opening the database.
    pub fn save(
        &self,
        base: &Snapshot,
        new: &[u8],
        check: &dyn Fn(&[u8]) -> bool,
    ) -> Result<Snapshot> {
        let _saving = self.saving.try_lock().map_err(|_| Error::Busy)?;
        // Finish what an earlier save could not clean up, for example while
        // a scanner held a temporary file. The reason of a failure is kept.
        self.recover()?;
        if !self.names("conflict-", "")?.is_empty() {
            return Err(Error::Unsettled);
        }
        if new.len() as u64 > LIMIT {
            return Err(Error::TooLarge);
        }
        self.keep(base)?;
        if !check(&self.copy(&base.digest)?.bytes) {
            return Err(Error::Rejected);
        }
        let mut id = [0; 8];
        getrandom::fill(&mut id).map_err(io::Error::other)?;
        let ours = Snapshot::new(new.to_vec());
        let mut save = Save {
            id: hex(&id),
            base: base.digest,
            ours: ours.digest,
            seen: vec![ours.clone()],
            conflict: false,
            flushed: false,
        };
        let replaced = self.replace(&mut save, new, check);
        match (replaced, self.settle(&save)) {
            (_, Ok(Some(conflict))) => Err(Error::Conflict(conflict)),
            (Ok(()), Ok(None)) => Ok(ours),
            (Err(error), Ok(None)) => Err(error),
            // Written and confirmed. Only the cleanup is left for later.
            (Ok(()), Err(cause)) if !save.conflict => Err(Error::Unfinished {
                written: ours.digest,
                cause: Box::new(cause),
            }),
            // Another writer was seen after the exchange and the record of
            // it could not be written. The next opening writes it.
            (Ok(()), Err(cause)) => Err(Error::Unconfirmed(io::Error::other(cause))),
            // A conflict before the exchange that could not be recorded yet.
            (Err(Error::Unsettled), Err(cause)) => Err(cause),
            // Not written. Report the first failure.
            (Err(error), Err(_)) => Err(error),
        }
    }

    fn replace(&self, save: &mut Save, new: &[u8], check: &dyn Fn(&[u8]) -> bool) -> Result<()> {
        // The marker names the slots, so recovery touches only our own files
        // in a directory shared with other programs.
        let marker = [save.base, save.ours].concat();
        self.publish_private(&format!("save-{}", save.id), &marker, "marker")?;
        let slots = self.slots(&save.id);
        publish(&slots.draft, &slots.stage, new, "stage")?;
        let staged = read(&slots.stage)?;
        if staged.digest != save.ours || !check(&staged.bytes) {
            return Err(Error::Rejected);
        }
        match existing(read(&self.target))? {
            Some(live) if live.digest == save.base => (),
            live => {
                save.conflict = true;
                save.seen.extend(live);
                return Err(Error::Unsettled);
            }
        }
        step("compared");
        // Another writer can still win this race. The exchange keeps the
        // displaced file, and settle() compares it with the base.
        os::exchange(&self.target, &slots.stage, &slots.displaced)?;
        step("exchanged");
        // The names have changed, so a failed flush no longer means that
        // nothing was written. Reread first, then report the flush.
        let flushed = os::patient(|| os::sync_entry(&self.target));
        step("exchange-synced");
        match existing(read(&self.target)) {
            Ok(Some(live)) if live.digest == save.ours => (),
            Ok(live) => {
                save.conflict = true;
                save.seen.extend(live);
            }
            Err(Error::Io(error)) => return Err(Error::Unconfirmed(error)),
            Err(error) => return Err(Error::Unconfirmed(io::Error::other(error))),
        }
        step("confirmed");
        // After a failure settle() repeats the flush and reports it.
        save.flushed = flushed.is_ok();
        Ok(())
    }

    /// Finish or undo saves interrupted by a crash or a failed cleanup.
    fn recover(&self) -> Result<()> {
        for id in self.names("save-", "")? {
            let marker = read(&self.private.join(format!("save-{id}")))?.bytes;
            let [base, ours] = marker.as_chunks::<32>().0 else {
                return Err(Error::Io(ErrorKind::InvalidData.into()));
            };
            self.settle(&Save {
                id,
                base: *base,
                ours: *ours,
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
        remove(&slots.draft)?;
        step("settle-draft-removed");
        let present = |path: &Path| match fs::symlink_metadata(path) {
            Ok(_) => Ok(true),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        };
        // ReplaceFile stopped between its two renames. Undo the first one.
        // Without the stage, the replacement had completed and somebody
        // removed the file later: do not bring it back.
        if present(&slots.displaced)? && present(&slots.stage)? && !present(&self.target)? {
            // Until this succeeds the file has no name, so wait for a
            // program that holds it for a moment.
            match os::patient(|| os::rename_new(&slots.displaced, &self.target)) {
                Err(error) if error.kind() != ErrorKind::AlreadyExists => return Err(error.into()),
                _ => (),
            }
            step("settle-restored");
            os::patient(|| os::sync_entry(&self.target))?;
        }
        let foreign = |digest: Digest| digest != save.base && digest != save.ours;
        let record = self.private.join(format!("conflict-{}", save.id));
        let mut conflict = save.conflict || present(&record)?;
        let mut found = save.seen.clone();
        match existing(read(&self.target)) {
            Ok(Some(live)) => {
                // Our content is in place, but its flush failed or the
                // process died before it.
                if live.digest == save.ours && !save.flushed {
                    os::patient(|| os::sync_entry(&self.target))?;
                }
                found.push(live);
            }
            Ok(None) => conflict = true,
            // Evicted or replaced by something else. The next read reports
            // it. The slots alone decide what may be removed.
            Err(_) => (),
        }
        for slot in [&slots.stage, &slots.displaced] {
            found.extend(existing(read(slot))?);
        }
        conflict |= found.iter().any(|version| foreign(version.digest));
        let mut outcome = None;
        if conflict {
            for version in &found {
                self.keep(version)?;
            }
            let mut theirs: Vec<Digest> = self
                .conflicts()?
                .into_iter()
                .filter(|earlier| earlier.id == save.id)
                .flat_map(|earlier| earlier.theirs)
                .chain(found.iter().map(|version| version.digest))
                .filter(|digest| foreign(*digest))
                .collect();
            theirs.sort_unstable();
            theirs.dedup();
            let mut bytes = [save.base, save.ours].concat();
            bytes.extend(theirs.concat());
            self.publish_private(&format!("conflict-{}", save.id), &bytes, "conflict")?;
            outcome = Some(Conflict {
                id: save.id.clone(),
                base: save.base,
                ours: save.ours,
                theirs,
            });
        }
        step("settle-kept");
        os::patient(|| remove(&slots.stage))?;
        os::patient(|| remove(&slots.displaced))?;
        step("settle-slots-removed");
        os::sync_removal(self.target.parent().unwrap_or(&self.target))?;
        remove(&self.private.join(format!("save-{}", save.id)))?;
        step("settle-finished");
        os::sync_removal(&self.private)?;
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

    fn copy_path(&self, id: &Digest) -> PathBuf {
        self.private.join(hex(id) + ".kdbx")
    }

    /// Store a verified copy named after its fingerprint. `save` keeps the
    /// base itself. A caller keeps what it accepts, so that the copy of an
    /// accepted version exists before another writer can change the file.
    pub fn keep(&self, snapshot: &Snapshot) -> Result<()> {
        let path = self.copy_path(&snapshot.digest);
        if self
            .copy(&snapshot.digest)
            .is_ok_and(|copy| copy == *snapshot)
        {
            // An interrupted earlier attempt may not have flushed it.
            os::sync_file(&File::options().write(true).open(&path)?, &path)?;
            return Ok(os::sync_entry(&path)?);
        }
        let name = hex(&snapshot.digest) + ".kdbx";
        Ok(self.publish_private(&name, &snapshot.bytes, "copy")?)
    }

    fn publish_private(&self, name: &str, bytes: &[u8], label: &str) -> io::Result<()> {
        let path = self.private.join(name);
        publish(&suffixed(&path, ".tmp"), &path, bytes, label)
    }

    /// Middle parts of private file names with this prefix and suffix.
    fn names(&self, prefix: &str, suffix: &str) -> io::Result<Vec<String>> {
        let mut names = Vec::new();
        for entry in fs::read_dir(&self.private)? {
            if let Ok(name) = entry?.file_name().into_string()
                && let Some(rest) = name.strip_prefix(prefix)
                && let Some(middle) = rest.strip_suffix(suffix)
            {
                names.push(middle.to_owned());
            }
        }
        names.sort_unstable();
        Ok(names)
    }
}
