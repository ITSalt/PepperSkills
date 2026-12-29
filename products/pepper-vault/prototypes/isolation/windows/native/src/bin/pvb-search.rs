//! Find everything on some volumes that belongs to an account or has a name of the stand.
//!
//! `pvb-search NAME SIDS ROOT...` with the SIDs separated by commas. Prints `found`, the owner
//! and the path, `gap`, the error and the path, and at the end `searched` with the number of
//! objects. Links and junctions are looked at but never entered. Needs an administrator.
#[cfg(windows)]
mod search {
    use pvb_windows::settings::is_paging_file;
    use pvb_windows::sys::{self, last, wide};
    use std::ptr::null_mut;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Condvar, Mutex, PoisonError};
    use windows_sys::Win32::Foundation::*;
    use windows_sys::Win32::Security::*;
    use windows_sys::Win32::Storage::FileSystem::*;

    const THREADS: usize = 8;
    /// A link, a junction or a mounted volume: the name stands for another place.
    const SURROGATE: u32 = 0x2000_0000;

    #[derive(Default)]
    struct Work {
        directories: Vec<String>,
        busy: usize,
    }

    struct Search {
        name: String,
        owners: Vec<String>,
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
        fn look(&self, path: &str, name: &str, top: bool) {
            self.count.fetch_add(1, Ordering::Relaxed);
            let named = name.to_lowercase().contains(&self.name);
            match owner(path) {
                Ok(sid) if named || self.owners.contains(&sid) => println!("found\t{sid}\t{path}"),
                Ok(_) => {}
                // Windows keeps these open for itself and shows nobody more than their names.
                Err(ERROR_SHARING_VIOLATION) if top && !named && is_paging_file(name) => {}
                Err(code) => {
                    self.gap(path, code);
                    if named {
                        println!("found\t\t{path}");
                    }
                }
            }
        }

        fn list(&self, directory: &str) -> Vec<String> {
            let (mut below, mut data) = (Vec::new(), WIN32_FIND_DATAW::default());
            let top = directory.ends_with('\\'); // Only a root is given with it.
            let base = directory.trim_end_matches('\\');
            let handle = unsafe { FindFirstFileW(wide(&format!(r"{base}\*")).as_ptr(), &mut data) };
            if handle == INVALID_HANDLE_VALUE {
                self.gap(directory, last());
                return below;
            }
            loop {
                let end = data
                    .cFileName
                    .iter()
                    .position(|&unit| unit == 0)
                    .unwrap_or(260);
                let name = String::from_utf16_lossy(&data.cFileName[..end]);
                if name != "." && name != ".." {
                    let path = format!(r"{base}\{name}");
                    self.look(&path, &name, top);
                    let link = data.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
                        && data.dwReserved0 & SURROGATE != 0;
                    if data.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0 && !link {
                        below.push(path);
                    }
                }
                if unsafe { FindNextFileW(handle, &mut data) } == 0 {
                    break;
                }
            }
            if last() != ERROR_NO_MORE_FILES {
                self.gap(directory, last());
            }
            unsafe { FindClose(handle) };
            below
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
        // Reads the owner of every object, whatever its access list says.
        if let Err(code) = sys::enable(&["SeBackupPrivilege"]) {
            eprintln!("this needs an administrator, error {code}");
            std::process::exit(2);
        }
        let search = Search {
            name: name.to_lowercase(),
            owners: owners.split(',').map(String::from).collect(),
            // The long form has no limit on the length of a path.
            work: Mutex::new(Work {
                directories: roots.iter().map(|root| format!(r"\\?\{root}")).collect(),
                busy: 0,
            }),
            news: Condvar::new(),
            count: AtomicU64::new(0),
        };
        std::thread::scope(|scope| {
            for _ in 0..THREADS {
                scope.spawn(|| search.run());
            }
        });
        println!("searched\t{}", search.count.load(Ordering::Relaxed));
    }
}

fn main() {
    #[cfg(windows)]
    search::main();
}
