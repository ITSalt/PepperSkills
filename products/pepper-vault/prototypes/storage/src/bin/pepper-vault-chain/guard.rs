//! The guard of compat/ as a separate process. Every reading and every edit
//! of a database goes through it. Credentials and content travel on its
//! standard input and output only.
use std::ffi::OsString;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Longest wait for one request. The guard checks a file of the largest
/// allowed size well within it.
const PATIENCE: Duration = Duration::from_secs(300);

pub struct Key {
    pub password: Vec<u8>,
    /// Empty for none.
    pub keyfile: Vec<u8>,
}

/// A short code and, for a refused edit, the paths that differ.
#[derive(Debug, PartialEq)]
pub struct Refusal {
    pub code: String,
    pub lines: Vec<String>,
}

impl Refusal {
    pub fn new(code: &str) -> Self {
        Self {
            code: code.to_owned(),
            lines: Vec::new(),
        }
    }
}

/// Lines without values, and the value or the new file. See guard.py.
pub type Reply = Result<(Vec<String>, Vec<u8>), Refusal>;

pub trait Guard {
    fn open(&self, key: &Key, file: &[u8]) -> Reply;
    fn read(&self, key: &Key, file: &[u8], entry: &[u8; 16], field: &str) -> Reply;
    fn edit(&self, key: &Key, file: &[u8], script: &[u8]) -> Reply;
    fn compare(&self, key: &Key, first: &[u8], second: &[u8]) -> Reply;
}

pub struct Process {
    python: OsString,
    script: PathBuf,
    probe: PathBuf,
}

impl Process {
    /// The guard and the codec probe lie next to this program unless the
    /// environment names them.
    pub fn locate() -> Result<Self, Refusal> {
        let home = std::env::current_exe()
            .ok()
            .and_then(|path| Some(path.parent()?.to_owned()))
            .ok_or(Refusal::new("guard-missing"))?;
        let named =
            |name: &str, default: PathBuf| std::env::var_os(name).map_or(default, Into::into);
        let probe = format!("pepper-vault-storage{}", std::env::consts::EXE_SUFFIX);
        let guard = Self {
            python: std::env::var_os("PYTHON")
                .unwrap_or_else(|| if cfg!(windows) { "python" } else { "python3" }.into()),
            script: named("PEPPER_VAULT_GUARD", home.join("compat").join("guard.py")),
            probe: named("KDBX_PROBE", home.join(probe)),
        };
        if !guard.script.is_file() || !guard.probe.is_file() {
            return Err(Refusal::new("guard-missing"));
        }
        Ok(guard)
    }

    fn call(&self, operation: &str, parts: &[&[u8]], tail: &[u8]) -> Reply {
        let mut frame = Vec::new();
        for part in parts {
            frame.extend(
                u32::try_from(part.len())
                    .map_err(|_| Refusal::new("limit"))?
                    .to_le_bytes(),
            );
            frame.extend(*part);
        }
        frame.extend(tail);
        let failed = |_| Refusal::new("guard-failed");
        let mut child = Command::new(&self.python)
            .arg("-B")
            .arg(&self.script)
            .arg(operation)
            .env("KDBX_PROBE", &self.probe)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            // Nothing that the guard prints besides its reply is kept.
            .stderr(Stdio::null())
            .spawn()
            .map_err(failed)?;
        let (mut input, mut output) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
        let writer = std::thread::spawn(move || input.write_all(&frame));
        let reader = std::thread::spawn(move || {
            let mut reply = Vec::new();
            output.read_to_end(&mut reply).map(|_| reply)
        });
        let deadline = Instant::now() + PATIENCE;
        let status = loop {
            match child.try_wait().map_err(failed)? {
                Some(status) => break status,
                None if Instant::now() > deadline => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(Refusal::new("guard-timeout"));
                }
                None => std::thread::sleep(Duration::from_millis(5)),
            }
        };
        let _ = writer.join();
        let reply = reader
            .join()
            .map_err(|_| Refusal::new("guard-failed"))?
            .map_err(failed)?;
        if !status.success() {
            return Err(Refusal::new("guard-failed"));
        }
        parse(&reply).ok_or(Refusal::new("guard-reply"))?
    }
}

/// Two sized components and nothing after them.
fn parse(reply: &[u8]) -> Option<Reply> {
    let take = |bytes: &mut &[u8]| {
        let (length, rest) = bytes.split_first_chunk::<4>()?;
        let (part, rest) = rest.split_at_checked(u32::from_le_bytes(*length) as usize)?;
        *bytes = rest;
        Some(part.to_vec())
    };
    let mut rest = reply;
    let (head, payload) = (take(&mut rest)?, take(&mut rest)?);
    if !rest.is_empty() {
        return None;
    }
    let mut lines: Vec<String> = String::from_utf8(head)
        .ok()?
        .lines()
        .map(str::to_owned)
        .collect();
    // No line at all is a comparison without differences.
    let refusal = lines
        .first()
        .and_then(|line| line.strip_prefix("error "))
        .map(str::to_owned);
    Some(match refusal {
        Some(code) => {
            lines.remove(0);
            Err(Refusal { code, lines })
        }
        None => Ok((lines, payload)),
    })
}

impl Guard for Process {
    fn open(&self, key: &Key, file: &[u8]) -> Reply {
        self.call("open", &[&key.password, &key.keyfile], file)
    }

    fn read(&self, key: &Key, file: &[u8], entry: &[u8; 16], field: &str) -> Reply {
        let parts: [&[u8]; 4] = [&key.password, &key.keyfile, entry, field.as_bytes()];
        self.call("read", &parts, file)
    }

    fn edit(&self, key: &Key, file: &[u8], script: &[u8]) -> Reply {
        self.call("edit", &[&key.password, &key.keyfile, script], file)
    }

    fn compare(&self, key: &Key, first: &[u8], second: &[u8]) -> Reply {
        let parts: [&[u8]; 6] = [
            &key.password,
            &key.keyfile,
            first,
            &key.password,
            &key.keyfile,
            second,
        ];
        self.call("compare", &parts, &[])
    }
}
