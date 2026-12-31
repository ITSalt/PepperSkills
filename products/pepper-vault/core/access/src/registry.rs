//! Profiles, requests and the journal in one SQLite file. A request never
//! changes its state without an entry in the journal: both are one
//! transaction.
use crate::controller::Moment;
use crate::profile::{Address, Profile};
use crate::traits::Source;
use crate::wire::{Code, Operation, State};
use pepper_vault_codec::Uuid;
use rusqlite::types::Value;
use rusqlite::{Connection, ErrorCode, OpenFlags, OptionalExtension, Row, Transaction, params};
use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions};
use std::path::Path;

const FILE: &str = "access.sqlite";
const APPLICATION: i32 = 0x5056_4131;
const SCHEMA: i32 = 4;
/// Before there were deliveries of settings. Only the number is another one: a program of
/// that version cannot read what they add.
const WITH_CALLS: i32 = 3;
/// Before there were calls of an API: every request was for a program.
const PROGRAMS_ONLY: i32 = 2;
const OPERATION: &str = "operation TEXT NOT NULL DEFAULT 'run.profile'";
/// The table `request` gets `OPERATION` too.
const TABLES: &str = "
    CREATE TABLE profile (address TEXT PRIMARY KEY NOT NULL, revision INTEGER NOT NULL,
        body TEXT NOT NULL) STRICT;
    CREATE TABLE request (id TEXT PRIMARY KEY NOT NULL, account TEXT NOT NULL,
        attempt TEXT NOT NULL, task TEXT NOT NULL, address TEXT NOT NULL, state TEXT NOT NULL,
        profile INTEGER NOT NULL, base TEXT NOT NULL, revision TEXT NOT NULL, at INTEGER NOT NULL,
        running INTEGER NOT NULL, wall INTEGER NOT NULL, server TEXT, connection INTEGER) STRICT;
    CREATE TABLE event (number INTEGER PRIMARY KEY AUTOINCREMENT, at INTEGER NOT NULL,
        address TEXT NOT NULL, request TEXT, account TEXT, attempt TEXT, task TEXT, state TEXT,
        reason TEXT NOT NULL, given TEXT, server TEXT, connection INTEGER) STRICT;";

/// As in the store. One process holds the file for as long as it is open.
const SETTINGS: [(&str, &str); 7] = [
    ("locking_mode", "exclusive"),
    ("journal_mode", "delete"),
    ("synchronous", "3"),
    ("fullfsync", "1"),
    ("checkpoint_fullfsync", "1"),
    ("cell_size_check", "1"),
    ("trusted_schema", "0"),
];

/// Why the owner's call was refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// Actions of an agent do not exist on this system.
    Unsupported,
    /// Another account owns the file or its directory, or has rights to it.
    Exposed,
    Damaged,
    UnknownSchema(i32),
    /// Open in another process, no space, no rights and similar.
    Unavailable(String),
    NotFound,
    /// The request is in another state by now.
    State(State),
    Invalid(&'static str),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unsupported => f.write_str("not available on this system"),
            Self::Exposed => f.write_str("another account has rights to the file"),
            Self::Damaged => f.write_str("damaged"),
            Self::UnknownSchema(version) => write!(f, "unknown schema {version}"),
            Self::Unavailable(reason) => write!(f, "unavailable: {reason}"),
            Self::NotFound => f.write_str("not found"),
            Self::State(state) => write!(f, "the request is {}", state.name()),
            Self::Invalid(reason) => f.write_str(reason),
        }
    }
}

impl std::error::Error for Error {}

impl From<rusqlite::Error> for Error {
    fn from(error: rusqlite::Error) -> Self {
        match error.sqlite_error_code() {
            Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase) | None => Self::Damaged,
            Some(_) => Self::Unavailable(error.to_string()),
        }
    }
}

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        Self::Unavailable(error.to_string())
    }
}

/// An agent does not learn what is wrong.
impl From<rusqlite::Error> for Code {
    fn from(_: rusqlite::Error) -> Self {
        Self::Unavailable
    }
}

/// Which values an action was given. Names only.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Given {
    pub base: String,
    pub entry: Uuid,
    pub fields: Vec<String>,
}

/// The same in the file.
#[derive(Serialize, Deserialize)]
struct Stored {
    base: String,
    entry: [u8; 16],
    fields: Vec<String>,
}

/// One entry of the journal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event {
    pub number: i64,
    /// Unix seconds.
    pub at: i64,
    pub address: Address,
    /// `None` for a change of a profile, and so are the next five.
    pub request: Option<String>,
    pub source: Option<Source>,
    pub account: Option<String>,
    pub attempt: Option<String>,
    pub task: Option<String>,
    pub state: Option<State>,
    pub reason: String,
    /// Set where a request became `Executing`.
    pub given: Option<Given>,
}

/// Which entries of the journal to show. `None` does not restrict.
#[derive(Clone, Debug, Default)]
pub struct Filter {
    pub project: Option<String>,
    pub attempt: Option<String>,
    /// Unix seconds, the first and the last.
    pub from: Option<i64>,
    pub to: Option<i64>,
    pub state: Option<State>,
}

/// A row of the table `request`.
pub(crate) struct Record {
    pub id: String,
    pub source: Source,
    pub account: String,
    pub attempt: String,
    pub task: String,
    pub operation: Operation,
    pub address: Address,
    pub state: State,
    /// The number of the profile that the request was checked against.
    pub profile: i64,
    pub base: String,
    pub revision: String,
    pub at: i64,
    pub until: Moment,
}

pub(crate) fn open(directory: &Path) -> Result<Connection, Error> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(directory)?;
    let path = directory.join(FILE);
    let mut options = OpenOptions::new();
    options.read(true).write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    match options.open(&path) {
        Err(error) if error.kind() != std::io::ErrorKind::AlreadyExists => return Err(error.into()),
        _ => (),
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let account = rustix::process::geteuid().as_raw();
        // Whoever can write to the directory can put another file there.
        let place = fs::metadata(directory)?;
        let file = fs::symlink_metadata(&path)?;
        if place.uid() != account
            || place.mode() & 0o022 != 0
            || !file.is_file()
            || file.uid() != account
            || file.mode() & 0o077 != 0
        {
            return Err(Error::Exposed);
        }
    }
    let connection = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    let pragma = |name| connection.pragma_query_value(None, name, |row| row.get::<_, i32>(0));
    let new = pragma("page_count")? == 0;
    if !new && pragma("application_id")? != APPLICATION {
        return Err(Error::Damaged);
    }
    let version = pragma("user_version")?;
    match version {
        SCHEMA | WITH_CALLS | PROGRAMS_ONLY => (),
        0 if new => (),
        other => return Err(Error::UnknownSchema(other)),
    }
    for (name, value) in SETTINGS {
        connection.execute_batch(&format!("PRAGMA {name} = {value}"))?;
        // SQLite ignores what it does not support.
        let set = connection.pragma_query_value(None, name, |row| {
            Ok(match row.get(0)? {
                Value::Integer(number) => number.to_string(),
                Value::Text(text) => text,
                _ => String::new(),
            })
        })?;
        if set != value {
            return Err(Error::Unavailable(format!(
                "the setting {name} was refused"
            )));
        }
    }
    if new {
        connection.execute_batch(&format!(
            "BEGIN EXCLUSIVE; {TABLES} ALTER TABLE request ADD COLUMN {OPERATION};
             PRAGMA application_id = {APPLICATION}; PRAGMA user_version = {SCHEMA}; COMMIT"
        ))?;
    }
    let sound: String = connection.pragma_query_value(None, "integrity_check", |row| row.get(0))?;
    if sound != "ok" {
        return Err(Error::Damaged);
    }
    let missing = match version {
        PROGRAMS_ONLY => format!("ALTER TABLE request ADD COLUMN {OPERATION};"),
        _ => String::new(),
    };
    if matches!(version, PROGRAMS_ONLY | WITH_CALLS) {
        connection.execute_batch(&format!(
            "BEGIN EXCLUSIVE; {missing} PRAGMA user_version = {SCHEMA}; COMMIT"
        ))?;
    }
    Ok(connection)
}

/// A value in the file that this program does not write.
fn damaged() -> rusqlite::Error {
    rusqlite::Error::InvalidQuery
}

fn address(text: &str) -> rusqlite::Result<Address> {
    text.parse().map_err(|_| damaged())
}

fn state(text: &str) -> rusqlite::Result<State> {
    State::parse(text).ok_or_else(damaged)
}

pub(crate) fn save_profile(
    tx: &Transaction,
    profile: &Profile,
    now: Moment,
) -> rusqlite::Result<()> {
    let address = profile.address.to_string();
    let body = serde_json::to_string(profile).map_err(|_| damaged())?;
    // The number of the entry is the revision, so it is never used again.
    note(tx, &address, "profile saved", now)?;
    tx.execute(
        "INSERT OR REPLACE INTO profile VALUES (?1, ?2, ?3)",
        params![address, tx.last_insert_rowid(), body],
    )?;
    Ok(())
}

pub(crate) fn remove_profile(
    tx: &Transaction,
    address: &Address,
    now: Moment,
) -> rusqlite::Result<bool> {
    let address = address.to_string();
    let removed = tx.execute("DELETE FROM profile WHERE address = ?1", [&address])? == 1;
    if removed {
        note(tx, &address, "profile removed", now)?;
    }
    Ok(removed)
}

fn note(tx: &Transaction, address: &str, reason: &str, now: Moment) -> rusqlite::Result<usize> {
    tx.execute(
        "INSERT INTO event (at, address, reason) VALUES (?1, ?2, ?3)",
        params![now.unix(), address, reason],
    )
}

pub(crate) fn profiles(tx: &Transaction) -> rusqlite::Result<Vec<(Profile, i64)>> {
    tx.prepare("SELECT body, revision FROM profile ORDER BY address")?
        .query_map([], |row| {
            let body: String = row.get(0)?;
            let profile = serde_json::from_str(&body).map_err(|_| damaged())?;
            Ok((profile, row.get(1)?))
        })?
        .collect()
}

pub(crate) fn profile(
    tx: &Transaction,
    address: &Address,
) -> rusqlite::Result<Option<(Profile, i64)>> {
    let mut all = profiles(tx)?;
    all.retain(|(profile, _)| profile.address == *address);
    Ok(all.pop())
}

fn source(row: &Row) -> rusqlite::Result<Source> {
    Ok(match row.get("server")? {
        None => Source::Session,
        Some(name) => Source::Server {
            name,
            connection: row.get("connection")?,
        },
    })
}

/// No request has come over a connection with a higher number.
pub(crate) fn last_connection(tx: &Transaction) -> rusqlite::Result<i64> {
    let query = "SELECT coalesce(max(connection), 0) FROM request";
    tx.query_row(query, [], |row| row.get(0))
}

fn record(row: &Row) -> rusqlite::Result<Record> {
    Ok(Record {
        id: row.get("id")?,
        source: source(row)?,
        account: row.get("account")?,
        attempt: row.get("attempt")?,
        task: row.get("task")?,
        operation: Operation::parse(&row.get::<_, String>("operation")?).ok_or_else(damaged)?,
        address: address(&row.get::<_, String>("address")?)?,
        state: state(&row.get::<_, String>("state")?)?,
        profile: row.get("profile")?,
        base: row.get("base")?,
        revision: row.get("revision")?,
        at: row.get("at")?,
        until: Moment::stored(row.get("running")?, row.get("wall")?),
    })
}

pub(crate) fn find(tx: &Transaction, id: &str) -> rusqlite::Result<Option<Record>> {
    tx.query_row("SELECT * FROM request WHERE id = ?1", [id], record)
        .optional()
}

/// The oldest first.
pub(crate) fn all_in(tx: &Transaction, states: &[State]) -> rusqlite::Result<Vec<Record>> {
    let mut all = Vec::new();
    for state in states {
        let mut query = tx.prepare("SELECT * FROM request WHERE state = ?1")?;
        for row in query.query_map([state.name()], record)? {
            all.push(row?);
        }
    }
    all.sort_by_key(|record| record.at);
    Ok(all)
}

pub(crate) fn add(
    tx: &Transaction,
    new: &Record,
    reason: &str,
    now: Moment,
) -> rusqlite::Result<()> {
    let (running, wall) = new.until.store();
    let (server, connection) = match &new.source {
        Source::Session => (None, None),
        Source::Server { name, connection } => (Some(name), Some(connection)),
    };
    tx.execute(
        "INSERT INTO request
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
        params![
            new.id,
            new.account,
            new.attempt,
            new.task,
            new.address.to_string(),
            new.state.name(),
            new.profile,
            new.base,
            new.revision,
            new.at,
            running,
            wall,
            server,
            connection,
            new.operation.name()
        ],
    )?;
    log(tx, &new.id, reason, None, now)
}

/// Move a request on and write it down.
pub(crate) fn change(
    tx: &Transaction,
    request: &Record,
    to: State,
    reason: &str,
    given: Option<Given>,
    now: Moment,
) -> rusqlite::Result<()> {
    let changed = tx.execute(
        "UPDATE request SET state = ?3 WHERE id = ?1 AND state = ?2",
        params![request.id, request.state.name(), to.name()],
    )?;
    if changed != 1 {
        return Err(damaged());
    }
    log(tx, &request.id, reason, given, now)
}

pub(crate) fn extend(tx: &Transaction, id: &str, until: Moment) -> rusqlite::Result<usize> {
    let (running, wall) = until.store();
    tx.execute(
        "UPDATE request SET running = ?2, wall = ?3 WHERE id = ?1",
        params![id, running, wall],
    )
}

fn log(
    tx: &Transaction,
    id: &str,
    reason: &str,
    given: Option<Given>,
    now: Moment,
) -> rusqlite::Result<()> {
    let given = given
        .map(|given| {
            serde_json::to_string(&Stored {
                base: given.base,
                entry: given.entry.0,
                fields: given.fields,
            })
        })
        .transpose()
        .map_err(|_| damaged())?;
    tx.execute(
        "INSERT INTO event (at, address, request, account, attempt, task, state, reason, given,
             server, connection)
         SELECT ?2, address, id, account, attempt, task, state, ?3, ?4, server, connection
         FROM request WHERE id = ?1",
        params![id, now.unix(), reason, given],
    )?;
    Ok(())
}

/// The latest first.
pub(crate) fn journal(
    tx: &Transaction,
    filter: &Filter,
    limit: u32,
) -> rusqlite::Result<Vec<Event>> {
    let project = filter
        .project
        .as_ref()
        .map(|name| format!("vault://{name}/"));
    tx.prepare(
        "SELECT * FROM event WHERE (?1 IS NULL OR substr(address, 1, length(?1)) = ?1)
         AND (?2 IS NULL OR attempt = ?2) AND (?3 IS NULL OR at >= ?3)
         AND (?4 IS NULL OR at <= ?4) AND (?5 IS NULL OR state = ?5)
         ORDER BY number DESC LIMIT ?6",
    )?
    .query_map(
        params![
            project,
            filter.attempt,
            filter.from,
            filter.to,
            filter.state.map(State::name),
            limit
        ],
        |row| {
            let given: Option<String> = row.get("given")?;
            let given = given
                .map(|text| serde_json::from_str::<Stored>(&text))
                .transpose()
                .map_err(|_| damaged())?;
            let known: Option<String> = row.get("state")?;
            let request: Option<String> = row.get("request")?;
            Ok(Event {
                number: row.get("number")?,
                at: row.get("at")?,
                address: address(&row.get::<_, String>("address")?)?,
                source: request.is_some().then(|| source(row)).transpose()?,
                request,
                account: row.get("account")?,
                attempt: row.get("attempt")?,
                task: row.get("task")?,
                state: known.as_deref().map(state).transpose()?,
                reason: row.get("reason")?,
                given: given.map(|given| Given {
                    base: given.base,
                    entry: Uuid(given.entry),
                    fields: given.fields,
                }),
            })
        },
    )?
    .collect()
}
