//! Interruptions kill a child process at a chosen step. Nothing here tests a
//! power loss: the system survives and keeps its cached writes.
use crate::{Digest, Error, Store, digest, os};
use std::cell::{Cell, RefCell};
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

mod faults;
mod interruptions;
mod registry;
mod replacement;

type Hook = Box<dyn FnMut(&str)>;

thread_local! {
    pub static HOOK: Cell<Option<Hook>> = const { Cell::new(None) };
    /// Steps and flush requests in order, while a test records them.
    static TRACE: RefCell<Option<Vec<String>>> = const { RefCell::new(None) };
}

/// Called by every flush in `os`. Kept apart from the hook, so that the step
/// numbers of the interruption tests do not depend on it.
pub fn flush_requested(kind: &str, path: &Path) {
    TRACE.with_borrow_mut(|trace| {
        if let Some(trace) = trace {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            trace.push(format!("flush {kind} {}", masked(&name)));
        }
    });
}

/// Replace fingerprints and random numbers in a file name.
fn masked(name: &str) -> String {
    let mut result = String::new();
    for part in name.split_inclusive(|c: char| !c.is_ascii_hexdigit()) {
        let digits = part.trim_end_matches(|c: char| !c.is_ascii_hexdigit());
        match digits.len() {
            16.. => result += &part.replace(digits, "*"),
            _ => result += part,
        }
    }
    result
}

/// Run `action` and return its steps and flush requests in order.
fn traced(action: impl FnOnce()) -> Vec<String> {
    TRACE.set(Some(Vec::new()));
    hook(|step| TRACE.with_borrow_mut(|trace| trace.as_mut().unwrap().push(step.to_owned())));
    action();
    HOOK.take();
    TRACE.take().unwrap()
}

fn hook(action: impl FnMut(&str) + 'static) {
    HOOK.set(Some(Box::new(action)));
}

/// Run `action` the first time that `at` is reached.
fn hook_once(at: &'static str, action: impl FnOnce() + 'static) {
    let mut action = Some(action);
    hook(move |step| {
        if step == at
            && let Some(action) = action.take()
        {
            action();
        }
    });
}

/// Libtest hides print output of passing tests. Measurements must stay in
/// the CI log.
fn report(text: &str) {
    let text = format!("[{}] {text}\n", std::env::consts::OS);
    io::stderr().write_all(text.as_bytes()).unwrap();
}

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        Self::under(&std::env::temp_dir())
    }

    fn under(parent: &Path) -> Self {
        let mut id = [0; 8];
        getrandom::fill(&mut id).unwrap();
        let path = parent.join(format!("pv-durable-{:016x}", u64::from_le_bytes(id)));
        fs::create_dir(&path).unwrap();
        fs::create_dir(path.join("shared")).unwrap();
        Self(path)
    }

    /// A scratch directory with the old content in place.
    fn with_old() -> Self {
        let scratch = Self::new();
        fs::write(scratch.target(), old()).unwrap();
        scratch
    }

    fn shared(&self) -> PathBuf {
        self.0.join("shared")
    }

    fn target(&self) -> PathBuf {
        self.shared().join("vault.kdbx")
    }

    fn private(&self) -> PathBuf {
        self.0.join("private")
    }

    fn open(&self) -> Store {
        // Windows may release the lock of a killed process with a delay.
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match Store::open(&self.target(), &self.private()) {
                Err(Error::Busy) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                result => return result.unwrap(),
            }
        }
    }

    fn live(&self) -> &'static str {
        classify(&self.target())
    }

    fn has_copy(&self, bytes: &[u8]) -> bool {
        let name: String = digest(bytes).iter().map(|b| format!("{b:02x}")).collect();
        fs::read(self.private().join(name + ".kdbx")).is_ok_and(|copy| copy == bytes)
    }

    /// Temporary names in both directories.
    fn leftovers(&self) -> Vec<String> {
        let mut found = Vec::new();
        for (directory, marks) in [
            (self.shared(), &[".pv-"][..]),
            (self.private(), &[".tmp", "save-"][..]),
        ] {
            for entry in fs::read_dir(directory).into_iter().flatten() {
                let name = entry.unwrap().file_name().into_string().unwrap();
                if marks.iter().any(|mark| name.contains(mark)) {
                    found.push(name);
                }
            }
        }
        found.sort();
        found
    }

    fn assert_clean(&self) {
        assert_eq!(self.leftovers(), [""; 0]);
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Synthetic content that proves its own completeness.
fn content(tag: &str, length: usize) -> Vec<u8> {
    let body = format!("synthetic {tag} ").repeat(length / 16);
    [&digest(body.as_bytes())[..], body.as_bytes()].concat()
}

fn whole(bytes: &[u8]) -> bool {
    bytes
        .split_first_chunk::<32>()
        .is_some_and(|(seal, body)| digest(body) == *seal)
}

fn old() -> Vec<u8> {
    content("old", 100_000)
}

fn new() -> Vec<u8> {
    content("new", 120_000)
}

fn foreign() -> Vec<u8> {
    content("foreign", 90_000)
}

fn classify(path: &Path) -> &'static str {
    match fs::read(path) {
        Ok(bytes) if bytes == old() => "old",
        Ok(bytes) if bytes == new() => "new",
        Ok(bytes) if bytes == foreign() => "foreign",
        Ok(bytes) if whole(&bytes) => "other",
        Ok(_) => "TORN",
        Err(error) if error.kind() == ErrorKind::NotFound => "missing",
        Err(_) => "unreadable",
    }
}

/// Another program replacing the file by a rename, as most clients do.
fn foreign_rename(target: &Path) {
    let draft = target.with_file_name("foreign-draft");
    fs::write(&draft, foreign()).unwrap();
    fs::rename(draft, target).unwrap();
}

struct Running(Child, BufReader<std::process::ChildStdout>);

impl Running {
    fn new(mode: &str, scratch: &Scratch, step: usize) -> Self {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "tests::child", "--ignored", "--nocapture"])
            .env("DURABLE_CHILD", mode)
            .env("DURABLE_DIR", &scratch.0)
            .env("DURABLE_STEP", step.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let output = BufReader::new(child.stdout.take().unwrap());
        Self(child, output)
    }

    /// Wait for the next line that starts with `word`.
    fn wait(&mut self, word: &str) -> String {
        let mut line = String::new();
        while self.1.read_line(&mut line).unwrap() != 0 {
            if let Some(rest) = line.trim_end().strip_prefix(word) {
                return rest.trim().to_owned();
            }
            line.clear();
        }
        panic!("child ended before {word}");
    }

    /// SIGKILL or TerminateProcess. Returns the rest of the output.
    fn kill(mut self) -> Vec<String> {
        self.0.kill().unwrap();
        self.0.wait().unwrap();
        self.1.lines().map(Result::unwrap).collect()
    }
}

fn say(line: &str) {
    let mut output = io::stdout().lock();
    // One write per line, so that a kill never leaves half a line.
    output.write_all(format!("{line}\n").as_bytes()).unwrap();
    output.flush().unwrap();
}

/// Not a test. Other tests run it as a separate process to kill.
#[test]
#[ignore = "helper process"]
fn child() {
    let Ok(mode) = std::env::var("DURABLE_CHILD") else {
        return;
    };
    // Libtest prints the test name without a line end.
    say("");
    let scratch =
        std::mem::ManuallyDrop::new(Scratch(std::env::var_os("DURABLE_DIR").unwrap().into()));
    let last: usize = std::env::var("DURABLE_STEP").unwrap().parse().unwrap();
    let mut count = 0;
    let cut = move |step: &str| {
        count += 1;
        if count == last {
            say(&format!("AT {step}"));
            loop {
                std::thread::park();
            }
        }
    };
    match mode.as_str() {
        "plain" | "race" | "recover" => interruptions::child(&mode, &scratch, cut),
        "hold" => {
            let _store = scratch.open();
            say("HELD");
            std::thread::park_timeout(Duration::from_secs(60));
        }
        "save-loop" => interruptions::save_loop(&scratch),
        "limited" => faults::limited(&scratch),
        "accept-loop" => registry::accept_loop(&scratch),
        "accept-cut" => {
            hook(cut);
            registry::accept_once(&scratch);
        }
        #[cfg(windows)]
        "replace-loop" => replacement::windows::replace_loop(&scratch),
        _ => panic!("unknown mode"),
    }
}

/// A different pause for each round, spread evenly over `range`.
fn pause(round: usize, range: Duration) {
    std::thread::sleep(range.mul_f64((round * 7 % 40) as f64 / 40.0));
}

/// Run the rounds in four threads.
fn in_lanes(rounds: usize, action: impl Fn(usize) + Sync) {
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                loop {
                    let round = next.fetch_add(1, Ordering::Relaxed);
                    if round >= rounds {
                        break;
                    }
                    action(round);
                }
            });
        }
    });
}
