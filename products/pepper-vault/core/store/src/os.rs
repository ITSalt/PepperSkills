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

/// How long a displaced file rests where the system cannot tell whether
/// another program has it open.
#[cfg(not(test))]
fn rest_time() -> Duration {
    Duration::from_secs(30)
}

#[cfg(test)]
use crate::tests::system::rest_time;

pub use system::*;

/// Whether another program can still write to a file that has lost its name.
pub enum Claim {
    /// No other program has it open for writing, and none can open it so
    /// while this is held.
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    Free(Sole),
    /// Another program has it open for writing.
    Open,
    /// The system or this volume does not tell.
    Unknown,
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

pub fn absolute(path: &Path) -> io::Result<PathBuf> {
    call("resolve", path, || fs::canonicalize(path))
}

/// The place that a path means now, also if its end is not there yet. It
/// stays the same when the working directory changes. `..` never leads out of
/// a directory that does not exist.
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
    call("look", path, || match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    })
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
        file.take(LIMIT + 1).read_to_end(&mut bytes)?;
        Ok(bytes)
    })
    .map_err(evicted_or)?;
    if bytes.len() as u64 > LIMIT {
        return Err(Error::TooLarge);
    }
    Ok(bytes)
}

/// Make a new file that only the owner can open, before its first byte.
pub fn create(path: &Path) -> io::Result<File> {
    call("create", path, || create_closed(path))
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

/// Rename within a private directory. Replaces what has the name.
pub fn rename(from: &Path, to: &Path) -> io::Result<()> {
    call("rename", to, || fs::rename(from, to))
}

/// Rename only if nothing has the new name yet.
pub fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    call("rename-new", to, || rename_exclusive(from, to))
}

/// Put `stage` in the place of `target`. What was there stays, on Unix at
/// `stage` and on Windows at `displaced`.
pub fn exchange(target: &Path, stage: &Path, displaced: &Path) -> io::Result<()> {
    call("exchange", target, || swap(target, stage, displaced))
}

/// Ask before reading the file that is to be removed, and hold the answer
/// until it is gone. A program that is just closing it gets a moment.
pub fn claim(path: &Path) -> Claim {
    let claim = call("claim", path, || {
        for _ in 0..20 {
            match claimed(path)? {
                Claim::Open => std::thread::sleep(Duration::from_millis(5)),
                claim => return Ok(claim),
            }
        }
        Ok(Claim::Open)
    });
    claim.unwrap_or(Claim::Unknown)
}

/// The record of a resting file is old enough.
pub fn rested(record: &Path) -> io::Result<bool> {
    call("look", record, || {
        let age = fs::metadata(record)?.modified()?.elapsed();
        // None if the clock went back: wait on.
        Ok(age.unwrap_or_default() >= rest_time())
    })
}

/// Remove a file if it is there.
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
        #[cfg(target_os = "macos")]
        if let Err(error) = macos::remove_acl(&file) {
            let _ = fs::remove_file(path);
            return Err(error);
        }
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

    #[cfg(not(target_os = "macos"))]
    pub use linux::{DatabaseLock, Sole};
    #[cfg(not(target_os = "macos"))]
    pub(super) use linux::{claimed, try_lock_database};
    #[cfg(target_os = "macos")]
    pub use macos::{DatabaseLock, NoDownload, Sole};
    #[cfg(target_os = "macos")]
    pub(super) use macos::{claimed, evicted_or, inspect, try_lock_database};

    #[cfg(not(target_os = "macos"))]
    mod linux {
        use super::*;
        use std::ffi::c_int;
        use std::os::fd::AsRawFd;
        use std::os::linux::net::SocketAddrExt;
        use std::os::unix::net::{SocketAddr, UnixDatagram};

        // fcntl.h and signal.h.
        const F_SETSIG: c_int = 10;
        const F_SETLEASE: c_int = 1024;
        const F_RDLCK: c_int = 0;
        const SIGURG: c_int = 23;
        const EAGAIN: i32 = 11;

        unsafe extern "C" {
            fn fcntl(fd: c_int, command: c_int, ...) -> c_int;
        }

        /// A read lease. The system grants it only if nobody has the file
        /// open or mapped for writing, and makes a new writer wait.
        pub struct Sole {
            _lease: File,
        }

        impl Sole {
            pub fn confirm(&self, _: &Path, _: &[u8]) -> bool {
                true
            }
        }

        pub fn claimed(path: &Path) -> io::Result<Claim> {
            if !fs::symlink_metadata(path)?.is_file() {
                return Ok(Claim::Unknown);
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
                return Ok(Claim::Free(Sole { _lease: file }));
            }
            match io::Error::last_os_error() {
                error if error.raw_os_error() == Some(EAGAIN) => Ok(Claim::Open),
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
        use std::ffi::{OsStr, c_char, c_int, c_void};
        use std::os::fd::AsRawFd;
        use std::os::macos::fs::MetadataExt;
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

        /// macOS has no lease and no way to share a file without writing. So
        /// no claim is ever free, and nobody makes one of these.
        #[allow(dead_code)]
        pub struct Sole;

        impl Sole {
            pub fn confirm(&self, _: &Path, _: &[u8]) -> bool {
                false
            }
        }

        pub fn claimed(_: &Path) -> io::Result<Claim> {
            Ok(Claim::Unknown)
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
        ERROR_UNABLE_TO_REMOVE_REPLACED, GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE,
        LocalFree,
    };
    use windows_sys::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows_sys::Win32::Security::{
        DACL_SECURITY_INFORMATION, SECURITY_ATTRIBUTES, SetFileSecurityW,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CREATE_NEW, CreateDirectoryW, CreateFileW, DELETE, FILE_ATTRIBUTE_DIRECTORY,
        FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
        FILE_ATTRIBUTE_RECALL_ON_OPEN, FILE_ATTRIBUTE_REPARSE_POINT, FILE_DISPOSITION_INFO,
        FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FileDispositionInfo, FindClose,
        FindFirstFileW, MoveFileExW, ReplaceFileW, SetFileInformationByHandle, WIN32_FIND_DATAW,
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

    /// A handle that shares no writing. Windows opens it only if no other
    /// handle can write, and refuses such handles while it is held.
    pub struct Sole(File);

    impl Sole {
        /// A program can map a file, close its handle and go on writing. The
        /// old way to remove a file fails then. So prepare that removal, take
        /// it back, and see that the content is still the one that was read.
        pub fn confirm(&self, path: &Path, read: &[u8]) -> bool {
            let confirmed = call("claim", path, || {
                let dispose = |remove: bool| {
                    let info = FILE_DISPOSITION_INFO {
                        DeleteFile: remove as _,
                    };
                    // SAFETY: the handle is open and may delete, and the
                    // buffer has the type and the size of this class.
                    succeeded(unsafe {
                        SetFileInformationByHandle(
                            self.0.as_raw_handle(),
                            FileDispositionInfo,
                            (&raw const info).cast(),
                            size_of::<FILE_DISPOSITION_INFO>() as u32,
                        )
                    })
                };
                dispose(true)?;
                dispose(false)?;
                let mut now = Vec::new();
                (&self.0).take(LIMIT + 1).read_to_end(&mut now)?;
                Ok(now == read)
            });
            confirmed.unwrap_or(false)
        }
    }

    pub(super) fn claimed(path: &Path) -> io::Result<Claim> {
        let file = File::options()
            .access_mode(GENERIC_READ | DELETE)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE)
            .open(path);
        match file {
            Ok(file) => Ok(Claim::Free(Sole(file))),
            Err(error) if error.raw_os_error() == Some(ERROR_SHARING_VIOLATION as i32) => {
                Ok(Claim::Open)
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
        for _ in 0..20 {
            match replace_file(target, stage, displaced) {
                Err(error)
                    if matches!(
                        error.raw_os_error().map(|code| code as u32),
                        Some(
                            ERROR_ACCESS_DENIED
                                | ERROR_SHARING_VIOLATION
                                | ERROR_UNABLE_TO_REMOVE_REPLACED
                        )
                    ) && fs::symlink_metadata(target).is_ok()
                        && fs::symlink_metadata(stage).is_ok()
                        && fs::symlink_metadata(displaced).is_err() =>
                {
                    std::thread::sleep(Duration::from_millis(25));
                }
                result => return result,
            }
        }
        replace_file(target, stage, displaced)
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
