//! Every request to the system. Nothing else in this crate asks for one,
//! apart from SQLite. The operations at the end differ between systems.
use crate::files::{Error, LIMIT};
use std::fs::{self, File, TryLockError};
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};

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

pub use system::*;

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

#[cfg(unix)]
mod system {
    use super::*;
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};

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

    #[cfg(target_os = "macos")]
    pub use macos::NoDownload;
    #[cfg(target_os = "macos")]
    pub(super) use macos::{evicted_or, inspect};

    #[cfg(target_os = "macos")]
    mod macos {
        use super::*;
        use std::ffi::{c_int, c_void};
        use std::os::fd::AsRawFd;
        use std::os::macos::fs::MetadataExt;

        // sys/resource.h and sys/stat.h. See Apple TN3150.
        const MATERIALIZE_DATALESS_FILES: c_int = 3;
        const THREAD: c_int = 1;
        const OFF: c_int = 1;
        const DATALESS: u32 = 0x4000_0000;
        const EDEADLK: i32 = 11;

        unsafe extern "C" {
            fn getiopolicy_np(kind: c_int, scope: c_int) -> c_int;
            fn setiopolicy_np(kind: c_int, scope: c_int, policy: c_int) -> c_int;
            fn acl_init(count: c_int) -> *mut c_void;
            fn acl_set_fd(fd: c_int, acl: *mut c_void) -> c_int;
            fn acl_free(object: *mut c_void) -> c_int;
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
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::FromRawHandle;
    use std::path::{Component, Prefix};
    use std::ptr::{null, null_mut};
    use std::time::Duration;
    use windows_sys::Wdk::Storage::FileSystem::RtlSetThreadPlaceholderCompatibilityMode;
    use windows_sys::Win32::Foundation::{
        ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION, ERROR_UNABLE_TO_REMOVE_REPLACED,
        GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE, LocalFree,
    };
    use windows_sys::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows_sys::Win32::Security::{
        DACL_SECURITY_INFORMATION, SECURITY_ATTRIBUTES, SetFileSecurityW,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CREATE_NEW, CreateDirectoryW, CreateFileW, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL,
        FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
        FILE_ATTRIBUTE_RECALL_ON_OPEN, FILE_ATTRIBUTE_REPARSE_POINT, FILE_SHARE_DELETE,
        FILE_SHARE_READ, FILE_SHARE_WRITE, FindClose, FindFirstFileW, MoveFileExW, ReplaceFileW,
        WIN32_FIND_DATAW,
    };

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
