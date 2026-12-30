//! The contract between the store and the codec of a database file.
//!
//! The codec knows the format and works on bytes in memory. The store knows
//! files and revisions and sees a database only through [`Codec`]. The codec
//! for KDBX is [`kdbx`], behind the feature of that name. See README.md.
#![forbid(clippy::disallowed_methods, clippy::disallowed_types)]

mod difference;
#[cfg(feature = "kdbx")]
pub mod kdbx;
mod outline;
mod refusal;
mod secret;

pub use difference::{Change, Difference, Parent, Place};
pub use outline::{Browse, EntryInfo, FieldInfo, FormerGroup, GroupInfo, Outline};
pub use refusal::{ReadOnly, Reason, Refusal};
pub use secret::{Key, Secret};
pub use zeroize::ZeroizeOnDrop;

/// Identity of an entry or a group inside one database.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Uuid(pub [u8; 16]);

/// One change of a database. Everything the owner enters as a value is a
/// [`Secret`]. Names and identities are not: `Debug` prints them.
///
/// An entry, group, field or attachment that is not there is refused as
/// `NotFound`. Setting or removing a field or an attachment also keeps the
/// former state of the entry in its history and sets its times. Moving it,
/// into the recycle bin too, sets the time of the move and the group that it
/// came from. A comparison lists these places as well.
#[derive(Debug)]
pub enum Edit {
    /// Replace the value and the protection of a field in its place, or add
    /// the field after the others.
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
    /// Add an entry with the five standard fields `Title`, `UserName`,
    /// `Password`, `URL` and `Notes`, of which only `Password` is protected.
    /// The caller chooses its identity at random, so that later edits, in the
    /// same list too, can name it. The codec refuses as `InvalidEdit` one that
    /// is all zeros or that the database knows already: of an entry, of a
    /// group, the root group included, or in a deletion mark.
    AddEntry {
        entry: Uuid,
        group: Uuid,
        title: Secret,
        username: Secret,
        password: Secret,
        url: Secret,
        notes: Secret,
    },
    /// Move an entry into the recycle bin. An entry that is there already, or
    /// in a database that keeps none, is removed for good and leaves a
    /// deletion mark. It takes along the attachments that it named and that
    /// no other entry and no earlier version names. `InvalidEdit` if the bin
    /// is enabled but missing.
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
    /// Add an empty group in `parent`, behind the groups that are there. The
    /// caller chooses its identity at random, as for a new entry, and the
    /// codec refuses the same identities as `InvalidEdit`. The name is text
    /// and not empty.
    AddGroup {
        group: Uuid,
        parent: Uuid,
        name: Secret,
    },
    /// Give a group another name and set the times of its last change and
    /// access. Any group can be named: the root group, whose name is not
    /// the name of the database, and the recycle bin too.
    RenameGroup {
        group: Uuid,
        name: Secret,
    },
    /// Move an entry into another group, behind the entries that are there.
    /// The entry keeps the group that it came from and the time of the move,
    /// and nothing else of it changes: no earlier version is added. Moving
    /// an entry out of the recycle bin is how it is returned. A move into
    /// the group that holds the entry already changes nothing.
    MoveEntry {
        entry: Uuid,
        group: Uuid,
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

    /// Authenticate and read a complete file. A database that must not be
    /// saved opens all the same: ask `read_only`. A file whose content is
    /// ambiguous, such as two fields of one name in an entry, is refused.
    fn open(&self, file: &[u8], key: &Key) -> Result<Self::Snapshot, Refusal>;

    /// Why this database can be read but must not be saved, or `None`. The
    /// codec settles this while opening, by a trial save if it needs one.
    /// `edit` and `encode` refuse such a snapshot with the same cause.
    fn read_only(&self, snapshot: &Self::Snapshot) -> Option<ReadOnly>;

    /// The current value of one field. `NotFound` if there is no such entry
    /// or field. Entries in the recycle bin can be read too.
    fn read(&self, snapshot: &Self::Snapshot, entry: Uuid, field: &str) -> Result<Secret, Refusal>;

    /// Apply the edits in order, all or none. `now` is the time of the change
    /// in Unix seconds. Refuses if there is no edit.
    fn edit(
        &self,
        snapshot: &Self::Snapshot,
        edits: &[Edit],
        now: i64,
    ) -> Result<Self::Snapshot, Refusal>;

    /// Encrypt a snapshot with fresh randomness into a complete file that
    /// `key` opens. Refuses if the file would not keep everything that the
    /// database holds.
    fn encode(&self, snapshot: &Self::Snapshot, key: &Key) -> Result<Vec<u8>, Refusal>;

    /// Read `file` anew and refuse unless it holds what `expected` holds,
    /// that is, unless `compare` finds no difference between them. The store
    /// asks this about new bytes and about every file that it has reread from
    /// disk. A file that does not open is refused as `open` refuses it, one
    /// with other content as `Mismatch`. Read-only databases can be checked.
    fn check(&self, file: &[u8], key: &Key, expected: &Self::Snapshot) -> Result<(), Refusal>;

    /// What changed from `before` to `after`, each difference once and in no
    /// particular order. An empty list means that there is no difference.
    /// Works for read-only snapshots and for files with different keys too. A
    /// comparison that cannot be completed is a refusal and never a shorter
    /// list.
    ///
    /// Not a difference: defaults that a save only spells out, the order of
    /// groups and of entries inside their group, and how the file is
    /// encrypted and compressed.
    fn compare(
        &self,
        before: &Self::Snapshot,
        after: &Self::Snapshot,
    ) -> Result<Vec<Difference>, Refusal>;
}
