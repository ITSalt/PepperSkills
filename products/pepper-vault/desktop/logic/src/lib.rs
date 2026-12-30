//! Everything the window does, without a window: requests come in as JSON
//! and answers go out as JSON. See ../README.md.
//!
//! The page never names a path and never gets a protected value unless the
//! owner asked to see that one. Nothing here writes a log.
mod browse;
mod clip;
mod desk;
mod failure;
mod generator;
mod settings;
#[cfg(any(test, feature = "standin"))]
mod standin;

pub use browse::{Browse, Engine, EntryInfo, FieldInfo, GroupInfo, Outline};
pub use clip::Clipboard;
pub use desk::{CLIPBOARD_SECONDS, Desk, Host, IDLE_SECONDS, Moment};
pub use failure::{CODES, Code, Failure, Saved};
pub use settings::Language;
#[cfg(any(test, feature = "standin"))]
pub use standin::Standin;
