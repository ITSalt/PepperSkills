//! What a database holds, for showing its tree: names and identities, and of
//! the values only those that a list of entries shows.
use crate::{Codec, Refusal, Secret, Uuid};

/// The groups and the live entries of a database. Earlier versions of an
/// entry are not listed.
#[derive(Debug)]
pub struct Outline {
    /// The root group. It is the first of `groups` and has no parent.
    pub root: Uuid,
    /// Every group, a parent before the groups in it.
    pub groups: Vec<GroupInfo>,
    /// Every entry, those in the recycle bin too.
    pub entries: Vec<EntryInfo>,
}

#[derive(Debug)]
pub struct GroupInfo {
    pub id: Uuid,
    /// `None` for the root group only.
    pub parent: Option<Uuid>,
    pub name: Secret,
    /// This group is the recycle bin itself. What lies in it is found by
    /// `parent`.
    pub bin: bool,
}

#[derive(Debug)]
pub struct EntryInfo {
    pub id: Uuid,
    /// The group that directly holds the entry.
    pub group: Uuid,
    /// The fields `Title`, `UserName` and `URL`, empty where there is none.
    pub title: Secret,
    pub username: Secret,
    pub url: Secret,
    /// The last change in Unix seconds, 0 if the entry does not state it.
    pub modified: i64,
    /// The entry lies in the recycle bin, at any depth.
    pub in_bin: bool,
    /// Every field in the order of the entry, the three above too. A value
    /// is read with `Codec::read`.
    pub fields: Vec<FieldInfo>,
    /// The names of the attachments.
    pub attachments: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldInfo {
    pub name: String,
    pub protected: bool,
}

/// Where an entry in the recycle bin lay before, for offering that group
/// when the entry is returned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FormerGroup {
    pub entry: Uuid,
    /// The group that the file names as the one the entry came from. It is
    /// in the database and lies outside the recycle bin.
    pub group: Uuid,
}

/// A codec that can list what a database holds.
pub trait Browse: Codec {
    /// The tree of groups and entries of a snapshot, read-only ones too.
    fn outline(&self, snapshot: &Self::Snapshot) -> Result<Outline, Refusal>;

    /// For the entries in the recycle bin, at any depth, the group that each
    /// came from: only where the file names one that is still in the
    /// database and lies outside the bin. An entry that is not listed has no
    /// such group, and the owner has to choose one.
    ///
    /// The list that is given here, an empty one, does not say that no entry
    /// has a former group. It says that this codec does not tell.
    fn former_groups(&self, snapshot: &Self::Snapshot) -> Result<Vec<FormerGroup>, Refusal> {
        let _ = snapshot;
        Ok(Vec::new())
    }
}
