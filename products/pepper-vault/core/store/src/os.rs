//! Every request to the system. Nothing else in this crate asks for one,
//! apart from SQLite. The operations at the end differ between systems.
use crate::files::{Digest, Error, LIMIT};
use std::ffi::OsString;
use std::fs::{self, File, TryLockError};
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

/// One request by its name. The test build lists the requests of an
/// operation here, and stops or refuses each of them in turn.
#[cfg(not(test))]
fn call<T>(_: &'static str, _: &Path, action: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
    action()
}

#[cfg(test)]
use crate::tests::system::call;

/// Ask the system to bring a file or a directory to the medium.
#[cfg(not(test))]
fn sync(file: &File) -> io::Result<()> {
    file.sync_all()
}

/// The requests are the same in a test, but only some tests wait for them.
#[cfg(test)]
use crate::tests::system::sync;

use system::*;
pub use system::{DatabaseLock, NoDownload, displaced, patient};

/// Who can still write to a file that has lost its name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Writers {
    Nobody,
    /// Another program has it open or mapped.
    Somebody,
    /// The system or this volume does not tell, or not for certain.
    Unknown,
}

/// A test can invent an answer.
#[cfg(not(test))]
fn told(writers: Writers) -> Writers {
    writers
}

#[cfg(test)]
use crate::tests::system::told;

/// The answer about one file, and what the system gave to hold it. Where it
/// can, it keeps new writers away until this is dropped.
pub struct Claim {
    /// The last answer.
    pub writers: Writers,
    hold: Option<Hold>,
    /// Why nobody can tell, if there is more to say about it.
    unknown: Option<&'static str>,
}

/// What the directory says about a file, without opening it.
pub struct State {
    pub regular: bool,
    /// The content is not on this device.
    pub evicted: bool,
}

pub fn random() -> io::Result<[u8; 8]> {
    call("random", Path::new(""), || {
        let mut bytes = [0; 8];
        getrandom::fill(&mut bytes).map_err(io::Error::other)?;
        Ok(bytes)
    })
}

pub fn working_directory() -> io::Result<PathBuf> {
    call("resolve", Path::new("."), std::env::current_dir)
}

pub fn absolute(path: &Path) -> io::Result<PathBuf> {
    call("resolve", path, || fs::canonicalize(path))
}

/// The place that a path means now, also if its end is not there yet. It
/// stays the same when the working directory changes. `..` never leads out of
/// a directory that does not exist. The path has to be absolute.
pub fn resolve(path: &Path) -> io::Result<PathBuf> {
    fn known(path: &Path) -> io::Result<PathBuf> {
        match absolute(path) {
            Err(error) if error.kind() == ErrorKind::NotFound => (),
            found => return found,
        }
        let (Some(parent), Some(last)) = (path.parent(), path.components().next_back()) else {
            return Err(ErrorKind::NotFound.into());
        };
        let parent = known(parent)?;
        if last == Component::ParentDir {
            return Ok(parent.parent().unwrap_or(&parent).to_owned());
        }
        // Without the missing part this may be there after all.
        let place = parent.join(last);
        match absolute(&place) {
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(place),
            found => found,
        }
    }
    known(&std::path::absolute(path)?)
}

/// The name of a file as its directory spells it. Where the case does not
/// count, a caller may spell it differently. A link keeps its own name.
pub fn spelled(path: &Path) -> io::Result<OsString> {
    call("resolve", path, || {
        let given = path.file_name().unwrap_or_default().to_owned();
        Ok(match fs::symlink_metadata(path) {
            Ok(meta) if meta.is_file() => fs::canonicalize(path)
                .ok()
                .and_then(|path| Some(path.file_name()?.to_owned()))
                .unwrap_or(given),
            _ => given,
        })
    })
}

pub fn exists(path: &Path) -> io::Result<bool> {
    match call("look", path, || fs::symlink_metadata(path)) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

/// The names in a directory, in order.
pub fn list(directory: &Path) -> io::Result<Vec<String>> {
    call("list", directory, || {
        let mut names = Vec::new();
        for entry in fs::read_dir(directory)? {
            names.push(entry?.file_name().to_string_lossy().into_owned());
        }
        names.sort_unstable();
        Ok(names)
    })
}

/// Read a local regular file. Never triggers a download from the cloud.
pub fn read(path: &Path) -> Result<Vec<u8>, Error> {
    Ok(read_open(path)?.0)
}

/// The same with the file that was read. While it is open, no other file gets
/// its number.
pub fn read_open(path: &Path) -> Result<(Vec<u8>, File), Error> {
    let _guard = call("no-download", path, NoDownload::new)?;
    let state = call("inspect", path, || inspect(path)).map_err(evicted_or)?;
    if state.evicted {
        return Err(Error::Evicted);
    }
    if !state.regular {
        return Err(Error::NotRegular);
    }
    let file = call("open", path, || File::open(path)).map_err(evicted_or)?;
    if !call("inspect", path, || file.metadata())?.is_file() {
        return Err(Error::NotRegular);
    }
    let bytes = call("read", path, || {
        let mut bytes = Vec::new();
        (&file).take(LIMIT + 1).read_to_end(&mut bytes)?;
        Ok(bytes)
    })
    .map_err(evicted_or)?;
    if bytes.len() as u64 > LIMIT {
        return Err(Error::TooLarge);
    }
    Ok((bytes, file))
}

/// Make a new file that only the owner can open, before its first byte.
pub fn create(path: &Path) -> io::Result<File> {
    call("create", path, || create_closed(path))
}

/// Make a new file that has to open on another computer too. On Windows it
/// takes the rights of its directory: the account of the owner means nothing
/// elsewhere. On macOS the access list is left alone, since not every
/// removable volume has one.
pub fn create_portable(path: &Path) -> io::Result<File> {
    call("create", path, || {
        let mut options = File::options();
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        options.read(true).write(true).create_new(true).open(path)
    })
}

pub fn write(file: &mut File, path: &Path, bytes: &[u8]) -> io::Result<()> {
    call("write", path, || file.write_all(bytes))
}

/// Flush the content of a file that is still open.
pub fn flush(file: &File, path: &Path) -> io::Result<()> {
    call("flush-file", path, || sync(file))
}

/// Flush the name and the content of a file that is already in place.
pub fn flush_again(path: &Path) -> io::Result<()> {
    call("flush-file", path, || {
        sync(&File::options().write(true).open(path)?)
    })?;
    flush_entry(path)
}

/// Flush a new name in its directory.
pub fn flush_entry(path: &Path) -> io::Result<()> {
    call("flush-entry", path, || sync_entry(path))
}

pub fn flush_removal(directory: &Path) -> io::Result<()> {
    call("flush-removal", directory, || sync_removal(directory))
}

/// Rename within a private directory. Replaces what has the name: only a record,
/// by one that says more.
pub fn rename(from: &Path, to: &Path) -> io::Result<()> {
    call("rename", to, || fs::rename(from, to))
}

/// Rename only if nothing has the new name yet.
pub fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    call("rename-new", to, || rename_exclusive(from, to))
}

/// `rename_new` failed because the volume cannot do it at all.
pub fn cannot_rename_new(error: &io::Error) -> bool {
    #[cfg(unix)]
    if rustix::io::Errno::from_io_error(error) == Some(rustix::io::Errno::NOTSUP) {
        return true;
    }
    [ErrorKind::Unsupported, ErrorKind::InvalidInput].contains(&error.kind())
}

/// Whether the open file has this name now.
pub fn has_name(file: &File, path: &Path) -> io::Result<bool> {
    call("look", path, || is_at(file, path))
}

/// Remove the open file if it still has this name. The caller has made it, and
/// nobody else knows the name.
pub fn remove_made(path: &Path, made: &File) -> io::Result<()> {
    call("remove", path, || match is_at(made, path)? {
        true => fs::remove_file(path),
        false => Err(moved()),
    })
}

/// Put `stage` in the place of `target`. What was there stays, on Unix at
/// `stage` and on Windows at `displaced`.
pub fn exchange(target: &Path, stage: &Path, displaced: &Path) -> io::Result<()> {
    call("exchange", target, || swap(target, stage, displaced))
}

/// Try `replace` until it fails for another reason than one that passes. It
/// would write over a file with the name `backup`. So right before each try
/// the answer about that name has to be that nothing is there.
#[cfg(any(windows, test))]
pub fn replace_with_backup(
    backup: &Path,
    mut replace: impl FnMut() -> io::Result<()>,
    passes: impl Fn(&io::Error) -> bool,
) -> io::Result<()> {
    let mut tries = 0;
    loop {
        match fs::symlink_metadata(backup) {
            Err(error) if error.kind() == ErrorKind::NotFound => (),
            Err(error) => return Err(error),
            Ok(_) => return Err(ErrorKind::AlreadyExists.into()),
        }
        match replace() {
            Err(error) if tries < 20 && passes(&error) => tries += 1,
            result => return result,
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// Between two questions about a file that a program has open. The tests have
/// such programs in thousands of cases, and wait less for each.
const PAUSE: Duration = Duration::from_millis(if cfg!(test) { 1 } else { 5 });

/// Ask before reading a file that is to be removed, and hold the answer until
/// it is gone. A program that is just closing it gets a moment.
pub fn claim(path: &Path) -> Claim {
    let claim = call("claim", path, || {
        let (mut claim, mut tries) = (hold(path)?, 1);
        while claim.writers == Writers::Somebody && tries < TRIES {
            std::thread::sleep(PAUSE);
            claim = hold(path)?;
            tries += 1;
        }
        claim.writers = told(claim.writers);
        Ok(claim)
    });
    claim.unwrap_or(Claim {
        writers: Writers::Unknown,
        hold: None,
        unknown: None,
    })
}

impl Claim {
    /// Ask again and in full about the same file, which has the name `path`
    /// now.
    pub fn ask(&mut self, path: &Path) -> Writers {
        let answer = call("claim", path, || match &self.hold {
            Some(hold) => hold.writers(path),
            None => Ok(self.writers),
        });
        self.writers = answer.map_or(Writers::Unknown, told);
        self.writers
    }

    /// What the last answer means for the file.
    pub fn reason(&self) -> &'static str {
        match self.writers {
            Writers::Nobody => "nobody has it open",
            Writers::Somebody => "another program has it open",
            Writers::Unknown => self.unknown.unwrap_or("nobody can tell who has it open"),
        }
    }

    /// Remove the file that was `read` if it still has the name `path` and
    /// still nobody can write to it. This asks in full right before the
    /// removal, so no caller has to. The owner may answer if the system cannot
    /// tell who writes. Which file it is, the owner does not answer: another
    /// one stays. The caller has read all of it again from its copy.
    pub fn remove(&mut self, path: &Path, read: File, owner: bool) -> io::Result<()> {
        call("remove", path, || {
            if self.hold.is_none() && owner {
                self.hold = Some(Hold::open(path)?);
            }
            if let Some(hold) = &self.hold {
                if !hold.is(&read)? {
                    return Err(moved());
                }
                // From here on the held one keeps the number.
                drop(read);
                self.writers = hold.last_answer(path)?;
                if self.writers == Writers::Nobody || self.writers == Writers::Unknown && owner {
                    return hold.remove(path);
                }
            }
            Err(io::Error::new(ErrorKind::PermissionDenied, self.reason()))
        })
    }
}

/// Another file has the name of the claimed one.
fn moved() -> io::Error {
    io::Error::new(ErrorKind::NotFound, "another file is in its place")
}

/// Why another account of this computer can change the file, where the lock of
/// the database does not reach other accounts. Nothing is asked elsewhere.
pub fn others_can_change(file: &Path) -> io::Result<Option<String>> {
    if !ONE_ACCOUNT {
        return Ok(None);
    }
    call("rights", file, || exposed(file))
}

/// Remove a file of the state directory if it is there. Files next to the
/// database go through `Claim::remove` alone.
pub fn remove(path: &Path) -> io::Result<()> {
    call("remove", path, || match fs::remove_file(path) {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    })
}

/// A directory that only the owner can enter. Refuses one that others can.
pub fn private_directory(path: &Path) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        call("make-parents", parent, || fs::create_dir_all(parent))?;
    }
    let new = call("make-directory", path, || create_closed_directory(path))?;
    call("close-directory", path, || close_directory(path))?;
    if new {
        call("flush-directory", path, || sync_directory(path))?;
    }
    Ok(())
}

/// Open the file that carries the lock, and make it if it is not there.
pub fn open_lock(path: &Path) -> io::Result<File> {
    match create(path) {
        Err(error) if error.kind() == ErrorKind::AlreadyExists => call("open", path, || {
            File::options().read(true).write(true).open(path)
        }),
        made => made,
    }
}

/// Take the lock, or return `false` if somebody holds it. The system
/// releases it when the process dies.
pub fn try_lock(file: &File, path: &Path) -> io::Result<bool> {
    call("lock", path, || match file.try_lock() {
        Ok(()) => Ok(true),
        Err(TryLockError::WouldBlock) => Ok(false),
        Err(TryLockError::Error(error)) => Err(error),
    })
}

/// Take the lock of the database itself, or return `None` if somebody holds
/// it. It does not depend on the state directory, leaves nothing next to the
/// file, and the system releases it when the process dies.
pub fn lock_database(file: &Path) -> io::Result<Option<DatabaseLock>> {
    call("lock", file, || try_lock_database(file))
}

/// The name of a lock. Two spellings that differ in case mean one file on
/// some volumes, so they share a lock on all of them.
fn lock_name(file: &str) -> String {
    let id = Digest::of(file.to_lowercase().as_bytes());
    let test = if cfg!(test) { "-test" } else { "" };
    format!("pepper-vault{test}-{id}")
}

#[cfg(unix)]
mod system {
    use super::*;
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};

    /// Two names for one database, and a writer needs both. The directory by
    /// its number also finds it under another mount point. The path also
    /// finds it on volumes that do not keep their numbers.
    fn lock_names(file: &Path) -> io::Result<[String; 2]> {
        let parent = fs::metadata(file.parent().unwrap_or(file))?;
        let name = file.file_name().unwrap_or_default().to_string_lossy();
        Ok([
            lock_name(&file.to_string_lossy()),
            lock_name(&format!("{}:{}:{name}", parent.dev(), parent.ino())),
        ])
    }

    pub(super) fn create_closed(path: &Path) -> io::Result<File> {
        let file = File::options()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)?;
        // If this fails, the cleanup takes the empty file.
        #[cfg(target_os = "macos")]
        macos::remove_acl(&file)?;
        Ok(file)
    }

    pub(super) fn create_closed_directory(path: &Path) -> io::Result<bool> {
        match fs::DirBuilder::new().mode(0o700).create(path) {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == ErrorKind::AlreadyExists => Ok(false),
            Err(error) => Err(error),
        }
    }

    pub(super) fn close_directory(path: &Path) -> io::Result<()> {
        let directory = File::open(path)?;
        let meta = directory.metadata()?;
        if !meta.is_dir() {
            return Err(ErrorKind::NotADirectory.into());
        }
        if meta.permissions().mode() & 0o077 != 0 {
            return Err(io::Error::new(
                ErrorKind::PermissionDenied,
                "others can enter the state directory",
            ));
        }
        #[cfg(target_os = "macos")]
        macos::remove_acl(&directory)?;
        Ok(())
    }

    pub(super) fn sync_directory(path: &Path) -> io::Result<()> {
        sync_entry(path)
    }

    /// Swap both names in one step. File systems without this operation
    /// report an error.
    pub(super) fn swap(target: &Path, stage: &Path, _displaced: &Path) -> io::Result<()> {
        Ok(renameat_with(
            CWD,
            stage,
            CWD,
            target,
            RenameFlags::EXCHANGE,
        )?)
    }

    pub(super) fn rename_exclusive(from: &Path, to: &Path) -> io::Result<()> {
        Ok(renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE)?)
    }

    /// On macOS std uses F_FULLFSYNC here.
    pub(super) fn sync_entry(path: &Path) -> io::Result<()> {
        sync(&File::open(path.parent().unwrap_or(path))?)
    }

    pub(super) fn sync_removal(directory: &Path) -> io::Result<()> {
        sync(&File::open(directory)?)
    }

    /// Nothing holds files for a moment here, so there is nothing to wait
    /// for. See the Windows variant.
    pub fn patient<T>(mut action: impl FnMut() -> io::Result<T>) -> io::Result<T> {
        action()
    }

    #[cfg(not(target_os = "macos"))]
    pub(super) fn inspect(path: &Path) -> io::Result<State> {
        Ok(State {
            regular: fs::symlink_metadata(path)?.is_file(),
            evicted: false,
        })
    }

    #[cfg(not(target_os = "macos"))]
    pub(super) fn evicted_or(error: io::Error) -> Error {
        Error::Io(error)
    }

    /// Linux has no common mark for evicted files.
    #[cfg(not(target_os = "macos"))]
    pub struct NoDownload;

    #[cfg(not(target_os = "macos"))]
    impl NoDownload {
        pub(super) fn new() -> io::Result<Self> {
            Ok(Self)
        }
    }

    /// The same volume and number.
    fn same(one: &fs::Metadata, other: &fs::Metadata) -> bool {
        (one.dev(), one.ino()) == (other.dev(), other.ino())
    }

    /// Whether the file has this name.
    pub(super) fn is_at(file: &File, path: &Path) -> io::Result<bool> {
        Ok(same(&file.metadata()?, &fs::symlink_metadata(path)?))
    }

    impl Hold {
        pub(super) fn is(&self, other: &File) -> io::Result<bool> {
            Ok(same(&self.file.metadata()?, &other.metadata()?))
        }

        /// The caller has just asked who writes to it.
        pub(super) fn remove(&self, path: &Path) -> io::Result<()> {
            match is_at(&self.file, path)? {
                true => fs::remove_file(path),
                false => Err(moved()),
            }
        }
    }

    /// Where an exchange puts the file that was there.
    pub fn displaced<'a>(stage: &'a Path, _: &'a Path) -> &'a Path {
        stage
    }

    #[cfg(not(target_os = "macos"))]
    pub use linux::DatabaseLock;
    #[cfg(not(target_os = "macos"))]
    pub(super) use linux::{Hold, ONE_ACCOUNT, TRIES, exposed, hold, try_lock_database};
    #[cfg(target_os = "macos")]
    pub use macos::{DatabaseLock, NoDownload};
    #[cfg(target_os = "macos")]
    pub(super) use macos::{
        Hold, ONE_ACCOUNT, TRIES, evicted_or, exposed, hold, inspect, try_lock_database,
    };

    #[cfg(not(target_os = "macos"))]
    mod linux {
        use super::*;
        use std::ffi::c_int;
        use std::os::fd::AsRawFd;
        use std::os::linux::net::SocketAddrExt;
        use std::os::unix::net::{SocketAddr, UnixDatagram};

        /// The lock below excludes every account.
        pub const ONE_ACCOUNT: bool = false;
        pub const TRIES: usize = 20;

        pub fn exposed(_: &Path) -> io::Result<Option<String>> {
            Ok(None)
        }

        // fcntl.h and signal.h.
        const F_SETSIG: c_int = 10;
        const F_SETLEASE: c_int = 1024;
        const F_GETLEASE: c_int = 1025;
        const F_RDLCK: c_int = 0;
        const SIGURG: c_int = 23;
        const EAGAIN: i32 = 11;

        /// Volumes that this computer alone writes to, from linux/magic.h and
        /// the file systems themselves. Elsewhere a lease can be granted while
        /// another computer or the host of a virtual machine has the file open.
        const LOCAL: [u64; 11] = [
            0xef53,      // ext2, ext3, ext4
            0x5846_5342, // xfs
            0x9123_683e, // btrfs
            0xf2f5_2010, // f2fs
            0x2fc1_2fc1, // zfs
            0xca45_1a4e, // bcachefs
            0x0102_1994, // tmpfs
            0x794c_7630, // overlayfs
            0x2011_bab0, // exfat
            0x4d44,      // vfat
            0x7366_746e, // ntfs3
        ];

        unsafe extern "C" {
            fn fcntl(fd: c_int, command: c_int, ...) -> c_int;
        }

        /// A file with a read lease. The system grants it only if nobody has
        /// the file open or mapped for writing, and makes a new writer wait.
        pub struct Hold {
            pub(super) file: File,
            leased: bool,
        }

        impl Hold {
            /// Without a lease nobody can tell.
            pub fn open(path: &Path) -> io::Result<Self> {
                let file = File::open(path)?;
                Ok(Self {
                    file,
                    leased: false,
                })
            }

            pub fn last_answer(&self, path: &Path) -> io::Result<Writers> {
                self.writers(path)
            }

            /// A writer that waits in `open` has broken the lease. It gets
            /// this very file as soon as the lease ends.
            pub fn writers(&self, path: &Path) -> io::Result<Writers> {
                if !self.leased || !is_at(&self.file, path)? {
                    return Ok(Writers::Unknown);
                }
                // SAFETY: the descriptor is open, and no argument is needed.
                match unsafe { fcntl(self.file.as_raw_fd(), F_GETLEASE) } {
                    F_RDLCK => Ok(Writers::Nobody),
                    _ => Ok(Writers::Somebody),
                }
            }
        }

        #[cfg(not(test))]
        fn kind_of_volume(path: &Path) -> io::Result<u64> {
            Ok(rustix::fs::statfs(path)?.f_type as u64)
        }

        /// A test can invent a volume.
        #[cfg(test)]
        use crate::tests::system::kind_of_volume;

        pub fn hold(path: &Path) -> io::Result<Claim> {
            let kind = kind_of_volume(path)? & 0xffff_ffff;
            if !fs::symlink_metadata(path)?.is_file() || !LOCAL.contains(&kind) {
                return Err(ErrorKind::Unsupported.into());
            }
            let file = File::open(path)?;
            let fd = file.as_raw_fd();
            // The system tells the holder about a waiting writer by a signal
            // that ends the process unless it is one that is ignored.
            // SAFETY: the descriptor is open and both arguments are integers.
            let result = unsafe {
                match fcntl(fd, F_SETSIG, SIGURG) {
                    0 => fcntl(fd, F_SETLEASE, F_RDLCK),
                    failed => failed,
                }
            };
            if result == 0 {
                return Ok(Claim {
                    writers: Writers::Nobody,
                    hold: Some(Hold { file, leased: true }),
                    unknown: None,
                });
            }
            match io::Error::last_os_error() {
                error if error.raw_os_error() == Some(EAGAIN) => Ok(Claim {
                    writers: Writers::Somebody,
                    hold: None,
                    unknown: None,
                }),
                error => Err(error),
            }
        }

        /// Sockets with abstract names: no file, and gone with the process.
        /// Nothing is ever read from them.
        pub struct DatabaseLock {
            _names: [UnixDatagram; 2],
        }

        pub fn try_lock_database(file: &Path) -> io::Result<Option<DatabaseLock>> {
            let [path, number] = lock_names(file)?;
            let bind =
                |name: String| UnixDatagram::bind_addr(&SocketAddr::from_abstract_name(name)?);
            let both = bind(path).and_then(|path| Ok([path, bind(number)?]));
            match both {
                Ok(_names) => Ok(Some(DatabaseLock { _names })),
                Err(error) if error.kind() == ErrorKind::AddrInUse => Ok(None),
                Err(error) => Err(error),
            }
        }
    }

    #[cfg(target_os = "macos")]
    mod macos {
        use super::*;
        use std::cell::Cell;
        use std::ffi::{OsStr, c_char, c_int, c_void};
        use std::os::fd::AsRawFd;
        use std::os::macos::fs::MetadataExt as _;
        use std::os::unix::ffi::OsStrExt;

        // sys/resource.h and sys/stat.h. See Apple TN3150.
        const MATERIALIZE_DATALESS_FILES: c_int = 3;
        const THREAD: c_int = 1;
        const OFF: c_int = 1;
        const DATALESS: u32 = 0x4000_0000;
        const EDEADLK: i32 = 11;
        // unistd.h.
        const CS_DARWIN_USER_CACHE_DIR: c_int = 65538;

        unsafe extern "C" {
            fn confstr(name: c_int, to: *mut c_char, length: usize) -> usize;
            fn getiopolicy_np(kind: c_int, scope: c_int) -> c_int;
            fn setiopolicy_np(kind: c_int, scope: c_int, policy: c_int) -> c_int;
            fn acl_init(count: c_int) -> *mut c_void;
            fn acl_set_fd(fd: c_int, acl: *mut c_void) -> c_int;
            fn acl_free(object: *mut c_void) -> c_int;
        }

        /// The lock below belongs to one account.
        pub const ONE_ACCOUNT: bool = true;
        /// `Hold` itself repeats what is worth it.
        pub const TRIES: usize = 1;

        // sys/mount.h.
        const MNT_LOCAL: u32 = 0x1000;
        const MNT_IGNORE_OWNERSHIP: u32 = 0x0020_0000;
        // sys/acl.h and sys/kauth.h.
        const ACL_TYPE_EXTENDED: c_int = 0x100;
        const ACL_FIRST_ENTRY: c_int = 0;
        const ACL_NEXT_ENTRY: c_int = -1;
        const ACL_EXTENDED_ALLOW: c_int = 1;
        /// Write or add a file, delete, append or add a directory, delete a
        /// child, change the rights, change the owner.
        const ACL_CHANGES: [c_int; 6] = [1 << 2, 1 << 4, 1 << 5, 1 << 6, 1 << 12, 1 << 13];

        unsafe extern "C" {
            fn geteuid() -> u32;
            fn acl_get_link_np(path: *const c_char, kind: c_int) -> *mut c_void;
            fn acl_get_entry(acl: *mut c_void, which: c_int, entry: *mut *mut c_void) -> c_int;
            fn acl_get_tag_type(entry: *mut c_void, tag: *mut c_int) -> c_int;
            fn acl_get_permset(entry: *mut c_void, rights: *mut *mut c_void) -> c_int;
            fn acl_get_perm_np(rights: *mut c_void, right: c_int) -> c_int;
            fn acl_get_qualifier(entry: *mut c_void) -> *mut c_void;
            fn mbr_uid_to_uuid(user: u32, uuid: *mut u8) -> c_int;
        }

        /// Why another account can change the file, or put another one in its
        /// place. The system account can do that everywhere.
        pub fn exposed(file: &Path) -> io::Result<Option<String>> {
            let directory = file.parent().unwrap_or(file);
            let volume = rustix::fs::statfs(directory)?;
            if volume.f_flags & MNT_IGNORE_OWNERSHIP != 0 {
                return Ok(Some("the volume ignores who owns a file".into()));
            }
            for (path, what) in [(directory, "the directory"), (file, "the file")] {
                if let Some(reason) = admits_others(path)? {
                    return Ok(Some(format!("{what} {reason}")));
                }
            }
            Ok(None)
        }

        fn admits_others(path: &Path) -> io::Result<Option<&'static str>> {
            let meta = match fs::symlink_metadata(path) {
                Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
                meta => meta?,
            };
            // SAFETY: the call has no arguments and cannot fail.
            if meta.uid() != unsafe { geteuid() } {
                return Ok(Some("belongs to another account"));
            }
            if meta.mode() & 0o022 != 0 {
                return Ok(Some("has a mode that lets others write"));
            }
            Ok(list_admits_others(path)?.then_some("has an access list that lets others write"))
        }

        /// An entry that denies something does not count, nor does one for this
        /// account itself.
        fn list_admits_others(path: &Path) -> io::Result<bool> {
            let path = std::ffi::CString::new(path.as_os_str().as_bytes())?;
            let mut me = [0_u8; 16];
            // SAFETY: the string ends with zero, the buffers have the sizes
            // that the calls fill, and the list and each qualifier are freed
            // once, after their last use.
            unsafe {
                if mbr_uid_to_uuid(geteuid(), me.as_mut_ptr()) != 0 {
                    return Err(io::Error::other("the account has no identifier"));
                }
                let list = acl_get_link_np(path.as_ptr(), ACL_TYPE_EXTENDED);
                if list.is_null() {
                    return match io::Error::last_os_error() {
                        // There is no list.
                        error if error.kind() == ErrorKind::NotFound => Ok(false),
                        error => Err(error),
                    };
                }
                let (mut which, mut entry) = (ACL_FIRST_ENTRY, std::ptr::null_mut());
                let mut admits = false;
                while !admits && acl_get_entry(list, which, &mut entry) == 0 {
                    which = ACL_NEXT_ENTRY;
                    let (mut tag, mut rights) = (0, std::ptr::null_mut());
                    // What cannot be read counts as open to others.
                    if acl_get_tag_type(entry, &mut tag) != 0
                        || acl_get_permset(entry, &mut rights) != 0
                    {
                        admits = true;
                        break;
                    }
                    let who = acl_get_qualifier(entry);
                    let mine = !who.is_null() && who.cast::<[u8; 16]>().read_unaligned() == me;
                    if !who.is_null() {
                        acl_free(who);
                    }
                    admits = tag == ACL_EXTENDED_ALLOW
                        && !mine
                        && ACL_CHANGES
                            .iter()
                            .any(|right| acl_get_perm_np(rights, *right) != 0);
                }
                acl_free(list);
                Ok(admits)
            }
        }

        // sys/proc_info.h and libproc.h. The second flavor skips memory that
        // belongs to no file. libproc itself uses it.
        const PROC_UID_ONLY: u32 = 4;
        const PROC_PIDLISTFDS: c_int = 1;
        const PROC_PIDREGIONPATHINFO2: c_int = 22;
        const PROC_PIDFDVNODEINFO: c_int = 1;
        const PROX_FDTYPE_VNODE: u32 = 1;
        const FWRITE: u32 = 2;
        const ESRCH: i32 = 3;
        const EBADF: i32 = 9;
        const EINVAL: i32 = 22;

        unsafe extern "C" {
            fn __error() -> *mut c_int;
            fn proc_listpids(kind: u32, which: u32, to: *mut c_void, size: c_int) -> c_int;
            fn proc_pidinfo(
                pid: c_int,
                flavor: c_int,
                argument: u64,
                to: *mut c_void,
                size: c_int,
            ) -> c_int;
            fn proc_pidfdinfo(
                pid: c_int,
                fd: c_int,
                flavor: c_int,
                to: *mut c_void,
                size: c_int,
            ) -> c_int;
        }

        /// The bytes that a libproc call wrote. It returns zero for a failure
        /// and for an empty answer, so only the error number tells them apart.
        fn answered(call: impl FnOnce() -> c_int) -> io::Result<usize> {
            // SAFETY: the address of the error number of this thread.
            unsafe { *__error() = 0 };
            let size = call();
            match io::Error::last_os_error() {
                error if size <= 0 && error.raw_os_error() != Some(0) => Err(error),
                _ => Ok(size.max(0) as usize),
            }
        }

        /// A whole list of integers, whatever its length is.
        fn listing(call: impl Fn(*mut c_void, c_int) -> c_int) -> io::Result<Vec<u32>> {
            let mut list = vec![0_u32; 1 << 10];
            loop {
                let size = size_of_val(&list[..]);
                let written = answered(|| call(list.as_mut_ptr().cast(), size as c_int))?;
                // A full buffer may be too small.
                if written < size {
                    list.truncate(written / size_of::<u32>());
                    return Ok(list);
                }
                list.resize(list.len() * 2, 0);
            }
        }

        fn is(error: &io::Error, code: i32) -> bool {
            error.raw_os_error() == Some(code)
        }

        #[cfg(not(test))]
        fn is_asked(_: u32) -> bool {
            true
        }

        /// A test asks everybody only if it is about others.
        #[cfg(test)]
        use crate::tests::system::is_asked;

        fn kind_of_volume(path: &Path) -> io::Result<String> {
            if let Some(kind) = invented_volume() {
                return Ok(kind.to_owned());
            }
            let name = rustix::fs::statfs(path)?.f_fstypename;
            let name = name.iter().map(|letter| *letter as u8);
            let name = name.take_while(|letter| *letter != 0).collect();
            Ok(String::from_utf8(name).unwrap_or_default())
        }

        #[cfg(not(test))]
        fn invented_volume() -> Option<&'static str> {
            None
        }

        /// A test can invent a volume.
        #[cfg(test)]
        use crate::tests::system::invented_volume;

        /// macOS has no lease and no way to share a file without writing. It
        /// tells which files a process has open or mapped.
        pub struct Hold {
            pub(super) file: File,
            /// The state of the file when the last question began.
            asked: Cell<Option<[i64; 5]>>,
            /// The volume keeps times in whole seconds. A change shows, but
            /// that none shows proves nothing.
            coarse: bool,
        }

        impl Hold {
            pub fn open(path: &Path) -> io::Result<Self> {
                Ok(Self {
                    file: File::open(path)?,
                    asked: Cell::new(None),
                    coarse: false,
                })
            }

            fn state(&self) -> io::Result<[i64; 5]> {
                let meta = self.file.metadata()?;
                Ok([
                    meta.size() as i64,
                    meta.mtime(),
                    meta.mtime_nsec(),
                    meta.ctime(),
                    meta.ctime_nsec(),
                ])
            }

            /// Nothing keeps a program from opening the file, writing and
            /// closing it since the question before. The file shows it.
            pub fn last_answer(&self, path: &Path) -> io::Result<Writers> {
                let before = self.asked.get();
                let answer = self.writers(path)?;
                match before.is_some_and(|before| Some(before) != self.state().ok()) {
                    true => Ok(Writers::Somebody),
                    false => Ok(answer),
                }
            }

            /// Ask every process of this account, this one included. Processes
            /// of others count only if the rights of the file let them in, and
            /// the system account does not count.
            pub fn writers(&self, path: &Path) -> io::Result<Writers> {
                self.asked.set(Some(self.state()?));
                if !is_at(&self.file, path)? || admits_others(path)?.is_some() {
                    return Ok(Writers::Unknown);
                }
                let meta = self.file.metadata()?;
                let file = (meta.dev() as u32, meta.ino());
                // SAFETY: the call has no arguments and cannot fail.
                let me = unsafe { geteuid() };
                let mut asked = std::collections::BTreeSet::new();
                let mut answer = Writers::Nobody;
                let mut patience = 20;
                loop {
                    // A process can pass the file on to a new one and end.
                    let mut new = listing(|to, size| {
                        // SAFETY: the buffer has the size that is passed.
                        unsafe { proc_listpids(PROC_UID_ONLY, me, to, size) }
                    })?;
                    new.retain(|pid| *pid != 0 && is_asked(*pid) && asked.insert(*pid));
                    if new.is_empty() {
                        return Ok(match answer {
                            Writers::Nobody if self.coarse => Writers::Unknown,
                            answer => answer,
                        });
                    }
                    for pid in new {
                        match patiently(pid as c_int, file, &mut patience) {
                            Writers::Nobody => (),
                            Writers::Somebody => return Ok(Writers::Somebody),
                            Writers::Unknown => answer = Writers::Unknown,
                        }
                    }
                }
            }
        }

        /// Ask one process, and again while it is just closing the file, or
        /// starts or ends and shows no memory. All processes of one question
        /// share the `patience`.
        fn patiently(pid: c_int, file: (u32, u64), patience: &mut usize) -> Writers {
            loop {
                let (answer, pause) = match writes(pid, file) {
                    Ok(false) => return Writers::Nobody,
                    // It has ended.
                    Err(error) if is(&error, ESRCH) => return Writers::Nobody,
                    Ok(true) => (Writers::Somebody, PAUSE),
                    Err(_) => (Writers::Unknown, Duration::from_millis(5)),
                };
                if *patience == 0 {
                    return answer;
                }
                *patience -= 1;
                std::thread::sleep(pause);
            }
        }

        /// Whether the process has this file open for writing or mapped at
        /// all. An error means that it does not tell.
        fn writes(pid: c_int, file: (u32, u64)) -> io::Result<bool> {
            // Pairs of a number and a kind.
            let descriptors = || {
                // SAFETY: the buffer has the size that is passed.
                listing(|to, size| unsafe { proc_pidinfo(pid, PROC_PIDLISTFDS, 0, to, size) })
            };
            for [number, kind] in descriptors()?.as_chunks().0 {
                if *kind != PROX_FDTYPE_VNODE {
                    continue;
                }
                // proc_fileinfo (24 bytes, first the flags), then vnode_info,
                // which begins with the volume and, after 8 bytes, the number.
                let mut info = [0_u64; 22];
                let size = size_of_val(&info);
                let written = answered(|| {
                    let to = info.as_mut_ptr().cast();
                    // SAFETY: the buffer has the size that is passed.
                    unsafe {
                        proc_pidfdinfo(
                            pid,
                            *number as c_int,
                            PROC_PIDFDVNODEINFO,
                            to,
                            size as c_int,
                        )
                    }
                });
                match written {
                    Ok(written) if written == size => (),
                    // Closed meanwhile, or the file is gone for everybody.
                    Err(error) if is(&error, EBADF) || error.kind() == ErrorKind::NotFound => {
                        continue;
                    }
                    Err(error) => return Err(error),
                    Ok(_) => return Err(ErrorKind::InvalidData.into()),
                }
                if (info[3] as u32, info[4]) == file && info[0] as u32 & FWRITE != 0 {
                    return Ok(true);
                }
            }
            let (mut from, mut regions) = (0_u64, 0);
            loop {
                // proc_regioninfo (96 bytes, at the end address and size), then
                // vnode_info as above and a path.
                let mut info = [0_u64; 159];
                let size = size_of_val(&info);
                let written = answered(|| {
                    let to = info.as_mut_ptr().cast();
                    // SAFETY: the buffer has the size that is passed.
                    unsafe { proc_pidinfo(pid, PROC_PIDREGIONPATHINFO2, from, to, size as c_int) }
                });
                match written {
                    Ok(written) if written == size => (),
                    // No region is left.
                    Err(error) if is(&error, ESRCH) || is(&error, EINVAL) => break,
                    Err(error) => return Err(error),
                    Ok(_) => return Err(ErrorKind::InvalidData.into()),
                }
                if (info[12] as u32, info[13]) == file {
                    return Ok(true);
                }
                regions += 1;
                from = match info[10].checked_add(info[11]) {
                    Some(next) if next > from => next,
                    _ => break,
                };
            }
            if regions == 0 {
                // Every process has its program mapped. So this one has ended,
                // or the system does not show its memory.
                descriptors()?;
                return Err(ErrorKind::Unsupported.into());
            }
            Ok(false)
        }

        pub fn hold(path: &Path) -> io::Result<Claim> {
            let local = rustix::fs::statfs(path)?.f_flags & MNT_LOCAL != 0;
            let kind = kind_of_volume(path)?;
            if !fs::symlink_metadata(path)?.is_file() || !local {
                return Err(ErrorKind::Unsupported.into());
            }
            let coarse = match kind.as_str() {
                "apfs" => false,
                "hfs" => true,
                _ => return Err(ErrorKind::Unsupported.into()),
            };
            let mut hold = Hold::open(path)?;
            hold.coarse = coarse;
            Ok(Claim {
                writers: hold.writers(path)?,
                hold: Some(hold),
                unknown: coarse.then_some(
                    "this volume keeps times in whole seconds, so nobody can tell \
                     whether a program has changed it",
                ),
            })
        }

        /// Locked files in a directory that the system keeps for this user.
        /// They stay: a second writer could lock a new one next to a held one.
        pub struct DatabaseLock {
            _files: [File; 2],
        }

        /// It depends on the user and on no variable of the environment.
        fn lock_directory() -> io::Result<PathBuf> {
            let mut path = [0_u8; 1024];
            // SAFETY: the buffer has the length that is passed.
            let length = unsafe {
                confstr(
                    CS_DARWIN_USER_CACHE_DIR,
                    path.as_mut_ptr().cast(),
                    path.len(),
                )
            };
            // The length counts the zero at the end.
            match path.get(..length.wrapping_sub(1)) {
                Some(path) if path.starts_with(b"/") => {
                    Ok(Path::new(OsStr::from_bytes(path)).join("pepper-vault-locks"))
                }
                _ => Err(io::Error::other("no directory for the locks")),
            }
        }

        pub fn try_lock_database(file: &Path) -> io::Result<Option<DatabaseLock>> {
            let directory = lock_directory()?;
            create_closed_directory(&directory)?;
            close_directory(&directory)?;
            let lock = |name: String| {
                let path = directory.join(name);
                let file = match create_closed(&path) {
                    Err(error) if error.kind() == ErrorKind::AlreadyExists => {
                        File::options().read(true).write(true).open(&path)?
                    }
                    made => made?,
                };
                match file.try_lock() {
                    Ok(()) => Ok(Some(file)),
                    Err(TryLockError::WouldBlock) => Ok(None),
                    Err(TryLockError::Error(error)) => Err(error),
                }
            };
            let [path, number] = lock_names(file)?;
            let Some(path) = lock(path)? else {
                return Ok(None);
            };
            Ok(lock(number)?.map(|number| DatabaseLock {
                _files: [path, number],
            }))
        }

        /// A directory can pass its access list on regardless of the mode.
        pub fn remove_acl(file: &File) -> io::Result<()> {
            // SAFETY: the list is checked, used once and freed once, and the
            // descriptor stays open for the duration of the call.
            unsafe {
                let acl = acl_init(1);
                if acl.is_null() {
                    return Err(io::Error::last_os_error());
                }
                let result = match acl_set_fd(file.as_raw_fd(), acl) {
                    0 => Ok(()),
                    _ => Err(io::Error::last_os_error()),
                };
                acl_free(acl);
                result
            }
        }

        /// Reading an evicted file on this thread fails instead of
        /// downloading it, even if eviction happens after the check.
        pub struct NoDownload(c_int);

        impl NoDownload {
            pub fn new() -> io::Result<Self> {
                // SAFETY: both calls take plain integers.
                unsafe {
                    let previous = getiopolicy_np(MATERIALIZE_DATALESS_FILES, THREAD);
                    if previous < 0 || setiopolicy_np(MATERIALIZE_DATALESS_FILES, THREAD, OFF) != 0
                    {
                        return Err(io::Error::last_os_error());
                    }
                    Ok(Self(previous))
                }
            }
        }

        impl Drop for NoDownload {
            fn drop(&mut self) {
                // SAFETY: the call takes plain integers.
                unsafe { setiopolicy_np(MATERIALIZE_DATALESS_FILES, THREAD, self.0) };
            }
        }

        pub fn evicted_or(error: io::Error) -> Error {
            match error.raw_os_error() {
                Some(EDEADLK) => Error::Evicted,
                _ => Error::Io(error),
            }
        }

        pub fn inspect(path: &Path) -> io::Result<State> {
            match fs::symlink_metadata(path) {
                Ok(meta) => Ok(State {
                    regular: meta.is_file(),
                    evicted: meta.st_flags() & DATALESS != 0,
                }),
                // Before macOS 14 iCloud Drive left a stub under another name.
                Err(error) if error.kind() == ErrorKind::NotFound => {
                    let mut stub = std::ffi::OsString::from(".");
                    stub.push(path.file_name().unwrap_or_default());
                    stub.push(".icloud");
                    fs::symlink_metadata(path.with_file_name(stub)).map_err(|_| error)?;
                    Ok(State {
                        regular: true,
                        evicted: true,
                    })
                }
                Err(error) => Err(error),
            }
        }
    }
}

#[cfg(windows)]
mod system {
    use super::*;
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::path::Prefix;
    use std::ptr::{null, null_mut};
    use windows_sys::Wdk::Storage::FileSystem::RtlSetThreadPlaceholderCompatibilityMode;
    use windows_sys::Win32::Foundation::{
        ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, ERROR_SHARING_VIOLATION,
        ERROR_UNABLE_TO_REMOVE_REPLACED, ERROR_USER_MAPPED_FILE, GENERIC_READ, GENERIC_WRITE,
        INVALID_HANDLE_VALUE, LocalFree,
    };
    use windows_sys::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows_sys::Win32::Security::{
        DACL_SECURITY_INFORMATION, SECURITY_ATTRIBUTES, SetFileSecurityW,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, CREATE_NEW, CreateDirectoryW, CreateFileW, DELETE,
        FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_OFFLINE,
        FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS, FILE_ATTRIBUTE_RECALL_ON_OPEN,
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_DISPOSITION_FLAG_DELETE,
        FILE_DISPOSITION_FLAG_POSIX_SEMANTICS, FILE_DISPOSITION_INFO, FILE_DISPOSITION_INFO_EX,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_INFO, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FILE_SHARE_WRITE, FileDispositionInfo, FileDispositionInfoEx, FileIdInfo, FindClose,
        FindFirstFileW, GetFileInformationByHandle, GetFileInformationByHandleEx, MoveFileExW,
        ReplaceFileW, SetFileInformationByHandle, WIN32_FIND_DATAW,
    };

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateMutexW(security: *const c_void, owned: i32, name: *const u16) -> *mut c_void;
    }

    /// Only the owner gets access, without entries inherited from above. For
    /// an elevated process the owner is the Administrators group.
    const FILE_RULE: &str = "D:P(A;;FA;;;OW)";
    /// The same for a directory and for whatever is made in it, such as the
    /// journal of SQLite.
    const DIRECTORY_RULE: &str = "D:P(A;OICI;FA;;;OW)";

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    /// The path in the form that has no limit of 260 characters. `std` does
    /// the same for its own calls. Without it a file with a long path would
    /// look as if it were gone.
    fn full(path: &Path) -> io::Result<Vec<u16>> {
        let path = std::path::absolute(path)?;
        let kind = match path.components().next() {
            Some(Component::Prefix(prefix)) => Some(prefix.kind()),
            _ => None,
        };
        let (start, skipped) = match kind {
            Some(Prefix::Disk(_)) => (r"\\?\", 0),
            Some(Prefix::UNC(..)) => (r"\\?\UNC\", 2),
            _ => ("", 0),
        };
        let rest = path.as_os_str().encode_wide().skip(skipped);
        Ok(start.encode_utf16().chain(rest).chain([0]).collect())
    }

    fn succeeded(result: i32) -> io::Result<()> {
        if result == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// Run `action` with the security attributes that `rule` describes.
    fn with_rule<T>(
        rule: &str,
        action: impl FnOnce(&SECURITY_ATTRIBUTES) -> io::Result<T>,
    ) -> io::Result<T> {
        let rule = wide(rule);
        let mut descriptor = null_mut();
        // SAFETY: the string ends with zero and outlives the call.
        succeeded(unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                rule.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                null_mut(),
            )
        })?;
        let result = action(&SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor,
            bInheritHandle: 0,
        });
        // SAFETY: freed once, after its last use.
        unsafe { LocalFree(descriptor) };
        result
    }

    pub(super) fn create_closed(path: &Path) -> io::Result<File> {
        let path = full(path)?;
        with_rule(FILE_RULE, |security| {
            // SAFETY: the string ends with zero, the attributes are valid
            // for the call, and the checked handle has one owner.
            unsafe {
                let handle = CreateFileW(
                    path.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                    security,
                    CREATE_NEW,
                    FILE_ATTRIBUTE_NORMAL,
                    null_mut(),
                );
                if handle == INVALID_HANDLE_VALUE {
                    return Err(io::Error::last_os_error());
                }
                Ok(File::from_raw_handle(handle))
            }
        })
    }

    pub(super) fn create_closed_directory(path: &Path) -> io::Result<bool> {
        let path = full(path)?;
        let made = with_rule(DIRECTORY_RULE, |security| {
            // SAFETY: the string ends with zero and the attributes are valid
            // for the call.
            succeeded(unsafe { CreateDirectoryW(path.as_ptr(), security) })
        });
        match made {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == ErrorKind::AlreadyExists => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// A directory that was there before may admit others: close it.
    pub(super) fn close_directory(path: &Path) -> io::Result<()> {
        if !fs::metadata(path)?.is_dir() {
            return Err(ErrorKind::NotADirectory.into());
        }
        let path = full(path)?;
        with_rule(DIRECTORY_RULE, |security| {
            // SAFETY: the string ends with zero and the descriptor is valid
            // for the call.
            succeeded(unsafe {
                SetFileSecurityW(
                    path.as_ptr(),
                    DACL_SECURITY_INFORMATION,
                    security.lpSecurityDescriptor,
                )
            })
        })
    }

    /// The lock below excludes every account.
    pub(super) const ONE_ACCOUNT: bool = false;
    pub(super) const TRIES: usize = 20;

    pub(super) fn exposed(_: &Path) -> io::Result<Option<String>> {
        Ok(None)
    }

    /// A handle that shares no writing. Windows opens it only if no other
    /// handle can write, and refuses such handles while it is held.
    pub struct Hold(File);

    impl Hold {
        /// A link is opened itself, not what it leads to.
        pub(super) fn open(path: &Path) -> io::Result<Self> {
            let file = File::options()
                .access_mode(GENERIC_READ | DELETE)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                .open(path)?;
            Ok(Self(file))
        }

        /// The handle keeps writers away. It says nothing about memory that a
        /// program has mapped before: only the removal does.
        pub(super) fn writers(&self, path: &Path) -> io::Result<Writers> {
            Ok(match self.is_at(path)? {
                true => Writers::Nobody,
                false => Writers::Unknown,
            })
        }

        /// The handle has kept writers away since. Only the removal finds
        /// mapped memory.
        pub(super) fn last_answer(&self, _: &Path) -> io::Result<Writers> {
            Ok(Writers::Nobody)
        }

        pub(super) fn is(&self, other: &File) -> io::Result<bool> {
            Ok(identity(&self.0)? == identity(other)?)
        }

        fn is_at(&self, path: &Path) -> io::Result<bool> {
            is_at(&self.0, path)
        }

        /// Mark the held file for removal. It goes with this handle. The old
        /// way fails while a program has the file mapped, and leaves no mark
        /// then. After it, the new way takes the name at once, also while a
        /// scanner reads the file. Not every volume knows that one.
        ///
        pub(super) fn remove(&self, path: &Path) -> io::Result<()> {
            if !self.is_at(path)? {
                return Err(moved());
            }
            let set = |class, info: *const c_void, size: usize| {
                // SAFETY: the handle is open and may delete, and the buffer
                // has the type and the size of this class.
                succeeded(unsafe {
                    SetFileInformationByHandle(self.0.as_raw_handle(), class, info, size as u32)
                })
            };
            let mark = FILE_DISPOSITION_INFO {
                DeleteFile: true as _,
            };
            let size = size_of_val(&mark);
            set(FileDispositionInfo, (&raw const mark).cast(), size).map_err(
                |error| match error.raw_os_error().map(|code| code as u32) {
                    Some(ERROR_ACCESS_DENIED | ERROR_USER_MAPPED_FILE) => io::Error::new(
                        ErrorKind::PermissionDenied,
                        "a program has it in memory, or it is read-only",
                    ),
                    _ => error,
                },
            )?;
            let at_once = FILE_DISPOSITION_INFO_EX {
                Flags: FILE_DISPOSITION_FLAG_DELETE | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS,
            };
            let size = size_of_val(&at_once);
            let _ = set(FileDispositionInfoEx, (&raw const at_once).cast(), size);
            Ok(())
        }
    }

    /// Whether the file has this name.
    pub(super) fn is_at(file: &File, path: &Path) -> io::Result<bool> {
        // Without rights, so that it is in nobody's way.
        let named = File::options()
            .access_mode(0)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        Ok(identity(file)? == identity(&named)?)
    }

    /// The volume and the number of a file. Some volumes know only the old
    /// form, and on others that one is not unique.
    fn identity(file: &File) -> io::Result<(u64, [u8; 16])> {
        let handle = file.as_raw_handle();
        let mut new = FILE_ID_INFO::default();
        let mut old = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: the handle is open, and each buffer has the type and the
        // size that its call fills.
        unsafe {
            let size = size_of::<FILE_ID_INFO>() as u32;
            let to = (&raw mut new).cast();
            if GetFileInformationByHandleEx(handle, FileIdInfo, to, size) != 0 {
                return Ok((new.VolumeSerialNumber, new.FileId.Identifier));
            }
            succeeded(GetFileInformationByHandle(handle, &mut old))?;
        }
        let number = u128::from(old.nFileIndexHigh) << 32 | u128::from(old.nFileIndexLow);
        Ok((old.dwVolumeSerialNumber.into(), number.to_le_bytes()))
    }

    /// Where an exchange puts the file that was there.
    pub fn displaced<'a>(_: &'a Path, displaced: &'a Path) -> &'a Path {
        displaced
    }

    pub(super) fn hold(path: &Path) -> io::Result<Claim> {
        match Hold::open(path) {
            Ok(hold) => Ok(Claim {
                writers: hold.writers(path)?,
                hold: Some(hold),
                unknown: None,
            }),
            Err(error) if error.raw_os_error() == Some(ERROR_SHARING_VIOLATION as i32) => {
                Ok(Claim {
                    writers: Writers::Somebody,
                    hold: None,
                    unknown: None,
                })
            }
            Err(error) => Err(error),
        }
    }

    /// A named object of the system that exists while a process has it open.
    /// Nobody waits for it as a mutex, so it belongs to no thread.
    pub struct DatabaseLock {
        _name: OwnedHandle,
    }

    pub(super) fn try_lock_database(file: &Path) -> io::Result<Option<DatabaseLock>> {
        let name = wide(&format!(r"Global\{}", lock_name(&file.to_string_lossy())));
        // SAFETY: the string ends with zero, no security attributes are
        // passed, and the checked handle has one owner.
        unsafe {
            let handle = CreateMutexW(null(), 0, name.as_ptr());
            let state = io::Error::last_os_error().raw_os_error();
            if handle.is_null() {
                return match state {
                    // It belongs to another user.
                    Some(code) if code == ERROR_ACCESS_DENIED as i32 => Ok(None),
                    code => Err(io::Error::from_raw_os_error(code.unwrap_or_default())),
                };
            }
            let handle = OwnedHandle::from_raw_handle(handle);
            let new = state != Some(ERROR_ALREADY_EXISTS as i32);
            Ok(new.then_some(DatabaseLock { _name: handle }))
        }
    }

    /// Windows documents no flush for a directory.
    pub(super) fn sync_directory(_: &Path) -> io::Result<()> {
        Ok(())
    }

    /// One ReplaceFile call. It renames `target` to `displaced`, then `stage`
    /// to `target`. Between the two `target` does not exist.
    fn replace_file(target: &Path, stage: &Path, displaced: &Path) -> io::Result<()> {
        let (target, stage, displaced) = (full(target)?, full(stage)?, full(displaced)?);
        // SAFETY: strings end with zero and outlive the call. The reserved
        // pointers must be null.
        succeeded(unsafe {
            ReplaceFileW(
                target.as_ptr(),
                stage.as_ptr(),
                displaced.as_ptr(),
                0,
                null(),
                null(),
            )
        })
    }

    /// Scanners and synchronization clients open new files for a moment. Wait
    /// for them only in the states where no name has changed yet.
    pub(super) fn swap(target: &Path, stage: &Path, displaced: &Path) -> io::Result<()> {
        let again = |error: &io::Error| {
            matches!(
                error.raw_os_error().map(|code| code as u32),
                Some(
                    ERROR_ACCESS_DENIED | ERROR_SHARING_VIOLATION | ERROR_UNABLE_TO_REMOVE_REPLACED
                )
            ) && fs::symlink_metadata(target).is_ok()
                && fs::symlink_metadata(stage).is_ok()
        };
        replace_with_backup(displaced, || replace_file(target, stage, displaced), again)
    }

    pub(super) fn rename_exclusive(from: &Path, to: &Path) -> io::Result<()> {
        let (from, to) = (full(from)?, full(to)?);
        // SAFETY: strings end with zero and outlive the call.
        succeeded(unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 0) })
    }

    /// Windows documents no flush for a directory. Flush the renamed file.
    pub(super) fn sync_entry(path: &Path) -> io::Result<()> {
        sync(&File::options().write(true).open(path)?)
    }

    /// A removal that reappears after a crash only repeats the cleanup.
    pub(super) fn sync_removal(_: &Path) -> io::Result<()> {
        Ok(())
    }

    /// Scanners and synchronization clients hold new files for a moment
    /// without sharing them. Repeat an action that they refuse for half a
    /// second. Use it only where a repetition cannot change another name.
    pub fn patient<T>(mut action: impl FnMut() -> io::Result<T>) -> io::Result<T> {
        for _ in 0..20 {
            match action() {
                Err(error)
                    if matches!(
                        error.raw_os_error().map(|code| code as u32),
                        Some(ERROR_ACCESS_DENIED | ERROR_SHARING_VIOLATION)
                    ) =>
                {
                    std::thread::sleep(Duration::from_millis(25));
                }
                result => return result,
            }
        }
        action()
    }

    pub(super) fn evicted_or(error: io::Error) -> Error {
        Error::Io(error)
    }

    /// Windows can disguise placeholders as ordinary files. Show them to this
    /// thread. This does not stop a download if eviction follows the check.
    pub struct NoDownload(i8);

    impl NoDownload {
        const EXPOSE: i8 = 2;

        pub(super) fn new() -> io::Result<Self> {
            // SAFETY: the call takes a plain integer.
            let previous = unsafe { RtlSetThreadPlaceholderCompatibilityMode(Self::EXPOSE) };
            if previous < 0 {
                return Err(io::Error::other("placeholder mode"));
            }
            Ok(Self(previous))
        }
    }

    impl Drop for NoDownload {
        fn drop(&mut self) {
            // SAFETY: the call takes a plain integer.
            unsafe { RtlSetThreadPlaceholderCompatibilityMode(self.0) };
        }
    }

    /// Read the directory entry. RECALL_ON_OPEN appears only there.
    pub(super) fn inspect(path: &Path) -> io::Result<State> {
        // Links and mount points stand for another name. Cloud files also
        // have a reparse point, but without this bit.
        const NAME_SURROGATE: u32 = 0x2000_0000;
        let path = full(path)?;
        let mut data = WIN32_FIND_DATAW::default();
        // SAFETY: the string ends with zero, the buffer has the expected type
        // and a valid handle is closed once.
        unsafe {
            let handle = FindFirstFileW(path.as_ptr(), &mut data);
            if handle == INVALID_HANDLE_VALUE {
                return Err(io::Error::last_os_error());
            }
            FindClose(handle);
        }
        let flags = data.dwFileAttributes;
        let link =
            flags & FILE_ATTRIBUTE_REPARSE_POINT != 0 && data.dwReserved0 & NAME_SURROGATE != 0;
        Ok(State {
            regular: flags & FILE_ATTRIBUTE_DIRECTORY == 0 && !link,
            evicted: flags
                & (FILE_ATTRIBUTE_OFFLINE
                    | FILE_ATTRIBUTE_RECALL_ON_OPEN
                    | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS)
                != 0,
        })
    }
}
