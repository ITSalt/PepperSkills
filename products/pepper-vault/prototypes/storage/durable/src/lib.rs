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

/// Interruption points. Without the hook they cost nothing.
#[cfg(not(any(test, feature = "steps")))]
fn step(_: &str) {}

#[cfg(any(test, feature = "steps"))]
use steps::step;

/// The hook behind the interruption points: for the unit tests here and,
/// with the `steps` feature, for the tests of a caller. Never in a release.
#[cfg(any(test, feature = "steps"))]
pub mod steps {
    use std::cell::Cell;

    pub type Hook = Box<dyn FnMut(&str)>;

    thread_local! {
        pub static HOOK: Cell<Option<Hook>> = const { Cell::new(None) };
    }

    /// Tell the hook of this thread that `name` was reached. A caller may
    /// report its own steps in the same sequence.
    pub fn step(name: &str) {
        let hook = HOOK.take();
        if let Some(mut hook) = hook {
            hook(name);
            HOOK.set(Some(hook));
        }
    }
}
