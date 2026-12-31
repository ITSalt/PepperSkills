//! Decides about requests and spends approvals. The window of the owner calls
//! it directly, an agent only through the socket.
use crate::profile::{Action, Address, Profile, Rule};
use crate::quiet::{self, quietly};
use crate::registry::{self, Error, Event, Filter, Given, Record};
use crate::traits::{Caller, Executor, Input, Outcome, Reply, Source, Subject, Values};
use crate::wire::{Answer, Call, Code, Operation, Request, State};
use rusqlite::{Connection, Transaction, TransactionBehavior};
use std::collections::HashSet;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// How long a request waits for the owner, in seconds.
const WAIT: u64 = 5 * 60;
/// How long an approval can be spent, in seconds.
const SPEND: u64 = 60;
/// How many requests of one attempt, or of one account on a server, can wait at
/// once.
const WAITING: usize = 16;

/// A time on two clocks. One stands still while the computer sleeps, and the
/// other can be set back. Whichever says that the time is over counts.
#[derive(Clone, Copy, Debug)]
pub struct Moment {
    running: Duration,
    wall: Duration,
}

impl Moment {
    pub fn new(running: Duration, wall: Duration) -> Self {
        Self { running, wall }
    }

    fn after(self, seconds: u64) -> Self {
        let more = Duration::from_secs(seconds);
        Self::new(self.running + more, self.wall + more)
    }

    fn reached(self, until: Self) -> bool {
        self.running >= until.running || self.wall >= until.wall
    }

    pub(crate) fn unix(self) -> i64 {
        i64::try_from(self.wall.as_secs()).unwrap_or(i64::MAX)
    }

    /// Milliseconds of both clocks. The first means nothing to a later
    /// process, which revokes what waits before it looks at any time.
    pub(crate) fn store(self) -> (i64, i64) {
        let whole = |time: Duration| i64::try_from(time.as_millis()).unwrap_or(i64::MAX);
        (whole(self.running), whole(self.wall))
    }

    pub(crate) fn stored(running: i64, wall: i64) -> Self {
        let time = |whole: i64| Duration::from_millis(u64::try_from(whole).unwrap_or(0));
        Self::new(time(running), time(wall))
    }
}

/// The neighbours of the controller.
#[derive(Clone)]
pub struct Parts {
    pub subject: Arc<dyn Subject>,
    pub values: Arc<dyn Values>,
    pub executor: Arc<dyn Executor>,
}

/// One request, for the owner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asked {
    pub request: String,
    pub operation: Operation,
    pub address: Address,
    pub source: Source,
    /// The verified account, on the server if it comes from there.
    pub account: String,
    /// Only claimed if the source is not verified, and so is the task.
    pub attempt: String,
    pub task: String,
    /// Unix seconds.
    pub at: i64,
}

/// A request that needs a decision, with everything that it would do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Waiting {
    pub asked: Asked,
    /// The program with its arguments, the call of an API or the target of a delivery,
    /// the entry and the fields it gets. A change of the profile revokes the request, so
    /// this cannot be out of date.
    pub profile: Profile,
    pub seconds_left: u64,
}

/// An approval of one action. It can be spent once and within a minute.
#[derive(Debug)]
#[must_use = "nothing happens until it is given to `run`"]
pub struct Grant(String);

impl Grant {
    pub fn request(&self) -> &str {
        &self.0
    }
}

type Clock = Box<dyn Fn() -> Moment + Send + Sync>;

pub struct Controller {
    registry: Mutex<Connection>,
    pub(crate) parts: Parts,
    clock: Clock,
    /// Read and written only under the lock of the registry.
    started: AtomicBool,
    /// Attempts whose session has ended. Their numbers are never used again.
    ended: Mutex<HashSet<String>>,
    /// The connections to servers that hold, and the number of the last one.
    connections: Mutex<HashSet<i64>>,
    last_connection: AtomicI64,
}

const STOPPED: &str = "everything was stopped";

const WAITS: [State; 2] = [State::Pending, State::Approved];

fn ended(outcome: Outcome) -> State {
    match outcome {
        Outcome::Succeeded => State::Succeeded,
        Outcome::Failed => State::Failed,
        Outcome::Unknown => State::Unknown,
    }
}

fn asked(record: Record) -> Asked {
    Asked {
        request: record.id,
        operation: record.operation,
        address: record.address,
        source: record.source,
        account: record.account,
        attempt: record.attempt,
        task: record.task,
        at: record.at,
    }
}

impl Controller {
    /// Open the registry in the directory of the application. What waited or
    /// was approved when the last process ended is revoked, and what was
    /// executed then is unknown. Nothing is accepted before `start`.
    pub fn open(directory: &Path, parts: Parts) -> Result<Self, Error> {
        let start = Instant::now();
        Self::open_with(directory, parts, move || {
            let wall = SystemTime::now().duration_since(UNIX_EPOCH);
            Moment::new(start.elapsed(), wall.unwrap_or_default())
        })
    }

    /// With another clock, for tests.
    pub fn open_with(
        directory: &Path,
        parts: Parts,
        clock: impl Fn() -> Moment + Send + Sync + 'static,
    ) -> Result<Self, Error> {
        if !cfg!(unix) {
            return Err(Error::Unsupported);
        }
        quiet::install();
        let mut connection = registry::open(directory)?;
        let tx = connection.transaction_with_behavior(TransactionBehavior::Exclusive)?;
        let now = clock();
        for record in registry::all_in(&tx, &WAITS)? {
            let reason = "the application was restarted";
            registry::change(&tx, &record, State::Revoked, reason, None, now)?;
        }
        for record in registry::all_in(&tx, &[State::Executing])? {
            let reason = "the application ended during the action";
            registry::change(&tx, &record, State::Unknown, reason, None, now)?;
        }
        let last = registry::last_connection(&tx)?;
        tx.commit()?;
        Ok(Self {
            registry: Mutex::new(connection),
            parts,
            clock: Box::new(clock),
            started: AtomicBool::new(false),
            ended: Mutex::default(),
            connections: Mutex::default(),
            last_connection: AtomicI64::new(last),
        })
    }

    /// One transaction. Requests whose time is over expire first. An error of
    /// `work` undoes everything.
    fn within<T, E: From<rusqlite::Error>>(
        &self,
        work: impl FnOnce(&Transaction, Moment) -> Result<T, E>,
    ) -> Result<T, E> {
        self.transaction(&mut self.lock(), work)
    }

    fn lock(&self) -> MutexGuard<'_, Connection> {
        // A panic has rolled its transaction back.
        self.registry.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn transaction<T, E: From<rusqlite::Error>>(
        &self,
        registry: &mut Connection,
        work: impl FnOnce(&Transaction, Moment) -> Result<T, E>,
    ) -> Result<T, E> {
        let tx = registry.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = (self.clock)();
        for record in registry::all_in(&tx, &WAITS)? {
            if now.reached(record.until) {
                registry::change(&tx, &record, State::Expired, "out of time", None, now)?;
            }
        }
        let result = work(&tx, now)?;
        tx.commit()?;
        Ok(result)
    }

    fn revoke(&self, reason: &str, which: impl Fn(&Record) -> bool) -> Result<(), Error> {
        self.within(|tx, now| Ok(revoke(tx, reason, which, now)?))
    }

    // For the agent.

    /// Answer one call. Everything the agent can do is here.
    pub fn answer(&self, caller: &Caller, call: &Call) -> Result<Answer, Code> {
        let (request, state) = match call {
            Call::Capabilities => {
                let enabled = self.within(|_, _| Ok::<_, Code>(self.accepts()))?;
                return Ok(Answer::Capabilities { enabled });
            }
            Call::Request(request) => (&request.id, self.request(caller, request)?),
            Call::Status(id) => (id, self.within(|tx, _| own(tx, caller, id))?.state),
            Call::Cancel(id) => (id, self.within(|tx, now| cancel(tx, caller, id, now))?),
        };
        Ok(Answer::Status {
            request: request.clone(),
            state,
        })
    }

    fn accepts(&self) -> bool {
        self.started.load(Ordering::Relaxed)
    }

    fn request(&self, caller: &Caller, request: &Request) -> Result<State, Code> {
        let same = request.attempt == caller.attempt && request.task == caller.task;
        if caller.source.verified() && !same {
            return Err(Code::Forbidden);
        }
        // The profile, unless the request is known already.
        let look = |tx: &Transaction| -> Result<Result<(Profile, i64), State>, Code> {
            if let Some(state) = repeated(tx, caller, request)? {
                return Ok(Err(state));
            }
            if !self.accepts() {
                return Err(Code::Unavailable);
            }
            if !caller.actions.contains(&request.address) {
                return Err(Code::NotFound);
            }
            // There is no such action of the other kind.
            let found = registry::profile(tx, &request.address)?;
            let found = found.filter(|(one, _)| one.operation() == request.operation);
            found.map(Ok).ok_or(Code::NotFound)
        };
        let (profile, number) = match self.within(|tx, _| look(tx))? {
            Ok(found) => found,
            Err(state) => return Ok(state),
        };
        let (state, reason, revision) = match profile.rule {
            Rule::Deny => (State::Denied, "denied by the profile", String::new()),
            Rule::Ask => {
                let revision = self.parts.values.revision(&profile.base);
                (State::Pending, "asked", revision.ok_or(Code::Locked)?)
            }
        };
        // The session may have ended since the call came in.
        let active = self.active(&caller.source, &caller.account, &caller.attempt);
        self.within(|tx, now| {
            // Another copy may have been faster, or the owner.
            match look(tx)? {
                Err(state) => return Ok(state),
                Ok((_, current)) if current != number => return Err(Code::Stale),
                Ok(_) => (),
            }
            if !active || self.gone(&caller.source, &caller.attempt) {
                return Err(Code::Forbidden);
            }
            if state == State::Pending {
                let waiting = registry::all_in(tx, &[State::Pending])?;
                let own = waiting.iter().filter(|one| belongs(one, caller));
                if own.count() >= WAITING || engaged(tx, &request.address)? {
                    return Err(Code::Busy);
                }
            }
            let new = Record {
                id: request.id.clone(),
                source: caller.source.clone(),
                account: caller.account.clone(),
                attempt: request.attempt.clone(),
                task: request.task.clone(),
                operation: request.operation,
                address: request.address.clone(),
                state,
                profile: number,
                base: profile.base.clone(),
                revision,
                at: now.unix(),
                until: now.after(WAIT),
            };
            registry::add(tx, &new, reason, now)?;
            Ok(state)
        })
    }

    // For the owner.

    /// Accept requests. Call it only where the boundary around the agent has
    /// been confirmed on this system.
    pub fn start(&self) -> Result<(), Error> {
        let mut registry = self.lock();
        if !self.accepts() {
            // What a stop could not write down must not come back.
            self.transaction(&mut registry, |tx, now| revoke(tx, STOPPED, |_| true, now))?;
            self.started.store(true, Ordering::Relaxed);
        }
        Ok(())
    }

    /// Accept nothing more and revoke everything that has not begun. An action
    /// that has begun has its values already. After an error nothing is accepted
    /// or run either: only the journal does not say so yet.
    pub fn stop_all(&self) -> Result<(), Error> {
        let mut registry = self.lock();
        self.started.store(false, Ordering::Relaxed);
        self.transaction(&mut registry, |tx, now| revoke(tx, STOPPED, |_| true, now))?;
        Ok(())
    }

    /// The requests that wait for a decision, the oldest first.
    pub fn waiting(&self) -> Result<Vec<Waiting>, Error> {
        self.within(|tx, now| {
            let mut waiting = Vec::new();
            for record in registry::all_in(tx, &[State::Pending])? {
                let (profile, _) = registry::profile(tx, &record.address)?.ok_or(Error::Damaged)?;
                let left = record.until.running.saturating_sub(now.running);
                let wall = record.until.wall.saturating_sub(now.wall);
                waiting.push(Waiting {
                    asked: asked(record),
                    profile,
                    seconds_left: left.min(wall).as_secs(),
                });
            }
            Ok(waiting)
        })
    }

    /// Approve one request. Give the result to `run` within a minute.
    pub fn approve(&self, request: &str) -> Result<Grant, Error> {
        self.within(|tx, now| {
            let record = pending(tx, request)?;
            registry::change(tx, &record, State::Approved, "approved", None, now)?;
            registry::extend(tx, request, now.after(SPEND))?;
            Ok(Grant(request.into()))
        })
    }

    pub fn deny(&self, request: &str) -> Result<(), Error> {
        self.within(|tx, now| {
            let record = pending(tx, request)?;
            registry::change(tx, &record, State::Denied, "denied", None, now)?;
            Ok(())
        })
    }

    /// Spend an approval: check everything once more, write down that the
    /// action begins, only then take the values and run the program. It
    /// returns when the program has ended, so call it from a thread of its own.
    pub fn run(&self, grant: Grant) -> Result<State, Error> {
        let find = |tx: &Transaction| registry::find(tx, &grant.0)?.ok_or(Error::NotFound);
        let record = self.within(|tx, _| find(tx))?;
        let active = self.active(&record.source, &record.account, &record.attempt);
        let revision = self.parts.values.revision(&record.base);
        // The profile is compared below, under the lock, so this one can be used then.
        let found = self.within(|tx, _| Ok::<_, Error>(registry::profile(tx, &record.address)?))?;
        let names = found.map(|(profile, _)| self.names(&profile, &record.revision));
        let names = names.unwrap_or_default();
        let begun = self.within(|tx, now| {
            let record = find(tx)?;
            if record.state != State::Approved {
                return Ok(Err(record.state));
            }
            let profile = registry::profile(tx, &record.address)?
                .filter(|(_, number)| *number == record.profile);
            let obstacle = if !self.accepts() {
                STOPPED
            } else if !active || self.gone(&record.source, &record.attempt) {
                "the session has ended"
            } else if revision.as_ref() != Some(&record.revision) {
                "the database was closed or changed"
            } else if engaged(tx, &record.address)? {
                "another action on this address has no result yet"
            } else if let Some((profile, _)) = profile {
                let given = Given {
                    base: profile.base.clone(),
                    entry: profile.entry,
                    fields: names.clone(),
                };
                let reason = "the action begins";
                registry::change(tx, &record, State::Executing, reason, Some(given), now)?;
                return Ok(Ok(profile));
            } else {
                "the profile was changed"
            };
            registry::change(tx, &record, State::Revoked, obstacle, None, now)?;
            Ok::<_, Error>(Err(State::Revoked))
        })?;
        let profile = match begun {
            Ok(profile) => profile,
            Err(state) => return Ok(state),
        };
        // From here on there is no way back and no second run.
        let (state, reason) = quietly(|| self.execute(&profile, &record, &names))
            .unwrap_or((State::Unknown, "the executor has failed"));
        self.within(|tx, now| {
            let record = find(tx)?;
            registry::change(tx, &record, state, reason, None, now)?;
            Ok(state)
        })
    }

    /// The fields that the action gets. Asks the neighbour, so not under the lock.
    fn names(&self, profile: &Profile, revision: &str) -> Vec<String> {
        if profile.operation() != Operation::Deploy {
            return profile.fields();
        }
        let values = &self.parts.values;
        let names = values.settings(&profile.base, revision, profile.entry);
        names.unwrap_or_default()
    }

    fn execute(
        &self,
        profile: &Profile,
        record: &Record,
        names: &[String],
    ) -> (State, &'static str) {
        let values = self
            .parts
            .values
            .take(&profile.base, &record.revision, profile.entry, names)
            .filter(|values| !names.is_empty() && values.len() == names.len());
        let Some(values) = values else {
            return (State::Failed, "the database gave no values");
        };
        let (fields, program) = match &profile.action {
            Action::Run { fields, program } => (fields, program),
            Action::Call { call } => {
                let Some(key) = values.into_iter().next() else {
                    return (State::Failed, "the database gave no values");
                };
                return match self.parts.executor.call(call, key) {
                    Reply::Accepted => (State::Succeeded, "the server accepted the request"),
                    Reply::Rejected => (State::Failed, "the server refused the request"),
                    Reply::NotSent => (State::Failed, "the key was not sent"),
                    Reply::NoAnswer => (State::Unknown, "no answer from the server"),
                };
            }
            Action::Deploy { deploy } => {
                let settings = names.iter().cloned().zip(values).collect();
                let executor = &self.parts.executor;
                let delivered = executor.deliver(&record.id, deploy, settings);
                return (ended(delivered.outcome), delivered.reason);
            }
        };
        let inputs = fields
            .iter()
            .zip(values)
            .map(|(field, value)| Input {
                to: field.to.clone(),
                value,
            })
            .collect();
        let outcome = self.parts.executor.run(program, inputs);
        let reason = match outcome {
            Outcome::Succeeded => "succeeded",
            Outcome::Failed => "the program failed or did not start",
            Outcome::Unknown => "the result is not known",
        };
        (ended(outcome), reason)
    }

    /// The actions that have begun and not ended.
    pub fn running(&self) -> Result<Vec<Asked>, Error> {
        self.asked_in(State::Executing)
    }

    /// The actions without a known result. Each blocks its address.
    pub fn unsettled(&self) -> Result<Vec<Asked>, Error> {
        self.asked_in(State::Unknown)
    }

    fn asked_in(&self, state: State) -> Result<Vec<Asked>, Error> {
        self.within(|tx, _| {
            let all = registry::all_in(tx, &[state])?;
            Ok(all.into_iter().map(asked).collect())
        })
    }

    /// The owner has found out how an unknown action ended.
    pub fn settle(&self, request: &str, succeeded: bool) -> Result<(), Error> {
        self.settle_as(request, succeeded, "settled by the owner")
    }

    /// The same, if the other side has told how it ended.
    pub fn settle_as(
        &self,
        request: &str,
        succeeded: bool,
        reason: &'static str,
    ) -> Result<(), Error> {
        self.within(|tx, now| {
            let record = registry::find(tx, request)?.ok_or(Error::NotFound)?;
            if record.state != State::Unknown {
                return Err(Error::State(record.state));
            }
            let state = if succeeded {
                State::Succeeded
            } else {
                State::Failed
            };
            registry::change(tx, &record, state, reason, None, now)?;
            Ok(())
        })
    }

    pub fn profiles(&self) -> Result<Vec<Profile>, Error> {
        self.within(|tx, _| {
            let all = registry::profiles(tx)?;
            Ok(all.into_iter().map(|(profile, _)| profile).collect())
        })
    }

    /// Add a profile or replace the one with this address. Requests that wait
    /// for it are revoked.
    pub fn save_profile(&self, profile: &Profile) -> Result<(), Error> {
        profile.check().map_err(Error::Invalid)?;
        self.within(|tx, now| {
            registry::save_profile(tx, profile, now)?;
            let same = |record: &Record| record.address == profile.address;
            Ok(revoke(tx, "the profile was changed", same, now)?)
        })
    }

    pub fn remove_profile(&self, address: &Address) -> Result<(), Error> {
        self.within(|tx, now| {
            if !registry::remove_profile(tx, address, now)? {
                return Err(Error::NotFound);
            }
            let same = |record: &Record| record.address == *address;
            Ok(revoke(tx, "the profile was removed", same, now)?)
        })
    }

    /// Call it when a database is closed or saved. Requests that wait for it
    /// are revoked. A forgotten call only leaves them in the list: `run` asks
    /// for the revision anyway.
    pub fn base_changed(&self, base: &str) -> Result<(), Error> {
        let reason = "the database was closed or changed";
        self.revoke(reason, |record| record.base == base)
    }

    /// Call it when the session of an attempt ends. A request from a server only
    /// claims its attempt, so it stays.
    pub fn attempt_ended(&self, attempt: &str) -> Result<(), Error> {
        // First, so that a request on its way finds it.
        self.ended().insert(attempt.into());
        self.revoke("the session has ended", |record| {
            record.source.verified() && record.attempt == attempt
        })
    }

    fn ended(&self) -> MutexGuard<'_, HashSet<String>> {
        self.ended.lock().unwrap_or_else(PoisonError::into_inner)
    }

    // For the channel to a server.

    #[cfg_attr(windows, allow(dead_code))]
    pub(crate) fn connection_began(&self) -> i64 {
        let number = self.last_connection.fetch_add(1, Ordering::Relaxed) + 1;
        self.connections().insert(number);
        number
    }

    /// What waits is revoked. An action that has begun goes on, and the server
    /// can ask for its result over the next connection.
    #[cfg_attr(windows, allow(dead_code))]
    pub(crate) fn connection_ended(&self, number: i64) -> Result<(), Error> {
        // First, so that a request on its way finds it.
        self.connections().remove(&number);
        self.revoke("the connection to the server was lost", |record| {
            matches!(record.source, Source::Server { connection, .. } if connection == number)
        })
    }

    fn connections(&self) -> MutexGuard<'_, HashSet<i64>> {
        let connections = self.connections.lock();
        connections.unwrap_or_else(PoisonError::into_inner)
    }

    /// Asks the neighbour, so not under the lock.
    fn active(&self, source: &Source, account: &str, attempt: &str) -> bool {
        !source.verified() || self.parts.subject.active(account, attempt)
    }

    /// What the controller knows itself. This can be asked under the lock.
    fn gone(&self, source: &Source, attempt: &str) -> bool {
        match source {
            Source::Session => self.ended().contains(attempt),
            Source::Server { connection, .. } => !self.connections().contains(connection),
        }
    }

    /// The latest entries first.
    pub fn journal(&self, filter: &Filter, limit: u32) -> Result<Vec<Event>, Error> {
        self.within(|tx, _| Ok(registry::journal(tx, filter, limit)?))
    }
}

fn revoke(
    tx: &Transaction,
    reason: &str,
    which: impl Fn(&Record) -> bool,
    now: Moment,
) -> rusqlite::Result<()> {
    for record in registry::all_in(tx, &WAITS)? {
        if which(&record) {
            registry::change(tx, &record, State::Revoked, reason, None, now)?;
        }
    }
    Ok(())
}

fn pending(tx: &Transaction, id: &str) -> Result<Record, Error> {
    let record = registry::find(tx, id)?.ok_or(Error::NotFound)?;
    match record.state {
        State::Pending => Ok(record),
        other => Err(Error::State(other)),
    }
}

/// An action on this address runs, or nobody knows how it ended.
fn engaged(tx: &Transaction, address: &Address) -> rusqlite::Result<bool> {
    let open = registry::all_in(tx, &[State::Executing, State::Unknown])?;
    Ok(open.iter().any(|record| record.address == *address))
}

/// The agents of one account on a server cannot be told apart. They keep their
/// requests over a new connection.
fn belongs(record: &Record, caller: &Caller) -> bool {
    let same = match (&record.source, &caller.source) {
        (Source::Session, Source::Session) => record.attempt == caller.attempt,
        (Source::Server { name, .. }, Source::Server { name: other, .. }) => name == other,
        _ => false,
    };
    same && record.account == caller.account
}

/// A request of this caller. That of another one looks like a missing one.
fn own(tx: &Transaction, caller: &Caller, id: &str) -> Result<Record, Code> {
    registry::find(tx, id)?
        .filter(|record| belongs(record, caller))
        .ok_or(Code::NotFound)
}

/// The state of the same request, if it was made before.
fn repeated(tx: &Transaction, caller: &Caller, request: &Request) -> Result<Option<State>, Code> {
    if registry::find(tx, &request.id)?.is_none() {
        return Ok(None);
    }
    let known = own(tx, caller, &request.id)?;
    let same = (&known.task, &known.attempt, &known.address)
        == (&request.task, &request.attempt, &request.address);
    if !same || known.operation != request.operation {
        return Err(Code::Conflict);
    }
    Ok(Some(known.state))
}

fn cancel(tx: &Transaction, caller: &Caller, id: &str, now: Moment) -> Result<State, Code> {
    let record = own(tx, caller, id)?;
    if !WAITS.contains(&record.state) {
        return Ok(record.state);
    }
    registry::change(
        tx,
        &record,
        State::Revoked,
        "cancelled by the agent",
        None,
        now,
    )?;
    Ok(State::Revoked)
}

#[cfg(all(test, unix))]
mod tests;
