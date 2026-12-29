//! Accepted revisions in SQLite. Every doubt about the file, its schema or
//! the durability settings blocks automation.
use crate::{Digest, digest, os, step};
use rusqlite::{Connection, ErrorCode, OpenFlags, OptionalExtension, TransactionBehavior, params};
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

const APPLICATION: i32 = 0x5056_5231;
const SCHEMA: i32 = 1;
const TABLE: &str = "CREATE TABLE accepted (store TEXT PRIMARY KEY NOT NULL, \
    revision INTEGER NOT NULL, digest BLOB NOT NULL, seal BLOB NOT NULL) STRICT, WITHOUT ROWID";

/// EXTRA also flushes the directory after the rollback journal is removed.
/// Only macOS uses the two fullfsync settings.
const SETTINGS: [(&str, &str); 6] = [
    ("journal_mode", "delete"),
    ("synchronous", "3"),
    ("fullfsync", "1"),
    ("checkpoint_fullfsync", "1"),
    ("cell_size_check", "1"),
    ("trusted_schema", "0"),
];

/// Why automation must stay off.
#[derive(Clone, Debug, PartialEq)]
pub enum Blocked {
    Missing,
    Damaged,
    UnknownSchema(i32),
    /// SQLite did not accept this durability setting.
    Setting(&'static str),
    /// The stored revision is not the expected one.
    Stale,
    /// Locked by another process, no space, no rights and similar.
    Unavailable(String),
}

impl std::fmt::Display for Blocked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for Blocked {}

impl From<rusqlite::Error> for Blocked {
    fn from(error: rusqlite::Error) -> Self {
        match error.sqlite_error_code() {
            Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase) => Self::Damaged,
            Some(_) => Self::Unavailable(error.to_string()),
            // A value of an unexpected type or size.
            None => Self::Damaged,
        }
    }
}

impl From<std::io::Error> for Blocked {
    fn from(error: std::io::Error) -> Self {
        Self::Unavailable(error.to_string())
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Accepted {
    pub revision: i64,
    pub digest: Digest,
}

#[derive(Debug)]
pub struct Registry(Connection);

/// SQLite pages have no checksum. Detect a changed value in a valid row.
fn seal(store: &str, accepted: &Accepted) -> Digest {
    let mut bytes = accepted.revision.to_le_bytes().to_vec();
    bytes.extend(accepted.digest);
    bytes.extend(store.as_bytes());
    digest(&bytes)
}

impl Registry {
    /// Create an empty registry during setup. Never call this to replace a
    /// missing one: that needs a review by the owner.
    pub fn create(path: &Path) -> Result<Self, Blocked> {
        let mut draft = path.as_os_str().to_owned();
        draft.push(".new");
        let draft = Path::new(&draft);
        match fs::remove_file(draft) {
            Err(error) if error.kind() != ErrorKind::NotFound => return Err(error.into()),
            _ => (),
        }
        os::create(draft)?;
        let connection = Connection::open_with_flags(draft, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        configure(&connection)?;
        connection.execute_batch(&format!(
            "BEGIN IMMEDIATE; {TABLE}; PRAGMA application_id = {APPLICATION}; \
             PRAGMA user_version = {SCHEMA}; COMMIT"
        ))?;
        connection.close().map_err(|(_, error)| error)?;
        step("registry-drafted");
        os::rename_new(draft, path)?;
        step("registry-renamed");
        os::sync_entry(path)?;
        Self::open(path)
    }

    pub fn open(path: &Path) -> Result<Self, Blocked> {
        match fs::metadata(path) {
            Err(error) if error.kind() == ErrorKind::NotFound => return Err(Blocked::Missing),
            other => other?,
        };
        let connection = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        // Look at the version before anything that could write.
        let pragma = |name| connection.pragma_query_value(None, name, |row| row.get::<_, i32>(0));
        if pragma("application_id")? != APPLICATION {
            return Err(Blocked::Damaged);
        }
        match pragma("user_version")? {
            SCHEMA => (),
            other => return Err(Blocked::UnknownSchema(other)),
        }
        configure(&connection)?;
        let texts = |query: &str| -> rusqlite::Result<Vec<String>> {
            connection
                .prepare(query)?
                .query_map([], |row| row.get(0))?
                .collect()
        };
        if texts("PRAGMA integrity_check")? != ["ok"]
            || texts("SELECT sql FROM sqlite_schema")? != [TABLE]
        {
            return Err(Blocked::Damaged);
        }
        let registry = Self(connection);
        for store in registry.stores()? {
            registry.accepted(&store)?;
        }
        Ok(registry)
    }

    pub fn stores(&self) -> Result<Vec<String>, Blocked> {
        let mut query = self
            .0
            .prepare("SELECT store FROM accepted ORDER BY store")?;
        let rows = query.query_map([], |row| row.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn accepted(&self, store: &str) -> Result<Option<Accepted>, Blocked> {
        load(&self.0, store)
    }

    /// Record the next revision. When this returns, SQLite has committed and
    /// flushed it. `expected` is the current revision, zero for a new store.
    pub fn accept(&mut self, store: &str, expected: i64, digest: Digest) -> Result<i64, Blocked> {
        let transaction = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if load(&transaction, store)?.map_or(0, |row| row.revision) != expected {
            return Err(Blocked::Stale);
        }
        let next = Accepted {
            revision: expected + 1,
            digest,
        };
        transaction.execute(
            "INSERT OR REPLACE INTO accepted VALUES (?1, ?2, ?3, ?4)",
            params![store, next.revision, next.digest, seal(store, &next)],
        )?;
        step("registry-written");
        transaction.commit()?;
        step("registry-committed");
        Ok(next.revision)
    }
}

fn load(connection: &Connection, store: &str) -> Result<Option<Accepted>, Blocked> {
    let row = connection
        .query_row(
            "SELECT revision, digest, seal FROM accepted WHERE store = ?1",
            [store],
            |row| {
                let accepted = Accepted {
                    revision: row.get(0)?,
                    digest: row.get(1)?,
                };
                Ok((accepted, row.get::<_, Digest>(2)?))
            },
        )
        .optional()?;
    match row {
        Some((accepted, stored)) if seal(store, &accepted) != stored => Err(Blocked::Damaged),
        row => Ok(row.map(|(accepted, _)| accepted)),
    }
}

/// Set and read back each setting. SQLite ignores what it does not support.
fn configure(connection: &Connection) -> Result<(), Blocked> {
    for (name, value) in SETTINGS {
        connection.execute_batch(&format!("PRAGMA {name} = {value}"))?;
        if setting(connection, name)? != value {
            return Err(Blocked::Setting(name));
        }
    }
    Ok(())
}

pub(crate) fn setting(connection: &Connection, name: &str) -> rusqlite::Result<String> {
    connection.pragma_query_value(None, name, |row| {
        Ok(match row.get_ref(0)? {
            rusqlite::types::ValueRef::Integer(number) => number.to_string(),
            other => other.as_str()?.to_owned(),
        })
    })
}

#[cfg(test)]
impl Registry {
    pub(crate) fn settings(&self) -> Vec<(&'static str, String)> {
        SETTINGS
            .iter()
            .map(|(name, _)| (*name, setting(&self.0, name).unwrap()))
            .collect()
    }
}
