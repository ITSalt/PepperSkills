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

/// A codec that can list what a database holds.
pub trait Browse: Codec {
    /// The tree of groups and entries of a snapshot, read-only ones too.
    fn outline(&self, snapshot: &Self::Snapshot) -> Result<Outline, Refusal>;
}
