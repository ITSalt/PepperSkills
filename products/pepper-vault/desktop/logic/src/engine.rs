//! What the window needs beyond the contract of the codec: a new database.
use pepper_vault_codec::kdbx::Kdbx;
use pepper_vault_codec::{Browse, Key, Refusal};

/// A codec that the application can run on.
pub trait Engine: Browse<Snapshot: Send> + Clone + Send + 'static {
    /// The bytes of a new empty database with a recycle bin.
    fn create(&self, key: &Key, name: &str, now: i64) -> Result<Vec<u8>, Refusal>;
}

impl Engine for Kdbx {
    fn create(&self, key: &Key, name: &str, now: i64) -> Result<Vec<u8>, Refusal> {
        Kdbx::create(self, key, name, now)
    }
}
