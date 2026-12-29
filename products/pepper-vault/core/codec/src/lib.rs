//! The contract between the store and the codec of a database file.
//!
//! The codec knows the format and works on bytes in memory. The store knows
//! files and revisions and sees a database only through [`Codec`]. There is
//! no codec for KDBX here yet. See ../README.md.
#![forbid(clippy::disallowed_methods, clippy::disallowed_types)]

mod refusal;
mod secret;

pub use refusal::{Reason, Refusal};
pub use secret::{Key, Secret};
pub use zeroize::ZeroizeOnDrop;

/// Identity of an entry or a group inside one database.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Uuid(pub [u8; 16]);

/// One change of a database. Everything the owner enters as a value is a
/// [`Secret`]. Names and identities are not: `Debug` prints them.
#[derive(Debug)]
pub enum Edit {
    /// Add a field or replace its value and protection.
    SetField {
        entry: Uuid,
        name: String,
        value: Secret,
        protected: bool,
    },
    RemoveField {
        entry: Uuid,
        name: String,
    },
    /// Add an entry with the five standard fields. The codec chooses its
    /// identity.
    AddEntry {
        group: Uuid,
        title: Secret,
        username: Secret,
        password: Secret,
        url: Secret,
        notes: Secret,
    },
    RemoveEntry {
        entry: Uuid,
    },
    /// Add an attachment or replace its content.
    SetAttachment {
        entry: Uuid,
        name: String,
        content: Secret,
    },
    RemoveAttachment {
        entry: Uuid,
        name: String,
    },
}

/// Reads and writes one database format.
///
/// The bytes of a file are untrusted. Every operation either succeeds as a
/// whole or refuses with a reason: there is no partial result. No operation
/// touches the file system.
pub trait Codec {
    /// A decrypted database. It never changes: an edit makes a new one. The
    /// bound asks the codec to erase its copies of the values. What a library
    /// below it leaves in memory is for the codec to find out and to report.
    type Snapshot: ZeroizeOnDrop;

    /// Authenticate and read a complete file.
    fn open(&self, file: &[u8], key: &Key) -> Result<Self::Snapshot, Refusal>;

    /// The current value of one field.
    fn read(&self, snapshot: &Self::Snapshot, entry: Uuid, field: &str) -> Result<Secret, Refusal>;

    /// Apply the edits in order, all or none. `now` is the time of the change
    /// in Unix seconds. Refuses if there is no edit.
    fn edit(
        &self,
        snapshot: &Self::Snapshot,
        edits: &[Edit],
        now: i64,
    ) -> Result<Self::Snapshot, Refusal>;

    /// Encrypt a snapshot with fresh randomness into a complete file. Refuses
    /// if the file would not keep everything that the database holds.
    fn encode(&self, snapshot: &Self::Snapshot, key: &Key) -> Result<Vec<u8>, Refusal>;

    /// Read `file` anew and refuse unless it holds exactly what `expected`
    /// holds. The store asks this about new bytes and about every file that
    /// it has reread from disk. Defaults that a save only spells out are not
    /// a difference.
    fn check(&self, file: &[u8], key: &Key, expected: &Self::Snapshot) -> Result<(), Refusal>;
}
