//! Everything the window does, without a window: requests come in as JSON
//! and answers go out as JSON. See ../README.md.
//!
//! The page never names a path and never gets a protected value unless the
//! owner asked to see that one. Nothing here writes a log.
pub mod agents;
mod choosing;
mod clip;
mod dates;
mod desk;
mod engine;
mod failure;
mod generator;
mod importing;
mod pending;
mod settings;
mod shape;
#[cfg(any(test, feature = "standin"))]
mod standin;
pub mod update;

pub use clip::Clipboard;
pub use desk::{CLIPBOARD_SECONDS, Desk, Host, IDLE_SECONDS, Moment, Pick};
pub use engine::Engine;
pub use failure::{CODES, Code, Failure, Saved};
pub use pepper_vault_codec::kdbx::Kdbx;
pub use settings::Language;
#[cfg(any(test, feature = "standin"))]
pub use standin::Standin;
