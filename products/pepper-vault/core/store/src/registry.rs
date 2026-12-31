//! Accepted revisions in SQLite. Every doubt about the file, its schema or
//! the durability settings blocks its use.
use crate::files::Digest;
use crate::os;
use rusqlite::{Connection, ErrorCode, OpenFlags, OptionalExtension, TransactionBehavior, params};
use std::path::{Path, PathBuf};

const APPLICATION: i32 = 0x5056_5231;
const SCHEMA: i32 = 1;
/// The same with the table of the backup, which the first one adds.
const WITH_BACKUP: i32 = 2;
const TABLE: &str = "CREATE TABLE accepted (store TEXT PRIMARY KEY NOT NULL, \
    revision INTEGER NOT NULL, digest BLOB NOT NULL, seal BLOB NOT NULL) STRICT, WITHOUT ROWID";

const BACKUP: &str = "CREATE TABLE backup (store TEXT PRIMARY KEY NOT NULL, \
    time INTEGER NOT NULL, digest BLOB NOT NULL, phrase_changed INTEGER NOT NULL, \
    seal BLOB NOT NULL) STRICT, WITHOUT ROWID";

/// The row of the current revision. Replaced revisions are `vault@N`.
const NAME: &str = "vault";

/// The only row of the other table.
const BACKUP_NAME: &str = "backup";

/// EXTRA also flushes the directory after the rollback journal is removed.
/// Only macOS uses the two fullfsync settings.
pub(crate) const SETTINGS: [(&str, &str); 6] = [
    ("journal_mode", "delete"),
    ("synchronous", "3"),
    ("fullfsync", "1"),
    ("checkpoint_fullfsync", "1"),
    ("cell_size_check", "1"),
    ("trusted_schema", "0"),
];

/// Why the registry cannot be used.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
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

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Missing => f.write_str("missing"),
            Self::Damaged => f.write_str("damaged"),
            Self::UnknownSchema(version) => write!(f, "unknown schema {version}"),
            Self::Setting(name) => write!(f, "the setting {name} was refused"),
            Self::Stale => f.write_str("holds another revision"),
            Self::Unavailable(reason) => write!(f, "unavailable: {reason}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<rusqlite::Error> for Error {
    fn from(error: rusqlite::Error) -> Self {
        match error.sqlite_error_code() {
            Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase) => Self::Damaged,
            Some(_) => Self::Unavailable(error.to_string()),
            // A value of an unexpected type or size.
            None => Self::Damaged,
        }
    }
}

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        Self::Unavailable(error.to_string())
    }
}

type Result<T> = std::result::Result<T, Error>;

/// One accepted version of the database.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Accepted {
    pub revision: i64,
    pub id: Digest,
}

/// The last backup that was written and then opened again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Backup {
    /// Unix seconds, as the caller gave them.
    pub time: i64,
    /// The version in it. If another one is accepted now, the backup is older.
    pub id: Digest,
    /// The phrase of the database was changed since. **The present one may not
    /// open this backup**, only the one that was right at its time.
    pub phrase_changed: bool,
}

impl Backup {
    fn seal(&self) -> Digest {
        let name = format!("{BACKUP_NAME}, {}", self.phrase_changed);
        seal(&name, self.time, &self.id)
    }
}

#[derive(Debug)]
pub struct Registry(Connection);

/// SQLite pages have no checksum. Detect a changed value in a valid row.
fn seal(name: &str, number: i64, id: &Digest) -> Digest {
    let mut bytes = number.to_le_bytes().to_vec();
    bytes.extend(id.0);
    bytes.extend(name.as_bytes());
    Digest::of(&bytes)
}

fn suffixed(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}

impl Registry {
    /// Create an empty registry. To replace a missing one is the owner's
    /// decision. Fails if there is one.
    pub fn create(path: &Path) -> Result<Self> {
        let draft = suffixed(path, ".new");
        os::remove(&draft)?;
        os::remove(&suffixed(&draft, "-journal"))?;
        drop(os::create(&draft)?);
        let connection = Connection::open_with_flags(&draft, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        configure(&connection)?;
        connection.execute_batch(&format!(
            "BEGIN IMMEDIATE; {TABLE}; PRAGMA application_id = {APPLICATION}; \
             PRAGMA user_version = {SCHEMA}; COMMIT"
        ))?;
        connection.close().map_err(|(_, error)| error)?;
        // The journal of a registry that is gone would be played back into
        // the new one and bring the old rows back.
        if !os::exists(path)? {
            os::remove(&suffixed(path, "-journal"))?;
        }
        os::rename_new(&draft, path)?;
        os::flush_entry(path)?;
        Self::open(path)
    }

    pub fn open(path: &Path) -> Result<Self> {
        if !os::exists(path)? {
            return Err(Error::Missing);
        }
        let connection = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        // Look at the version before anything that could write.
        let pragma = |name| connection.pragma_query_value(None, name, |row| row.get::<_, i32>(0));
        if pragma("application_id")? != APPLICATION {
            return Err(Error::Damaged);
        }
        let tables: &[&str] = match pragma("user_version")? {
            SCHEMA => &[TABLE],
            WITH_BACKUP => &[TABLE, BACKUP],
            other => return Err(Error::UnknownSchema(other)),
        };
        configure(&connection)?;
        let texts = |query: &str| -> rusqlite::Result<Vec<String>> {
            connection
                .prepare(query)?
                .query_map([], |row| row.get(0))?
                .collect()
        };
        // Damage in the table of the backup alone costs its record, not the
        // database.
        let sound = texts("PRAGMA integrity_check")? == ["ok"]
            || tables.contains(&BACKUP) && texts("PRAGMA integrity_check(accepted)")? == ["ok"];
        if !sound || texts("SELECT sql FROM sqlite_schema ORDER BY name")? != tables {
            return Err(Error::Damaged);
        }
        let registry = Self(connection);
        if !complete(&registry.rows()?) {
            return Err(Error::Damaged);
        }
        Ok(registry)
    }

    /// The last verified backup, or `None` if there was none yet. An error is
    /// neither: there was one, or nobody can tell.
    pub fn backup(&self) -> Result<Option<Backup>> {
        load_backup(&self.0)
    }

    /// Remember a verified backup instead of the one before. An older program
    /// does not know the table and refuses the registry from then on.
    pub fn backed_up(&mut self, backup: &Backup) -> Result<()> {
        let transaction = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        // Made anew, whatever the one before holds.
        transaction.execute_batch(&format!(
            "DROP TABLE IF EXISTS backup; {BACKUP}; PRAGMA user_version = {WITH_BACKUP}"
        ))?;
        store_backup(&transaction, backup)?;
        Ok(transaction.commit()?)
    }

    /// Every row under its name, each with its seal checked.
    pub(crate) fn rows(&self) -> Result<Vec<(String, Accepted)>> {
        let mut query = self
            .0
            .prepare("SELECT store FROM accepted ORDER BY store")?;
        let names: Vec<String> = query
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let row = |name: String| {
            let accepted = load(&self.0, &name)?.ok_or(Error::Damaged)?;
            Ok((name, accepted))
        };
        names.into_iter().map(row).collect()
    }

    /// The current revision, or `None` if the setup did not finish.
    pub fn accepted(&self) -> Result<Option<Accepted>> {
        load(&self.0, NAME)
    }

    /// The latest earlier revision that was this version.
    pub fn earlier(&self, current: &Accepted, id: &Digest) -> Result<Option<i64>> {
        Ok(self
            .rows()?
            .iter()
            .filter(|(_, row)| row.id == *id)
            .filter_map(|(name, _)| numbered(name))
            .filter(|revision| *revision < current.revision)
            .max())
    }

    /// Record the next revision after `current`. The row of the replaced
    /// one is written first, so that it is known later. When this returns,
    /// SQLite has committed and flushed both. After an error only a new look
    /// tells whether the last commit went through. With `phrase_changed` the
    /// record of the backup says so from the same commit on.
    pub fn accept(
        &mut self,
        current: Option<&Accepted>,
        id: Digest,
        phrase_changed: bool,
    ) -> Result<Accepted> {
        if let Some(current) = current {
            self.remember(current)?;
        }
        let expected = current.map_or(0, |row| row.revision);
        self.write(NAME, expected, id, phrase_changed)
    }

    /// Record `current` among the earlier revisions.
    pub(crate) fn remember(&mut self, current: &Accepted) -> Result<()> {
        let name = format!("{NAME}@{}", current.revision);
        let seen = load(&self.0, &name)?;
        if seen.map(|row| row.id) != Some(current.id) {
            let expected = seen.map_or(0, |row| row.revision);
            self.write(&name, expected, current.id, false)?;
        }
        Ok(())
    }

    fn write(
        &mut self,
        name: &str,
        expected: i64,
        id: Digest,
        phrase_changed: bool,
    ) -> Result<Accepted> {
        let transaction = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if load(&transaction, name)?.map_or(0, |row| row.revision) != expected {
            return Err(Error::Stale);
        }
        let next = Accepted {
            revision: expected + 1,
            id,
        };
        transaction.execute(
            "INSERT OR REPLACE INTO accepted VALUES (?1, ?2, ?3, ?4)",
            params![
                name,
                next.revision,
                next.id.0,
                seal(name, next.revision, &next.id).0
            ],
        )?;
        if phrase_changed {
            match load_backup(&transaction) {
                Ok(Some(mut backup)) => {
                    backup.phrase_changed = true;
                    store_backup(&transaction, &backup)?;
                }
                // A damaged one says nothing that could be wrong now.
                Ok(None) | Err(Error::Damaged) => (),
                Err(error) => return Err(error),
            }
        }
        transaction.commit()?;
        Ok(next)
    }
}

/// The number in the name of an earlier revision.
fn numbered(name: &str) -> Option<i64> {
    let digits = name.strip_prefix(NAME)?.strip_prefix('@')?;
    // Only the spelling that `accept` writes.
    digits
        .parse()
        .ok()
        .filter(|n: &i64| n.to_string() == digits)
}

/// Every revision up to the current one has its row, and there is no other.
/// Without this check a lost row would turn an old version into a foreign
/// one. An interrupted `accept` may have recorded the current revision among
/// the earlier ones already.
fn complete(rows: &[(String, Accepted)]) -> bool {
    let Some((_, current)) = rows.iter().find(|(name, _)| name == NAME) else {
        // The setup writes the current row first.
        return rows.is_empty();
    };
    let mut earlier: Vec<_> = rows
        .iter()
        .filter(|(name, _)| name != NAME)
        .map(|(name, row)| (numbered(name), row.id))
        .collect();
    earlier.sort_unstable();
    if earlier.last() == Some(&(Some(current.revision), current.id)) {
        earlier.pop();
    }
    earlier.len() as i64 == current.revision - 1
        && (1..)
            .zip(&earlier)
            .all(|(n, (number, _))| *number == Some(n))
}

fn load(connection: &Connection, name: &str) -> Result<Option<Accepted>> {
    let row = connection
        .query_row(
            "SELECT revision, digest, seal FROM accepted WHERE store = ?1",
            [name],
            |row| {
                let accepted = Accepted {
                    revision: row.get(0)?,
                    id: Digest(row.get(1)?),
                };
                Ok((accepted, Digest(row.get(2)?)))
            },
        )
        .optional()?;
    match row {
        Some((accepted, stored)) if seal(name, accepted.revision, &accepted.id) != stored => {
            Err(Error::Damaged)
        }
        row => Ok(row.map(|(accepted, _)| accepted)),
    }
}

fn load_backup(connection: &Connection) -> Result<Option<Backup>> {
    let schema: i32 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if schema == SCHEMA {
        return Ok(None);
    }
    // The table comes with its row, so a missing one is damage.
    let (backup, stored) = connection.query_row(
        "SELECT time, digest, phrase_changed, seal FROM backup WHERE store = ?1",
        [BACKUP_NAME],
        |row| {
            let backup = Backup {
                time: row.get(0)?,
                id: Digest(row.get(1)?),
                phrase_changed: row.get(2)?,
            };
            Ok((backup, Digest(row.get(3)?)))
        },
    )?;
    match backup.seal() == stored {
        true => Ok(Some(backup)),
        false => Err(Error::Damaged),
    }
}

fn store_backup(connection: &Connection, backup: &Backup) -> Result<()> {
    connection.execute(
        "INSERT OR REPLACE INTO backup VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            BACKUP_NAME,
            backup.time,
            backup.id.0,
            backup.phrase_changed,
            backup.seal().0
        ],
    )?;
    Ok(())
}

/// Set and read back each setting. SQLite ignores what it does not support.
fn configure(connection: &Connection) -> Result<()> {
    for (name, value) in SETTINGS {
        connection.execute_batch(&format!("PRAGMA {name} = {value}"))?;
        if setting(connection, name)? != value {
            return Err(Error::Setting(name));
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
    pub fn setting(&self, name: &str) -> rusqlite::Result<String> {
        setting(&self.0, name)
    }
}
