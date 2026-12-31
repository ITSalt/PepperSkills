//! An agent asks for an action by its address, the owner confirms it, and the
//! agent learns only how it ended. See ../README.md.
#![forbid(unsafe_code)]

#[cfg(all(unix, feature = "controller"))]
mod channel;
pub mod client;
#[cfg(feature = "controller")]
mod controller;
#[cfg(unix)]
mod frame;
pub mod mcp;
#[cfg_attr(not(feature = "controller"), allow(dead_code))]
mod profile;
#[cfg(feature = "controller")]
mod quiet;
#[cfg(feature = "controller")]
mod registry;
#[cfg(unix)]
pub mod relay;
#[cfg(all(unix, feature = "controller"))]
mod server;
#[cfg(unix)]
mod socket;
#[cfg(feature = "controller")]
mod traits;
pub mod wire;

#[cfg(all(unix, feature = "controller"))]
pub use channel::{Channel, Host, Link, Trouble, install, put_receiver, whereabouts};
#[cfg(feature = "controller")]
pub use controller::{Asked, Controller, Grant, Moment, Parts, Waiting};
pub use profile::{
    Action, Address, ApiCall, Authorization, Delivery, Deployment, Environment, Field, Fingerprint,
    Profile, Program, Rule,
};
#[cfg(feature = "controller")]
pub use quiet::quietly;
#[cfg(feature = "controller")]
pub use registry::{Error, Event, Filter, Given};
#[cfg(all(unix, feature = "controller"))]
pub use server::Server;
#[cfg(feature = "controller")]
pub use traits::{Caller, Delivered, Executor, Input, Outcome, Reply, Source, Subject, Values};
pub use wire::{Operation, State};
