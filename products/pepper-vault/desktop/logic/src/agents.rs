//! Actions of agents: the servers that may ask, the actions of the owner and the
//! decision about each request. See ../../README.md.
//!
//! The rules are in the access crate and the start of a program in the launcher.
//! The delivery of settings is in the receiver crate.
//! This connects them to the open database and to the page. The page gets names,
//! never a value.
use crate::desk::{Desk, Host, Pick};
use crate::engine::Engine;
use crate::settings::Language;
use pepper_vault_access::{Executor, Moment};
use pepper_vault_codec::{Secret, Uuid};
use serde_json::Value;
use std::path::PathBuf;
use std::sync::Arc;

#[cfg(not(unix))]
mod none;
#[cfg(unix)]
mod works;
#[cfg(not(unix))]
pub use none::Agents;
#[cfg(unix)]
pub use works::{Agents, asks, reply};

/// What differs between the application and a trial.
#[derive(Default)]
pub struct Setup {
    /// The command for a server and its SHA-256. Without it nothing is installed.
    pub command: Option<(Vec<u8>, String)>,
    /// The receiver of settings for a server, in the same way.
    pub receiver: Option<(Vec<u8>, String)>,
    /// A file in place of the SSH settings of the owner.
    pub ssh: Option<PathBuf>,
    /// In place of the launcher.
    pub executor: Option<Arc<dyn Executor>>,
    /// In place of the time of the system.
    pub clock: Option<Box<dyn Fn() -> Moment + Send + Sync>>,
}

/// These requests of the page are for `Agents::call`.
pub fn concerns(request: &Value) -> bool {
    let op = request["op"].as_str();
    op.is_some_and(|op| op.starts_with("agents_"))
}

/// The desk without its types.
#[cfg_attr(not(unix), allow(dead_code))]
trait Owner: Send + Sync {
    fn working(&self) -> bool;
    fn held(&self) -> Option<(String, String)>;
    fn known(&self, base: &str, entry: Uuid) -> Option<crate::desk::Known>;
    fn take(&self, base: &str, revision: &str, entry: Uuid, of: &[String]) -> Option<Vec<Secret>>;
    fn program(&self) -> Option<PathBuf>;
}

impl<E: Engine + Sync, H: Host + Send + Sync> Owner for Desk<E, H> {
    fn working(&self) -> bool {
        self.working()
    }

    fn held(&self) -> Option<(String, String)> {
        self.held()
    }

    fn known(&self, base: &str, entry: Uuid) -> Option<crate::desk::Known> {
        self.known(base, entry)
    }

    fn take(&self, base: &str, revision: &str, entry: Uuid, of: &[String]) -> Option<Vec<Secret>> {
        self.take(base, revision, entry, of)
    }

    fn program(&self) -> Option<PathBuf> {
        let language = self.language().unwrap_or(Language::En);
        self.host().pick(Pick::Program, language)
    }
}
