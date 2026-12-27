//! One stable lock per private journal directory. The snapshot itself changes
//! inodes on commit, so locking the snapshot would race another SSH process.
use crate::{Error, Result};
use serde::{Serialize, de::DeserializeOwned};
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, ErrorKind, Write};
use std::path::Path;

pub(crate) struct Journal<'a> {
    dir: &'a Path,
    _guard: File,
}

impl<'a> Journal<'a> {
    pub fn lock(dir: &'a Path) -> Result<Self> {
        let file = File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(dir.join("lock"))?;
        file.lock()?;
        // Complete a rename left visible by a process that died before fsync.
        sync_directory(dir)?;
        Ok(Self { dir, _guard: file })
    }

    pub fn load<T: DeserializeOwned>(&self) -> Result<T> {
        let file = File::open(self.dir.join("journal")).map_err(|error| match error.kind() {
            ErrorKind::NotFound => Error::MissingJournal,
            _ => Error::Unavailable,
        })?;
        serde_json::from_reader(BufReader::new(file)).map_err(|_| Error::Unavailable)
    }

    pub fn initialize(&self, value: &impl Serialize, step: &str) -> Result<()> {
        if self.dir.join("journal").try_exists()? {
            return Err(Error::Conflict);
        }
        self.commit(value, step)
    }

    pub fn commit(&self, value: &impl Serialize, step: &str) -> Result<()> {
        let staging = self.dir.join("staging");
        let mut file = BufWriter::new(File::create(&staging)?);
        serde_json::to_writer(&mut file, value).map_err(|_| Error::Unavailable)?;
        file.flush()?;
        sync(file.get_ref(), "journal-file")?;
        drop(file);
        #[cfg(test)]
        checkpoint(&format!("{step}-staged"));
        fs::rename(staging, self.dir.join("journal"))?;
        #[cfg(test)]
        checkpoint(&format!("{step}-renamed"));
        sync_directory(self.dir)?;
        checkpoint(step);
        Ok(())
    }
}

fn sync_directory(dir: &Path) -> Result<()> {
    // The receiver runs on Linux. On Windows the portable test client
    // exercises process restart only. std has no directory fsync there.
    #[cfg(unix)]
    sync(&File::open(dir)?, "journal-directory")?;
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

#[cfg(test)]
pub(crate) fn checkpoint(step: &str) {
    if std::env::var("RECEIVER_TEST_CUT").as_deref() == Ok(step) {
        std::process::exit(77);
    }
}

#[cfg(all(not(test), not(feature = "ci-faults")))]
pub(crate) fn checkpoint(_: &str) {}

// Hosted fault fixture only. The administrator selects a boundary in the
// root-owned installation directory. Peers cannot select a cut via SSH.
#[cfg(all(not(test), feature = "ci-faults"))]
pub(crate) fn checkpoint(step: &str) {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let Some(root) = exe.parent() else { return };
    let pause = root.join("pause");
    if fs::read_to_string(&pause).as_deref().ok() == Some(step) {
        let _ = fs::write(root.join("state/paused"), step);
        for _ in 0..1500 {
            if !pause.exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
}

pub(crate) fn sync(file: &File, _kind: &'static str) -> Result<()> {
    file.sync_all()?;
    #[cfg(test)]
    SYNCS.with_borrow_mut(|calls| calls.push(_kind));
    Ok(())
}

#[cfg(test)]
thread_local! {
    pub(crate) static SYNCS: std::cell::RefCell<Vec<&'static str>> = const { std::cell::RefCell::new(Vec::new()) };
}
