//! What the window needs beyond the contract of the store: the list of a
//! database and a new empty one.
use pepper_vault_codec::{Codec, Key, Refusal, Secret, Uuid};

/// The groups and entries of a database, without protected values.
pub struct Outline {
    pub root: Uuid,
    pub groups: Vec<GroupInfo>,
    pub entries: Vec<EntryInfo>,
}

pub struct GroupInfo {
    pub id: Uuid,
    pub parent: Option<Uuid>,
    pub name: Secret,
    pub bin: bool,
}

pub struct EntryInfo {
    pub id: Uuid,
    pub group: Uuid,
    pub title: Secret,
    pub username: Secret,
    pub url: Secret,
    pub modified: i64,
    pub in_bin: bool,
    pub fields: Vec<FieldInfo>,
    pub attachments: Vec<String>,
}

pub struct FieldInfo {
    pub name: String,
    pub protected: bool,
}

pub trait Browse: Codec {
    fn outline(&self, snapshot: &Self::Snapshot) -> Result<Outline, Refusal>;
}

/// A codec that the application can run on.
pub trait Engine: Browse + Clone + Send + 'static {
    /// False for the stand-in: the window says so.
    const ENCRYPTS: bool;

    /// The bytes of a new empty database with a recycle bin.
    fn create(&self, key: &Key, name: &str, now: i64) -> Result<Vec<u8>, Refusal>;
}
