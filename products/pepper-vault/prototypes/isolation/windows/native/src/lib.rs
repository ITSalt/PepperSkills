//! What the programs of the Windows boundary stand share. All data is synthetic.
//!
//! `requests` and `settings` are plain Rust and tested on every platform. `sys` wraps Win32.
pub mod requests;
pub mod settings;
#[cfg(windows)]
pub mod sys;
