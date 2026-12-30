//! The program on the disk: one file, or an application folder on a Mac. A new
//! version is put together next to it, on the same disk, and then takes its place.
use crate::failure::{Code, Failure, Result};
use std::ffi::OsStr;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;
use std::{fs, thread};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Program {
    target: PathBuf,
}

fn place(error: impl std::fmt::Display) -> Failure {
    Failure::new(Code::UpdatePlace, error)
}

fn remove(path: &Path) -> io::Result<()> {
    let removed = match fs::symlink_metadata(path) {
        Ok(found) if found.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
        Err(error) => Err(error),
    };
    match removed {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

impl Program {
    /// The one that runs.
    pub fn current() -> Result<Self> {
        let own = std::env::current_exe().map_err(place)?;
        if !cfg!(target_os = "macos") {
            return Ok(Self::at(own));
        }
        // The system runs a download that was not moved from a place of its own,
        // where nothing can be replaced.
        if own
            .components()
            .any(|part| part.as_os_str() == "AppTranslocation")
        {
            return Err(place("AppTranslocation"));
        }
        let folder = own.ancestors().nth(3).map(Self::at);
        let folder = folder.filter(Self::is_folder);
        folder.ok_or(place("no application folder"))
    }

    pub fn at(target: impl Into<PathBuf>) -> Self {
        Self {
            target: target.into(),
        }
    }

    pub fn path(&self) -> &Path {
        &self.target
    }

    fn is_folder(&self) -> bool {
        self.target.extension() == Some(OsStr::new("app"))
    }

    /// A name of this program alone, next to the target.
    fn beside(&self, ending: &str) -> PathBuf {
        let mut name = self.target.file_name().unwrap_or_default().to_owned();
        name.push(ending);
        self.target.with_file_name(name)
    }

    /// For an application folder, everything that belongs to one update.
    fn staging(&self) -> PathBuf {
        self.beside(".update")
    }

    fn unpacked(&self) -> PathBuf {
        self.staging().join("new.app")
    }

    /// Where the new version is loaded to.
    pub(super) fn download(&self) -> PathBuf {
        match self.is_folder() {
            true => self.staging().join("new.zip"),
            false => self.beside(".new"),
        }
    }

    /// The former version, until the next start.
    fn former(&self) -> PathBuf {
        self.beside(".old")
    }

    /// Without the right to write here the owner hears it before the download.
    pub(super) fn prepare(&self) -> Result<()> {
        remove(&self.download()).map_err(place)?;
        if self.is_folder() {
            remove(&self.staging()).map_err(place)?;
            fs::create_dir(self.staging()).map_err(place)?;
        }
        fs::File::create(self.download()).map_err(place)?;
        Ok(())
    }

    /// After the check: make of the download what takes the place of the target.
    pub(super) fn unpack(&self) -> Result<()> {
        let failed = |error: &dyn std::fmt::Display| Failure::new(Code::UpdateFailed, error);
        if !self.is_folder() {
            #[cfg(unix)]
            {
                let right = std::os::unix::fs::PermissionsExt::from_mode(0o755);
                fs::set_permissions(self.download(), right).map_err(|error| failed(&error))?;
            }
            return Ok(());
        }
        // The archive holds the application under its own name.
        let inside = self.staging().join("inside");
        let mut ditto = Command::new("/usr/bin/ditto");
        let done = ditto.args(["-x", "-k"]).arg(self.download()).arg(&inside);
        let done = done.output().map_err(|error| failed(&error))?;
        if !done.status.success() {
            return Err(failed(&String::from_utf8_lossy(&done.stderr)));
        }
        let entries = fs::read_dir(&inside).map_err(|error| failed(&error))?;
        let mut found = entries.flatten().map(|entry| entry.path());
        let new = found.find(|path| path.extension() == Some(OsStr::new("app")));
        let new = new.ok_or_else(|| failed(&"no application in the archive"))?;
        fs::rename(new, self.unpacked()).map_err(|error| failed(&error))
    }

    /// The new version takes the place, and the former one stays aside.
    pub(super) fn replace(&self) -> Result<()> {
        let failed = |error| Failure::new(Code::UpdateFailed, error);
        if self.is_folder() {
            return exchange(&self.unpacked(), &self.target).map_err(failed);
        }
        let _ = remove(&self.former());
        // A file that runs can get another name, also on Windows.
        fs::rename(&self.target, self.former()).map_err(failed)?;
        fs::rename(self.download(), &self.target).map_err(|error| {
            // It was there a moment ago, so its name is free.
            match fs::rename(self.former(), &self.target) {
                Ok(()) => failed(error),
                Err(second) => Failure::new(
                    Code::UpdateFailed,
                    format!("{error}; {second}: {}", self.former().display()),
                ),
            }
        })
    }

    /// Open it. This process has to end afterwards.
    pub fn start(&self, arguments: &[&OsStr]) -> io::Result<()> {
        if !self.is_folder() {
            return Command::new(&self.target).args(arguments).spawn().map(drop);
        }
        let mut open = Command::new("/usr/bin/open");
        // This version still runs, so without -n it would only come to the front.
        open.arg("-n").arg(&self.target);
        if !arguments.is_empty() {
            open.arg("--args").args(arguments);
        }
        match open.output()? {
            done if done.status.success() => Ok(()),
            done => Err(io::Error::other(String::from_utf8_lossy(&done.stderr))),
        }
    }

    /// Windows keeps the file of a program until that has ended.
    pub(super) fn clean(&self) {
        let left = match self.is_folder() {
            true => vec![self.staging()],
            false => vec![self.download(), self.former()],
        };
        for _ in 0..40 {
            if left.iter().all(|path| remove(path).is_ok()) {
                return;
            }
            thread::sleep(Duration::from_millis(250));
        }
    }
}

/// Two folders change places in one step: at no moment is there none.
#[cfg(target_os = "macos")]
fn exchange(one: &Path, two: &Path) -> io::Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let [one, two] = [one, two].map(|path| CString::new(path.as_os_str().as_bytes()));
    let (one, two) = (one?, two?);
    // SAFETY: both are strings that end with a zero and live until the return.
    match unsafe { libc::renamex_np(one.as_ptr(), two.as_ptr(), libc::RENAME_SWAP) } {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}

#[cfg(not(target_os = "macos"))]
fn exchange(_: &Path, _: &Path) -> io::Result<()> {
    Err(ErrorKind::Unsupported.into())
}
