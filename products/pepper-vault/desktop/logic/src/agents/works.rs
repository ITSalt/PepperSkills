//! macOS runs the programs. On Linux this is for the tests: there the launcher
//! starts nothing but the `curl` that calls an API.
use super::{Owner, Setup};
use crate::desk::{Desk, Host as System, Known, hex, name, uuid};
use crate::engine::Engine;
use crate::failure::{Code, Failure, Result};
use pepper_vault_access::{
    Action, Address, ApiCall, Asked, Authorization, Caller, Channel, Controller, Delivery,
    Deployment, Error, Event, Executor, Field, Filter, Fingerprint, Grant, Host, Input, Link,
    Operation, Outcome, Parts, Profile, Program, Reply, Rule, Source, State, Subject, Trouble,
    Values, Waiting, install,
};
use pepper_vault_codec::{Secret, Uuid};
use pepper_vault_launcher as launcher;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{ErrorKind, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};
use std::thread;
use std::time::{Duration, Instant};

mod deliveries;
use deliveries::{Deliveries, Hands};

/// SSH gives up a connection after 15 seconds.
const CHECK: Duration = Duration::from_secs(20);
const INSTALL: Duration = Duration::from_secs(120);
/// The launcher allows no more.
const LIMIT: Duration = Duration::from_secs(60);
/// The page looks here for how a request has ended.
const LATEST: u32 = 40;
const JOURNAL: u32 = 200;

/// A server as it is written down.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Server {
    name: String,
    address: String,
    port: Option<u16>,
    account: String,
    /// What its agents may ask for.
    #[serde(default)]
    actions: Vec<String>,
}

/// What this process knows about the connection to a server.
#[derive(Default)]
struct Live {
    channel: Option<Channel>,
    doing: Option<&'static str>,
    /// What the last check has found.
    found: Option<Link>,
    installed: Option<&'static str>,
}

#[derive(Default)]
struct Servers {
    accepting: bool,
    all: Vec<Server>,
    live: HashMap<String, Live>,
}

struct Inside {
    owner: Arc<dyn Owner>,
    setup: Setup,
    controller: Arc<Controller>,
    deliveries: Arc<Deliveries>,
    file: PathBuf,
    servers: Mutex<Servers>,
    /// How many programs run now.
    running: AtomicUsize,
    /// The dialog is open.
    choosing: AtomicBool,
    picks: AtomicU64,
    picked: Mutex<Option<(u64, Program)>>,
    /// The database that was open when somebody looked last.
    base: Mutex<Option<(String, String)>>,
    /// The waiting requests that the owner was called for.
    seen: Mutex<HashSet<String>>,
    /// The result of an action could not be written down.
    broken: Mutex<Option<String>>,
}

pub struct Agents(std::result::Result<Arc<Inside>, String>);

#[derive(Deserialize)]
struct Wanted {
    /// The address before this change. `None` for a new action.
    former: Option<String>,
    project: String,
    environment: String,
    name: String,
    entry: String,
    /// Then the next four are for nothing.
    call: Option<ApiCall>,
    /// The target of a delivery. Then the next three are for nothing.
    target: Option<String>,
    #[serde(default)]
    fields: Vec<Given>,
    #[serde(default)]
    arguments: Vec<String>,
    /// What the dialog has given. `None` leaves the program as it is.
    program: Option<u64>,
    servers: Vec<String>,
}

#[derive(Deserialize)]
struct Given {
    name: String,
    /// `None` for the standard input.
    variable: Option<String>,
}

#[derive(Deserialize)]
#[serde(tag = "op")]
enum Request {
    #[serde(rename = "agents_state")]
    State,
    #[serde(rename = "agents_start")]
    Start,
    #[serde(rename = "agents_stop")]
    Stop,
    #[serde(rename = "agents_server_add")]
    ServerAdd {
        name: String,
        address: String,
        port: Option<u16>,
        account: String,
    },
    #[serde(rename = "agents_server_check")]
    ServerCheck { name: String },
    #[serde(rename = "agents_server_install")]
    ServerInstall { name: String },
    #[serde(rename = "agents_server_remove")]
    ServerRemove { name: String },
    /// Choose the program of an action. `null` if the owner cancelled.
    #[serde(rename = "agents_program")]
    Program,
    #[serde(rename = "agents_action_save")]
    ActionSave(Box<Wanted>),
    #[serde(rename = "agents_action_remove")]
    ActionRemove { address: String },
    #[serde(rename = "agents_approve")]
    Approve {
        request: String,
        /// The number of the plan that the card of a delivery shows.
        plan: Option<u64>,
    },
    #[serde(rename = "agents_deny")]
    Deny { request: String },
    /// The owner has found out how an action ended.
    #[serde(rename = "agents_settle")]
    Settle { request: String, succeeded: bool },
    /// Connect a delivery: a file on a server that takes requests.
    #[serde(rename = "agents_target_add")]
    TargetAdd {
        server: String,
        name: String,
        service: String,
        file: String,
    },
    /// Bring the receiver to the server once more.
    #[serde(rename = "agents_target_prepare")]
    TargetPrepare { id: String },
    /// What the receiver has printed there.
    #[serde(rename = "agents_target_line")]
    TargetLine { id: String, line: String },
    #[serde(rename = "agents_target_check")]
    TargetCheck { id: String },
    #[serde(rename = "agents_target_remove")]
    TargetRemove { id: String },
    /// Ask the server again what a waiting delivery would do.
    #[serde(rename = "agents_plan")]
    Plan { request: String },
    /// Ask the server how an unknown delivery has ended.
    #[serde(rename = "agents_find_out")]
    FindOut { request: String },
    #[serde(rename = "agents_journal")]
    Journal { project: Option<String> },
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        let code = match error {
            Error::NotFound | Error::State(_) => Code::AgentsGone,
            Error::Invalid(_) => Code::AgentsFields,
            _ => Code::AgentsUnusable,
        };
        Self::new(code, error)
    }
}

/// No session of an agent on this computer is served yet.
struct Nobody;

impl Subject for Nobody {
    fn identify(&self, _peer: &UnixStream) -> Option<Caller> {
        None
    }

    fn active(&self, _account: &str, _attempt: &str) -> bool {
        false
    }
}

struct Bases(Arc<dyn Owner>);

impl Values for Bases {
    fn revision(&self, base: &str) -> Option<String> {
        let held = self.0.held().filter(|(own, _)| own == base);
        held.map(|(_, revision)| revision)
    }

    fn take(&self, base: &str, revision: &str, entry: Uuid, of: &[String]) -> Option<Vec<Secret>> {
        self.0.take(base, revision, entry, of)
    }

    fn settings(&self, base: &str, revision: &str, entry: Uuid) -> Option<Vec<String>> {
        self.revision(base).filter(|own| own == revision)?;
        // `take` compares the revision again.
        Some(self.0.known(base, entry)?.settings)
    }
}

/// The settings of an entry with their values, all of one revision.
fn settings(owner: &dyn Owner, base: &str, entry: Uuid) -> Option<Vec<(String, Secret)>> {
    let (own, revision) = owner.held()?;
    let names = owner.known(base, entry).filter(|_| own == base)?.settings;
    let values = owner.take(base, &revision, entry, &names)?;
    Some(names.into_iter().zip(values).collect())
}

/// The launcher of this system.
struct Launcher;

impl Executor for Launcher {
    fn run(&self, program: &Program, inputs: Vec<Input>) -> Outcome {
        // The launcher looks again. A refusal here proves that nothing has started,
        // and after an error there nobody can tell.
        if pinned(program).is_err() {
            return Outcome::Failed;
        }
        let (deliveries, values) = inputs
            .into_iter()
            .map(|input| {
                let to = match input.to {
                    Delivery::Variable(name) => launcher::Delivery::Variable(name),
                    Delivery::Stdin => launcher::Delivery::Input,
                };
                (to, input.value.expose().to_vec())
            })
            .unzip();
        let profile = launcher::Profile {
            program: program.path.clone(),
            digest: program.fingerprint.0,
            arguments: program.arguments.clone(),
            deliveries,
            limit: LIMIT,
        };
        match launcher::run(&profile, values) {
            Ok(launcher::Outcome::Passed) => Outcome::Succeeded,
            Ok(launcher::Outcome::Failed) => Outcome::Failed,
            // It was ended in the middle of its work.
            Ok(launcher::Outcome::TimedOut) => Outcome::Unknown,
            Err(launcher::Refused::System(_)) => Outcome::Unknown,
            Err(_) => Outcome::Failed,
        }
    }

    fn call(&self, call: &ApiCall, key: Secret) -> Reply {
        reply(&launcher::call(&asks(call), key.expose().to_vec()))
    }
}

/// The request of the launcher for this call. There is nothing in it that the owner has
/// not registered.
pub fn asks(call: &ApiCall) -> launcher::Request {
    launcher::Request {
        address: call.url.clone(),
        authorization: match &call.authorization {
            Authorization::Bearer => launcher::Authorization::Bearer,
            Authorization::Header(name) => launcher::Authorization::Header(name.clone()),
            Authorization::Basic(user) => launcher::Authorization::Basic(user.clone()),
        },
        accepted: call.accepted.clone(),
        private: call.private,
    }
}

/// What the launcher says of a call, for the journal.
pub fn reply(ended: &std::result::Result<launcher::Answer, launcher::Declined>) -> Reply {
    match ended {
        Ok(launcher::Answer::Accepted(_)) => Reply::Accepted,
        Ok(launcher::Answer::Rejected(_)) => Reply::Rejected,
        // Whoever is declined has sent nothing.
        Ok(launcher::Answer::NotSent) | Err(_) => Reply::NotSent,
        Ok(launcher::Answer::TimedOut | launcher::Answer::Broken) => Reply::NoAnswer,
    }
}

/// The window shows the field of the key in the open, or the entry does not have it.
/// Such a call is neither saved nor allowed, and the names of its entry stay hidden.
fn exposed(call: &ApiCall, known: &Known) -> bool {
    !known.keys.contains(&call.field)
}

/// The launcher would take this call.
fn fit(call: &ApiCall) -> Result<()> {
    asks(call).check().map_err(|declined| {
        let code = match declined {
            launcher::Declined::Header | launcher::Declined::User => Code::AgentsHeader,
            launcher::Declined::Statuses => Code::AgentsStatuses,
            _ => Code::AgentsUrl,
        };
        Failure::new(code, declined)
    })
}

/// The program is still the one that the owner has chosen.
fn pinned(program: &Program) -> Result<()> {
    let digest = launcher::digest(&program.path);
    match digest.map_err(|refused| Failure::new(Code::AgentsProgram, refused))? {
        digest if digest == program.fingerprint.0 => Ok(()),
        _ => Err(Code::AgentsChanged.into()),
    }
}

fn trouble(trouble: Trouble) -> &'static str {
    match trouble {
        Trouble::Invalid => "invalid",
        Trouble::NoClient => "no_client",
        Trouble::HostKeyUnknown => "host_key_unknown",
        Trouble::HostKeyChanged => "host_key_changed",
        Trouble::Refused => "refused",
        Trouble::NotInstalled => "not_installed",
        Trouble::OtherVersion => "other_version",
        Trouble::Command => "command",
        Trouble::Damaged => "damaged",
        Trouble::Unsuitable => "unsuitable",
        Trouble::Indirect => "indirect",
        Trouble::Unreachable => "unreachable",
    }
}

fn link(link: Link) -> (&'static str, Option<&'static str>) {
    match link {
        Link::Connecting => ("connecting", None),
        Link::Connected => ("connected", None),
        Link::Waiting(why) => ("waiting", Some(trouble(why))),
        Link::Stopped(why) => ("stopped", Some(trouble(why))),
    }
}

fn source(source: &Source) -> (Option<&str>, bool) {
    match source {
        Source::Session => (None, source.verified()),
        Source::Server { name, .. } => (Some(name), source.verified()),
    }
}

fn asked(asked: &Asked) -> Value {
    let (server, verified) = source(&asked.source);
    json!({
        "request": asked.request,
        "operation": asked.operation.name(),
        "address": asked.address.to_string(),
        "environment": asked.address.environment.name(),
        "server": server,
        "verified": verified,
        "account": asked.account,
        "attempt": asked.attempt,
        "task": asked.task,
        "at": asked.at,
    })
}

fn event(event: &Event) -> Value {
    json!({
        "number": event.number,
        "at": event.at,
        "address": event.address.to_string(),
        "request": event.request,
        "server": event.source.as_ref().and_then(|from| source(from).0),
        "account": event.account,
        "attempt": event.attempt,
        "task": event.task,
        "state": event.state.map(State::name),
        "reason": event.reason,
        "fields": event.given.as_ref().map(|given| &given.fields),
    })
}

/// A missing file is an empty list. Any other trouble is told: a list that is
/// silently empty would be written over the one that is there.
fn load(file: &Path) -> std::result::Result<Vec<Server>, String> {
    match fs::read(file) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error.to_string()),
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|error| error.to_string()),
    }
}

fn write<T: Serialize>(file: &Path, all: &[T]) -> Result<()> {
    let new = file.with_extension("json.new");
    let written = || -> std::io::Result<()> {
        let mut open = fs::File::create(&new)?;
        open.write_all(&serde_json::to_vec_pretty(all)?)?;
        open.sync_all()?;
        drop(open);
        fs::rename(&new, file)
    };
    written().map_err(|error| Failure::new(Code::Disk, error))
}

impl Agents {
    /// `directory` belongs to the application alone. Nothing is accepted before
    /// the owner says so, after each start of the program.
    pub fn new<E, H>(desk: Arc<Desk<E, H>>, directory: &Path, setup: Setup) -> Self
    where
        E: Engine + Sync,
        H: System + Send + Sync + 'static,
    {
        Self::with(desk, directory, setup, Arc::new(Nobody))
    }

    fn with(
        owner: Arc<dyn Owner>,
        directory: &Path,
        mut setup: Setup,
        subject: Arc<dyn Subject>,
    ) -> Self {
        let file = directory.join("servers.json");
        let ready = load(&file).and_then(|all| {
            let deliveries = Arc::new(Deliveries::open(directory, setup.receiver.take())?);
            let parts = Parts {
                subject,
                values: Arc::new(Bases(owner.clone())),
                executor: Arc::new(Hands {
                    launcher: setup.executor.clone().unwrap_or(Arc::new(Launcher)),
                    deliveries: deliveries.clone(),
                }),
            };
            let place = directory.join("access");
            let controller = match setup.clock.take() {
                Some(clock) => Controller::open_with(&place, parts, clock),
                None => Controller::open(&place, parts),
            };
            let controller = Arc::new(controller.map_err(|error| error.to_string())?);
            deliveries.serve(&controller);
            Ok(Arc::new(Inside {
                owner,
                setup,
                controller,
                deliveries,
                file,
                servers: Mutex::new(Servers {
                    all,
                    ..Servers::default()
                }),
                running: AtomicUsize::new(0),
                choosing: AtomicBool::new(false),
                picks: AtomicU64::new(0),
                picked: Mutex::default(),
                base: Mutex::default(),
                seen: Mutex::default(),
                broken: Mutex::default(),
            }))
        });
        Self(ready)
    }

    /// Answer one request of the page, like `Desk::call`.
    pub fn call(&self, request: Value) -> Value {
        let answer = match (&self.0, serde_json::from_value(request)) {
            (_, Err(_)) => Err(Failure::new(Code::Internal, "unknown request")),
            (Err(broken), Ok(Request::State)) => Ok(json!({ "here": true, "broken": broken })),
            (Err(broken), Ok(_)) => Err(Failure::new(Code::AgentsUnusable, broken)),
            (Ok(inside), Ok(request)) => inside.answer(request),
        };
        match answer {
            Ok(answer) => json!({ "ok": answer }),
            Err(failure) => json!({ "failure": failure }),
        }
    }

    /// Call it after everything that can close or change a database: what waits
    /// for the former content is revoked.
    pub fn notice(&self) {
        if let Ok(inside) = &self.0 {
            inside.notice();
        }
    }

    /// Call this about once a second. True if a request waits that is new.
    pub fn tick(&self) -> bool {
        let Ok(inside) = &self.0 else { return false };
        inside.notice();
        let Ok(waiting) = inside.controller.waiting() else {
            return false;
        };
        let now: HashSet<_> = waiting.into_iter().map(|one| one.asked.request).collect();
        let mut seen = lock(&inside.seen);
        let fresh = !now.is_subset(&seen);
        *seen = now;
        fresh
    }

    /// A program of an action runs: the window must not close, or nobody would
    /// know how it ended.
    pub fn busy(&self) -> bool {
        let inside = self.0.as_ref();
        inside.is_ok_and(|inside| inside.running.load(Ordering::SeqCst) > 0)
    }

    /// The application ends.
    pub fn close(&self) {
        if let Ok(inside) = &self.0 {
            let _ = inside.controller.stop_all();
            for ending in inside.disconnect() {
                let _ = ending.join();
            }
        }
    }
}

/// Counts a running program, also if its thread dies.
struct Running(Arc<Inside>);

impl Drop for Running {
    fn drop(&mut self) {
        self.0.running.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Inside {
    fn answer(self: &Arc<Self>, request: Request) -> Result<Value> {
        match request {
            Request::State => (),
            Request::Start => {
                self.controller.start()?;
                let mut servers = lock(&self.servers);
                servers.accepting = true;
                let names: Vec<_> = servers.all.iter().map(|one| one.name.clone()).collect();
                drop(servers);
                names.iter().for_each(|name| self.connect(name));
            }
            Request::Stop => {
                // First, so that nothing begins any more. Even if this cannot be
                // written down, nothing is accepted from here on.
                let stopped = self.controller.stop_all();
                self.disconnect();
                stopped?;
            }
            Request::ServerAdd {
                name,
                address,
                port,
                account,
            } => {
                self.add(Server {
                    name: name.trim().into(),
                    address: address.trim().into(),
                    port,
                    account: account.trim().into(),
                    actions: Vec::new(),
                })?;
                self.check(name.trim())?;
            }
            Request::ServerCheck { name } => self.check(&name)?,
            Request::ServerInstall { name } => self.install(&name)?,
            Request::ServerRemove { name } => {
                self.change(|all| all.retain(|one| one.name != name))?;
                let live = lock(&self.servers).live.remove(&name);
                drop(live);
            }
            Request::Program => return self.pick(),
            Request::ActionSave(wanted) => self.save(*wanted)?,
            Request::ActionRemove { address } => {
                let parsed: Address = address.parse().map_err(|_| Code::Internal)?;
                self.controller.remove_profile(&parsed)?;
                self.change(|all| {
                    for server in all {
                        server.actions.retain(|own| *own != address);
                    }
                })?;
            }
            Request::Approve { request, plan } => self.approve(&request, plan)?,
            Request::Deny { request } => self.controller.deny(&request)?,
            Request::Settle { request, succeeded } => {
                self.controller.settle(&request, succeeded)?;
            }
            Request::TargetAdd {
                server,
                name,
                service,
                file,
            } => {
                let host = self.server(&server)?;
                let words = (name.trim(), service.trim(), file.trim());
                self.deliveries.add(host, words.0, words.1, words.2)?;
            }
            Request::TargetPrepare { id } => {
                let host = self.server(&self.deliveries.server(&id)?)?;
                self.deliveries.prepare(host, &id)?;
            }
            Request::TargetLine { id, line } => self.deliveries.line(&id, &line)?,
            Request::TargetCheck { id } => self.deliveries.check(&id)?,
            Request::TargetRemove { id } => {
                let uses = |one: &Profile| matches!(&one.action, Action::Deploy { deploy } if deploy.target == id);
                if self.controller.profiles()?.iter().any(uses) {
                    return Err(Code::AgentsTargetUsed.into());
                }
                self.deliveries.remove(&id)?;
            }
            Request::Plan { request } => {
                let waiting = self.controller.waiting()?;
                let one = waiting.iter().find(|one| one.asked.request == request);
                self.ask(one.ok_or(Code::AgentsGone)?)?;
            }
            Request::FindOut { request } => {
                let all = self.controller.unsettled()?;
                let own = |one: &&Asked| one.request == request;
                let one = all.iter().find(own).ok_or(Code::AgentsGone)?;
                if one.operation != Operation::Deploy {
                    return Err(Code::AgentsGone.into());
                }
                self.deliveries.find_out(&request)?;
            }
            Request::Journal { project } => return self.journal(project),
        }
        self.state()
    }

    fn state(&self) -> Result<Value> {
        // A save holds the database for seconds. The page keeps what it shows.
        let waiting = match self.owner.working() {
            true => None,
            false => {
                let waiting = self.controller.waiting()?;
                self.look_ahead(&waiting);
                Some(
                    waiting
                        .iter()
                        .map(|one| self.waits(one))
                        .collect::<Vec<_>>(),
                )
            }
        };
        let actions: Option<Vec<_>> = match self.owner.working() {
            true => None,
            false => {
                let profiles = self.controller.profiles()?;
                Some(profiles.iter().map(|one| self.action(one)).collect())
            }
        };
        let latest = self.controller.journal(&Filter::default(), LATEST)?;
        let list = |all: Vec<Asked>| all.iter().map(asked).collect::<Vec<_>>();
        let mut unsettled = list(self.controller.unsettled()?);
        for row in &mut unsettled {
            row["check"] = (self.deliveries).checked(row["request"].as_str().unwrap_or_default());
        }
        let servers = lock(&self.servers);
        let all: Vec<_> = servers
            .all
            .iter()
            .map(|server| {
                let live = servers.live.get(&server.name);
                let channel = live.and_then(|live| live.channel.as_ref());
                let found = live.and_then(|live| live.found);
                let (word, why) = match (channel.map(Channel::link), found) {
                    (Some(now), _) => link(now),
                    // A check does not keep its connection.
                    (None, Some(Link::Connected)) => ("reached", None),
                    (None, Some(found)) => link(found),
                    (None, None) => ("off", None),
                };
                let mut row = json!(server);
                row["link"] = json!(word);
                row["trouble"] = json!(why);
                row["doing"] = json!(live.and_then(|live| live.doing));
                row["installed"] = json!(live.and_then(|live| live.installed));
                row
            })
            .collect();
        Ok(json!({
            "here": true,
            "accepting": servers.accepting,
            "waiting": waiting,
            "running": list(self.controller.running()?),
            "unsettled": unsettled,
            "servers": all,
            "targets": self.deliveries.list(),
            "actions": actions,
            "latest": latest.iter().filter_map(|one| self.ended(one)).collect::<Vec<_>>(),
            "last": latest.first().map(|one| one.number),
            "broken": *lock(&self.broken),
        }))
    }

    /// Everything that this request would do.
    fn waits(&self, waiting: &Waiting) -> Value {
        let mut row = self.action(&waiting.profile);
        row["seconds"] = json!(waiting.seconds_left);
        if waiting.asked.operation == Operation::Deploy {
            row["plan"] = self
                .deliveries
                .preview(&waiting.asked.request, waiting.seconds_left);
        }
        if let (Value::Object(row), Value::Object(asked)) = (&mut row, asked(&waiting.asked)) {
            row.extend(asked);
        }
        row
    }

    /// Every delivery that waits gets its plan, without a click and not in this thread.
    fn look_ahead(&self, waiting: &[Waiting]) {
        let ids = waiting.iter().map(|one| &*one.asked.request).collect();
        self.deliveries.keep(&ids);
        for one in waiting {
            if one.asked.operation == Operation::Deploy
                && !self.deliveries.planned(&one.asked.request)
            {
                // It says in the plan why there is none.
                let _ = self.ask(one);
            }
        }
    }

    fn ask(&self, waiting: &Waiting) -> Result<()> {
        let profile = &waiting.profile;
        let Action::Deploy { deploy } = &profile.action else {
            return Err(Code::AgentsGone.into());
        };
        let (owner, base, entry) = (self.owner.clone(), profile.base.clone(), profile.entry);
        let values = move || settings(&*owner, &base, entry);
        let (request, left) = (&waiting.asked.request, waiting.seconds_left);
        self.deliveries.plan(request, &deploy.target, left, values)
    }

    fn action(&self, profile: &Profile) -> Value {
        let Address {
            project,
            environment,
            name: own,
        } = &profile.address;
        let known = self.owner.known(&profile.base, profile.entry);
        // Something else than this program can have written the action or the flag of
        // the field. The names of the entry could be the key then.
        let open = match (&profile.action, &known) {
            (Action::Call { call }, Some(known)) => exposed(call, known),
            _ => false,
        };
        let names = known.as_ref().map(|known| known.settings.clone());
        let entry = known.filter(|_| !open).map(|known| {
            json!({
                "title": known.title,
                "username": known.username,
                "groups": known.groups,
            })
        });
        let mut row = json!({
            "address": profile.address.to_string(),
            "project": project,
            "environment": environment.name(),
            "name": own,
            "base": name(Path::new(&profile.base)),
            "id": hex(profile.entry),
            "entry": entry,
            "exposed": open,
        });
        match &profile.action {
            Action::Call { call } => row["call"] = json!(call),
            Action::Deploy { deploy } => {
                row["deploy"] = json!({
                    "id": deploy.target,
                    "target": self.deliveries.shown(&deploy.target),
                    "settings": names,
                });
            }
            Action::Run { fields, program } => {
                let fields = fields.iter().map(|field| {
                    let variable = match &field.to {
                        Delivery::Variable(name) => Some(name),
                        Delivery::Stdin => None,
                    };
                    json!({ "name": field.name, "variable": variable })
                });
                row["fields"] = fields.collect();
                row["program"] = json!(program.path);
                row["fingerprint"] = json!(String::from(program.fingerprint));
                row["arguments"] = json!(program.arguments);
            }
        }
        row
    }

    fn journal(&self, project: Option<String>) -> Result<Value> {
        let all = self.controller.journal(&Filter::default(), 1000)?;
        let mut projects: Vec<_> = all.into_iter().map(|one| one.address.project).collect();
        projects.sort();
        projects.dedup();
        let filter = Filter {
            project,
            ..Filter::default()
        };
        let events = self.controller.journal(&filter, JOURNAL)?;
        let events: Vec<_> = events.iter().map(event).collect();
        Ok(json!({ "projects": projects, "events": events }))
    }

    /// How a request has ended, for the window that tells it. After a delivery the owner has
    /// to know which file can be restored.
    fn ended(&self, one: &Event) -> Option<Value> {
        let request = one.request.as_deref()?;
        let mut row = event(one);
        if one.reason == deliveries::APPLIED {
            row["target"] = self.deliveries.delivered(request);
        }
        Some(row)
    }

    fn notice(&self) {
        // Whoever works looks again when it is done.
        if self.owner.working() {
            return;
        }
        let mut base = lock(&self.base);
        let now = self.owner.held();
        if *base != now
            && let Some((former, _)) = std::mem::replace(&mut *base, now)
        {
            // After an error the request stays in the list, and cannot run.
            let _ = self.controller.base_changed(&former);
        }
    }

    // The decision.

    fn approve(self: &Arc<Self>, request: &str, plan: Option<u64>) -> Result<()> {
        let waiting = self.controller.waiting()?;
        let mut waiting = waiting.into_iter();
        let one = waiting.find(|one| one.asked.request == request);
        let Waiting {
            profile,
            seconds_left,
            ..
        } = one.ok_or(Code::AgentsGone)?;
        let known = self.owner.known(&profile.base, profile.entry);
        let known = known.ok_or(Code::AgentsEntry)?;
        if !profile
            .fields()
            .iter()
            .all(|name| known.fields.contains(name))
        {
            return Err(Code::AgentsEntry.into());
        }
        // Another executor is a trial: it starts nothing.
        match &profile.action {
            Action::Call { call } if exposed(call, &known) => return Err(Code::AgentsKey.into()),
            Action::Run { program, .. } if self.setup.executor.is_none() => pinned(program)?,
            Action::Deploy { .. } => self.deliveries.allow(request, plan, seconds_left)?,
            _ => (),
        }
        let grant = self.controller.approve(request);
        let grant = grant.inspect_err(|_| self.deliveries.forget(request))?;
        self.running.fetch_add(1, Ordering::SeqCst);
        let running = Running(self.clone());
        thread::spawn(move || running.0.run(grant));
        Ok(())
    }

    fn run(&self, grant: Grant) {
        let request = grant.request().to_owned();
        if let Err(error) = self.controller.run(grant) {
            *lock(&self.broken) = Some(error.to_string());
        }
        self.deliveries.forget(&request);
    }

    // The actions.

    fn pick(&self) -> Result<Value> {
        if self.choosing.swap(true, Ordering::SeqCst) {
            return Err(Code::Busy.into());
        }
        let picked = self.owner.program();
        self.choosing.store(false, Ordering::SeqCst);
        let Some(path) = picked else {
            return Ok(Value::Null);
        };
        let refused = |error: String| Failure::new(Code::AgentsProgram, error);
        // The launcher takes a path without links only.
        let path = fs::canonicalize(path).map_err(|error| refused(error.to_string()))?;
        let digest = launcher::digest(&path).map_err(|error| refused(error.to_string()))?;
        let program = Program {
            path,
            fingerprint: Fingerprint(digest),
            arguments: Vec::new(),
        };
        let number = self.picks.fetch_add(1, Ordering::SeqCst);
        let answer = json!({
            "number": number,
            "program": program.path,
            "fingerprint": String::from(program.fingerprint),
        });
        *lock(&self.picked) = Some((number, program));
        Ok(answer)
    }

    /// `number` is what the dialog has given. Without it the former program stays.
    fn program(
        &self,
        given: Vec<Given>,
        known: &Known,
        number: Option<u64>,
        former: Option<Program>,
        arguments: Vec<String>,
    ) -> Result<Action> {
        let mut fields = Vec::new();
        for Given { name, variable } in given {
            // The launcher is stricter than the profile about the first letter.
            let odd = |name: &String| name.starts_with('_');
            if !known.fields.contains(&name) || variable.as_ref().is_some_and(odd) {
                return Err(Code::AgentsFields.into());
            }
            let to = variable.map_or(Delivery::Stdin, Delivery::Variable);
            fields.push(Field { name, to });
        }
        let program = match number {
            None => former,
            Some(number) => {
                let picked = lock(&self.picked).clone();
                picked.filter(|(own, _)| *own == number).map(|(_, one)| one)
            }
        };
        let program = Program {
            arguments,
            ..program.ok_or(Code::AgentsProgram)?
        };
        Ok(Action::Run { fields, program })
    }

    fn save(self: &Arc<Self>, wanted: Wanted) -> Result<()> {
        let text = format!(
            "vault://{}/{}/{}",
            wanted.project, wanted.environment, wanted.name
        );
        let address: Address = text.parse().map_err(|_| Code::AgentsAddress)?;
        let profiles = self.controller.profiles()?;
        let find = |text: &str| {
            let mut all = profiles.iter();
            all.find(|one| one.address.to_string() == text)
        };
        let former = match &wanted.former {
            Some(former) => Some(find(former).ok_or(Code::AgentsGone)?),
            None => None,
        };
        if wanted.former.as_ref() != Some(&text) && find(&text).is_some() {
            return Err(Code::AgentsTaken.into());
        }
        let (base, _) = self.owner.held().ok_or(Code::NotOpen)?;
        let entry = uuid(&wanted.entry).map_err(|_| Code::AgentsEntry)?;
        let known = self.owner.known(&base, entry).ok_or(Code::AgentsEntry)?;
        let action = match (wanted.call, wanted.target) {
            (None, Some(target)) => {
                if !self.deliveries.ready(&target) {
                    return Err(Code::AgentsNoTarget.into());
                }
                let values = settings(&*self.owner, &base, entry).ok_or(Code::AgentsEntry)?;
                deliveries::fit(values)?;
                let deploy = Deployment { target };
                Action::Deploy { deploy }
            }
            (Some(call), _) => {
                fit(&call)?;
                if exposed(&call, &known) {
                    return Err(Code::AgentsKey.into());
                }
                Action::Call { call }
            }
            (None, None) => {
                let former = former.and_then(|former| match &former.action {
                    Action::Run { program, .. } => Some(program.clone()),
                    Action::Call { .. } | Action::Deploy { .. } => None,
                });
                self.program(
                    wanted.fields,
                    &known,
                    wanted.program,
                    former,
                    wanted.arguments,
                )?
            }
        };
        let profile = Profile {
            address,
            base,
            entry,
            action,
            rule: Rule::Ask,
        };
        self.controller.save_profile(&profile)?;
        if let Some(former) = former
            && former.address != profile.address
        {
            self.controller.remove_profile(&former.address)?;
        }
        self.change(|all| {
            for server in all {
                let own = |own: &String| *own == text || Some(own) == wanted.former.as_ref();
                let had = server.actions.iter().position(own);
                let wants = wanted.servers.contains(&server.name);
                match had {
                    Some(at) if wants => server.actions[at] = text.clone(),
                    Some(at) => drop(server.actions.remove(at)),
                    None if wants => server.actions.push(text.clone()),
                    None => (),
                }
            }
        })
    }

    // The servers.

    fn add(self: &Arc<Self>, server: Server) -> Result<()> {
        let plain = |text: &str| {
            let known = |byte: u8| byte.is_ascii_alphanumeric() || b"._-:".contains(&byte);
            !text.is_empty() && !text.starts_with('-') && text.bytes().all(known)
        };
        let named = !server.name.is_empty()
            && server.name.chars().count() <= 48
            && !server.name.chars().any(char::is_control);
        if !named || !plain(&server.address) || !plain(&server.account) || server.port == Some(0) {
            return Err(Code::AgentsServer.into());
        }
        let taken = |one: &Server| one.name == server.name;
        if lock(&self.servers).all.iter().any(taken) {
            return Err(Code::AgentsTaken.into());
        }
        self.change(|all| all.push(server))
    }

    /// Write the list down, then use it. A server with other actions gets a new
    /// connection, and what waits from there ends with the former one.
    fn change(self: &Arc<Self>, work: impl FnOnce(&mut Vec<Server>)) -> Result<()> {
        let mut servers = lock(&self.servers);
        let mut all = servers.all.clone();
        work(&mut all);
        write(&self.file, &all)?;
        let other = |server: &&Server| {
            let mut former = servers.all.iter();
            former.any(|former| former.name == server.name && former != *server)
        };
        let changed: Vec<_> = all.iter().filter(other).map(|s| s.name.clone()).collect();
        servers.all = all;
        drop(servers);
        changed.iter().for_each(|name| self.connect(name));
        Ok(())
    }

    /// A server that the owner has added, for something else than its agents.
    fn server(&self, name: &str) -> Result<Host> {
        let servers = lock(&self.servers);
        let server = servers.all.iter().find(|one| one.name == name);
        Ok(self.host(server.ok_or(Code::AgentsServer)?))
    }

    fn host(&self, server: &Server) -> Host {
        let actions = server.actions.iter().filter_map(|own| own.parse().ok());
        Host {
            name: server.name.clone(),
            address: server.address.clone(),
            port: server.port,
            account: server.account.clone(),
            actions: actions.collect(),
            settings: self.setup.ssh.clone(),
        }
    }

    /// A new connection in place of the former one, if requests are accepted.
    fn connect(&self, name: &str) {
        let live = |servers: &mut Servers| {
            let live = servers.live.get_mut(name);
            live.and_then(|live| live.channel.take())
        };
        // This waits for its end, so not under the lock.
        let former = live(&mut lock(&self.servers));
        drop(former);
        let mut servers = lock(&self.servers);
        let server = servers.all.iter().find(|one| one.name == name).cloned();
        if let Some(server) = server.filter(|_| servers.accepting) {
            let channel = Channel::start(self.host(&server), self.controller.clone());
            let live = servers.live.entry(server.name).or_default();
            live.channel = Some(channel);
        }
    }

    /// Nothing is accepted from here on. Each connection ends on its own.
    fn disconnect(&self) -> Vec<thread::JoinHandle<()>> {
        let mut servers = lock(&self.servers);
        servers.accepting = false;
        let channels = servers.live.values_mut().filter_map(|live| {
            live.found = None;
            live.channel.take()
        });
        channels
            .map(|channel| thread::spawn(move || drop(channel)))
            .collect()
    }

    /// One thing at a time for each server.
    fn begin(&self, name: &str, what: &'static str) -> Result<Server> {
        let mut servers = lock(&self.servers);
        let server = servers.all.iter().find(|one| one.name == name).cloned();
        let server = server.ok_or(Code::AgentsServer)?;
        let live = servers.live.entry(name.into()).or_default();
        if live.doing.is_some() {
            return Err(Code::Busy.into());
        }
        live.doing = Some(what);
        live.installed = None;
        Ok(server)
    }

    fn check(self: &Arc<Self>, name: &str) -> Result<()> {
        let server = self.begin(name, "checking")?;
        let inside = self.clone();
        thread::spawn(move || inside.try_out(&server));
        Ok(())
    }

    /// Connect once and see. While requests are accepted, the connection stays.
    fn try_out(&self, server: &Server) {
        let former = {
            let mut servers = lock(&self.servers);
            let live = servers.live.entry(server.name.clone()).or_default();
            if live.channel.as_ref().map(Channel::link) == Some(Link::Connected) {
                live.doing = None;
                return;
            }
            live.channel.take()
        };
        drop(former);
        let channel = Channel::start(self.host(server), self.controller.clone());
        let end = Instant::now() + CHECK;
        while channel.link() == Link::Connecting && Instant::now() < end {
            thread::sleep(Duration::from_millis(50));
        }
        let found = match channel.link() {
            Link::Connecting => Link::Waiting(Trouble::Unreachable),
            found => found,
        };
        let mut servers = lock(&self.servers);
        let same = servers.all.contains(server);
        let accepting = servers.accepting;
        let mut spare = Some(channel);
        if let Some(live) = servers.live.get_mut(&server.name) {
            live.doing = None;
            live.found = Some(found);
            if same && accepting && live.channel.is_none() {
                live.channel = spare.take();
            }
        }
        drop(servers);
        drop(spare);
        // Its actions were changed meanwhile.
        if !same {
            self.connect(&server.name);
        }
    }

    fn install(self: &Arc<Self>, name: &str) -> Result<()> {
        let command = self.setup.command.as_ref().ok_or(Code::AgentsNoFile)?;
        let (file, digest) = command.clone();
        let fingerprint = Fingerprint::try_from(digest)
            .map_err(|error| Failure::new(Code::AgentsNoFile, error))?;
        let server = self.begin(name, "installing")?;
        let inside = self.clone();
        thread::spawn(move || {
            let host = inside.host(&server);
            let (send, receive) = mpsc::channel();
            // Nobody can end it. After the limit its answer is not wanted any more.
            thread::spawn(move || send.send(install(&host, &file, fingerprint)));
            let installed = match receive.recv_timeout(INSTALL) {
                Ok(Ok(())) => "done",
                Ok(Err(why)) => trouble(why),
                Err(_) => "late",
            };
            let mut servers = lock(&inside.servers);
            if let Some(live) = servers.live.get_mut(&server.name) {
                live.installed = Some(installed);
                live.doing = (installed == "done").then_some("checking");
            }
            drop(servers);
            if installed == "done" {
                inside.try_out(&server);
            }
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests;
