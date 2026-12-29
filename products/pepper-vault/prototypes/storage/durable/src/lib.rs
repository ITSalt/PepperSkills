//! Durable replacement of one encrypted file and the registry of accepted
//! revisions. This layer treats the file as opaque bytes. See report.md for
//! the measured guarantees and their limits.
pub mod os;
pub mod registry;
mod store;
#[cfg(test)]
mod tests;

pub use store::{Conflict, Error, LIMIT, Snapshot, Store};

pub type Digest = [u8; 32];

pub fn digest(bytes: &[u8]) -> Digest {
    use sha2::Digest as _;
    sha2::Sha256::digest(bytes).into()
}

/// Interruption points. The hook exists only in the unit test build.
#[cfg(not(test))]
fn step(_: &str) {}

#[cfg(test)]
fn step(name: &str) {
    let hook = tests::HOOK.take();
    if let Some(mut hook) = hook {
        hook(name);
        tests::HOOK.set(Some(hook));
    }
}
