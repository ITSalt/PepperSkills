//! The state of the window and the requests of the page.
use crate::Engine;
use crate::choosing::Choosing;
use crate::clip::{Clip, Clipboard};
use crate::dates::Dates;
use crate::failure::{Code, Failure, Result, Saved, choosable};
use crate::generator::{Recipe, generate};
use crate::importing::{self, Correction, Importing, Kinds, Letters, Reply, Trying};
use crate::pending::Pending;
use crate::settings::{Language, Settings};
use pepper_vault_codec::{
    Change, Difference, Edit, EntryInfo, FieldInfo, GroupInfo, Key, Outline, Place as Changed,
    ReadOnly, Reason, Secret, Uuid,
};
use pepper_vault_store::{
    Accepted, Backup, Block, Choice, Comparison, Decision, Digest, Disk, Error, Opened, Place,
    Side, Vault,
};
use serde::{Deserialize, Deserializer};
use serde_json::{Value, json};
use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const IDLE_SECONDS: u64 = 5 * 60;
pub const CLIPBOARD_SECONDS: u64 = 30;
const SHORTEST_PHRASE: usize = 8;
/// More rows than this do not help the owner to find an entry.
const ROWS: usize = 500;
/// The fields that this version can change.
const EDITABLE: [&str; 5] = ["Title", "UserName", "Password", "URL", "Notes"];

/// A time on two clocks. One stands still while the computer sleeps, and the
/// other can be set back. Whichever says that the time is over counts.
#[derive(Clone, Copy, Debug)]
pub struct Moment {
    running: Duration,
    wall: Duration,
}

impl Moment {
    pub fn new(running: Duration, wall: Duration) -> Self {
        Self { running, wall }
    }

    pub fn now(start: Instant) -> Self {
        let wall = SystemTime::now().duration_since(UNIX_EPOCH);
        Self::new(start.elapsed(), wall.unwrap_or_default())
    }

    pub fn after(self, seconds: u64) -> Self {
        let more = Duration::from_secs(seconds);
        Self::new(self.running + more, self.wall + more)
    }

    pub fn reached(self, until: Self) -> bool {
        self.running >= until.running || self.wall >= until.wall
    }

    pub(crate) fn unix(self) -> i64 {
        i64::try_from(self.wall.as_secs()).unwrap_or(i64::MAX)
    }
}

/// What a dialog asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pick {
    /// A place for a new database.
    New,
    Database,
    /// A file with old passwords, of any name. It is only read.
    Import,
    /// A program for an action of an agent.
    Program,
    /// The folder for backups.
    Backups,
    /// A backup to check.
    Backup,
}

/// What the application needs from the system.
pub trait Host: Clipboard {
    /// The dialog of the system. `None` if the owner cancelled.
    fn pick(&self, what: Pick, language: Language) -> Option<PathBuf>;
}

/// A value from the page. It takes over the buffer that the JSON parser made.
struct Entered(Secret);

impl<'de> Deserialize<'de> for Entered {
    fn deserialize<D: Deserializer<'de>>(from: D) -> std::result::Result<Self, D::Error> {
        String::deserialize(from).map(|text| Self(text.into()))
    }
}

#[derive(Deserialize)]
struct FieldChange {
    name: String,
    value: Entered,
    /// The field was protected when the owner began to edit it. It stays so,
    /// also if the version that was chosen since has no protection for it.
    #[serde(default)]
    protected: bool,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum Request {
    /// Does not count as activity.
    State,
    Touch,
    Language {
        language: Language,
    },
    Pick {
        new: bool,
    },
    Recent {
        index: usize,
    },
    Forget {
        index: usize,
    },
    Back,
    /// `locks` is what the page last heard of `Desk::locks`.
    Create {
        phrase: Entered,
        locks: u64,
    },
    Unlock {
        phrase: Entered,
        locks: u64,
    },
    Lock,
    List {
        group: Option<String>,
        query: String,
    },
    Entry {
        id: String,
    },
    Reveal {
        id: String,
        field: String,
    },
    Copy {
        id: String,
        field: String,
    },
    /// A part of a value that the page shows, or one that is not saved yet.
    CopyShown {
        text: Entered,
    },
    Generate(Recipe),
    Add {
        group: String,
        title: Entered,
        username: Entered,
        password: Entered,
        url: Entered,
        notes: Entered,
    },
    Change {
        id: String,
        fields: Vec<FieldChange>,
    },
    /// Add a setting for a server to an entry, or replace its value.
    SetSetting {
        id: String,
        name: String,
        value: Entered,
    },
    RemoveSetting {
        id: String,
        name: String,
    },
    Remove {
        id: String,
    },
    /// Into another group, out of the recycle bin too.
    Move {
        id: String,
        group: String,
    },
    /// Out of the recycle bin and for good.
    Purge {
        id: String,
    },
    AddGroup {
        parent: String,
        name: Entered,
    },
    RenameGroup {
        group: String,
        name: Entered,
    },
    Versions,
    /// Take one of the versions whole. `drops`: the owner knows that
    /// attachments of the other one are not in it.
    Decide {
        version: String,
        #[serde(default)]
        drops: bool,
        locks: u64,
    },
    /// A value of one of the two versions that are compared.
    ChoiceReveal {
        side: usize,
        id: String,
        field: String,
    },
    /// What would come of these answers. Nothing is written.
    ChoicePlan {
        foundation: usize,
        answers: Vec<Option<usize>>,
    },
    /// Write what this plan has shown. `drops` are the attachments that the
    /// owner agrees to leave out.
    ChoiceWrite {
        plan: u64,
        drops: Vec<usize>,
        locks: u64,
    },
    /// The versions that are kept of an open database.
    History,
    /// How one of them differs from the current one.
    Compare {
        version: String,
    },
    /// Make it the current one.
    Restore {
        version: String,
    },
    /// The phrase of the version that `Versions` asks for.
    OtherPhrase {
        phrase: Entered,
    },
    /// Not now: the version stays, and the next opening asks for its phrase again.
    PhraseLater,
    /// Choose the folder for backups. `null` if the owner cancelled.
    BackupPick,
    /// Write a backup into that folder.
    BackUp,
    /// Choose a backup to check. `null` if the owner cancelled.
    CheckPick,
    /// Open it with this phrase and compare it with the database.
    CheckBackup {
        phrase: Entered,
    },
    ChangePhrase {
        former: Entered,
        phrase: Entered,
    },
    /// The owner knows that the database has another phrase now, and wants it so.
    PhraseRight,
    /// Choose a file with old passwords. `null` if the owner cancelled.
    ImportPick,
    ImportRead {
        kind: Kinds,
        letters: Letters,
    },
    ImportLook,
    ImportReply(Reply),
    /// What this answer would do. Nothing is decided.
    ImportPreview(Trying),
    ImportCorrect(Correction),
    ImportUndo,
    /// Lines as they are written, or the value of the field of this name.
    ImportReveal {
        lines: Vec<usize>,
        name: Option<String>,
    },
    ImportSave,
    ImportCancel,
}

struct Open<E: Engine> {
    vault: Vault<E>,
    key: Key,
    accepted: Accepted,
    snapshot: E::Snapshot,
    outline: Outline,
    /// The file that is being imported. It goes with the session.
    importing: Option<Importing>,
    /// The other phrase of a change that did not simply succeed. The file can
    /// still turn out to have it.
    spare: Option<Key>,
    /// The last backup. The outer `None` means that nobody can tell.
    backup: Option<Option<Backup>>,
    /// The backup that the owner has chosen to check.
    checking: Option<PathBuf>,
    /// A decision has put the database under another phrase, probably back
    /// under the former one, and the owner has not said yet that this is right.
    returned: bool,
}

/// The file is not the version that this computer accepted last. Nothing is
/// shown or saved until the owner has chosen.
struct Blocked<E: Engine> {
    vault: Vault<E>,
    keys: Keys,
    /// The version whose phrase the owner is asked for.
    asked: Option<Asked>,
    /// Those that the owner has put off until the next opening.
    later: Vec<Digest>,
    /// The first key is from a change of the phrase that was not finished here.
    changing: bool,
    /// What the owner was shown. The decision counts for exactly this.
    seen: Option<Seen>,
    /// The two versions that are compared by their fields.
    choosing: Option<Choosing<E>>,
    /// It waits for the choice.
    importing: Option<Importing>,
}

impl<E: Engine> Blocked<E> {
    fn new(vault: Vault<E>, key: Key) -> Self {
        Self {
            vault,
            keys: Keys::new(key),
            asked: None,
            later: Vec::new(),
            changing: false,
            seen: None,
            choosing: None,
            importing: None,
        }
    }
}

struct Seen {
    file: Disk,
    accepted: Option<Digest>,
    conflicts: Vec<pepper_vault_store::Conflict>,
    new_registry: bool,
    choices: Vec<Digest>,
}

enum Session<E: Engine> {
    Start,
    /// A file is chosen: a new one, or an existing one that is locked.
    Chosen {
        file: PathBuf,
        new: bool,
    },
    Open {
        file: PathBuf,
        /// What the actions of agents call this database: its full path.
        base: String,
        /// Each opening has a number of its own.
        opening: u64,
        open: Box<Open<E>>,
    },
    Blocked {
        file: PathBuf,
        blocked: Box<Blocked<E>>,
    },
}

struct Inner<E: Engine> {
    settings: Settings,
    session: Session<E>,
    idle_from: Moment,
}

pub struct Desk<E: Engine, H> {
    engine: E,
    host: H,
    directory: PathBuf,
    salt: [u8; 32],
    inner: Mutex<Inner<E>>,
    clip: Mutex<Clip>,
    /// Opening, saving or comparing takes seconds: every other request is
    /// refused meanwhile, and the window does not close.
    working: AtomicBool,
    /// A dialog over an open database is there. That is no work: the database locks
    /// meanwhile as at any other time.
    choosing: AtomicBool,
    /// The system wants the database locked. If a request works, that comes
    /// right after it.
    due: AtomicBool,
    /// How often the system has wanted that. A request that opens a database
    /// can be on its way at that moment: by this number it is known.
    locks: AtomicU64,
    openings: AtomicU64,
}

/// A request that takes long. Other requests are refused while it lives.
struct Work<'a>(&'a AtomicBool);

impl Drop for Work<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// The database is closed, and no request opens one while this lives.
pub(crate) struct Retired<'a>(Work<'a>);

impl Retired<'_> {
    /// The program is about to end.
    pub fn for_good(self) {
        std::mem::forget(self.0);
    }
}

pub(crate) fn hex(id: Uuid) -> String {
    id.0.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub(crate) fn uuid(text: &str) -> Result<Uuid> {
    let mut id = [0; 16];
    if text.len() != 32 || !text.bytes().all(|digit| digit.is_ascii_hexdigit()) {
        return Err(Code::Internal.into());
    }
    for (index, byte) in id.iter_mut().enumerate() {
        let digits = &text[2 * index..][..2];
        *byte = u8::from_str_radix(digits, 16).map_err(|_| Code::Internal)?;
    }
    Ok(Uuid(id))
}

/// A phrase alone: this program has no key files.
fn phrased(phrase: Secret) -> Key {
    Key {
        passphrase: phrase,
        key_file: None,
    }
}

fn long_enough(phrase: &Secret) -> Result<()> {
    match text(phrase)?.chars().count() < SHORTEST_PHRASE {
        true => Err(Code::ShortPhrase.into()),
        false => Ok(()),
    }
}

fn text(secret: &Secret) -> Result<&str> {
    std::str::from_utf8(secret.expose()).map_err(|_| Failure::new(Code::Damaged, "not UTF-8"))
}

fn shown(secret: &Secret) -> String {
    String::from_utf8_lossy(secret.expose()).into_owned()
}

/// The page gets such a value only after Show. A password is one whatever flag
/// another program gave its field. The flag in the file stays as it is.
fn secret(field: &FieldInfo) -> bool {
    field.protected || field.name == "Password"
}

pub(crate) fn random() -> Result<Uuid> {
    let mut id = [0; 16];
    getrandom::fill(&mut id).map_err(|error| Failure::new(Code::Internal, error))?;
    Ok(Uuid(id))
}

pub(crate) fn name(file: &Path) -> String {
    let name = file.file_stem().unwrap_or_default();
    name.to_string_lossy().into_owned()
}

fn cause(cause: ReadOnly) -> &'static str {
    match cause {
        ReadOnly::PublicData => "public_data",
        ReadOnly::UnknownContent => "unknown_content",
        ReadOnly::Profile => "profile",
        ReadOnly::Loss => "loss",
    }
}

/// The store takes every file whose name begins like that of the database
/// for a conflict copy. A new file must not become one, nor find one.
fn similar(file: &Path) -> std::io::Result<Option<String>> {
    let lower = |path: &Path| path.to_string_lossy().to_lowercase();
    let (own, stem) = (
        lower(Path::new(file.file_name().unwrap_or_default())),
        lower(Path::new(file.file_stem().unwrap_or_default())),
    );
    for entry in fs::read_dir(file.parent().unwrap_or(file))? {
        let path = PathBuf::from(entry?.file_name());
        let other = lower(&path);
        if other == own || !other.ends_with(".kdbx") {
            continue;
        }
        let other_stem = lower(Path::new(path.file_stem().unwrap_or_default()));
        if other_stem.starts_with(&stem) || stem.starts_with(&other_stem) {
            return Ok(Some(path.to_string_lossy().into_owned()));
        }
    }
    Ok(None)
}

fn write_new(file: &Path, bytes: &[u8]) -> Result<()> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut new = options.open(file).map_err(|error| match error.kind() {
        ErrorKind::AlreadyExists => Failure::new(Code::Exists, error),
        ErrorKind::NotFound => Failure::new(Code::FolderMissing, error),
        _ => Failure::new(Code::Disk, error),
    })?;
    let written = new.write_all(bytes).and_then(|()| new.sync_all());
    drop(new);
    written.map_err(|error| {
        // It was not there before this call.
        let _ = fs::remove_file(file);
        Failure::new(Code::Disk, error)
    })
}

impl<E: Engine> Open<E> {
    fn new(engine: &E, mut vault: Vault<E>, key: Key, opened: Opened<E::Snapshot>) -> Result<Self> {
        Ok(Self {
            backup: vault.status().backup.ok(),
            outline: engine.outline(&opened.snapshot)?,
            vault,
            key,
            accepted: opened.accepted,
            snapshot: opened.snapshot,
            importing: None,
            spare: None,
            checking: None,
            returned: false,
        })
    }

    fn entry(&self, id: &str) -> Result<&EntryInfo> {
        let id = uuid(id)?;
        let entry = self.outline.entries.iter().find(|entry| entry.id == id);
        entry.ok_or_else(|| Code::NotFound.into())
    }

    fn group(&self, id: Uuid) -> Result<&GroupInfo> {
        let group = self.outline.groups.iter().find(|group| group.id == id);
        group.ok_or_else(|| Code::NotFound.into())
    }

    /// A group that takes entries and groups. One in the recycle bin does not:
    /// what is put there counts as deleted.
    fn taking(&self, id: &str) -> Result<Uuid> {
        let id = uuid(id)?;
        let mut next = Some(id);
        while let Some(at) = next {
            let group = self.group(at)?;
            if group.bin {
                return Err(Code::InvalidEdit.into());
            }
            next = group.parent;
        }
        Ok(id)
    }
}

impl<E: Engine, H: Host> Desk<E, H> {
    /// `directory` holds the settings and the state of each database. It
    /// belongs to this application alone.
    pub fn new(engine: E, host: H, directory: PathBuf, now: Moment) -> std::io::Result<Self> {
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder.create(&directory)?;
        let mut salt = [0; 32];
        getrandom::fill(&mut salt).map_err(std::io::Error::other)?;
        Ok(Self {
            engine,
            host,
            inner: Mutex::new(Inner {
                settings: Settings::load(&directory),
                session: Session::Start,
                idle_from: now,
            }),
            directory,
            salt,
            clip: Mutex::default(),
            working: AtomicBool::new(false),
            choosing: AtomicBool::new(false),
            due: AtomicBool::new(false),
            locks: AtomicU64::new(0),
            openings: AtomicU64::new(0),
        })
    }

    pub fn host(&self) -> &H {
        &self.host
    }

    /// A database is being opened or saved: the window must not close.
    pub fn working(&self) -> bool {
        self.working.load(Ordering::SeqCst)
    }

    pub fn language(&self) -> Option<Language> {
        self.inner().settings.language
    }

    /// Call this about once a second. True if this call has locked.
    pub fn tick(&self, now: Moment) -> bool {
        self.clip().tick(&self.host, now);
        self.settle() || !self.working() && self.expire(&mut self.inner(), now)
    }

    /// The computer goes to sleep, its screen is locked or another user takes
    /// over. This never waits: a save that is under way ends first, and then
    /// the database is locked. True if that is done already.
    pub fn lock_now(&self) -> bool {
        self.locks.fetch_add(1, Ordering::SeqCst);
        self.clip().clear(&self.host);
        self.due.store(true, Ordering::SeqCst);
        self.settle()
    }

    /// Lock if that is due and nothing works. Whoever has worked asks again
    /// afterwards, so an event at any moment is carried out by one of the two.
    fn settle(&self) -> bool {
        let mut done = false;
        while self.due.load(Ordering::SeqCst) {
            let Ok(_work) = self.work() else { break };
            self.lock(&mut self.inner());
            self.due.store(false, Ordering::SeqCst);
            done = true;
        }
        done
    }

    /// What the button does, and every event of the system.
    fn lock(&self, inner: &mut Inner<E>) {
        lock(&mut inner.session);
        self.clip().clear(&self.host);
    }

    /// Close the database before the program itself is replaced. `drops`: the
    /// owner knows that an import which is not saved goes with it. A save that is
    /// under way refuses this.
    pub(crate) fn retire(&self, drops: bool) -> Result<Retired<'_>> {
        let work = self.work()?;
        let mut inner = self.inner();
        let importing = match &inner.session {
            Session::Open { open, .. } => open.importing.is_some(),
            Session::Blocked { blocked, .. } => blocked.importing.is_some(),
            _ => false,
        };
        if importing && !drops {
            return Err(Code::UpdateUnsaved.into());
        }
        self.lock(&mut inner);
        Ok(Retired(work))
    }

    /// The application ends: forget everything.
    pub fn close(&self) {
        self.clip().clear(&self.host);
        lock(&mut self.inner().session);
    }

    /// Answer one request of the page: `{"ok": …}` or `{"failure": …}`.
    pub fn call(&self, request: Value, now: Moment) -> Value {
        // The message of the parser could quote a value.
        let answer = match serde_json::from_value(request) {
            Ok(request) => self.answer(request, now),
            Err(_) => Err(Failure::new(Code::Internal, "unknown request")),
        };
        self.settle();
        match answer {
            Ok(answer) => json!({ "ok": answer }),
            Err(failure) => json!({ "failure": failure }),
        }
    }

    /// A request that died in the middle left the session in an unknown
    /// state. The file is safe with the store, so forget the session.
    fn inner(&self) -> MutexGuard<'_, Inner<E>> {
        self.inner.lock().unwrap_or_else(|poisoned| {
            let mut inner = poisoned.into_inner();
            lock(&mut inner.session);
            self.inner.clear_poison();
            inner
        })
    }

    fn clip(&self) -> MutexGuard<'_, Clip> {
        self.clip.lock().unwrap_or_else(|poisoned| {
            self.clip.clear_poison();
            poisoned.into_inner()
        })
    }

    fn work(&self) -> Result<Work<'_>> {
        match self.working.swap(true, Ordering::SeqCst) {
            true => Err(Code::Busy.into()),
            false => Ok(Work(&self.working)),
        }
    }

    fn expire(&self, inner: &mut Inner<E>, now: Moment) -> bool {
        let unlocked = matches!(
            inner.session,
            Session::Open { .. } | Session::Blocked { .. }
        );
        let over = unlocked && now.reached(inner.idle_from.after(IDLE_SECONDS));
        if over {
            lock(&mut inner.session);
        }
        over
    }

    fn answer(&self, request: Request, now: Moment) -> Result<Value> {
        if matches!(request, Request::State) && self.working() {
            return Ok(json!({ "session": "working" }));
        }
        // The dialog is open for as long as the owner likes.
        if let Request::Pick { new } = request {
            let _work = self.work()?;
            let language = self.language().unwrap_or(Language::En);
            let what = if new { Pick::New } else { Pick::Database };
            let picked = self.host.pick(what, language);
            let mut inner = self.inner();
            inner.idle_from = now;
            if let Some(file) = picked {
                self.choose(&mut inner, file, new)?;
            }
            return Ok(self.state(&inner));
        }
        match request {
            Request::ImportPick => return self.pick_import(now),
            Request::BackupPick => return self.pick_backups(now),
            Request::CheckPick => return self.pick_backup(now),
            _ => (),
        }
        let long = matches!(
            request,
            Request::Create { .. }
                | Request::Unlock { .. }
                | Request::Add { .. }
                | Request::Change { .. }
                | Request::Remove { .. }
                | Request::Move { .. }
                | Request::Purge { .. }
                | Request::AddGroup { .. }
                | Request::RenameGroup { .. }
                | Request::Versions
                | Request::Decide { .. }
                | Request::ChoicePlan { .. }
                | Request::ChoiceWrite { .. }
                | Request::History
                | Request::Compare { .. }
                | Request::Restore { .. }
                | Request::OtherPhrase { .. }
                | Request::PhraseLater
                | Request::BackUp
                | Request::CheckBackup { .. }
                | Request::ChangePhrase { .. }
                | Request::ImportSave
        );
        let _work = match long {
            true => Some(self.work()?),
            false if self.working() => return Err(Code::Busy.into()),
            false => None,
        };
        let mut inner = self.inner();
        // The owner came back too late: whatever this is, it is locked first.
        self.expire(&mut inner, now);
        if !matches!(request, Request::State) {
            inner.idle_from = now;
        }
        // It was sent before the system wanted the database locked. Later than
        // here, such an event finds the work under way and locks after it.
        if let Request::Create { locks, .. }
        | Request::Unlock { locks, .. }
        | Request::Decide { locks, .. }
        | Request::ChoiceWrite { locks, .. } = &request
            && *locks != self.locks.load(Ordering::SeqCst)
        {
            return Err(Code::Interrupted.into());
        }
        let started = Instant::now();
        let mut answer = self.carry_out(&mut inner, request, now);
        if long && self.due.load(Ordering::SeqCst) {
            self.lock(&mut inner);
            // The page must not show what is locked by now.
            if let Ok(state) = &mut answer
                && state.get("session").is_some()
            {
                *state = self.state(&inner);
            }
        }
        if long {
            // The time that the owner has waited is not idleness.
            let worked = started.elapsed();
            inner.idle_from = Moment::new(now.running + worked, now.wall + worked);
        }
        answer
    }

    fn carry_out(&self, inner: &mut Inner<E>, request: Request, now: Moment) -> Result<Value> {
        match request {
            Request::State | Request::Touch => (),
            // Answered before.
            Request::Pick { .. }
            | Request::ImportPick
            | Request::BackupPick
            | Request::CheckPick => return Err(Code::Internal.into()),
            Request::Language { language } => {
                inner.settings.language = Some(language);
                self.keep_settings(inner);
            }
            Request::Recent { index } => {
                let file = inner.settings.recent.get(index).cloned();
                self.choose(inner, file.ok_or(Code::Internal)?, false)?;
            }
            Request::Forget { index } => {
                if index < inner.settings.recent.len() {
                    inner.settings.recent.remove(index);
                    self.keep_settings(inner);
                }
            }
            Request::Back => inner.session = Session::Start,
            Request::Lock => self.lock(inner),
            Request::Create { phrase, .. } => self.create(inner, phrase.0, now)?,
            Request::Unlock { phrase, .. } => self.unlock(inner, phrase.0, now)?,
            Request::List { group, query } => return list(opened(inner)?, group, &query),
            Request::Entry { id } => return self.entry(opened(inner)?, &id),
            Request::Reveal { id, field } => {
                let value = self.value(opened(inner)?, &id, &field)?;
                return Ok(json!(text(&value)?));
            }
            Request::Copy { id, field } => {
                let value = self.value(opened(inner)?, &id, &field)?;
                return self.copy(&value, now);
            }
            Request::CopyShown { text } => {
                if chosen(inner).is_err() {
                    opened(inner)?;
                }
                return self.copy(&text.0, now);
            }
            Request::Generate(recipe) => {
                return Ok(json!(generate(recipe).ok_or(Code::Recipe)?.as_str()));
            }
            Request::Add {
                group,
                title,
                username,
                password,
                url,
                notes,
            } => {
                let entry = random()?;
                let edit = Edit::AddEntry {
                    entry,
                    group: uuid(&group)?,
                    title: title.0,
                    username: username.0,
                    password: password.0,
                    url: url.0,
                    notes: notes.0,
                };
                self.save(inner, &[edit], now)?;
                return Ok(json!(hex(entry)));
            }
            Request::Change { id, fields } => {
                let entry = opened(inner)?.entry(&id)?;
                let mut edits = Vec::new();
                for change in fields {
                    let FieldChange { name, value, .. } = change;
                    if !EDITABLE.contains(&name.as_str()) {
                        return Err(Code::InvalidEdit.into());
                    }
                    let known = entry.fields.iter().find(|field| field.name == name);
                    edits.push(Edit::SetField {
                        entry: entry.id,
                        protected: change.protected
                            || known.map_or(name == "Password", |field| field.protected),
                        name,
                        value: value.0,
                    });
                }
                self.save(inner, &edits, now)?;
                return Ok(json!(id));
            }
            Request::SetSetting { id, name, value } => {
                let entry = opened(inner)?.entry(&id)?;
                if !setting(&name) || EDITABLE.contains(&name.as_str()) {
                    return Err(Code::SettingName.into());
                }
                // Another program may have left it in the open on purpose.
                let known = entry.fields.iter().find(|field| field.name == name);
                let edit = Edit::SetField {
                    entry: entry.id,
                    protected: known.is_none_or(|field| field.protected),
                    name,
                    value: value.0,
                };
                self.save(inner, &[edit], now)?;
                return Ok(json!(id));
            }
            Request::RemoveSetting { id, name } => {
                let entry = opened(inner)?.entry(&id)?;
                if !setting(&name) || EDITABLE.contains(&name.as_str()) {
                    return Err(Code::InvalidEdit.into());
                }
                let edit = Edit::RemoveField {
                    entry: entry.id,
                    name,
                };
                self.save(inner, &[edit], now)?;
                return Ok(json!(id));
            }
            Request::Remove { id } => {
                let entry = opened(inner)?.entry(&id)?;
                // There it would be gone for good.
                if entry.in_bin {
                    return Err(Code::InvalidEdit.into());
                }
                let id = entry.id;
                let edit = [Edit::RemoveEntry { entry: id }];
                // In a database without a bin it would be gone for good.
                let open = opened(inner)?;
                let after = self.engine.edit(&open.snapshot, &edit, now.unix())?;
                let after = self.engine.outline(&after)?;
                if !after.entries.iter().any(|entry| entry.id == id) {
                    return Err(Code::NoRecycleBin.into());
                }
                self.save(inner, &edit, now)?;
            }
            Request::Move { id, group } => {
                let open = opened(inner)?;
                let (entry, group) = (open.entry(&id)?.id, open.taking(&group)?);
                self.save(inner, &[Edit::MoveEntry { entry, group }], now)?;
            }
            Request::Purge { id } => {
                let entry = opened(inner)?.entry(&id)?;
                // Anywhere else it goes into the recycle bin first.
                if !entry.in_bin {
                    return Err(Code::InvalidEdit.into());
                }
                let edit = [Edit::RemoveEntry { entry: entry.id }];
                self.save(inner, &edit, now)?;
            }
            Request::AddGroup { parent, name } => {
                let (group, parent) = (random()?, opened(inner)?.taking(&parent)?);
                let name = name.0;
                let edit = Edit::AddGroup {
                    group,
                    parent,
                    name,
                };
                self.save(inner, &[edit], now)?;
                let mut state = self.state(inner);
                state["created"] = json!(hex(group));
                return Ok(state);
            }
            Request::RenameGroup { group, name } => {
                let open = opened(inner)?;
                let known = open.group(uuid(&group)?)?;
                if known.bin || known.parent.is_none() {
                    return Err(Code::InvalidEdit.into());
                }
                let (group, name) = (known.id, name.0);
                self.save(inner, &[Edit::RenameGroup { group, name }], now)?;
            }
            Request::Versions => return self.versions(inner, now),
            Request::Decide { version, drops, .. } => self.decide(inner, &version, drops, now)?,
            Request::ChoiceReveal { side, id, field } => {
                return chosen(inner)?.reveal(side, uuid(&id)?, &field);
            }
            Request::ChoicePlan {
                foundation,
                answers,
            } => return chosen(inner)?.plan(foundation, &answers, now.unix()),
            Request::ChoiceWrite { plan, drops, .. } => {
                self.write_choice(inner, plan, &drops, now)?;
            }
            Request::History => return self.history(inner),
            Request::Compare { version } => return compare(opened(inner)?, &version),
            Request::Restore { version } => self.restore(inner, &version, now)?,
            Request::OtherPhrase { phrase } => return self.other_phrase(inner, phrase.0, now),
            Request::PhraseLater => return self.phrase_later(inner, now),
            Request::BackUp => return self.back_up(inner, now),
            Request::CheckBackup { phrase } => return check_backup(opened(inner)?, phrase.0),
            Request::ChangePhrase { former, phrase } => {
                self.change_phrase(inner, former.0, phrase.0, now)?;
            }
            Request::PhraseRight => self.phrase_right(inner)?,
            Request::ImportRead { kind, letters } => {
                imported(opened(inner)?)?.read(kind, letters)?;
                return look(opened(inner)?);
            }
            Request::ImportLook => return look(opened(inner)?),
            Request::ImportReply(reply) => {
                imported(opened(inner)?)?.reply(&reply)?;
                return look(opened(inner)?);
            }
            Request::ImportPreview(trying) => {
                return imported(opened(inner)?)?.preview(&trying);
            }
            Request::ImportCorrect(correction) => {
                imported(opened(inner)?)?.correct(&correction)?;
                return look(opened(inner)?);
            }
            Request::ImportUndo => {
                imported(opened(inner)?)?.undo()?;
                return look(opened(inner)?);
            }
            Request::ImportReveal { lines, name } => {
                return imported(opened(inner)?)?.reveal(&lines, name.as_deref());
            }
            Request::ImportSave => return self.save_import(inner, now),
            Request::ImportCancel => opened(inner)?.importing = None,
        }
        Ok(self.state(inner))
    }

    fn state(&self, inner: &Inner<E>) -> Value {
        let (session, file) = match &inner.session {
            Session::Start => ("start", None),
            Session::Chosen { file, new: true } => ("new", Some(file)),
            Session::Chosen { file, new: false } => ("locked", Some(file)),
            Session::Open { file, .. } => ("open", Some(file)),
            Session::Blocked { file, .. } => ("blocked", Some(file)),
        };
        let mut state = json!({
            "session": session,
            "language": inner.settings.language,
            "clipboard": self.clip().pending(),
            "locks": self.locks.load(Ordering::SeqCst),
        });
        if let Some(file) = file {
            let place = file.parent().unwrap_or(file).to_string_lossy();
            state["file"] = json!({ "name": name(file), "folder": place });
        } else {
            let names: Vec<_> = inner
                .settings
                .recent
                .iter()
                .map(|file| name(file))
                .collect();
            state["recent"] = json!(names);
        }
        if let Session::Open { open, .. } = &inner.session {
            let read_only = self.engine.read_only(&open.snapshot).map(cause);
            state["read_only"] = json!(read_only);
            state["root"] = json!(hex(open.outline.root));
            let group = |group: &GroupInfo| {
                json!({
                    "id": hex(group.id),
                    "parent": group.parent.map(hex),
                    "name": shown(&group.name),
                    "bin": group.bin,
                })
            };
            let groups: Vec<_> = open.outline.groups.iter().map(group).collect();
            state["groups"] = json!(groups);
            state["importing"] = json!(open.importing.is_some());
            state["returned"] = json!(open.returned);
            // The time of the last request is near enough for days.
            let folder = inner.settings.backups.as_deref();
            state["backup"] = backup(open, folder, inner.idle_from.unix());
        }
        if let Session::Blocked { blocked, .. } = &inner.session {
            state["importing"] = json!(blocked.importing.is_some());
        }
        state
    }

    fn keep_settings(&self, inner: &Inner<E>) {
        // The list of recent files is a convenience: no failure of a request.
        let _ = inner.settings.save(&self.directory);
    }

    fn choose(&self, inner: &mut Inner<E>, file: PathBuf, new: bool) -> Result<()> {
        let disk = |error| Failure::new(Code::Disk, error);
        let mut file = std::path::absolute(file).map_err(disk)?;
        if new {
            let ending = file
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("kdbx"));
            if !ending {
                file.as_mut_os_string().push(".kdbx");
            }
            self.free(&file)?;
        }
        inner.session = Session::Chosen { file, new };
        Ok(())
    }

    /// Nothing is in this place, and nothing next to it has a similar name.
    fn free(&self, file: &Path) -> Result<()> {
        let disk = |error| Failure::new(Code::Disk, error);
        if fs::symlink_metadata(file).is_ok() {
            return Err(Code::Exists.into());
        }
        match similar(file).map_err(disk)? {
            Some(other) => Err(Failure::new(Code::SimilarName, other)),
            None => Ok(()),
        }
    }

    /// One file always gets the same state directory. Where the system does
    /// not tell upper from lower case, neither does this.
    fn place(&self, file: &Path) -> Result<Place> {
        let folder = file.parent().unwrap_or(file);
        let folder = fs::canonicalize(folder).map_err(|error| match error.kind() {
            ErrorKind::NotFound => Failure::new(Code::FolderMissing, error),
            _ => Failure::new(Code::Disk, error),
        })?;
        let full = folder.join(file.file_name().unwrap_or_default());
        let mut named = full.to_string_lossy().into_owned();
        if cfg!(any(windows, target_os = "macos")) {
            named = named.to_lowercase();
        }
        let id = Digest::of(named.as_bytes()).to_string();
        Ok(Place {
            file: file.to_owned(),
            state: self.directory.join("state").join(&id[..32]),
        })
    }

    fn create(&self, inner: &mut Inner<E>, phrase: Secret, now: Moment) -> Result<()> {
        let Session::Chosen { file, new: true } = &inner.session else {
            return Err(Code::NotOpen.into());
        };
        let file = file.clone();
        long_enough(&phrase)?;
        self.free(&file)?;
        let place = self.place(&file)?;
        // Left from a database that was here before and is gone. Its copies
        // stay under another name.
        if fs::symlink_metadata(&place.state).is_ok() {
            let aside = place
                .state
                .with_extension(format!("old-{}", hex(random()?)));
            fs::rename(&place.state, aside).map_err(|e| Failure::new(Code::Disk, e))?;
        }
        let _ = self.note_returned(&file, false);
        let states = place.state.parent().unwrap_or(&self.directory);
        fs::create_dir_all(states).map_err(|e| Failure::new(Code::Disk, e))?;
        let key = phrased(phrase);
        let bytes = self.engine.create(&key, &name(&file), now.unix())?;
        write_new(&file, &bytes)?;
        let (vault, opened) = match Vault::set_up(place, self.engine.clone(), &key) {
            Ok(done) => done,
            Err(error) => {
                // The owner tries again: take back only what was just made.
                if fs::read(&file).is_ok_and(|found| found == bytes) {
                    let _ = fs::remove_file(&file);
                }
                return Err(error.into());
            }
        };
        let open = Box::new(Open::new(&self.engine, vault, key, opened)?);
        self.opened(inner, file, open, &[], now);
        Ok(())
    }

    /// `later`: the versions that the next opening asks about again.
    fn opened(
        &self,
        inner: &mut Inner<E>,
        file: PathBuf,
        mut open: Box<Open<E>>,
        later: &[Digest],
        now: Moment,
    ) {
        self.note(&file, &open.accepted.id, now);
        open.returned |= self.was_returned(&file);
        // Nothing else waits any more, or it would not be open.
        if let Some(pending) = self.pending(&file) {
            let mut done = pending.read();
            done.retain(|id| !later.contains(id));
            let _ = pending.settle(&done);
        }
        inner.settings.remember(&file);
        self.keep_settings(inner);
        let base = fs::canonicalize(&file).unwrap_or_else(|_| file.clone());
        inner.session = Session::Open {
            base: base.to_string_lossy().into_owned(),
            opening: self.openings.fetch_add(1, Ordering::SeqCst),
            file,
            open,
        };
    }

    /// Next to the state directory, which belongs to the store alone.
    fn dates(&self, file: &Path) -> Option<Dates> {
        let state = self.place(file).ok()?.state;
        Some(Dates(state.with_extension("dates")))
    }

    fn pending(&self, file: &Path) -> Option<Pending> {
        let state = self.place(file).ok()?.state;
        Some(Pending(state.with_extension("choice")))
    }

    fn note(&self, file: &Path, id: &Digest, now: Moment) {
        // A date is a convenience: no failure of a save.
        if let Some(dates) = self.dates(file) {
            let _ = dates.note(id, now.unix());
        }
    }

    fn unlock(&self, inner: &mut Inner<E>, phrase: Secret, now: Moment) -> Result<()> {
        let Session::Chosen { file, new: false } = &inner.session else {
            return Err(Code::NotOpen.into());
        };
        let file = file.clone();
        let place = self.place(&file)?;
        let states = place.state.parent().unwrap_or(&self.directory);
        fs::create_dir_all(states).map_err(|e| Failure::new(Code::Disk, e))?;
        let key = phrased(phrase);
        let first = |blocks: &[Block]| matches!(blocks, [Block::NotSetUp]);
        let (vault, opened) = match Vault::open(place.clone(), self.engine.clone()) {
            Ok(mut vault) => {
                let opened = match vault.read(&key) {
                    // Another version was not decided about when it closed.
                    Ok(opened) => {
                        let waits = self.waits(&file, &mut vault, &opened.accepted.id, &[]);
                        (!waits).then_some(opened)
                    }
                    Err(Error::Blocked(blocks)) if blocks.iter().all(choosable) => None,
                    Err(error) => return Err(error.into()),
                };
                let Some(opened) = opened else {
                    let blocked = Box::new(Blocked::new(vault, key));
                    inner.session = Session::Blocked { file, blocked };
                    return Ok(());
                };
                (vault, opened)
            }
            Err(Error::Blocked(blocks)) if first(&blocks) => {
                Vault::set_up(place, self.engine.clone(), &key)?
            }
            Err(error) => return Err(error.into()),
        };
        let open = Box::new(Open::new(&self.engine, vault, key, opened)?);
        self.opened(inner, file, open, &[], now);
        Ok(())
    }

    fn value(&self, open: &Open<E>, id: &str, field: &str) -> Result<Secret> {
        Ok(self
            .engine
            .read(&open.snapshot, open.entry(id)?.id, field)?)
    }

    /// The only way for a protected value into the clipboard.
    fn copy(&self, value: &Secret, now: Moment) -> Result<Value> {
        let until = now.after(CLIPBOARD_SECONDS);
        let copied = self.clip().copy(&self.host, text(value)?, until);
        copied.map_err(|error| Failure::new(Code::Clipboard, error))?;
        Ok(json!(CLIPBOARD_SECONDS))
    }

    /// Tells whether a hidden value has changed, and nothing else about it:
    /// the salt never leaves this process.
    fn mark(&self, value: &Secret) -> String {
        let salted = Secret::from([&self.salt, value.expose()].concat());
        Digest::of(salted.expose()).to_string()
    }

    fn entry(&self, open: &Open<E>, id: &str) -> Result<Value> {
        let entry = open.entry(id)?;
        let mut fields = Vec::new();
        for field in &entry.fields {
            let value = self.engine.read(&open.snapshot, entry.id, &field.name)?;
            let secret = secret(field);
            fields.push(json!({
                "name": field.name,
                "secret": secret,
                "protected": field.protected,
                "value": (!secret).then(|| shown(&value)),
                "mark": secret.then(|| self.mark(&value)),
            }));
        }
        // Without one the owner has to choose where to return it.
        let former = match entry.in_bin {
            true => self.engine.former_groups(&open.snapshot)?,
            false => Vec::new(),
        };
        let former = former.iter().find(|former| former.entry == entry.id);
        Ok(json!({
            "id": hex(entry.id),
            "group": hex(entry.group),
            "in_bin": entry.in_bin,
            "former": former.map(|former| hex(former.group)),
            "modified": entry.modified,
            "attachments": entry.attachments,
            "fields": fields,
        }))
    }

    /// `Ok` means that the store has confirmed the new version. After
    /// anything else the page says what is known, and the session holds what
    /// the disk holds.
    fn save(&self, inner: &mut Inner<E>, edits: &[Edit], now: Moment) -> Result<()> {
        let open = opened(inner)?;
        let error = match open
            .vault
            .save(&open.key, &open.accepted, edits, now.unix())
        {
            Ok(saved) => {
                // The list comes first: a failure must not leave a mixture.
                match self.engine.outline(&saved.snapshot) {
                    Ok(outline) => {
                        open.accepted = saved.accepted;
                        open.snapshot = saved.snapshot;
                        open.outline = outline;
                        self.note_current(inner, now);
                        return Ok(());
                    }
                    Err(refusal) => {
                        lock(&mut inner.session);
                        let mut failure = Failure::from(refusal);
                        failure.saved = Saved::Yes;
                        return Err(failure);
                    }
                }
            }
            Err(error) => error,
        };
        Err(self.after(inner, error, now))
    }

    fn pick_import(&self, now: Moment) -> Result<Value> {
        self.picked(Pick::Import, now, |inner, file| {
            let open = opened(inner)?;
            open.importing = Some(Importing::open(&file)?);
            look(open)
        })
    }

    /// The dialog is open for as long as the owner likes, with an open database
    /// behind it. So this does not count as work, and nothing waits for it.
    /// `null` if the owner cancelled.
    fn picked(
        &self,
        what: Pick,
        now: Moment,
        take: impl FnOnce(&mut Inner<E>, PathBuf) -> Result<Value>,
    ) -> Result<Value> {
        if self.choosing.swap(true, Ordering::SeqCst) {
            return Err(Code::Busy.into());
        }
        let _dialog = Work(&self.choosing);
        let locks = self.locks.load(Ordering::SeqCst);
        {
            let _work = self.work()?;
            let mut inner = self.inner();
            self.expire(&mut inner, now);
            inner.idle_from = now;
            let open = opened(&mut inner)?;
            // Only a backup changes nothing.
            if what == Pick::Import && self.engine.read_only(&open.snapshot).is_some() {
                return Err(Code::ReadOnly.into());
            }
        }
        // An event that came right before could not lock yet.
        self.settle();
        let started = Instant::now();
        let picked = self
            .host
            .pick(what, self.language().unwrap_or(Language::En));
        let _work = self.work()?;
        let mut inner = self.inner();
        opened(&mut inner)?;
        if locks != self.locks.load(Ordering::SeqCst) {
            return Err(Code::NotOpen.into());
        }
        let answer = match picked {
            None => Ok(Value::Null),
            Some(file) => take(&mut inner, file),
        };
        let chosen = started.elapsed();
        inner.idle_from = Moment::new(now.running + chosen, now.wall + chosen);
        answer
    }

    /// One save for the whole file. Then the database is opened anew and
    /// compared with the table. If it cannot be read or a value differs, the
    /// former version comes back, unless somebody has replaced ours meanwhile.
    fn save_import(&self, inner: &mut Inner<E>, now: Moment) -> Result<Value> {
        let open = opened(inner)?;
        let (outline, root) = (&open.outline.groups, open.outline.root);
        let importing = open.importing.as_mut().ok_or(Code::Internal)?;
        let (group, edits) = importing.edits(outline, root)?;
        let counts = importing.counts();
        importing.attempt(group);
        let former = open.accepted.id;
        if let Err(failure) = self.save(inner, &edits, now) {
            return Err(self.unfinished(inner, failure));
        }
        let open = opened(inner)?;
        let wrong = match open.vault.read(&open.key) {
            Err(error) => Some(error.to_string()),
            Ok(again) => match importing::holds(&self.engine, &again.snapshot, &edits) {
                Ok(true) => None,
                Ok(false) => Some(String::new()),
                Err(failure) => Some(failure.detail),
            },
        };
        if let Some(detail) = wrong {
            let back = self.restore(inner, &former.to_string(), now);
            // The database tells which of the two is there, not the attempt.
            let there = opened(inner).is_ok_and(|open| holds_import(open));
            return Err(match back {
                Ok(()) => Failure::new(Code::ImportMismatch, detail),
                Err(_) if opened(inner).is_ok() && !there => {
                    Failure::new(Code::ImportMismatch, detail)
                }
                Err(failure) => self.unfinished(
                    inner,
                    Failure {
                        code: match failure.code {
                            Code::ChangedElsewhere => failure.code,
                            _ => Code::ImportUnchecked,
                        },
                        saved: Saved::Yes,
                        ..failure
                    },
                ),
            });
        }
        opened(inner)?.importing = None;
        let mut state = self.state(inner);
        state["imported"] = counts;
        state["created"] = json!(hex(group));
        Ok(state)
    }

    /// A save that failed can have put the import into the database. Then it is
    /// not offered for another one, and the failure says that it is there.
    fn unfinished(&self, inner: &mut Inner<E>, mut failure: Failure) -> Failure {
        if let Ok(open) = opened(inner)
            && (failure.saved == Saved::Yes || holds_import(open))
        {
            open.importing = None;
            failure.saved = Saved::Yes;
            if failure.code != Code::SavedNotFinished {
                failure.code = Code::ImportUnchecked;
            }
        }
        failure
    }

    fn note_current(&self, inner: &Inner<E>, now: Moment) {
        if let Session::Open { file, open, .. } = &inner.session {
            self.note(file, &open.accepted.id, now);
        }
    }

    /// A save or a return to an earlier version did not simply succeed. Look
    /// at the disk again, so that the session holds what is there.
    fn after(&self, inner: &mut Inner<E>, error: Error, now: Moment) -> Failure {
        // The codec refused in memory: nothing on the disk was touched.
        if matches!(error, Error::Refused(_)) {
            return error.into();
        }
        let mut failure = Failure::from(error);
        let open = match opened(inner) {
            Ok(open) => open,
            Err(_) => return failure,
        };
        match open.vault.read(&open.key) {
            Ok(again) => {
                if let Ok(outline) = self.engine.outline(&again.snapshot) {
                    // An uncertain answer of the store is settled by this look.
                    if failure.saved == Saved::Unknown {
                        failure.saved = match again.accepted == open.accepted {
                            true => Saved::No,
                            false => Saved::Yes,
                        };
                    }
                    open.accepted = again.accepted;
                    open.snapshot = again.snapshot;
                    open.outline = outline;
                    self.note_current(inner, now);
                }
            }
            Err(Error::Blocked(blocks)) if blocks.iter().all(choosable) => block(inner),
            // Still the last known version. The next save meets it again.
            Err(_) => (),
        }
        failure
    }

    /// The kept versions of the open database, the current one first and then
    /// the latest first. Those without a date come last.
    fn history(&self, inner: &mut Inner<E>) -> Result<Value> {
        let status = opened(inner)?.vault.status();
        if !status.blocks.is_empty() {
            if status.blocks.iter().all(choosable) {
                block(inner);
            }
            return Err(Error::Blocked(status.blocks).into());
        }
        let Session::Open { file, open, .. } = &inner.session else {
            return Err(Code::NotOpen.into());
        };
        let current = open.accepted.id;
        let rows = self.dated(file, self.settled(file, &status));
        let (first, rest): (Vec<_>, Vec<_>) = rows.into_iter().partition(|(id, _)| *id == current);
        let rows = first.into_iter().chain(rest).map(
            |(id, saved)| json!({ "id": id.to_string(), "saved": saved, "current": id == current }),
        );
        Ok(rows.collect())
    }

    /// The latest first, and those without a date at the end.
    fn dated(&self, file: &Path, copies: Vec<Digest>) -> Vec<(Digest, Option<i64>)> {
        let dates = self.dates(file).map(|dates| dates.read());
        let dates = dates.unwrap_or_default();
        let place = |id: &Digest| dates.iter().position(|(known, _)| known == id);
        let mut rows: Vec<_> = copies.into_iter().map(|id| (place(&id), id)).collect();
        // By the order in which they came: the clock can have been set back.
        rows.sort_by_key(|(place, _)| std::cmp::Reverse(*place));
        rows.into_iter()
            .map(|(place, id)| (id, place.map(|place| dates[place].1)))
            .collect()
    }

    /// Go back to a kept version. The current one stays among the copies.
    fn restore(&self, inner: &mut Inner<E>, version: &str, now: Moment) -> Result<()> {
        let open = opened(inner)?;
        let decision = Decision {
            accept: Digest::parse(version).ok_or(Code::Internal)?,
            replacing: Some(Disk::Version(open.accepted.id)),
            conflicts: Vec::new(),
            new_registry: false,
        };
        let restored = match open.vault.decide(&open.key, &decision) {
            Ok(restored) => restored,
            Err(error) => return Err(self.after(inner, error, now)),
        };
        match self.engine.outline(&restored.snapshot) {
            Ok(outline) => {
                open.accepted = restored.accepted;
                open.snapshot = restored.snapshot;
                open.outline = outline;
                self.note_current(inner, now);
                Ok(())
            }
            Err(refusal) => {
                lock(&mut inner.session);
                let mut failure = Failure::from(refusal);
                failure.saved = Saved::Yes;
                Err(failure)
            }
        }
    }
}

/// Forget the key, the content and the lock of the file. The file stays
/// chosen.
fn lock<E: Engine>(session: &mut Session<E>) {
    if let Session::Open { file, .. } | Session::Blocked { file, .. } = session {
        let file = std::mem::take(file);
        *session = Session::Chosen { file, new: false };
    }
}

/// The file is not the version that is open: the owner decides.
fn block<E: Engine>(inner: &mut Inner<E>) {
    inner.session = match std::mem::replace(&mut inner.session, Session::Start) {
        Session::Open { file, open, .. } => {
            let mut blocked = Box::new(Blocked::new(open.vault, open.key));
            blocked.importing = open.importing;
            if let Some(spare) = open.spare {
                blocked.keys.add(spare);
                blocked.changing = true;
            }
            Session::Blocked { file, blocked }
        }
        other => other,
    };
}

/// How many entries differ, each counted once, whatever changed in it.
fn count(differences: &[Difference], row: &mut Value) {
    let mut entries = [Vec::new(), Vec::new(), Vec::new()];
    for difference in differences {
        let (kind, entry) = match (&difference.place, difference.change) {
            (Changed::Entry { entry, .. }, Change::Added) => (0, entry),
            (Changed::Entry { entry, .. }, Change::Removed) => (1, entry),
            (
                Changed::Entry { entry, .. }
                | Changed::Field { entry, .. }
                | Changed::Protection { entry, .. }
                | Changed::Attachment { entry, .. },
                _,
            ) => (2, entry),
            _ => continue,
        };
        if !entries[kind].contains(entry) {
            entries[kind].push(*entry);
        }
    }
    let [added, removed, changed] = entries.map(|entries| entries.len());
    row["added"] = json!(added);
    row["removed"] = json!(removed);
    row["changed"] = json!(changed);
}

/// What going back to this version would do to the current one.
fn compare<E: Engine>(open: &mut Open<E>, version: &str) -> Result<Value> {
    let side = |id| Side {
        choice: Choice::Known(id),
        key: &open.key,
    };
    let version = Digest::parse(version).ok_or(Code::Internal)?;
    let compared = open.vault.compare(side(open.accepted.id), side(version))?;
    differing(open, compared)
}

/// Whether the second version opens, and how it differs from the current one,
/// which comes first.
fn differing<E: Engine>(open: &Open<E>, compared: Comparison<E::Snapshot>) -> Result<Value> {
    let mut row = json!({ "opens": compared.second.refusal.is_none() });
    if let Some(refusal) = compared.second.refusal {
        row["damaged"] = json!(refusal.reason == Reason::Damaged);
        row["phrase"] = json!(refusal.reason == Reason::Authentication);
        return Ok(row);
    }
    let differences = compared.differences?;
    count(&differences, &mut row);
    let group = |difference: &Difference| match &difference.place {
        Changed::Group { .. } => true,
        Changed::Metadata(item) => open.group(*item).is_ok(),
        _ => false,
    };
    row["groups"] = json!(differences.iter().any(group));
    Ok(row)
}

fn opened<E: Engine>(inner: &mut Inner<E>) -> Result<&mut Open<E>> {
    match &mut inner.session {
        Session::Open { open, .. } => Ok(open),
        Session::Blocked { .. } => Err(Code::ChangedElsewhere.into()),
        _ => Err(Code::NotOpen.into()),
    }
}

/// The versions that the owner is comparing.
fn chosen<E: Engine>(inner: &mut Inner<E>) -> Result<&mut Choosing<E>> {
    match &mut inner.session {
        Session::Blocked { blocked, .. } => blocked.choosing.as_mut().ok_or(Code::NotOpen.into()),
        _ => Err(Code::NotOpen.into()),
    }
}

fn imported<E: Engine>(open: &mut Open<E>) -> Result<&mut Importing> {
    open.importing.as_mut().ok_or(Code::Internal.into())
}

/// The database has the group of an import that was tried to save.
fn holds_import<E: Engine>(open: &Open<E>) -> bool {
    let importing = open.importing.as_ref();
    importing.is_some_and(|importing| importing.saved_in(&open.outline.groups))
}

/// The import as the page shows it.
fn look<E: Engine>(open: &mut Open<E>) -> Result<Value> {
    let importing = open.importing.as_ref().ok_or(Code::Internal)?;
    Ok(importing.look(&open.outline.groups, open.outline.root))
}

/// The entries of a group, or of the whole database without its recycle bin.
/// Every word of the query has to be in the title, the user name or the
/// address. A secret one is searched too, and the page gets `null` for it.
fn list<E: Engine>(open: &Open<E>, group: Option<String>, query: &str) -> Result<Value> {
    let group = group.as_deref().map(uuid).transpose()?;
    let query = query.to_lowercase();
    let words: Vec<_> = query.split_whitespace().collect();
    let mut found = Vec::new();
    for entry in &open.outline.entries {
        let here = match group {
            Some(group) => entry.group == group,
            None => !entry.in_bin,
        };
        if !here {
            continue;
        }
        let row = [&entry.title, &entry.username, &entry.url].map(shown);
        let lower = row.each_ref().map(|value| value.to_lowercase());
        if words
            .iter()
            .all(|word| lower.iter().any(|value| value.contains(word)))
        {
            found.push((lower, row, entry));
        }
    }
    found.sort_by(|one, two| one.0.cmp(&two.0));
    let rows: Vec<_> = found
        .iter()
        .take(ROWS)
        .map(|(_, [title, username, url], entry)| {
            let open = |name, value| {
                let mut fields = entry.fields.iter();
                (!fields.any(|field| field.name == name && secret(field))).then_some(value)
            };
            json!({
                "id": hex(entry.id),
                "title": open("Title", title),
                "username": open("UserName", username),
                "url": open("URL", url),
            })
        })
        .collect();
    Ok(json!({ "total": found.len(), "rows": rows }))
}

mod actions;
mod safety;
mod versions;

use safety::{backup, check_backup};
use versions::{Asked, Keys};

pub(crate) use actions::Known;
use actions::setting;

#[cfg(test)]
mod tests;
