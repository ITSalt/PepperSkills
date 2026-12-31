//! What the controller needs from its neighbours. It calls none of them while
//! it holds its own lock, so they may call it back.
use crate::profile::{Address, ApiCall, Delivery, Deployment, Program};
use pepper_vault_codec::{Secret, Uuid};

/// Where a request comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    /// A session that the launcher has started. Its attempt and task are known.
    Session,
    /// Some process of the account on a server of the owner. The agents there
    /// cannot be told apart, so attempt and task are only what it claims.
    Server {
        name: String,
        /// Each connection has a number of its own.
        connection: i64,
    },
}

impl Source {
    /// If not, the window has to say so next to the attempt and the task.
    pub fn verified(&self) -> bool {
        *self == Self::Session
    }
}

/// Who asks, as the system and the launcher know it. Nothing here comes from
/// the request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Caller {
    pub source: Source,
    /// The verified account of the system.
    pub account: String,
    /// Of a session. A server has neither.
    pub attempt: String,
    pub task: String,
    /// The actions that the owner allowed this attempt to ask for. Any other
    /// address looks to it as if it did not exist.
    pub actions: Vec<Address>,
}

/// Tells who is at the other end of a connection.
pub trait Subject: Send + Sync {
    /// `None` refuses the connection.
    #[cfg(unix)]
    fn identify(&self, peer: &std::os::unix::net::UnixStream) -> Option<Caller>;

    /// Whether the session of this attempt still runs. Asked right before an
    /// approval is spent.
    fn active(&self, account: &str, attempt: &str) -> bool;
}

/// The databases that the owner has open.
pub trait Values: Send + Sync {
    /// What the open database holds now, under a name that changes with every
    /// saved version. `None` if it is closed.
    fn revision(&self, base: &str) -> Option<String>;

    /// The values of these fields, in this order. `None` if the database is
    /// closed, holds another revision, or lacks one of them. The check and the
    /// reading are one step.
    fn take(
        &self,
        base: &str,
        revision: &str,
        entry: Uuid,
        fields: &[String],
    ) -> Option<Vec<Secret>>;

    /// The names of the fields of this entry that are settings for a server. `None`
    /// where `take` would give nothing, and without a delivery of settings.
    fn settings(&self, _base: &str, _revision: &str, _entry: Uuid) -> Option<Vec<String>> {
        None
    }
}

/// One value for the program.
#[derive(Debug)]
pub struct Input {
    pub to: Delivery,
    pub value: Secret,
}

/// How an action ended. There is no text, so no output can leave this way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Succeeded,
    /// Proven: the program did not start, or it reported a failure.
    Failed,
    /// Nobody can tell what has happened.
    Unknown,
}

/// How a call of an API ended. Neither the status nor anything else of the answer is here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reply {
    Accepted,
    /// The server has answered, and not with a status that counts as success.
    Rejected,
    /// Proven: the key has not left this computer.
    NotSent,
    /// The connection broke after that, or the time was over.
    NoAnswer,
}

/// How a delivery of settings ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Delivered {
    pub outcome: Outcome,
    /// For the journal. It is one of a few fixed texts, so no value can leave this way.
    pub reason: &'static str,
}

/// Runs a program, calls an API or delivers settings, once.
pub trait Executor: Send + Sync {
    /// Compare the fingerprint, run, wait within a limit of time. Never repeat.
    /// A panic counts as `Unknown`, and nothing of its text is printed. A thread
    /// of the executor that holds values needs [`crate::quietly`] for this.
    fn run(&self, program: &Program, inputs: Vec<Input>) -> Outcome;

    /// Send one GET with this key and wait within a limit of time. The same holds.
    fn call(&self, call: &ApiCall, key: Secret) -> Reply;

    /// Send all these settings, each with its name, as the owner has seen them for this
    /// request. The same holds. Without a delivery of settings nothing is sent.
    fn deliver(
        &self,
        _request: &str,
        _deploy: &Deployment,
        _settings: Vec<(String, Secret)>,
    ) -> Delivered {
        Delivered {
            outcome: Outcome::Failed,
            reason: "the settings were not sent",
        }
    }
}
