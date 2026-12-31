//! The program on the disk: one file, or an application folder on a Mac. A new
//! version is put together next to it, on the same disk, and then takes its place.
use crate::failure::{Code, Failure, Result};
use pepper_vault_store::Digest;
use serde::{Deserialize, Serialize};
use std::ffi::OsStr;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;
use std::{fs, thread};

/// Between the name of the program and a random number.
const MARK: &str = ".update-";
/// The names in the folder of an update, besides that of the program.
const NEW: &str = "new";
const INSIDE: &str = "inside";
/// The archive unpacked once more, to tell what comes from it.
const AGAIN: &str = "again";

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

/// Something that an update has put into its folder. The name alone proves nothing:
/// only what still is exactly this is removed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Made {
    /// Below the folder of the update.
    path: PathBuf,
    is: Is,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Is {
    /// Removed only when it is empty.
    Folder,
    Link(PathBuf),
    /// A file with this SHA-256.
    File(String),
}

impl Is {
    fn of(path: &Path) -> io::Result<Self> {
        let found = fs::symlink_metadata(path)?;
        Ok(if found.is_symlink() {
            Self::Link(fs::read_link(path)?)
        } else if found.is_dir() {
            Self::Folder
        } else if found.is_file() {
            Self::File(Digest::of(&fs::read(path)?).to_string())
        } else {
            return Err(ErrorKind::Unsupported.into());
        })
    }
}

impl Made {
    /// A folder that was just made, and nothing about what lies in it.
    fn folder() -> Self {
        Self {
            path: PathBuf::new(),
            is: Is::Folder,
        }
    }

    /// Remove it. False if it is still there and still ours: Windows keeps the
    /// file of a program until that has ended.
    fn remove(&self, folder: &Path) -> bool {
        // A link in the place of a folder leads to files of somebody else.
        let mut above = self.path.ancestors().skip(1);
        let real =
            |part: &Path| fs::symlink_metadata(folder.join(part)).is_ok_and(|found| found.is_dir());
        let path = folder.join(&self.path);
        let removed = match Is::of(&path) {
            Err(error) => Err(error),
            Ok(is) if is != self.is || !above.all(real) => return true,
            Ok(Is::Folder) => fs::remove_dir(&path),
            // On Windows a link to a folder goes like a folder.
            Ok(Is::Link(_)) => fs::remove_file(&path).or_else(|_| fs::remove_dir(&path)),
            Ok(Is::File(_)) => fs::remove_file(&path),
        };
        removed.map_or_else(
            |error| {
                matches!(
                    error.kind(),
                    ErrorKind::NotFound | ErrorKind::NotADirectory | ErrorKind::DirectoryNotEmpty
                )
            },
            |()| true,
        )
    }
}

/// What is in this place now, with all that lies in it, as if it were at `path` in
/// the folder of the update.
fn all(place: &Path, path: &Path) -> io::Result<Vec<Made>> {
    let is = Is::of(place)?;
    let mut made = Vec::new();
    if is == Is::Folder {
        for entry in fs::read_dir(place)? {
            let name = entry?.file_name();
            made.extend(all(&place.join(&name), &path.join(&name))?);
        }
    }
    made.push(Made {
        path: path.to_owned(),
        is,
    });
    Ok(made)
}

/// What two folders both have. Nobody else puts the same into both, so this comes
/// from the archive that was unpacked into each.
pub(super) fn both(one: &Path, two: &Path) -> io::Result<Vec<Made>> {
    let mut made = all(one, Path::new(""))?;
    let other = all(two, Path::new(""))?;
    made.retain(|one| other.contains(one));
    Ok(made)
}

/// These, as they lie below another path of the folder of the update.
fn below(path: &str, made: &[Made]) -> Vec<Made> {
    let moved = made.iter().map(|one| Made {
        path: Path::new(path).join(&one.path).components().collect(),
        is: one.is.clone(),
    });
    moved.collect()
}

/// The name still belongs to this open file.
#[cfg(unix)]
fn same(own: &fs::File, path: &Path) -> io::Result<bool> {
    use std::os::unix::fs::MetadataExt;
    let place = |found: fs::Metadata| (found.dev(), found.ino());
    Ok(place(own.metadata()?) == place(fs::symlink_metadata(path)?))
}

/// As long as `create` has the file open, Windows gives its name to no other.
#[cfg(not(unix))]
fn same(_: &fs::File, path: &Path) -> io::Result<bool> {
    fs::symlink_metadata(path).map(|found| found.is_file())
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

    /// The update of an earlier start, if the note names a folder that `begin` could
    /// have made for this program at this place.
    pub(super) fn noted(&self, folder: &Path) -> Option<Attempt> {
        let name = folder.file_name()?.as_encoded_bytes();
        let own = self.target.file_name()?.as_encoded_bytes();
        let number = name.strip_prefix(own)?.strip_prefix(MARK.as_bytes())?;
        let digit = |sign: &u8| matches!(sign, b'0'..=b'9' | b'a'..=b'f');
        let formed = number.len() == 16 && number.iter().all(digit);
        let other = fs::symlink_metadata(folder).is_ok_and(|found| !found.is_dir());
        let here = folder.parent() == self.target.parent();
        (formed && here && !other).then(|| Attempt {
            target: self.target.clone(),
            folder: folder.to_owned(),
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

/// One update on the disk: a folder next to the program that was made for it. What
/// it puts there is recorded, and nothing else is ever removed.
#[derive(Clone, Debug)]
pub(super) struct Attempt {
    target: PathBuf,
    folder: PathBuf,
}

impl Attempt {
    pub(super) fn folder(&self) -> &Path {
        &self.folder
    }

    /// Where the new version is loaded to.
    pub(super) fn download(&self) -> PathBuf {
        self.folder.join(NEW)
    }

    /// The loaded file, if it is this one.
    pub(super) fn whole(sha256: &str) -> Made {
        Made {
            path: NEW.into(),
            is: Is::File(sha256.to_owned()),
        }
    }

    /// The file for the download. This fails if anything has the name already.
    pub(super) fn create(&self) -> io::Result<fs::File> {
        let mut options = fs::OpenOptions::new();
        #[cfg(windows)]
        {
            // Others can read and write it, but not remove or rename it.
            const READ_AND_WRITE: u32 = 1 | 2;
            std::os::windows::fs::OpenOptionsExt::share_mode(&mut options, READ_AND_WRITE);
        }
        // It never writes over what somebody else has saved in there meanwhile.
        options.append(true).create_new(true).open(self.download())
    }

    /// What the download has written, if the loading has just failed. `own` is the
    /// file that was made for it. Nothing if another one has the name by now. The
    /// contents are compared when it is removed: with anything else in it, it stays.
    pub(super) fn part(&self, own: &fs::File, written: &[u8]) -> io::Result<Option<Made>> {
        let part = Self::whole(&Digest::of(written).to_string());
        Ok(same(own, &self.download())?.then_some(part))
    }

    /// What changes places with the program, under the name of the program. After
    /// the replacement this is the former version, until the next start.
    fn aside(&self) -> PathBuf {
        self.folder.join(self.name())
    }

    fn name(&self) -> &Path {
        Path::new(self.target.file_name().unwrap_or_default())
    }

    /// The version that runs, as it will lie aside.
    pub(super) fn former(&self) -> Result<Vec<Made>> {
        let made = all(&self.target, self.name());
        made.map_err(|error| Failure::new(Code::UpdateFailed, error))
    }

    fn is_folder(&self) -> bool {
        is_folder(&self.target)
    }

    /// After the check: make of the download what takes the place of the target.
    /// `record` keeps what this makes, before anything else happens to it.
    pub(super) fn unpack(&self, record: impl Fn(Vec<Made>) -> Result<()>) -> Result<()> {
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
        let [inside, again] = [INSIDE, AGAIN].map(|name| self.folder.join(name));
        for (name, folder) in [(INSIDE, &inside), (AGAIN, &again)] {
            // This fails if anything has the name already.
            fs::create_dir(folder).map_err(|error| failed(&error))?;
            record(below(name, &[Made::folder()]))?;
            let mut ditto = Command::new("/usr/bin/ditto");
            let done = ditto.args(["-x", "-k"]).arg(self.download());
            let done = done.arg(folder).output();
            let done = done.map_err(|error| failed(&error))?;
            if !done.status.success() {
                return Err(failed(&String::from_utf8_lossy(&done.stderr)));
            }
        }
        let made = both(&inside, &again).map_err(|error| failed(&error))?;
        record(below(INSIDE, &made))?;
        record(below(AGAIN, &made))?;
        self.remove(&below(AGAIN, &made));
        let entries = fs::read_dir(&inside).map_err(|error| failed(&error))?;
        let mut found = entries.flatten().map(|entry| entry.path());
        let new = found.find(|path| is_folder(path));
        let new = new.ok_or_else(|| failed(&"no application in the archive"))?;
        // The same under the name that it gets now.
        let name = new.file_name().unwrap_or_default();
        let moved = made.iter().filter_map(|one| {
            Some(Made {
                path: self.name().join(one.path.strip_prefix(name).ok()?),
                is: one.is.clone(),
            })
        });
        let moved: Vec<_> = moved.collect();
        record(below("", &moved))?;
        flush(&new)
            .and_then(|()| fs::remove_file(self.download()))
            .and_then(|()| fs::rename(new, self.aside()))
            .map_err(|error| failed(&error))?;
        let _ = fs::remove_dir(inside);
        Ok(())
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

    /// False if one of them is still there and still ours.
    fn remove(&self, made: &[Made]) -> bool {
        // What lies in a folder goes before it.
        let mut made: Vec<_> = made.iter().collect();
        made.sort_by_key(|one| std::cmp::Reverse(one.path.components().count()));
        // Each is tried, also after one that stays.
        made.iter().filter(|one| !one.remove(&self.folder)).count() == 0
    }

    /// Remove what is recorded and still the same, and then the folder, if nothing
    /// else is in it. Whether it is done: Windows keeps the file of a program until
    /// that has ended.
    pub(super) fn clean(&self, made: &[Made], tries: usize) -> bool {
        (0..tries).any(|tried| {
            if tried > 0 {
                thread::sleep(Duration::from_millis(250));
            }
            if !self.remove(made) {
                return false;
            }
            match fs::remove_dir(&self.folder) {
                Ok(()) => true,
                Err(error) => matches!(
                    error.kind(),
                    ErrorKind::NotFound | ErrorKind::DirectoryNotEmpty
                ),
            }
        })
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
