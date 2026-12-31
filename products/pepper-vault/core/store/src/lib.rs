//! Keeps one encrypted database file and knows which version of it the owner
//! has accepted. See ../README.md for the steps, the blocks and the limits.
//!
//! The format is the codec's business: this crate sees a database only
//! through the contract in `pepper-vault-codec`.
mod files;
mod os;
mod prepare;
mod registry;
#[cfg(test)]
mod tests;
mod vault;

pub use files::{Conflict, Digest, Error as FileError, LIMIT, Resting};
pub use prepare::{Failure, Prepared, Step, prepare};
pub use registry::{Accepted, Backup, Error as RegistryError};
pub use vault::{
    BackedUp, Block, Choice, Compared, Comparison, Decision, Disk, Error, KeyError, Opened, Phrase,
    Place, Side, Status, Vault, Verified, WAITING, Waiting, WaitingCopy,
};
