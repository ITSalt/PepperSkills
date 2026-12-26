//! Single-host delivery protocol prototype. Supply trusted registration data,
//! an authenticated installation and a file-layer callback. Only the callback
//! receives values. All operations on a receiver share a journal lock.
//!
//! Transport proposal: bind each authorized SSH key to an installation ID in
//! server-owned forced-command configuration. Pass that ID via a trusted
//! launcher. Reject unmapped keys and ignore client commands and environment.
//!
//! Snapshot rollback proposal: before allowing an effect, reserve its generation
//! in an independent durable witness outside the VPS snapshot. Mirror outcomes
//! and closures there before releasing the barrier. Compare the registration,
//! counter and phase on startup and before accepting work. Missing, unreachable
//! or divergent witness state must stop delivery for owner reconciliation.
//! Local snapshots alone cannot detect a rollback of both journal and file.

mod client;
mod frame;
mod journal;
#[cfg(test)]
mod tests;

pub use client::Client;
pub use frame::{Frame, MAX_FRAME, Values};
use journal::Journal;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Invalid,
    MissingJournal,
    Unavailable,
    NotFound,
    Conflict,
    Busy,
    Unknown,
}

impl From<std::io::Error> for Error {
    fn from(_: std::io::Error) -> Self {
        Self::Unavailable
    }
}

/// Installation authenticated by the transport, never a field in a frame.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sender(pub u64);

/// The owner supplies the reconciled revision and a canonical Linux path.
/// Alias resolution and path validation by the file layer precede registration.
pub struct Registration<'a> {
    pub path: &'a str,
    pub aliases: &'a [&'a str],
    pub revision: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ticket {
    pub target_id: String,
    pub request_id: String,
    pub generation: String,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    pub ticket: Ticket,
    pub expected_revision: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Outcome {
    Applied,
    Rejected,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Receipt {
    pub outcome: Outcome,
    pub revision: u64,
}

/// Only the owner operation accepts independently established evidence.
/// An ambiguous result cannot be represented as a proven outcome.
pub struct Evidence {
    pub outcome: Outcome,
    pub observed_revision: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Phase {
    Prepared,
    Applied,
    Rejected,
    Acknowledged(Outcome),
    Closed(Outcome),
}

#[derive(Serialize, Deserialize)]
struct Intent {
    sender: Sender,
    request_id: String,
    generation: String,
    expected_revision: u64,
    names: BTreeSet<String>,
}

impl Intent {
    // The enclosing target supplies the canonical path component of the key.
    fn matches(&self, sender: Sender, ticket: &Ticket) -> bool {
        self.sender == sender
            && self.request_id == ticket.request_id
            && self.generation == ticket.generation
    }

    fn result(&self, outcome: Outcome) -> Receipt {
        Receipt {
            outcome,
            // Plans reserve headroom before accepting an intent.
            revision: self.expected_revision + u64::from(outcome == Outcome::Applied),
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Record {
    intent: Intent,
    // Audit aid for owner reconciliation only. Never used for ordering or expiry.
    prepared_unix_seconds: Option<u64>,
    phase: Phase,
}

impl Record {
    fn blocked(&self) -> bool {
        !matches!(self.phase, Phase::Acknowledged(_) | Phase::Closed(_))
    }

    fn receipt(&self) -> Result<Receipt> {
        let outcome = match self.phase {
            Phase::Prepared => return Err(Error::Unknown),
            Phase::Applied => Outcome::Applied,
            Phase::Rejected => Outcome::Rejected,
            Phase::Acknowledged(o) | Phase::Closed(o) => o,
        };
        Ok(self.intent.result(outcome))
    }
}

#[derive(Serialize, Deserialize)]
struct Target {
    revision: u64,
    sequence: u64,
    plans: Vec<Intent>,
    records: Vec<Record>,
}

impl Target {
    fn blocked(&self) -> bool {
        self.records.last().is_some_and(Record::blocked)
    }

    fn lookup(&mut self, sender: Sender, ticket: &Ticket) -> Result<&mut Record> {
        self.records
            .iter_mut()
            .rev()
            .find(|r| r.intent.matches(sender, ticket))
            .ok_or(Error::NotFound)
    }

    fn next(&self) -> Result<u64> {
        self.sequence.checked_add(1).ok_or(Error::Conflict)
    }
}

#[derive(Serialize, Deserialize)]
struct State {
    epoch: String,
    aliases: BTreeMap<String, String>,
    targets: BTreeMap<String, Target>,
}

impl State {
    fn resolve(&mut self, alias: &str) -> Result<(&str, &mut Target)> {
        let path = self.aliases.get(alias).ok_or(Error::NotFound)?;
        Ok((path, self.targets.get_mut(path).ok_or(Error::Unavailable)?))
    }
}

pub struct Receiver {
    dir: PathBuf,
    clock: fn() -> SystemTime,
}

impl Receiver {
    /// Use an existing protected directory. Opening never initializes state.
    pub fn new(dir: impl AsRef<Path>) -> Self {
        Self {
            dir: dir.as_ref().to_owned(),
            clock: SystemTime::now,
        }
    }

    /// Explicit owner action, including after journal loss. A new random epoch
    /// makes even the first post-registration generation distinct from old ones.
    pub fn register(&self, registrations: &[Registration<'_>]) -> Result<()> {
        let mut nonce = [0u8; 16];
        getrandom::fill(&mut nonce).map_err(|_| Error::Unavailable)?;
        let mut state = State {
            epoch: format!("{:032x}", u128::from_be_bytes(nonce)),
            aliases: BTreeMap::new(),
            targets: BTreeMap::new(),
        };
        for reg in registrations {
            let path = reg.path;
            if !path.starts_with('/')
                || path.contains('\0')
                || path[1..]
                    .split('/')
                    .any(|part| matches!(part, "" | "." | ".."))
                || reg.aliases.is_empty()
                || state.targets.contains_key(path)
            {
                return Err(Error::Invalid);
            }
            for &alias in reg.aliases {
                if !frame::valid_alias(alias)
                    || state.aliases.insert(alias.into(), path.into()).is_some()
                {
                    return Err(Error::Invalid);
                }
            }
            state.targets.insert(
                path.into(),
                Target {
                    revision: reg.revision,
                    sequence: 0,
                    plans: vec![],
                    records: vec![],
                },
            );
        }
        if state.targets.is_empty() {
            return Err(Error::Invalid);
        }
        Journal::lock(&self.dir)?.initialize(&state, "registered")
    }

    fn open(&self) -> Result<(Journal<'_>, State)> {
        let journal = Journal::lock(&self.dir)?;
        let state = journal.load()?;
        Ok((journal, state))
    }

    /// A plan binds names only. Competing plans can name the same next
    /// generation, but accepting any one consumes it and invalidates the rest.
    pub fn plan(
        &self,
        sender: Sender,
        target_id: &str,
        request_id: &str,
        names: &[&str],
    ) -> Result<Plan> {
        if !frame::valid_request(request_id) || names.len() > frame::MAX_NAMES {
            return Err(Error::Invalid);
        }
        let mut approved = BTreeSet::new();
        let mut remaining = MAX_FRAME;
        for &name in names {
            remaining = remaining.checked_sub(name.len()).ok_or(Error::Invalid)?;
            if !frame::valid_name(name) || !approved.insert(name.to_owned()) {
                return Err(Error::Invalid);
            }
        }
        let (journal, mut state) = self.open()?;
        let epoch = state.epoch.clone();
        let (_, target) = state.resolve(target_id)?;
        if target.blocked() {
            return Err(Error::Busy);
        }
        if target.revision == u64::MAX
            || target
                .records
                .iter()
                .any(|r| r.intent.sender == sender && r.intent.request_id == request_id)
        {
            return Err(Error::Conflict);
        }
        let ticket = Ticket {
            target_id: target_id.into(),
            request_id: request_id.into(),
            generation: format!("{epoch}-{}", target.next()?),
        };
        let expected_revision = target.revision;
        if let Some(existing) = target.plans.iter().find(|p| p.matches(sender, &ticket)) {
            if existing.names != approved {
                return Err(Error::Conflict);
            }
        } else {
            target.plans.push(Intent {
                sender,
                request_id: request_id.into(),
                generation: ticket.generation.clone(),
                expected_revision,
                names: approved,
            });
            journal.commit(&state, "planned")?;
        }
        Ok(Plan {
            ticket,
            expected_revision,
        })
    }

    /// Under the same lock the file layer must verify the actual path and
    /// revision, then return Some only for a proven outcome. None leaves the
    /// durable intent prepared, even if the replacement may have succeeded.
    pub fn apply(
        &self,
        sender: Sender,
        frame: Frame,
        effect: impl FnOnce(&str, u64, &Values) -> Option<Outcome>,
    ) -> Result<Receipt> {
        let (journal, mut state) = self.open()?;
        let ticket = &frame.ticket;
        let (_, target) = state.resolve(&ticket.target_id)?;
        let consistent = |p: &Intent| {
            p.expected_revision == frame.expected_revision && p.names.iter().eq(frame.values.keys())
        };
        if let Ok(record) = target.lookup(sender, ticket) {
            if !consistent(&record.intent) {
                return Err(Error::Conflict);
            }
            return record.receipt();
        }
        if target.blocked() {
            return Err(Error::Busy);
        }
        let intent = target
            .plans
            .drain(..)
            .find(|p| p.matches(sender, ticket))
            .ok_or(Error::Conflict)?;
        if !consistent(&intent) || target.revision != frame.expected_revision {
            return Err(Error::Conflict);
        }
        target.sequence = target.next()?;
        target.records.push(Record {
            intent,
            prepared_unix_seconds: (self.clock)()
                .duration_since(SystemTime::UNIX_EPOCH)
                .ok()
                .map(|elapsed| elapsed.as_secs()),
            phase: Phase::Prepared,
        });
        journal.commit(&state, "prepared")?;

        let (path, target) = state.resolve(&ticket.target_id)?;
        let outcome = effect(path, target.revision, &frame.values).ok_or(Error::Unknown)?;
        journal::checkpoint("effect");
        let record = target.records.last_mut().ok_or(Error::Unavailable)?;
        record.phase = match outcome {
            Outcome::Applied => Phase::Applied,
            Outcome::Rejected => Phase::Rejected,
        };
        let receipt = record.receipt()?;
        target.revision = receipt.revision;
        journal.commit(&state, "receipt")?;
        Ok(receipt)
    }

    pub fn receipt(&self, sender: Sender, ticket: &Ticket) -> Result<Receipt> {
        let (_journal, mut state) = self.open()?;
        state
            .resolve(&ticket.target_id)?
            .1
            .lookup(sender, ticket)?
            .receipt()
    }

    pub fn ack(&self, sender: Sender, ticket: &Ticket) -> Result<()> {
        let (journal, mut state) = self.open()?;
        let (_, target) = state.resolve(&ticket.target_id)?;
        let record = target.lookup(sender, ticket)?;
        if !record.blocked() {
            return Ok(());
        }
        let outcome = record.receipt()?.outcome;
        record.phase = Phase::Acknowledged(outcome);
        journal.commit(&state, "acknowledged")
    }

    /// Owner-only reconciliation. Bind evidence to the outstanding intent,
    /// preserve its receipt, and advance past its generation without a retry.
    pub fn close(&self, sender: Sender, ticket: &Ticket, evidence: Evidence) -> Result<()> {
        let (journal, mut state) = self.open()?;
        let (_, target) = state.resolve(&ticket.target_id)?;
        let next = target.next()?;
        let record = target.records.last_mut().ok_or(Error::NotFound)?;
        if !record.intent.matches(sender, ticket) || !record.blocked() {
            return Err(Error::NotFound);
        }
        let result = record.intent.result(evidence.outcome);
        if result.revision != evidence.observed_revision
            || record.receipt().is_ok_and(|r| r != result)
        {
            return Err(Error::Conflict);
        }
        record.phase = Phase::Closed(evidence.outcome);
        target.sequence = next;
        target.revision = result.revision;
        journal.commit(&state, "closed")
    }
}
