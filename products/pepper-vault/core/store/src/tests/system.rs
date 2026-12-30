//! What the crate asks of the system, one request at a time. `os` reports its
//! own requests, and a wrapper around the file layer of SQLite reports those
//! of the registry. A hook sees each request before it is carried out and
//! can refuse it, stop there or do something in between.
use crate::os::Writers;
use rusqlite::ffi::*;
use std::cell::Cell;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::Once;
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    pub name: &'static str,
    pub path: PathBuf,
}

impl Request {
    /// The disk stays as it is.
    pub fn only_looks(&self) -> bool {
        [
            "random",
            "resolve",
            "look",
            "list",
            "no-download",
            "inspect",
            "claim",
            "rights",
            "open",
            "read",
            "lock",
            "sqlite-open",
            "sqlite-read",
        ]
        .contains(&self.name)
            || self.only_asks()
    }

    /// SQLite asks about a file or its lock, right next to a request that
    /// opens, reads or writes it.
    pub fn only_asks(&self) -> bool {
        [
            "sqlite-access",
            "sqlite-size",
            "sqlite-lock",
            "sqlite-unlock",
            "sqlite-reserved",
        ]
        .contains(&self.name)
    }
}

impl std::fmt::Display for Request {
    /// Without fingerprints and random numbers, so that runs agree.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ", self.name)?;
        let name = self.path.file_name().unwrap_or_default().to_string_lossy();
        for part in name.split_inclusive(|c: char| !c.is_ascii_hexdigit()) {
            let digits = part.trim_end_matches(|c: char| !c.is_ascii_hexdigit());
            match digits.len() {
                16.. => write!(f, "{}", part.replace(digits, "*"))?,
                _ => write!(f, "{part}")?,
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Reply {
    Go,
    /// Not carried out.
    Refuse(ErrorKind),
    /// Carried out, and reported as failed all the same.
    Late(ErrorKind),
}

type Hook = Box<dyn FnMut(&Request) -> Reply>;

thread_local! {
    static HOOK: Cell<Option<Hook>> = const { Cell::new(None) };
    static LAST: Cell<&'static str> = const { Cell::new("") };
}

/// Run `action` while `hook` sees every request of this thread.
pub fn hooked<T>(hook: impl FnMut(&Request) -> Reply + 'static, action: impl FnOnce() -> T) -> T {
    HOOK.set(Some(Box::new(hook)));
    let result = action();
    HOOK.set(None);
    result
}

fn ask(name: &'static str, path: &Path) -> Reply {
    // A lock that was just released can look taken for a moment. To try again
    // is the same request, or the numbers of the others would depend on it.
    if LAST.replace(name) == "lock" && name == "lock" {
        return Reply::Go;
    }
    let Some(mut hook) = HOOK.take() else {
        return Reply::Go;
    };
    let path = path.to_owned();
    let reply = hook(&Request { name, path });
    HOOK.set(Some(hook));
    reply
}

pub fn call<T>(
    name: &'static str,
    path: &Path,
    action: impl FnOnce() -> io::Result<T>,
) -> io::Result<T> {
    match ask(name, path) {
        Reply::Go => action(),
        Reply::Refuse(kind) => Err(kind.into()),
        Reply::Late(kind) => {
            action()?;
            Err(kind.into())
        }
    }
}

/// Whether flushes reach the disk. They cost most of the time of a test, and
/// a killed process cannot show whether they did: the system survives and
/// keeps its cached writes. Their requests are reported, refused and stopped
/// at like all others in any case.
static FLUSH: AtomicUsize = AtomicUsize::new(0);

/// Run `action` with real flushes.
pub fn flushing<T>(action: impl FnOnce() -> T) -> T {
    FLUSH.fetch_add(1, Ordering::SeqCst);
    let result = action();
    FLUSH.fetch_sub(1, Ordering::SeqCst);
    result
}

fn flushes() -> bool {
    FLUSH.load(Ordering::SeqCst) > 0
}

/// Whether macOS is asked about the files of every process. It takes about
/// 35 ms each time, and the thousands of cases whose writer is in this process
/// need no more than this process.
static EVERYBODY: AtomicUsize = AtomicUsize::new(0);

/// Run `action` with questions about every process.
pub fn asking_everybody<T>(action: impl FnOnce() -> T) -> T {
    EVERYBODY.fetch_add(1, Ordering::SeqCst);
    let result = action();
    EVERYBODY.fetch_sub(1, Ordering::SeqCst);
    result
}

#[cfg(target_os = "macos")]
pub fn is_asked(pid: u32) -> bool {
    pid == std::process::id() || EVERYBODY.load(Ordering::SeqCst) > 0
}

thread_local! {
    static ANSWERS: Cell<Vec<Writers>> = const { Cell::new(Vec::new()) };
}

/// Run `action` with these answers to the first questions about writers.
pub fn answering<T>(answers: &[Writers], action: impl FnOnce() -> T) -> T {
    ANSWERS.set(answers.iter().rev().copied().collect());
    let result = action();
    ANSWERS.take();
    result
}

pub fn told(writers: Writers) -> Writers {
    let mut answers = ANSWERS.take();
    let answer = answers.pop().unwrap_or(writers);
    ANSWERS.set(answers);
    answer
}

/// The number of a file system on Linux, its name on macOS.
#[cfg(target_os = "linux")]
pub type Kind = u64;
#[cfg(target_os = "macos")]
pub type Kind = &'static str;

#[cfg(unix)]
thread_local! {
    static VOLUME: Cell<Option<Kind>> = const { Cell::new(None) };
}

/// Run `action` as if every file lay on a volume of this kind.
#[cfg(unix)]
pub fn on_volume<T>(kind: Kind, action: impl FnOnce() -> T) -> T {
    VOLUME.set(Some(kind));
    let result = action();
    VOLUME.set(None);
    result
}

#[cfg(target_os = "linux")]
pub fn kind_of_volume(path: &Path) -> io::Result<u64> {
    match VOLUME.get() {
        Some(kind) => Ok(kind),
        None => Ok(rustix::fs::statfs(path)?.f_type as u64),
    }
}

#[cfg(target_os = "macos")]
pub fn invented_volume() -> Option<Kind> {
    VOLUME.get()
}

pub fn sync(file: &std::fs::File) -> io::Result<()> {
    match flushes() {
        true => file.sync_all(),
        false => Ok(()),
    }
}

/// Our part of an open file. The file of the wrapped layer follows it. SQLite
/// aligns the whole to eight bytes, so nothing here may ask for more.
#[repr(C)]
struct Wrapped {
    methods: *const sqlite3_io_methods,
    path: *mut PathBuf,
}

struct Layer(*mut sqlite3_vfs);

// SAFETY: SQLite registers a layer for the life of the process and uses it
// from every thread. Nothing here changes it after the registration.
unsafe impl Sync for Layer {}
unsafe impl Send for Layer {}

static REAL: std::sync::OnceLock<Layer> = std::sync::OnceLock::new();

/// Make the wrapper the default for every connection of this process.
pub fn watch_sqlite() {
    static INSTALL: Once = Once::new();
    INSTALL.call_once(|| {
        // SAFETY: the default layer lives as long as the process. The copy is
        // leaked, so that it does too, and differs only where we wrap.
        unsafe {
            let real = sqlite3_vfs_find(null());
            assert!(!real.is_null());
            assert!(REAL.set(Layer(real)).is_ok());
            let wrapper = Box::leak(Box::new(std::ptr::read(real)));
            wrapper.szOsFile += size_of::<Wrapped>() as c_int;
            wrapper.pNext = null_mut();
            wrapper.zName = c"pepper-vault-watched".as_ptr();
            wrapper.xOpen = Some(open);
            wrapper.xDelete = Some(delete);
            wrapper.xAccess = Some(access);
            assert_eq!(sqlite3_vfs_register(wrapper, 1), SQLITE_OK);
        }
    });
}

/// Report a request of SQLite. A refusal becomes `code`.
fn watched(name: &'static str, path: &Path, code: c_int, action: impl FnOnce() -> c_int) -> c_int {
    let failed = |kind| match kind {
        ErrorKind::StorageFull if name == "sqlite-write" => SQLITE_FULL,
        _ => code,
    };
    match ask(name, path) {
        Reply::Go => action(),
        Reply::Refuse(kind) => failed(kind),
        Reply::Late(kind) => match action() {
            SQLITE_OK => failed(kind),
            other => other,
        },
    }
}

// SAFETY of all functions below: SQLite calls them with the pointers that its
// interface promises, and with files that `open` has set up.

unsafe fn real(file: *mut sqlite3_file) -> (*mut sqlite3_file, &'static sqlite3_io_methods) {
    unsafe {
        let real = file.cast::<Wrapped>().add(1).cast::<sqlite3_file>();
        (real, &*(*real).pMethods)
    }
}

unsafe fn path_of<'a>(file: *mut sqlite3_file) -> &'a Path {
    unsafe { &*(*file.cast::<Wrapped>()).path }
}

unsafe fn named(name: *const c_char) -> PathBuf {
    match name.is_null() {
        true => PathBuf::from("unnamed"),
        false => unsafe { CStr::from_ptr(name) }
            .to_string_lossy()
            .into_owned()
            .into(),
    }
}

unsafe extern "C" fn open(
    _: *mut sqlite3_vfs,
    name: sqlite3_filename,
    file: *mut sqlite3_file,
    flags: c_int,
    out: *mut c_int,
) -> c_int {
    unsafe {
        let layer = REAL.get().unwrap().0;
        let wrapped = file.cast::<Wrapped>();
        let inner = wrapped.add(1).cast::<sqlite3_file>();
        (*wrapped).methods = null();
        (*inner).pMethods = null();
        let path = named(name);
        let kind = match flags & SQLITE_OPEN_CREATE {
            0 => "sqlite-open",
            _ => "sqlite-create",
        };
        let result = watched(kind, &path, SQLITE_CANTOPEN, || {
            (*layer).xOpen.unwrap()(layer, name, inner, flags, out)
        });
        if result != SQLITE_OK {
            if !(*inner).pMethods.is_null() {
                (*(*inner).pMethods).xClose.unwrap()(inner);
            }
            return result;
        }
        (*wrapped).path = Box::into_raw(Box::new(path));
        (*wrapped).methods = &METHODS;
        SQLITE_OK
    }
}

unsafe extern "C" fn delete(_: *mut sqlite3_vfs, name: *const c_char, sync: c_int) -> c_int {
    unsafe {
        let layer = REAL.get().unwrap().0;
        watched("sqlite-delete", &named(name), SQLITE_IOERR_DELETE, || {
            let sync = if flushes() { sync } else { 0 };
            (*layer).xDelete.unwrap()(layer, name, sync)
        })
    }
}

unsafe extern "C" fn access(
    _: *mut sqlite3_vfs,
    name: *const c_char,
    flags: c_int,
    out: *mut c_int,
) -> c_int {
    unsafe {
        let layer = REAL.get().unwrap().0;
        watched("sqlite-access", &named(name), SQLITE_IOERR_ACCESS, || {
            (*layer).xAccess.unwrap()(layer, name, flags, out)
        })
    }
}

unsafe extern "C" fn close(file: *mut sqlite3_file) -> c_int {
    unsafe {
        let (inner, methods) = real(file);
        drop(Box::from_raw((*file.cast::<Wrapped>()).path));
        methods.xClose.unwrap()(inner)
    }
}

unsafe extern "C" fn read(f: *mut sqlite3_file, to: *mut c_void, n: c_int, at: i64) -> c_int {
    unsafe {
        let (inner, methods) = real(f);
        watched("sqlite-read", path_of(f), SQLITE_IOERR_READ, || {
            methods.xRead.unwrap()(inner, to, n, at)
        })
    }
}

unsafe extern "C" fn write(f: *mut sqlite3_file, from: *const c_void, n: c_int, at: i64) -> c_int {
    unsafe {
        let (inner, methods) = real(f);
        watched("sqlite-write", path_of(f), SQLITE_IOERR_WRITE, || {
            methods.xWrite.unwrap()(inner, from, n, at)
        })
    }
}

unsafe extern "C" fn truncate(f: *mut sqlite3_file, size: i64) -> c_int {
    unsafe {
        let (inner, methods) = real(f);
        watched("sqlite-truncate", path_of(f), SQLITE_IOERR_TRUNCATE, || {
            methods.xTruncate.unwrap()(inner, size)
        })
    }
}

unsafe extern "C" fn flush(f: *mut sqlite3_file, flags: c_int) -> c_int {
    unsafe {
        let (inner, methods) = real(f);
        watched(
            "sqlite-flush",
            path_of(f),
            SQLITE_IOERR_FSYNC,
            || match flushes() {
                true => methods.xSync.unwrap()(inner, flags),
                false => SQLITE_OK,
            },
        )
    }
}

unsafe extern "C" fn file_size(f: *mut sqlite3_file, size: *mut i64) -> c_int {
    unsafe {
        let (inner, methods) = real(f);
        watched("sqlite-size", path_of(f), SQLITE_IOERR_FSTAT, || {
            methods.xFileSize.unwrap()(inner, size)
        })
    }
}

unsafe extern "C" fn lock(f: *mut sqlite3_file, level: c_int) -> c_int {
    unsafe {
        let (inner, methods) = real(f);
        watched("sqlite-lock", path_of(f), SQLITE_IOERR_LOCK, || {
            methods.xLock.unwrap()(inner, level)
        })
    }
}

unsafe extern "C" fn unlock(f: *mut sqlite3_file, level: c_int) -> c_int {
    unsafe {
        let (inner, methods) = real(f);
        watched("sqlite-unlock", path_of(f), SQLITE_IOERR_UNLOCK, || {
            methods.xUnlock.unwrap()(inner, level)
        })
    }
}

unsafe extern "C" fn reserved(f: *mut sqlite3_file, out: *mut c_int) -> c_int {
    unsafe {
        let (inner, methods) = real(f);
        watched(
            "sqlite-reserved",
            path_of(f),
            SQLITE_IOERR_CHECKRESERVEDLOCK,
            || methods.xCheckReservedLock.unwrap()(inner, out),
        )
    }
}

unsafe extern "C" fn control(f: *mut sqlite3_file, op: c_int, argument: *mut c_void) -> c_int {
    let (inner, methods) = unsafe { real(f) };
    unsafe { methods.xFileControl.unwrap()(inner, op, argument) }
}

unsafe extern "C" fn sector(f: *mut sqlite3_file) -> c_int {
    let (inner, methods) = unsafe { real(f) };
    unsafe { methods.xSectorSize.unwrap()(inner) }
}

unsafe extern "C" fn device(f: *mut sqlite3_file) -> c_int {
    let (inner, methods) = unsafe { real(f) };
    unsafe { methods.xDeviceCharacteristics.unwrap()(inner) }
}

/// Version 1: without shared memory and mapping, which a rollback journal
/// does not need.
static METHODS: sqlite3_io_methods = sqlite3_io_methods {
    iVersion: 1,
    xClose: Some(close),
    xRead: Some(read),
    xWrite: Some(write),
    xTruncate: Some(truncate),
    xSync: Some(flush),
    xFileSize: Some(file_size),
    xLock: Some(lock),
    xUnlock: Some(unlock),
    xCheckReservedLock: Some(reserved),
    xFileControl: Some(control),
    xSectorSize: Some(sector),
    xDeviceCharacteristics: Some(device),
    xShmMap: None,
    xShmLock: None,
    xShmBarrier: None,
    xShmUnmap: None,
    xFetch: None,
    xUnfetch: None,
};
