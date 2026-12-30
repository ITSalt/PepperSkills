//! An agent asks for an action by its address, the owner confirms it, and the
//! agent learns only how it ended. See ../README.md.
#![forbid(unsafe_code)]

pub mod client;
mod controller;
pub mod mcp;
mod profile;
mod quiet;
mod registry;
#[cfg(unix)]
mod server;
#[cfg(unix)]
mod socket;
mod traits;
pub mod wire;

pub use controller::{Asked, Controller, Grant, Moment, Parts, Waiting};
pub use profile::{Address, Delivery, Environment, Field, Fingerprint, Profile, Program, Rule};
pub use quiet::quietly;
pub use registry::{Error, Event, Filter, Given};
#[cfg(unix)]
pub use server::Server;
pub use traits::{Caller, Executor, Input, Outcome, Source, Subject, Values};
pub use wire::State;
