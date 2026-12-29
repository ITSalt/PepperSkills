//! Find everything on some volumes that belongs to an account or has a name of the stand.
//!
//! `pvb-search NAME SIDS ROOT...` with the SIDs separated by commas. Prints `found`, the owner
//! and the path, `gap`, the error and the path, and at the end `searched` with the number of
//! objects. Links and junctions are looked at but never entered. Needs an administrator.
//!
//! Names are compared everywhere. The owner is read only from objects that changed since the day
//! before the stand was made: an account cannot have made anything before it existed.
#[cfg(windows)]
mod search {
    use pvb_windows::settings;
    use pvb_windows::sys::{self, Handle, last, wide};
    use std::os::windows::fs::MetadataExt;
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Condvar, Mutex, PoisonError};
    use windows_sys::Win32::Foundation::*;
    use windows_sys::Win32::Security::*;
    use windows_sys::Win32::Storage::FileSystem::*;

    const THREADS: usize = 64; // They wait for the disk most of the time.
    /// A link, a junction or a mounted volume: the name stands for another place.
    const SURROGATE: u32 = 0x2000_0000;

    const ROOM: usize = 1 << 16;
    /// The clock may have been set. One day in units of 100 nanoseconds.
    const MARGIN: i64 = 864_000_000_000;

    struct Directory {
        path: String,
        /// Not a link, but a directory that a sync provider fills on demand.
        placeholder: bool,
    }

    struct Entry {
        name: String,
        attributes: u32,
        tag: u32,
        /// The last change of anything about it, its owner included.
        changed: i64,
    }

    /// # Safety
    /// The data has to come from a successful request for `FileIdBothDirectoryInfo`.
    unsafe fn entries(data: &[u64]) -> Vec<Entry> {
        let (mut found, mut place) = (Vec::new(), 0);
        loop {
            unsafe {
                let item = data
                    .as_ptr()
                    .cast::<u8>()
                    .add(place)
                    .cast::<FILE_ID_BOTH_DIR_INFO>();
                let name = std::slice::from_raw_parts(
                    (&raw const (*item).FileName).cast::<u16>(),
                    (*item).FileNameLength as usize / 2,
                );
                found.push(Entry {
                    name: String::from_utf16_lossy(name),
                    attributes: (*item).FileAttributes,
                    tag: (*item).EaSize, // For a reparse point this is its tag.
                    changed: (*item).ChangeTime,
                });
                if (*item).NextEntryOffset == 0 {
                    return found;
                }
                place += (*item).NextEntryOffset as usize;
            }
        }
    }

    #[derive(Default)]
    struct Work {
        directories: Vec<Directory>,
        busy: usize,
    }

    struct Search {
        name: String,
        owners: Vec<String>,
        since: i64,
        work: Mutex<Work>,
        news: Condvar,
        count: AtomicU64,
    }

    fn owner(path: &str) -> sys::Result<String> {
        let (name, mut size) = (wide(path), 256);
        loop {
            let mut data = vec![0u64; (size as usize).div_ceil(8)];
            let room = (data.len() * 8) as u32;
            let descriptor = data.as_mut_ptr().cast();
            // It looks at a link itself, not at what the link stands for.
            let done = unsafe {
                GetFileSecurityW(
                    name.as_ptr(),
                    OWNER_SECURITY_INFORMATION,
                    descriptor,
                    room,
                    &mut size,
                )
            };
            if done != 0 {
                let (mut sid, mut given) = (null_mut(), 0);
                sys::check(unsafe {
                    GetSecurityDescriptorOwner(descriptor, &mut sid, &mut given)
                })?;
                return if sid.is_null() {
                    Ok(String::new())
                } else {
                    unsafe { sys::sid_text(sid) }
                };
            }
            if last() != ERROR_INSUFFICIENT_BUFFER {
                return Err(last());
            }
        }
    }

    impl Search {
        fn gap(&self, path: &str, code: u32) {
            // Files come and go. One that is gone is no gap.
            if code != ERROR_FILE_NOT_FOUND && code != ERROR_PATH_NOT_FOUND {
                println!("gap\t{code}\t{path}");
            }
        }

        /// `top` tells that the object is directly in the root of a volume.
        fn look(&self, path: &str, entry: &Entry, top: bool) {
            self.count.fetch_add(1, Ordering::Relaxed);
            let named = entry.name.to_lowercase().contains(&self.name);
            // A file system without this time gives 0.
            if !named && entry.changed != 0 && entry.changed < self.since {
                return;
            }
            match owner(path) {
                Ok(sid) if named || self.owners.contains(&sid) => println!("found\t{sid}\t{path}"),
                Ok(_) => {}
                // Windows keeps these open for itself and shows nobody more than their names.
                Err(ERROR_SHARING_VIOLATION)
                    if top && !named && settings::is_paging_file(&entry.name) => {}
                Err(code) => {
                    self.gap(path, code);
                    if named {
                        println!("found\t\t{path}");
                    }
                }
            }
        }

        fn list(&self, directory: &Directory) -> Vec<Directory> {
            let (mut below, mut data) = (Vec::new(), vec![0u64; ROOM / 8]);
            let top = directory.path.ends_with('\\'); // Only a root is given with it.
            let base = directory.path.trim_end_matches('\\');
            // If somebody has just put a link in its place, the link itself is opened.
            let itself = if directory.placeholder {
                0
            } else {
                FILE_FLAG_OPEN_REPARSE_POINT
            };
            let opened = Handle::new(unsafe {
                CreateFileW(
                    wide(&directory.path).as_ptr(),
                    FILE_LIST_DIRECTORY,
                    FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                    null(),
                    OPEN_EXISTING,
                    FILE_FLAG_BACKUP_SEMANTICS | itself,
                    null_mut(),
                )
            });
            let handle = match opened {
                Ok(handle) => handle,
                Err(code) => {
                    self.gap(&directory.path, code);
                    return below;
                }
            };
            loop {
                let done = sys::check(unsafe {
                    GetFileInformationByHandleEx(
                        handle.0,
                        FileIdBothDirectoryInfo,
                        data.as_mut_ptr().cast(),
                        ROOM as u32,
                    )
                });
                match done {
                    Ok(()) => {}
                    Err(ERROR_NO_MORE_FILES) => return below,
                    Err(code) => {
                        self.gap(&directory.path, code);
                        return below;
                    }
                }
                for entry in unsafe { entries(&data) } {
                    if entry.name == "." || entry.name == ".." {
                        continue;
                    }
                    let path = format!(r"{base}\{}", entry.name);
                    self.look(&path, &entry, top);
                    let reparse = entry.attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0;
                    if entry.attributes & FILE_ATTRIBUTE_DIRECTORY != 0
                        && !(reparse && entry.tag & SURROGATE != 0)
                    {
                        below.push(Directory {
                            path,
                            placeholder: reparse,
                        });
                    }
                }
            }
        }

        fn run(&self) {
            loop {
                let mut work = self.work.lock().unwrap_or_else(PoisonError::into_inner);
                let next = loop {
                    if let Some(next) = work.directories.pop() {
                        break next;
                    }
                    if work.busy == 0 {
                        self.news.notify_all();
                        return;
                    }
                    work = self.news.wait(work).unwrap_or_else(PoisonError::into_inner);
                };
                work.busy += 1;
                drop(work);
                let below = self.list(&next);
                let mut work = self.work.lock().unwrap_or_else(PoisonError::into_inner);
                work.busy -= 1;
                work.directories.extend(below);
                self.news.notify_all();
            }
        }
    }

    pub fn main() {
        let words: Vec<String> = std::env::args().skip(1).collect();
        let [name, owners, roots @ ..] = &words[..] else {
            eprintln!("usage: pvb-search NAME SIDS ROOT...");
            std::process::exit(2)
        };
        let Ok(created) = settings::root().metadata().map(|data| data.creation_time()) else {
            eprintln!("the directory of the stand cannot be read");
            std::process::exit(2)
        };
        // Reads the owner of an object, whatever its access list says.
        if let Err(code) = sys::enable(&["SeBackupPrivilege"]) {
            eprintln!("this needs an administrator, error {code}");
            std::process::exit(2);
        }
        let search = Search {
            name: name.to_lowercase(),
            owners: owners.split(',').map(String::from).collect(),
            since: created as i64 - MARGIN,
            // The long form has no limit on the length of a path.
            work: Mutex::new(Work {
                directories: roots
                    .iter()
                    .map(|root| Directory {
                        path: format!(r"\\?\{root}"),
                        placeholder: false,
                    })
                    .collect(),
                busy: 0,
            }),
            news: Condvar::new(),
            count: AtomicU64::new(0),
        };
        std::thread::scope(|scope| {
            let workers: Vec<_> = (0..THREADS).map(|_| scope.spawn(|| search.run())).collect();
            let mut turns = 0;
            while !workers.iter().all(|worker| worker.is_finished()) {
                std::thread::sleep(std::time::Duration::from_millis(100));
                turns += 1;
                if turns % 200 == 0 {
                    let count = search.count.load(Ordering::Relaxed);
                    eprintln!("{count} objects searched so far");
                }
            }
        });
        println!("searched\t{}", search.count.load(Ordering::Relaxed));
    }
}

fn main() {
    #[cfg(windows)]
    search::main();
}
