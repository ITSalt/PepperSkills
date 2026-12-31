//! The receiver of settings on a server, and the library that sends them.
//!
//! | Module | Content |
//! | --- | --- |
//! | `sender` | The side of the owner: plan, deliver, check |
//! | `target` | The line that both sides know |
//! | `install` | What root does on the server: add, list, remove |
//! | `transport` | The way of a call: sshd, sudo, worker |
//! | `managed` | The file, its former version, and what the owner does with them |
//!
//! # Protocol
//!
//! `Receiver` works on a single host. Supply trusted registration data,
//! an authenticated installation and a protected journal directory. The journal
//! lock covers state transitions. Each target has a separate effect lock.
//!
//! # Linux file worker
//!
//! Use one protected local journal per service identity, on a single host.
//! A trusted launcher hands delivery to a worker running as the registered
//! service UID. This keeps ownership correct from creation without granting
//! the SSH account ownership-changing privileges. A privileged helper could
//! change ownership on an open temporary descriptor, but would need a separate
//! authorization boundary. The owner provisions a private journal directory,
//! dedicated service directory and initial service-owned 0600 file outside
//! the repository. An empty file is a valid initial inventory. Keep ancestors
//! and both directories free of untrusted writers. Stop other writers during
//! registration and reconciliation. Trust the service and administrator.
//!
//! Use register_files, plan and apply_file. Only names and counts
//! participate in planning. The private journal holds file identities and
//! HMAC-SHA-256 tags for detecting drift. Keep the sibling .key file private
//! and separate from journal exports. Use a dedicated protected parent.
//! On journal loss stop writers and inspect reserved .pv- slots before
//! re-registration. OrphanedFiles blocks registration until the owner
//! discards each confirmed leftover immediately with discard_orphan.
//! Never share the reserved namespace between independent journals.
//! Linux openat2, local atomic rename exchange and directory sync are required.
//! A target admits 16 competing plans for five minutes each and retains
//! its latest 64 intents. Clock rollback before planning expires a plan.
//! Eviction only removes closed or acknowledged records. Older tickets fail
//! lookup and their generations cannot be reused. File work gets 30 seconds.
//! Client response timeout is 60 seconds. Recover via receipt and ACK only.
//!
//! If the owner cannot prove a prepared delivery or restore, stop external
//! writers and inspect the live file. Use observe_file with the planned
//! revision and independently checked names, then close_and_reconcile_file
//! with that observation and the original sender and ticket. This local
//! action refuses a running worker or changed file, skips the possible write
//! revision and starts a new generation. The sender then learns
//! OwnerClosedUnknown without resending values. Use close for proven outcomes.
//! Owner reconciliation also adopts a verified replacement directory and
//! discards an edited backup in its reserved slot. Inspect these along with
//! the live file and remove copies from any retired directories separately.
//! MoveAsideAndRetry identifies an entry to move into private storage before
//! observing again. Move the entry itself, never follow a symlink.
//! Each owner reconciliation scans for old epoch slots, including after
//! in-place restores. It authorizes cleanup one day after first adoption
//! of each unchanged slot. ReconciledFile lists their names and deadlines.
//! Maintenance refuses to unlink a changed or replaced entry.
//!
//! Call maintain on a persistent service-manager timer as the same UID.
//! Request-driven cleanup alone misses idle hosts. At 24 hours restoration
//! is refused and the next sweep unlinks the backup, including after downtime.
//! Use a trusted clock. Clock rollback before creation expires a backup early.
//! No cleanup action acknowledges an intent or restarts a service.
//!
//! The dotenv subset permits unique uppercase ASCII identifiers, digits
//! after the first character, and underscores. Values use ASCII alphanumerics
//! and `_./:@%+=,-`. Require LF and nonempty values. Quoting and interpolation
//! differ across loaders. Cap each assignment at 65535 bytes before LF to
//! fit the Docker line scanner. Hosted checks compare the same synthetic
//! files with systemd EnvironmentFile, Docker --env-file and Node's built-in
//! dotenv parser. Validate the registered service's actual loader separately.
//!
//! # Way of a call
//!
//! The account for deliveries has the program as its shell and one key with a
//! restricted forced command. It accepts an exact operation and the digest of
//! the public registration. One rule of sudoers starts the worker for these
//! operations as the service. The sender requires the pinned SSH host and the
//! readiness of the receiver before it gives a version 1 apply frame. The
//! ci-faults feature belongs only in disposable tests.
//!
//! Snapshot rollback proposal: before allowing an effect, reserve its generation
//! in an independent durable witness outside the VPS snapshot. Mirror outcomes
//! and closures there before releasing the barrier. Compare the registration,
//! counter and phase on startup and before accepting work. Missing, unreachable
//! or divergent witness state must stop delivery for owner reconciliation.
//! Local snapshots alone cannot detect a rollback of both journal and file.

#[cfg(test)]
mod client;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod dialect;
mod frame;
#[cfg(target_os = "linux")]
pub mod install;
mod journal;
#[cfg(target_os = "linux")]
mod managed;
#[cfg(unix)]
pub mod sender;
#[cfg_attr(windows, allow(dead_code))]
pub mod target;
#[cfg(target_os = "linux")]
pub mod transport;
#[cfg(target_os = "linux")]
pub use managed::{FileObservation, FileRegistration, ReconciledFile};
#[cfg(test)]
mod tests;

#[cfg(test)]
pub use client::Client;
pub use frame::{Frame, MAX_FRAME, Values};
use journal::Journal;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

const PLAN_SECONDS: u64 = 300;
const PLAN_LIMIT: usize = 16;
const HISTORY: usize = 64;

// A child spawned on another thread can inherit the open file description
// until exec. Closing our descriptor alone would leave its flock held.
struct TargetGuard(File);

impl Drop for TargetGuard {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Invalid,
    InvalidValue(String),
    OrphanedFiles,
    /// Stop writers, move this entry (never its referent) to private
    /// storage outside the service directory, then observe and retry.
    MoveAsideAndRetry(PathBuf),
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
#[serde(deny_unknown_fields)]
pub struct Ticket {
    pub target_id: String,
    pub request_id: String,
    pub generation: String,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Counts {
    pub added: usize,
    pub overwritten: usize,
    pub removed: usize,
}

/// Names of the settings by what a delivery does to them. No values.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Changes {
    pub added: Vec<String>,
    pub overwritten: Vec<String>,
    pub removed: Vec<String>,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    pub counts: Counts,
    pub names: Changes,
    pub ticket: Ticket,
    pub expected_revision: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Outcome {
    Applied,
    Rejected,
    /// The owner adopted the observed file. The original effect remains unknown.
    /// The receipt revision identifies the adoption, not the interrupted write.
    OwnerClosedUnknown,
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
    #[serde(default)]
    planned_at: Option<u64>,
    sender: Sender,
    request_id: String,
    generation: String,
    expected_revision: u64,
    names: BTreeSet<String>,
    #[serde(default)]
    restore_revision: Option<u64>,
}

impl Intent {
    // The enclosing target supplies the canonical path component of the key.
    fn matches(&self, sender: Sender, ticket: &Ticket) -> bool {
        self.sender == sender
            && self.request_id == ticket.request_id
            && self.generation == ticket.generation
    }

    fn result(&self, outcome: Outcome) -> Result<Receipt> {
        let advance = match outcome {
            Outcome::Rejected => 0,
            Outcome::Applied => 1,
            // Never reuse the revision the interrupted write might have installed.
            Outcome::OwnerClosedUnknown => 2,
        };
        Ok(Receipt {
            outcome,
            revision: self
                .expected_revision
                .checked_add(advance)
                .ok_or(Error::Conflict)?,
        })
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
        self.intent.result(outcome)
    }
}

#[derive(Serialize, Deserialize)]
struct Target {
    revision: u64,
    sequence: u64,
    plans: Vec<Intent>,
    records: Vec<Record>,
    #[cfg(target_os = "linux")]
    #[serde(default)]
    file: Option<managed::Binding>,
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

    // Retire the shared generation whenever a ticket ages out. Still-live
    // plans retain their original ticket, even across partial expiration.
    fn expire_plans(&mut self, now: u64) -> Result<bool> {
        let before = self.plans.len();
        self.plans.retain(|p| {
            p.planned_at
                .and_then(|start| now.checked_sub(start))
                .is_some_and(|age| age < PLAN_SECONDS)
        });
        if before == self.plans.len() {
            return Ok(false);
        }
        self.sequence = self.next()?;
        Ok(true)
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

#[cfg(all(test, target_os = "linux"))]
type WorkerProbe = std::sync::Arc<dyn Fn(&str) + Send + Sync>;

#[derive(Clone)]
pub struct Receiver {
    #[cfg(all(test, target_os = "linux"))]
    worker_probe: Option<WorkerProbe>,
    effect_limit: Duration,
    dir: PathBuf,
    clock: fn() -> SystemTime,
}

impl Receiver {
    /// Use an existing protected directory. Opening never initializes state.
    pub fn new(dir: impl AsRef<Path>) -> Self {
        Self {
            dir: dir.as_ref().to_owned(),
            clock: SystemTime::now,
            #[cfg(all(test, target_os = "linux"))]
            worker_probe: None,
            effect_limit: Duration::from_secs(30),
        }
    }

    // Abstract protocol fixtures only. Real registration resolves every file.
    #[cfg(test)]
    fn register(&self, registrations: &[Registration<'_>]) -> Result<()> {
        let state = Self::registration(registrations.iter())?;
        Journal::lock(&self.dir)?.initialize(&state, "registered")
    }

    // A fresh epoch fences old tickets even after explicit re-registration.
    #[cfg(any(test, target_os = "linux"))]
    fn registration<'a>(
        registrations: impl Iterator<Item = &'a Registration<'a>>,
    ) -> Result<State> {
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
                    #[cfg(target_os = "linux")]
                    file: None,
                },
            );
        }
        if state.targets.is_empty() {
            return Err(Error::Invalid);
        }
        Ok(state)
    }

    fn open(&self) -> Result<(Journal<'_>, State)> {
        let journal = Journal::lock(&self.dir)?;
        let state = journal.load()?;
        Ok((journal, state))
    }

    fn now(&self) -> Result<u64> {
        Ok((self.clock)()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_err(|_| Error::Unavailable)?
            .as_secs())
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
        self.plan_operation(sender, target_id, request_id, names, None)
    }

    fn plan_operation(
        &self,
        sender: Sender,
        target_id: &str,
        request_id: &str,
        names: &[&str],
        restore_revision: Option<u64>,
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
        #[cfg(target_os = "linux")]
        if let Some(previous) = restore_revision {
            target.file.as_ref().ok_or(Error::Invalid)?.check_restore(
                previous,
                names,
                self.now()?,
            )?;
        }
        if target.revision == u64::MAX
            || target
                .records
                .iter()
                .any(|r| r.intent.sender == sender && r.intent.request_id == request_id)
        {
            return Err(Error::Conflict);
        }
        let now = self.now()?;
        if target.expire_plans(now)? {
            journal.commit(&state, "plans-expired")?;
        }
        let (_, target) = state.resolve(target_id)?;
        let mut ticket = Ticket {
            target_id: target_id.into(),
            request_id: request_id.into(),
            generation: format!("{epoch}-{}", target.next()?),
        };
        let expected_revision = target.revision;
        // Count every shared name, even if the value will be identical.
        // Planning never opens a service file or accepts a value.
        let empty = BTreeSet::new();
        #[cfg(target_os = "linux")]
        let current = target.file.as_ref().map(|f| f.names()).unwrap_or(&empty);
        #[cfg(not(target_os = "linux"))]
        let current = &empty;
        let changes = Changes {
            added: approved.difference(current).cloned().collect(),
            overwritten: approved.intersection(current).cloned().collect(),
            removed: current.difference(&approved).cloned().collect(),
        };
        let counts = Counts {
            added: changes.added.len(),
            overwritten: changes.overwritten.len(),
            removed: changes.removed.len(),
        };
        if let Some(existing) = target
            .plans
            .iter()
            .find(|p| p.sender == sender && p.request_id == request_id)
        {
            ticket.generation.clone_from(&existing.generation);
            if existing.names != approved || existing.restore_revision != restore_revision {
                return Err(Error::Conflict);
            }
        } else {
            if target.plans.len() >= PLAN_LIMIT {
                return Err(Error::Busy);
            }
            target.plans.push(Intent {
                planned_at: Some(now),
                restore_revision,
                sender,
                request_id: request_id.into(),
                generation: ticket.generation.clone(),
                expected_revision,
                names: approved,
            });
            journal.commit(&state, "planned")?;
        }
        Ok(Plan {
            counts,
            names: changes,
            ticket,
            expected_revision,
        })
    }

    // Lock files use the first registered alias, shared by all aliases of
    // this path. Never wait for a file worker while holding the journal lock.
    fn guard(&self, alias: &str) -> Result<TargetGuard> {
        self.guard_for(alias, self.effect_limit)
    }

    fn guard_for(&self, alias: &str, limit: Duration) -> Result<TargetGuard> {
        let (_, state) = self.open()?;
        let path = state.aliases.get(alias).ok_or(Error::NotFound)?;
        let key = state
            .aliases
            .iter()
            .find(|(_, p)| *p == path)
            .ok_or(Error::Unavailable)?
            .0;
        let lock = File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(self.dir.join(format!("target-{key}")))?;
        let start = Instant::now();
        loop {
            match lock.try_lock() {
                Ok(()) => return Ok(TargetGuard(lock)),
                Err(std::fs::TryLockError::WouldBlock) if start.elapsed() < limit => {
                    std::thread::sleep(Duration::from_millis(2))
                }
                Err(std::fs::TryLockError::WouldBlock) => return Err(Error::Busy),
                Err(_) => return Err(Error::Unavailable),
            }
        }
    }

    /// Transport test hook for abstract targets only. A repeated ticket
    /// returns the first accepted frame's receipt. Values are never compared.
    pub fn apply(
        &self,
        sender: Sender,
        frame: Frame,
        effect: impl FnOnce(&str, u64, &Values) -> Option<Outcome> + Send + 'static,
    ) -> Result<Receipt> {
        self.execute(sender, frame, None, false, move |_, path, frame| {
            effect(&path, frame.expected_revision, &frame.values).ok_or(Error::Unknown)
        })
    }

    fn execute(
        &self,
        sender: Sender,
        frame: Frame,
        restore_revision: Option<u64>,
        managed: bool,
        effect: impl FnOnce(Self, String, Frame) -> Result<Outcome> + Send + 'static,
    ) -> Result<Receipt> {
        let guard = self.guard(&frame.ticket.target_id)?;
        let (journal, mut state) = self.open()?;
        let ticket = frame.ticket.clone();
        let (path, target) = state.resolve(&ticket.target_id)?;
        let path = path.to_owned();
        #[cfg(target_os = "linux")]
        if managed != target.file.is_some() {
            return Err(Error::Invalid);
        }
        #[cfg(not(target_os = "linux"))]
        if managed {
            return Err(Error::Invalid);
        }
        let consistent = |p: &Intent| {
            p.restore_revision == restore_revision
                && p.expected_revision == frame.expected_revision
                && p.names.iter().eq(frame.values.keys())
        };
        if let Ok(record) = target.lookup(sender, &ticket) {
            if !consistent(&record.intent) {
                return Err(Error::Conflict);
            }
            return record.receipt();
        }
        if target.blocked() {
            return Err(Error::Busy);
        }
        if target.expire_plans(self.now()?)? {
            journal.commit(&state, "plans-expired")?;
        }
        let (_, target) = state.resolve(&ticket.target_id)?;
        let intent = target
            .plans
            .drain(..)
            .find(|p| p.matches(sender, &ticket))
            .ok_or(Error::Conflict)?;
        if !consistent(&intent) || target.revision != frame.expected_revision {
            return Err(Error::Conflict);
        }
        #[cfg(target_os = "linux")]
        if managed && restore_revision.is_none() {
            dialect::validate(&frame.values)?;
        }
        target.sequence = target.next()?;
        // Only terminal records can precede this intent. Evicted tickets
        // cannot execute again because their generation has been consumed.
        if target.records.len() >= HISTORY {
            target.records.drain(..=target.records.len() - HISTORY);
        }
        target.records.push(Record {
            intent,
            prepared_unix_seconds: (self.clock)()
                .duration_since(SystemTime::UNIX_EPOCH)
                .ok()
                .map(|elapsed| elapsed.as_secs()),
            phase: Phase::Prepared,
        });
        journal
            .commit(&state, "prepared")
            .map_err(|_| Error::Unknown)?;

        drop(journal);
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let receiver = self.clone();
        std::thread::Builder::new()
            .spawn(move || {
                // A timed-out effect retains its guard until it really stops.
                // It cannot commit a receipt or release the durable barrier.
                let result = effect(receiver, path, frame);
                let _ = tx.send((guard, result));
            })
            .map_err(|_| Error::Unknown)?;
        let (_guard, result) = rx
            .recv_timeout(self.effect_limit)
            .map_err(|_| Error::Unknown)?;
        let outcome = result.map_err(|_| Error::Unknown)?;
        journal::checkpoint("effect");
        #[cfg(all(test, target_os = "linux"))]
        if let Some(hook) = &self.worker_probe {
            hook("effect");
        }
        let (journal, mut state) = self.open().map_err(|_| Error::Unknown)?;
        let (_, target) = state
            .resolve(&ticket.target_id)
            .map_err(|_| Error::Unknown)?;
        #[cfg(target_os = "linux")]
        if let Some(file) = &mut target.file {
            file.finish(outcome)?;
        }
        let record = target.lookup(sender, &ticket).map_err(|_| Error::Unknown)?;
        if record.phase != Phase::Prepared {
            return Err(Error::Unknown);
        }
        record.phase = match outcome {
            Outcome::Applied => Phase::Applied,
            Outcome::Rejected => Phase::Rejected,
            Outcome::OwnerClosedUnknown => return Err(Error::Unknown),
        };
        let receipt = record.receipt()?;
        target.revision = receipt.revision;
        journal
            .commit(&state, "receipt")
            .map_err(|_| Error::Unknown)?;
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
        if evidence.outcome == Outcome::OwnerClosedUnknown {
            return Err(Error::Invalid);
        }
        let guard = self.guard(&ticket.target_id)?;
        #[cfg(target_os = "linux")]
        let guard = {
            let alias = ticket.target_id.clone();
            self.bounded(move |worker| {
                worker.maintain_locked(&alias)?;
                Ok(guard)
            })?
        };
        let _guard = guard;
        let (journal, mut state) = self.open()?;
        let (_, target) = state.resolve(&ticket.target_id)?;
        #[cfg(target_os = "linux")]
        if target
            .file
            .as_ref()
            .is_some_and(|f| f.revision() != evidence.observed_revision)
        {
            return Err(Error::Conflict);
        }
        let next = target.next()?;
        let record = target.records.last_mut().ok_or(Error::NotFound)?;
        if !record.intent.matches(sender, ticket) || !record.blocked() {
            return Err(Error::NotFound);
        }
        let result = record.intent.result(evidence.outcome)?;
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
