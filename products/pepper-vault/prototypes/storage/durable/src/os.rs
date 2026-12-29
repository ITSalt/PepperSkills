//! The operations whose behavior differs between systems.
use crate::Error;
use std::fs::{self, File};
use std::io::{self, ErrorKind};
use std::path::Path;

/// What the directory says about a file, without opening it.
#[derive(Debug, PartialEq)]
pub struct State {
    pub regular: bool,
    /// The content is not on this device.
    pub evicted: bool,
    /// Raw flags on macOS, raw attributes on Windows.
    pub flags: u32,
    pub length: u64,
}

pub use system::*;

/// Flush the content of a file that is still open.
pub fn sync_file(file: &File, path: &Path) -> io::Result<()> {
    note("file", path);
    file.sync_all()
}

/// The test build records every flush request, so that a test fails when one
/// is dropped. It cannot see whether the system honours the request.
#[cfg(test)]
fn note(kind: &'static str, path: &Path) {
    crate::tests::flush_requested(kind, path);
}

#[cfg(not(test))]
fn note(_: &'static str, _: &Path) {}

#[cfg(unix)]
mod system {
    use super::*;
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};

    pub fn create(path: &Path) -> io::Result<File> {
        let file = File::options()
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

    pub fn private_directory(path: &Path) -> io::Result<()> {
        match fs::DirBuilder::new().mode(0o700).create(path) {
            Err(error) if error.kind() != ErrorKind::AlreadyExists => return Err(error),
            _ => (),
        }
        if fs::metadata(path)?.permissions().mode() & 0o077 != 0 {
            return Err(ErrorKind::PermissionDenied.into());
        }
        Ok(())
    }

    /// Swap both names in one step. The displaced file stays at `stage`.
    /// File systems without this operation report an error.
    pub fn exchange(target: &Path, stage: &Path, _displaced: &Path) -> io::Result<()> {
        Ok(renameat_with(
            CWD,
            stage,
            CWD,
            target,
            RenameFlags::EXCHANGE,
        )?)
    }

    pub fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
        Ok(renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE)?)
    }

    /// Flush a new directory entry. On macOS std uses F_FULLFSYNC here.
    pub fn sync_entry(path: &Path) -> io::Result<()> {
        note("entry", path);
        File::open(path.parent().unwrap_or(path))?.sync_all()
    }

    pub fn sync_removal(directory: &Path) -> io::Result<()> {
        note("removal", directory);
        File::open(directory)?.sync_all()
    }

    /// Nothing holds files for a moment here, so there is nothing to wait
    /// for. See the Windows variant.
    pub fn patient<T>(mut action: impl FnMut() -> io::Result<T>) -> io::Result<T> {
        action()
    }

    #[cfg(not(target_os = "macos"))]
    pub fn inspect(path: &Path) -> io::Result<State> {
        let meta = fs::symlink_metadata(path)?;
        Ok(State {
            regular: meta.is_file(),
            evicted: false,
            flags: 0,
            length: meta.len(),
        })
    }

    #[cfg(not(target_os = "macos"))]
    pub fn evicted_or(error: io::Error) -> Error {
        Error::Io(error)
    }

    /// Linux has no common mark for evicted files.
    #[cfg(not(target_os = "macos"))]
    pub struct NoDownload;

    #[cfg(not(target_os = "macos"))]
    impl NoDownload {
        pub fn new() -> io::Result<Self> {
            Ok(Self)
        }
    }

    #[cfg(target_os = "macos")]
    pub use macos::{NoDownload, evicted_or, inspect};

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

            #[cfg(test)]
            pub fn active() -> bool {
                // SAFETY: the call takes plain integers.
                unsafe { getiopolicy_np(MATERIALIZE_DATALESS_FILES, THREAD) == OFF }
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
                    flags: meta.st_flags(),
                    length: meta.len(),
                }),
                // Before macOS 14 iCloud Drive left a stub under another name.
                Err(error) if error.kind() == ErrorKind::NotFound => {
                    let mut stub = std::ffi::OsString::from(".");
                    stub.push(path.file_name().unwrap_or_default());
                    stub.push(".icloud");
                    let meta =
                        fs::symlink_metadata(path.with_file_name(stub)).map_err(|_| error)?;
                    Ok(State {
                        regular: true,
                        evicted: true,
                        flags: meta.st_flags(),
                        length: 0,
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
    use std::ptr::{null, null_mut};
    use std::time::Duration;
    use windows_sys::Wdk::Storage::FileSystem::RtlSetThreadPlaceholderCompatibilityMode;
    use windows_sys::Win32::Foundation::{
        ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION, ERROR_UNABLE_TO_REMOVE_REPLACED,
        GENERIC_WRITE, INVALID_HANDLE_VALUE, LocalFree,
    };
    use windows_sys::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
    use windows_sys::Win32::Storage::FileSystem::{
        CREATE_NEW, CreateFileW, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL,
        FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
        FILE_ATTRIBUTE_RECALL_ON_OPEN, FILE_ATTRIBUTE_REPARSE_POINT, FILE_SHARE_READ, FindClose,
        FindFirstFileW, MoveFileExW, ReplaceFileW, WIN32_FIND_DATAW,
    };

    pub(crate) fn wide(path: &Path) -> Vec<u16> {
        path.as_os_str().encode_wide().chain([0]).collect()
    }

    pub(crate) fn succeeded(result: i32) -> io::Result<()> {
        if result == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// Only the owner gets access, without entries inherited from the
    /// directory. For an elevated process the owner is the Administrators
    /// group.
    pub fn create(path: &Path) -> io::Result<File> {
        let rule = wide(Path::new("D:P(A;;FA;;;OW)"));
        let path = wide(path);
        let mut descriptor = null_mut();
        // SAFETY: strings end with zero and outlive the calls. The descriptor
        // is freed once, after its last use. The handle is checked and has
        // one owner.
        unsafe {
            succeeded(ConvertStringSecurityDescriptorToSecurityDescriptorW(
                rule.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                null_mut(),
            ))?;
            let security = SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: descriptor,
                bInheritHandle: 0,
            };
            let handle = CreateFileW(
                path.as_ptr(),
                GENERIC_WRITE,
                FILE_SHARE_READ,
                &security,
                CREATE_NEW,
                FILE_ATTRIBUTE_NORMAL,
                null_mut(),
            );
            let error = io::Error::last_os_error();
            LocalFree(descriptor);
            if handle == INVALID_HANDLE_VALUE {
                return Err(error);
            }
            Ok(File::from_raw_handle(handle))
        }
    }

    /// The copies inside have their own access list. See `create`.
    pub fn private_directory(path: &Path) -> io::Result<()> {
        match fs::create_dir(path) {
            Err(error) if error.kind() != ErrorKind::AlreadyExists => Err(error),
            _ => Ok(()),
        }
    }

    /// One ReplaceFile call. It renames `target` to `displaced`, then `stage`
    /// to `target`. Between the two `target` does not exist.
    pub fn replace_file(target: &Path, stage: &Path, displaced: &Path) -> io::Result<()> {
        let (target, stage, displaced) = (wide(target), wide(stage), wide(displaced));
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
    pub fn exchange(target: &Path, stage: &Path, displaced: &Path) -> io::Result<()> {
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

    pub fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
        let (from, to) = (wide(from), wide(to));
        // SAFETY: strings end with zero and outlive the call.
        succeeded(unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 0) })
    }

    /// Windows documents no flush for a directory. Flush the renamed file.
    pub fn sync_entry(path: &Path) -> io::Result<()> {
        note("entry", path);
        File::options().write(true).open(path)?.sync_all()
    }

    /// A removal that reappears after a crash only repeats the cleanup.
    pub fn sync_removal(directory: &Path) -> io::Result<()> {
        note("removal", directory);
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

    pub fn evicted_or(error: io::Error) -> Error {
        Error::Io(error)
    }

    /// Windows can disguise placeholders as ordinary files. Show them to this
    /// thread. This does not stop a download if eviction follows the check.
    pub struct NoDownload(i8);

    impl NoDownload {
        const EXPOSE: i8 = 2;

        pub fn new() -> io::Result<Self> {
            // SAFETY: the call takes a plain integer.
            let previous = unsafe { RtlSetThreadPlaceholderCompatibilityMode(Self::EXPOSE) };
            if previous < 0 {
                return Err(io::Error::other("placeholder mode"));
            }
            Ok(Self(previous))
        }

        #[cfg(test)]
        pub fn active() -> bool {
            use windows_sys::Wdk::Storage::FileSystem::RtlQueryThreadPlaceholderCompatibilityMode;
            // SAFETY: the call takes no arguments.
            unsafe { RtlQueryThreadPlaceholderCompatibilityMode() == Self::EXPOSE }
        }
    }

    impl Drop for NoDownload {
        fn drop(&mut self) {
            // SAFETY: the call takes a plain integer.
            unsafe { RtlSetThreadPlaceholderCompatibilityMode(self.0) };
        }
    }

    /// Read the directory entry. RECALL_ON_OPEN appears only there.
    pub fn inspect(path: &Path) -> io::Result<State> {
        // Links and mount points stand for another name. Cloud files also
        // have a reparse point, but without this bit.
        const NAME_SURROGATE: u32 = 0x2000_0000;
        let path = wide(path);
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
            flags,
            length: u64::from(data.nFileSizeHigh) << 32 | u64::from(data.nFileSizeLow),
        })
    }
}
