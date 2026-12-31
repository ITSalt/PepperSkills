//! The program on the disk: one file, or an application folder on a Mac. A new
//! version is put together next to it, on the same disk, and then takes its place.
use crate::failure::{Code, Failure, Result};
use std::ffi::OsStr;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;
use std::{fs, thread};

/// Between the name of the program and a random number.
const MARK: &str = ".update-";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Program {
    target: PathBuf,
}

fn place(error: impl std::fmt::Display) -> Failure {
    Failure::new(Code::UpdatePlace, error)
}

/// An application of a Mac.
fn is_folder(path: &Path) -> bool {
    path.extension() == Some(OsStr::new("app"))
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
        is_folder(&self.target)
    }

    /// Start an update. Without the right to write here the owner hears it before
    /// the download.
    pub(super) fn begin(&self) -> Result<Attempt> {
        let number = getrandom::u64().map_err(place)?;
        self.begin_as(&format!("{MARK}{number:016x}"))
    }

    pub(super) fn begin_as(&self, ending: &str) -> Result<Attempt> {
        let mut name = self.target.file_name().unwrap_or_default().to_owned();
        name.push(ending);
        let folder = self.target.with_file_name(name);
        // This fails if anything has the name already.
        fs::create_dir(&folder).map_err(place)?;
        Ok(Attempt {
            target: self.target.clone(),
            folder,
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
}

/// One update on the disk: a folder next to the program that was made for it.
/// Only what an update itself has put there is ever removed.
#[derive(Clone, Debug)]
pub(super) struct Attempt {
    target: PathBuf,
    folder: PathBuf,
}

impl Attempt {
    /// That of an earlier start, from the note about it.
    pub(super) fn noted(folder: &Path) -> Option<Self> {
        let (name, _) = folder.file_name()?.to_str()?.rsplit_once(MARK)?;
        Some(Self {
            target: folder.with_file_name(name),
            folder: folder.to_owned(),
        })
    }

    pub(super) fn folder(&self) -> &Path {
        &self.folder
    }

    /// Where the new version is loaded to.
    pub(super) fn download(&self) -> PathBuf {
        self.folder.join("new")
    }

    fn inside(&self) -> PathBuf {
        self.folder.join("inside")
    }

    /// What changes places with the program, under the name of the program. After
    /// the replacement this is the former version, until the next start.
    fn aside(&self) -> PathBuf {
        self.folder
            .join(self.target.file_name().unwrap_or_default())
    }

    fn is_folder(&self) -> bool {
        is_folder(&self.target)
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
        let mut ditto = Command::new("/usr/bin/ditto");
        let done = ditto.args(["-x", "-k"]).arg(self.download());
        let done = done.arg(self.inside()).output();
        let done = done.map_err(|error| failed(&error))?;
        if !done.status.success() {
            return Err(failed(&String::from_utf8_lossy(&done.stderr)));
        }
        let entries = fs::read_dir(self.inside()).map_err(|error| failed(&error))?;
        let mut found = entries.flatten().map(|entry| entry.path());
        let new = found.find(|path| is_folder(path));
        let new = new.ok_or_else(|| failed(&"no application in the archive"))?;
        flush(&new)
            .and_then(|()| fs::rename(new, self.aside()))
            .and_then(|()| remove(&self.inside()))
            .and_then(|()| remove(&self.download()))
            .map_err(|error| failed(&error))
    }

    /// The new version takes the place, and the former one stays aside.
    pub(super) fn replace(&self) -> Result<()> {
        let failed = |error| Failure::new(Code::UpdateFailed, error);
        if self.is_folder() {
            return exchange(&self.aside(), &self.target).map_err(failed);
        }
        // A file that runs can get another name, also on Windows.
        fs::rename(&self.target, self.aside()).map_err(failed)?;
        fs::rename(self.download(), &self.target)
            .map_err(|error| self.back(Code::UpdateFailed, error))
    }

    /// The former version gets its place again. If it cannot, the failure says
    /// where it is.
    pub(super) fn back(&self, code: Code, error: io::Error) -> Failure {
        let returned = (0..10).any(|tried| {
            if tried > 0 {
                // Whoever looks at a new file on Windows can hold it for a moment.
                thread::sleep(Duration::from_millis(200));
            }
            if self.is_folder() && exchange(&self.aside(), &self.target).is_ok() {
                return true;
            }
            // The new version can be gone already, and then the place is free.
            let _ = fs::rename(&self.target, self.download());
            fs::rename(self.aside(), &self.target).is_ok()
        });
        match returned {
            true => Failure::new(code, error),
            false => Failure::new(Code::UpdateStranded, self.aside().display()),
        }
    }

    /// Whether nothing of the update is left. Windows keeps the file of a program
    /// until that has ended.
    pub(super) fn clean(&self) -> bool {
        let own = [self.download(), self.inside(), self.aside()];
        if !own.iter().all(|path| remove(path).is_ok()) {
            return false;
        }
        match fs::remove_dir(&self.folder) {
            Ok(()) => true,
            // Something that is not of the update keeps the folder.
            Err(error) => matches!(
                error.kind(),
                ErrorKind::NotFound | ErrorKind::DirectoryNotEmpty
            ),
        }
    }
}

/// A power cut leaves no empty file of what is flushed.
fn flush(path: &Path) -> io::Result<()> {
    let found = fs::symlink_metadata(path)?;
    if found.is_dir() {
        return fs::read_dir(path)?.try_for_each(|entry| flush(&entry?.path()));
    }
    match found.is_file() {
        true => fs::File::open(path)?.sync_all(),
        false => Ok(()),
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
