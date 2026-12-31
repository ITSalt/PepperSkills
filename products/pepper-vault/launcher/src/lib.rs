//! The environment of the agent on macOS, as the application of the owner sees it.
//!
//! [`Installation`] tells where the channel is, [`Door`] opens it and says who is at the other
//! end, [`run`] starts one pinned check with the values of the owner, [`call`] asks one pinned
//! address with a key of the owner.
#![cfg(unix)]

mod call;
mod executor;
mod installation;
mod peer;

#[cfg(feature = "trial")]
pub use call::call_trusting;
pub use call::{Answer, Authorization, Declined, Request, call};
pub use executor::{Delivery, Outcome, Profile, Refused, digest, run};
pub use installation::{ACCOUNT, BASE, Installation, LABEL};
pub use peer::{Door, Peer, Process, Stranger, identify, open_session};

/// The task of every session until the Orchestrator names one.
pub const TASK: &str = "LOCAL-01";
