//! Drafts of entries from the bytes of a TXT or dotenv file. See ../README.md.
//!
//! Pure logic: without `std` there are no files, no network, no processes and
//! no environment here. What cannot be read in one way only is not guessed. It
//! is an [`Issue`], and there are no drafts until the owner has settled each.
#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

mod decide;
mod decode;
mod dotenv;
mod environment;
mod import;
mod labels;
mod report;
mod text;
mod value;

pub use decide::{Decision, Refused, Take, Title};
pub use decode::{Encoding, LIMIT, Refusal};
pub use environment::Environment;
pub use import::{Custom, Draft, Format, Import, Name};
pub use report::{Doubt, DraftInfo, FieldInfo, Issue, Kind, LineInfo, Report, Role};
