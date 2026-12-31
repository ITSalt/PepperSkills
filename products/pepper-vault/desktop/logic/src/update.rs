//! The update of the program itself: ask whether there is a newer version, load
//! it, check it and put it in the place of this one. See ../../README.md.
//!
//! Nothing here opens a database. A request tells nothing about the owner, the
//! databases or this version. What comes from the network counts only after the
//! signature, and the number of the version is under the signature too.
mod manifest;
mod program;

#[cfg(any(test, feature = "signing"))]
pub use manifest::signing;
pub use manifest::{File, Manifest, Notes, Rejected, SYSTEM, Version, bytes};
pub use program::Program;
use program::{Attempt, Made};

use crate::desk::{Desk, Host, Moment};
use crate::engine::Engine;
use crate::failure::{Code, Failure, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, MutexGuard, TryLockError};

const DAY: i64 = 24 * 60 * 60;
/// The answers about versions are short.
const SHORT: u64 = 1 << 20;
const TAGS: &str = "https://api.github.com/repos/ITSalt/PepperSkills/git/matching-refs/tags/";
const FILES: &str = "https://github.com/ITSalt/PepperSkills/releases/download/";
const TAG: &str = "pepper-vault-v";

/// Where new versions come from and whose signature counts. Both are part of the
/// build: nothing on the computer changes them.
#[derive(Clone, Debug)]
pub struct Source {
    key: [u8; 32],
    tags: String,
    files: String,
    protocol: &'static str,
}

impl Source {
    /// The releases of the project. `None` without a proper key: such a build
    /// asks nobody and cannot update itself.
    pub fn new(key: Option<&str>) -> Option<Self> {
        Some(Self {
            key: manifest::bytes(key?.trim())?,
            tags: format!("{TAGS}{TAG}"),
            files: FILES.into(),
            protocol: "=https",
        })
    }

    /// A server on this computer, for a trial.
    pub fn local(key: &str, port: u16) -> Option<Self> {
        let site = format!("http://127.0.0.1:{port}");
        Some(Self {
            tags: format!("{site}/tags"),
            files: format!("{site}/download/"),
            protocol: "=http",
            ..Self::new(Some(key))?
        })
    }

    /// The program of the system for that: it brings the certificates and the
    /// protocols, and no code for them is in the process with the secrets.
    /// `-q` leaves out the settings of the user.
    fn ask(&self, url: &str, limit: u64) -> Command {
        #[cfg(windows)]
        let curl = {
            let system = std::env::var_os("SystemRoot").unwrap_or("C:\\Windows".into());
            PathBuf::from(system).join("System32\\curl.exe")
        };
        #[cfg(not(windows))]
        let curl = "/usr/bin/curl";
        let mut command = Command::new(curl);
        #[cfg(windows)]
        {
            // No window of its own.
            std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_0000);
            // Without an answer about revoked certificates it goes on.
            command.args(["-q", "--ssl-revoke-best-effort"]);
        }
        #[cfg(not(windows))]
        command.arg("-q");
        command
            .args(["--silent", "--show-error", "--fail", "--location"])
            .args(["--proto", self.protocol, "--proto-redir", self.protocol])
            .args(["--user-agent", "pepper-vault", "--connect-timeout", "20"])
            .args(["--speed-limit", "500", "--speed-time", "60"])
            .args(["--max-filesize", &limit.to_string()])
            .stdin(Stdio::null())
            .arg(url);
        command
    }

    fn short(&self, url: &str) -> Result<Vec<u8>> {
        let mut command = self.ask(url, SHORT);
        let answer = command.args(["--max-time", "60"]).output();
        let answer = answer.map_err(|error| Failure::new(Code::UpdateUnreachable, error))?;
        match answer.status.success() {
            true => Ok(answer.stdout),
            false => Err(unreachable(&answer.stderr)),
        }
    }

    /// The newest version, if it is newer than `own`.
    fn newer(&self, own: Version) -> Result<Option<Manifest>> {
        #[derive(Deserialize)]
        struct Tag {
            #[serde(rename = "ref")]
            name: String,
        }
        let odd = |error| Failure::new(Code::UpdateUnreachable, error);
        let tags: Vec<Tag> = serde_json::from_slice(&self.short(&self.tags)?).map_err(odd)?;
        let versions = tags.iter().filter_map(|tag| {
            let version = tag.name.strip_prefix("refs/tags/")?.strip_prefix(TAG)?;
            Version::parse(version)
        });
        let Some(newest) = versions.max().filter(|newest| *newest > own) else {
            return Ok(None);
        };
        let signed = self.short(&format!("{}{TAG}{newest}/update.json", self.files))?;
        let found = Manifest::check(&signed, &self.key)
            .map_err(|rejected| Failure::new(Code::UpdateRejected, rejected))?;
        // The name of a release is not signed, this number is.
        if found.version <= own {
            return Err(Failure::new(Code::UpdateOld, found.version));
        }
        Ok(Some(found))
    }

    /// The program of this version, checked. Nothing of it was started. `to` is
    /// also after a failure told what of the download is in its file.
    fn load(&self, new: &Manifest, to: &mut Download) -> Result<()> {
        let file = new.file().ok_or(Code::UpdateRejected)?;
        let url = format!("{}{TAG}{}/{}", self.files, new.version, file.name);
        let mut command = self.ask(&url, file.size);
        let disk = |error| Failure::new(Code::UpdatePlace, error);
        // What it says of a failure is short enough to wait until the end.
        let started = command
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn();
        let mut started = started.map_err(|error| Failure::new(Code::UpdateUnreachable, error))?;
        let copied = match started.stdout.take() {
            // One more than there may be tells that it is too large.
            Some(from) => io::copy(&mut from.take(file.size + 1), to),
            None => Err(io::ErrorKind::BrokenPipe.into()),
        };
        let whole = matches!(copied, Ok(size) if size <= file.size);
        if !whole {
            let _ = started.kill();
        }
        let answer = started.wait_with_output();
        if copied.map_err(disk)? > file.size {
            return Err(Code::UpdateDamaged.into());
        }
        let answer = answer.map_err(|error| Failure::new(Code::UpdateUnreachable, error))?;
        if !answer.status.success() {
            // 63 and not the network: it is larger than the signed size.
            return Err(match answer.status.code() {
                Some(63) => Code::UpdateDamaged.into(),
                _ => unreachable(&answer.stderr),
            });
        }
        to.open.sync_all().map_err(disk)?;
        let bytes = fs::read(&to.path).map_err(disk)?;
        file.is(&bytes)
            .then_some(())
            .ok_or(Code::UpdateDamaged.into())
    }
}

/// The file of a download, and what the download itself has written to it. Only
/// this tells its part from what somebody else has saved there.
struct Download {
    open: fs::File,
    path: PathBuf,
    written: Vec<u8>,
}

impl Write for Download {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let size = self.open.write(bytes)?;
        self.written.extend_from_slice(&bytes[..size]);
        Ok(size)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.open.flush()
    }
}

fn unreachable(said: &[u8]) -> Failure {
    Failure::new(
        Code::UpdateUnreachable,
        String::from_utf8_lossy(said).trim(),
    )
}

/// What is kept between two starts.
#[derive(Debug, Serialize, Deserialize)]
struct Habit {
    automatic: bool,
    /// When this program has asked last, in Unix seconds.
    asked: Option<i64>,
    /// The folder of an update that is not over. This program has made it.
    #[serde(default)]
    attempt: Option<PathBuf>,
    /// What this update has put in there. Nothing else is ever removed.
    #[serde(default)]
    made: Vec<Made>,
}

impl Habit {
    fn load(file: &Path) -> Self {
        let kept = fs::read(file).ok();
        let kept = kept.and_then(|bytes| serde_json::from_slice(&bytes).ok());
        kept.unwrap_or(Self {
            automatic: true,
            asked: None,
            attempt: None,
            made: Vec::new(),
        })
    }

    fn save(&self, file: &Path) -> std::io::Result<()> {
        let new = file.with_extension("json.new");
        let mut open = fs::File::create(&new)?;
        open.write_all(&serde_json::to_vec(self)?)?;
        open.sync_all()?;
        drop(open);
        fs::rename(new, file)
    }

    /// A clock that was set back counts as another day.
    fn due(&self, now: i64) -> bool {
        self.automatic
            && !self
                .asked
                .is_some_and(|asked| (asked..asked + DAY).contains(&now))
    }
}

#[derive(Clone, Debug)]
enum Stage {
    Nothing,
    Found(Manifest),
    Loading(Manifest, Attempt),
    /// Loaded and checked.
    Ready(Manifest, Attempt),
    /// The next start is the new version.
    Installed(Manifest),
}

#[derive(Deserialize)]
#[serde(tag = "op")]
enum Request {
    #[serde(rename = "update_state")]
    State,
    /// `manual`: the owner asks. Otherwise once a day, and only if that is on.
    #[serde(rename = "update_check")]
    Check { manual: bool },
    #[serde(rename = "update_automatic")]
    Automatic { on: bool },
    #[serde(rename = "update_load")]
    Load,
    /// `drops`: the owner knows that what is not saved goes.
    #[serde(rename = "update_install")]
    Install { drops: bool },
}

type Restart = Box<dyn Fn(&Program) -> std::io::Result<()> + Send + Sync>;

pub struct Updates {
    own: Version,
    source: Option<Source>,
    /// What to replace, or why that cannot be done here.
    program: Result<Program>,
    file: PathBuf,
    restart: Restart,
    habit: Mutex<Habit>,
    stage: Mutex<Stage>,
    /// Whoever asks, loads or replaces.
    works: Mutex<()>,
}

fn held<T>(lock: &Mutex<T>) -> MutexGuard<'_, T> {
    lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// A request for the update and not for the database.
pub fn concerns(request: &Value) -> bool {
    let name = request["op"].as_str();
    name.is_some_and(|name| name.starts_with("update_"))
}

impl Updates {
    /// `directory` is that of the desk. `restart` opens the new version.
    pub fn new(
        own: &str,
        source: Option<Source>,
        program: Result<Program>,
        directory: &Path,
        restart: impl Fn(&Program) -> std::io::Result<()> + Send + Sync + 'static,
    ) -> Self {
        let file = directory.join("updates.json");
        Self {
            // A build without a proper number updates to any that has one.
            own: Version::parse(own).unwrap_or_default(),
            source,
            program,
            habit: Mutex::new(Habit::load(&file)),
            file,
            restart: Box::new(restart),
            stage: Mutex::new(Stage::Nothing),
            works: Mutex::default(),
        }
    }

    /// Remove what the last update has left. The former version can still be
    /// about to end, so this can take seconds.
    pub fn clean(&self) {
        if self.source.is_some() {
            let _works = held(&self.works);
            self.tidy(40);
        }
    }

    /// Only what is noted, and only at the place of this program. What cannot be
    /// removed now stays noted.
    fn tidy(&self, tries: usize) {
        let (folder, made) = {
            let habit = held(&self.habit);
            (habit.attempt.clone(), habit.made.clone())
        };
        let program = self.program.as_ref().ok();
        let attempt = folder.and_then(|folder| program?.noted(&folder));
        if attempt.is_some_and(|attempt| attempt.clean(&made, tries)) {
            let _ = self.note(None);
        }
    }

    fn note(&self, attempt: Option<&Attempt>) -> Result<()> {
        let mut habit = held(&self.habit);
        habit.attempt = attempt.map(|attempt| attempt.folder().to_owned());
        habit.made.clear();
        let kept = habit.save(&self.file);
        kept.map_err(|error| Failure::new(Code::Disk, error))
    }

    /// Note this before it lies in the folder, or right after it was made there.
    /// What a crash in between leaves is not ours for certain, and stays.
    fn record(&self, made: Vec<Made>) -> Result<()> {
        let mut habit = held(&self.habit);
        habit.made.extend(made);
        let kept = habit.save(&self.file);
        kept.map_err(|error| Failure::new(Code::Disk, error))
    }

    /// Answer a request of the page as the desk does.
    pub fn call<E: Engine, H: Host>(
        &self,
        request: Value,
        desk: &Desk<E, H>,
        now: Moment,
    ) -> Value {
        let answer = match serde_json::from_value(request) {
            Ok(request) => self.answer(request, desk, now),
            Err(_) => Err(Failure::new(Code::Internal, "unknown request")),
        };
        match answer {
            Ok(()) => json!({ "ok": self.state() }),
            Err(failure) => json!({ "failure": failure }),
        }
    }

    fn answer<E: Engine, H: Host>(
        &self,
        request: Request,
        desk: &Desk<E, H>,
        now: Moment,
    ) -> Result<()> {
        match request {
            Request::State => Ok(()),
            Request::Automatic { on } => {
                let mut habit = held(&self.habit);
                habit.automatic = on;
                habit
                    .save(&self.file)
                    .map_err(|error| Failure::new(Code::Disk, error))
            }
            Request::Check { manual } => self.check(manual, now.unix()),
            Request::Load => self.load(),
            Request::Install { drops } => self.install(desk, drops),
        }
    }

    fn state(&self) -> Value {
        let stage = held(&self.stage).clone();
        let (name, new) = match &stage {
            Stage::Nothing => ("nothing", None),
            Stage::Found(new) => ("found", Some(new)),
            Stage::Loading(new, _) => ("loading", Some(new)),
            Stage::Ready(new, _) => ("ready", Some(new)),
            Stage::Installed(new) => ("installed", Some(new)),
        };
        let mut state = json!({
            "version": self.own.to_string(),
            "updates": self.source.is_some(),
            "automatic": held(&self.habit).automatic,
            "stage": name,
        });
        if let Some(new) = new {
            state["new"] = json!({ "version": new.version.to_string(), "notes": new.notes });
        }
        if let Stage::Loading(new, attempt) = &stage
            && let Some(file) = new.file()
        {
            let loaded = fs::metadata(attempt.download()).map_or(0, |file| file.len());
            state["percent"] = json!((loaded.min(file.size) * 100) / file.size.max(1));
        }
        state
    }

    fn work(&self) -> Result<MutexGuard<'_, ()>> {
        match self.works.try_lock() {
            Ok(works) => Ok(works),
            Err(TryLockError::Poisoned(poisoned)) => Ok(poisoned.into_inner()),
            Err(TryLockError::WouldBlock) => Err(Code::UpdateBusy.into()),
        }
    }

    fn source(&self) -> Result<&Source> {
        self.source.as_ref().ok_or(Code::UpdateNone.into())
    }

    fn check(&self, manual: bool, now: i64) -> Result<()> {
        if !manual && (self.source.is_none() || !held(&self.habit).due(now)) {
            return Ok(());
        }
        let source = self.source()?;
        let _works = match manual {
            true => self.work()?,
            // It can meet the removal of the former version.
            false => held(&self.works),
        };
        // What is loaded already does not get lost by asking again.
        if !matches!(*held(&self.stage), Stage::Nothing | Stage::Found(_)) {
            return Ok(());
        }
        {
            // Before the request: one that fails counts as well.
            let mut habit = held(&self.habit);
            habit.asked = Some(now);
            let kept = habit.save(&self.file);
            // Otherwise each start would ask.
            if !manual && kept.is_err() {
                return Ok(());
            }
        }
        let found = match source.newer(self.own) {
            Ok(found) => found,
            // Nobody has asked, and everything works as before.
            Err(failure) if !manual && failure.code == Code::UpdateUnreachable => return Ok(()),
            Err(failure) => return Err(failure),
        };
        *held(&self.stage) = found.map_or(Stage::Nothing, Stage::Found);
        Ok(())
    }

    fn load(&self) -> Result<()> {
        let source = self.source()?;
        let _works = self.work()?;
        let new = match &*held(&self.stage) {
            Stage::Found(new) => new.clone(),
            Stage::Ready(..) => return Ok(()),
            _ => return Err(Code::Internal.into()),
        };
        let program = self.program.clone()?;
        self.tidy(1);
        let attempt = program.begin()?;
        if let Err(failure) = self.note(Some(&attempt)) {
            attempt.clean(&[], 1);
            return Err(failure);
        }
        *held(&self.stage) = Stage::Loading(new.clone(), attempt.clone());
        let loaded = self.fetch(source, &new, &attempt);
        *held(&self.stage) = match &loaded {
            Ok(()) => Stage::Ready(new, attempt),
            Err(_) => {
                self.tidy(1);
                Stage::Found(new)
            }
        };
        loaded
    }

    fn fetch(&self, source: &Source, new: &Manifest, attempt: &Attempt) -> Result<()> {
        let file = new.file().ok_or(Code::UpdateRejected)?;
        self.record(vec![Attempt::whole(&file.sha256)])?;
        let disk = |error| Failure::new(Code::UpdatePlace, error);
        let mut to = Download {
            open: attempt.create().map_err(disk)?,
            path: attempt.download(),
            written: Vec::new(),
        };
        if let Err(failure) = source.load(new, &mut to) {
            if let Ok(Some(part)) = attempt.part(&to.open, &to.written) {
                let _ = self.record(vec![part]);
            }
            return Err(failure);
        }
        drop(to);
        attempt.unpack(|made| self.record(made))
    }

    /// The database is closed first and stays closed. If the replacement fails or
    /// the new version does not open, this version goes on in its place.
    fn install<E: Engine, H: Host>(&self, desk: &Desk<E, H>, drops: bool) -> Result<()> {
        let _works = self.work()?;
        let (new, attempt) = match &*held(&self.stage) {
            Stage::Ready(new, attempt) => (new.clone(), attempt.clone()),
            _ => return Err(Code::Internal.into()),
        };
        let program = self.program.clone()?;
        self.record(attempt.former()?)?;
        let retired = desk.retire(drops)?;
        let done = attempt.replace().and_then(|()| {
            (self.restart)(&program).map_err(|error| attempt.back(Code::UpdateRestart, error))
        });
        if let Err(failure) = done {
            match failure.code {
                // The only former version is in there: nothing may remove it.
                Code::UpdateStranded => drop(self.note(None)),
                _ => self.tidy(1),
            }
            *held(&self.stage) = Stage::Found(new);
            return Err(failure);
        }
        *held(&self.stage) = Stage::Installed(new);
        retired.for_good();
        Ok(())
    }
}

#[cfg(test)]
mod tests;
