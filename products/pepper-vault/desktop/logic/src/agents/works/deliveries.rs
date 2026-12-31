//! The deliveries of settings: the targets on the servers of the owner, the plan behind
//! each request, and how each delivery has ended. The sender of the receiver crate does
//! the work over SSH. Nothing here writes a value down.
use super::{lock, trouble, write};
use crate::desk::{hex, random};
use crate::failure::{Code, Failure, Result};
use pepper_vault_access::{
    ApiCall, Controller, Delivered, Deployment, Executor, Fingerprint, Host, Input, Outcome,
    Program, Reply, Trouble, put_receiver, whereabouts,
};
use pepper_vault_codec::Secret;
use pepper_vault_receiver::Values;
use pepper_vault_receiver::sender::{self, End, Planned, Reason, Report, Sender};
use pepper_vault_receiver::target::Target;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::thread;
use zeroize::Zeroize;

/// The server keeps a plan for 300 seconds, and the delivery has to get there too.
const FRESH: u64 = 240;
const MAPPED: &str = "delivery-";
/// The text for the journal when the file on the server was replaced.
pub(super) const APPLIED: &str = "delivery applied";

/// A target as it is written down. Its key and what the sender remembers are in a
/// directory with the name `id`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Place {
    id: String,
    /// The name on the server.
    name: String,
    server: String,
    /// Where the login of the owner led when the target was made.
    address: String,
    port: u16,
    service: String,
    file: String,
    /// The path of the receiver on the server. `None` until it is there.
    program: Option<String>,
    /// What the receiver has printed. `None` until the owner has brought it here.
    line: Option<String>,
}

/// What this process knows about a target.
#[derive(Default)]
struct Live {
    doing: Option<&'static str>,
    trouble: Option<&'static str>,
    /// What the last check has found: `fine` or why not.
    checked: Option<&'static str>,
}

#[derive(Default)]
struct Places {
    all: Vec<Place>,
    live: HashMap<String, Live>,
}

/// What a request for a delivery would do.
enum Plan {
    Asking,
    Ready {
        number: u64,
        target: String,
        planned: Box<Planned>,
        /// How long the request still had when the server was asked.
        left: u64,
    },
    Failed(Reason),
}

enum Check {
    Asking,
    /// The answer leaves the end open. The text is the one for the journal.
    Open(&'static str),
}

pub(super) struct Deliveries {
    file: PathBuf,
    directory: PathBuf,
    receiver: Option<(Vec<u8>, String)>,
    places: Mutex<Places>,
    plans: Mutex<HashMap<String, Plan>>,
    numbers: AtomicU64,
    /// The plan that the owner has allowed, by the request.
    approved: Mutex<HashMap<String, (String, Box<Planned>)>>,
    checks: Mutex<HashMap<String, Check>>,
    /// One conversation at a time with each target.
    turns: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    /// It holds these deliveries itself, as its executor.
    controller: OnceLock<Weak<Controller>>,
}

/// Settings on their way. They are wiped at the end.
struct Wiped(Values);

impl Drop for Wiped {
    fn drop(&mut self) {
        self.0.values_mut().for_each(Zeroize::zeroize);
    }
}

fn wiped(settings: Vec<(String, Secret)>) -> std::result::Result<Wiped, Reason> {
    let mut all = Wiped(Values::new());
    for (name, value) in settings {
        let text = std::str::from_utf8(value.expose());
        let text = text.map_err(|_| Reason::Value(name.clone()))?;
        all.0.insert(name, text.to_owned());
    }
    sender::fit(&all.0)?;
    Ok(all)
}

/// Whether a server would take these settings. The failure names the one that does not
/// fit, never its value.
pub(super) fn fit(settings: Vec<(String, Secret)>) -> Result<()> {
    match wiped(settings) {
        Ok(_) => Ok(()),
        Err(Reason::Value(name)) => Err(Failure::new(Code::AgentsValue, name)),
        Err(Reason::TooLarge) => Err(Code::AgentsTooMuch.into()),
        Err(_) => Err(Code::AgentsNoSettings.into()),
    }
}

/// Each reason as a word for the page, and with the end in front of it for the journal.
macro_rules! words {
    ($($reason:pat => $word:literal,)*) => {
        fn word(reason: &Reason) -> &'static str {
            match reason { $($reason => $word,)* }
        }

        fn ended(end: End, reason: Option<&Reason>) -> &'static str {
            match (end, reason) {
                (End::Applied, _) => APPLIED,
                (_, None) => "delivery unknown lost",
                $(
                    (End::NotSent, Some($reason)) => concat!("delivery not_sent ", $word),
                    (End::Rejected, Some($reason)) => concat!("delivery rejected ", $word),
                    (End::Unknown, Some($reason)) => concat!("delivery unknown ", $word),
                )*
            }
        }
    };
}

words! {
    Reason::Invalid => "invalid",
    Reason::Names => "names",
    Reason::Value(_) => "value",
    Reason::TooLarge => "too_large",
    Reason::ForeignPlan | Reason::UsedPlan | Reason::Stale => "stale",
    Reason::ForeignMemory | Reason::Memory => "memory",
    Reason::Unsettled => "unsettled",
    Reason::NoClient => "no_client",
    Reason::NoKey => "no_key",
    Reason::HostKey => "host_key",
    Reason::Refused => "refused",
    Reason::Unreachable => "unreachable",
    Reason::OtherTarget => "other_target",
    Reason::Busy => "busy",
    Reason::Changed => "changed",
    Reason::Receiver => "receiver",
    Reason::Lost => "lost",
    Reason::Interrupted => "interrupted",
    Reason::NoTraceYet => "no_trace_yet",
    Reason::NoTrace => "no_trace",
    Reason::Closed => "closed",
}

fn told(end: End, reason: Option<&Reason>) -> Delivered {
    Delivered {
        outcome: match end {
            End::Applied => Outcome::Succeeded,
            End::Rejected | End::NotSent => Outcome::Failed,
            End::Unknown => Outcome::Unknown,
        },
        reason: ended(end, reason),
    }
}

/// A word for a shell, whatever is in it.
pub(super) fn quoted(word: &str) -> String {
    let plain = |byte: u8| byte.is_ascii_alphanumeric() || b"_./:@%+=,-".contains(&byte);
    match !word.is_empty() && word.bytes().all(plain) {
        true => word.into(),
        false => format!("'{}'", word.replace('\'', r"'\''")),
    }
}

/// The one command for the owner. The file lies where every process of that account can
/// change it, an agent too, so root takes a copy, compares it and runs only this one.
fn command(place: &Place, program: &str, digest: &str, key: &str) -> String {
    let script = r#"set -e; d=$(mktemp -d); trap 'rm -rf "$d"' EXIT; cp "$1" "$d/r"; echo "$2  $d/r" | sha256sum -c --quiet; chmod 700 "$d/r"; f=$d/r; shift 2; "$f" "$@""#;
    let words = [
        "sudo",
        "sh",
        "-c",
        script,
        "sh",
        program,
        digest,
        "add",
        &place.name,
        "--user",
        &place.service,
        "--file",
        &place.file,
        "--key",
        key,
    ];
    words.map(quoted).join(" ")
}

fn private(directory: &Path) -> std::io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true).mode(0o700).create(directory)
}

impl Deliveries {
    /// `directory` is the one of the application.
    pub(super) fn open(
        directory: &Path,
        receiver: Option<(Vec<u8>, String)>,
    ) -> std::result::Result<Self, String> {
        let file = directory.join("targets.json");
        let all = match fs::read(&file) {
            Err(error) if error.kind() == ErrorKind::NotFound => Vec::new(),
            Err(error) => return Err(error.to_string()),
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|error| error.to_string())?,
        };
        Ok(Self {
            file,
            directory: directory.join("targets"),
            receiver,
            places: Mutex::new(Places {
                all,
                ..Places::default()
            }),
            plans: Mutex::default(),
            numbers: AtomicU64::new(1),
            approved: Mutex::default(),
            checks: Mutex::default(),
            turns: Mutex::default(),
            controller: OnceLock::new(),
        })
    }

    pub(super) fn serve(&self, controller: &Arc<Controller>) {
        let _ = self.controller.set(Arc::downgrade(controller));
    }

    // The targets.

    fn own(&self, id: &str) -> PathBuf {
        self.directory.join(id)
    }

    fn place(&self, id: &str) -> Option<Place> {
        let places = lock(&self.places);
        places.all.iter().find(|one| one.id == id).cloned()
    }

    /// The way to a target that is ready.
    fn sender(&self, id: &str) -> Option<Sender> {
        let place = self.place(id)?;
        Some(Sender {
            target: Target::parse(&place.line?)?,
            address: place.address,
            port: Some(place.port),
            key: self.own(id).join("key"),
            directory: self.own(id),
        })
    }

    pub(super) fn ready(&self, id: &str) -> bool {
        self.sender(id).is_some()
    }

    fn turn(&self, id: &str) -> Arc<Mutex<()>> {
        lock(&self.turns).entry(id.into()).or_default().clone()
    }

    fn row(&self, place: &Place) -> Value {
        json!({
            "id": place.id,
            "name": place.name,
            "server": place.server,
            "address": place.address,
            "port": place.port,
            "service": place.service,
            "file": place.file,
            "ready": place.line.is_some(),
        })
    }

    /// The target of an action. `null` if it is not there any more.
    pub(super) fn shown(&self, id: &str) -> Value {
        self.place(id).map_or(Value::Null, |place| self.row(&place))
    }

    /// The target that this request has replaced the file of. `null` if a later delivery
    /// there is known: the previous version is another one then.
    pub(super) fn delivered(&self, request: &str) -> Value {
        let places = lock(&self.places);
        let file = format!("{MAPPED}{request}");
        let mut all = places.all.iter();
        let own = all.find(|place| self.own(&place.id).join(&file).exists());
        own.map_or(Value::Null, |place| self.row(place))
    }

    pub(super) fn list(&self) -> Vec<Value> {
        let places = lock(&self.places);
        let row = |place: &Place| {
            let mut row = self.row(place);
            let live = places.live.get(&place.id);
            row["doing"] = json!(live.and_then(|live| live.doing));
            row["trouble"] = json!(live.and_then(|live| live.trouble));
            row["checked"] = json!(live.and_then(|live| live.checked));
            if let (None, Some(program), Some((_, digest))) =
                (&place.line, &place.program, &self.receiver)
                && let Ok(key) = fs::read_to_string(self.own(&place.id).join("key.pub"))
            {
                row["command"] = json!(command(place, program, digest, key.trim()));
            }
            row
        };
        places.all.iter().map(row).collect()
    }

    fn change(&self, work: impl FnOnce(&mut Vec<Place>)) -> Result<()> {
        let mut places = lock(&self.places);
        let mut all = places.all.clone();
        work(&mut all);
        write(&self.file, &all)?;
        places.all = all;
        Ok(())
    }

    /// One thing at a time for each target.
    fn begin(&self, id: &str, what: &'static str) -> Result<Place> {
        let mut places = lock(&self.places);
        let place = places.all.iter().find(|one| one.id == id).cloned();
        let place = place.ok_or(Code::AgentsNoTarget)?;
        let live = places.live.entry(id.into()).or_default();
        if live.doing.is_some() {
            return Err(Code::Busy.into());
        }
        *live = Live {
            doing: Some(what),
            ..Live::default()
        };
        Ok(place)
    }

    fn done(&self, id: &str, trouble: Option<&'static str>, checked: Option<&'static str>) {
        if let Some(live) = lock(&self.places).live.get_mut(id) {
            *live = Live {
                doing: None,
                trouble,
                checked,
            };
        }
    }

    /// Write a new target down and bring the receiver to its server.
    pub(super) fn add(
        self: &Arc<Self>,
        host: Host,
        name: &str,
        service: &str,
        file: &str,
    ) -> Result<()> {
        if !Target::fits(name, service, file) {
            return Err(Code::AgentsTarget.into());
        }
        if self.receiver.is_none() {
            return Err(Code::AgentsNoFile.into());
        }
        let same = |one: &Place| one.server == host.name && one.name == name;
        if lock(&self.places).all.iter().any(same) {
            return Err(Code::AgentsTaken.into());
        }
        let id = hex(random()?);
        let place = Place {
            id: id.clone(),
            name: name.into(),
            server: host.name.clone(),
            address: String::new(),
            port: 22,
            service: service.into(),
            file: file.into(),
            program: None,
            line: None,
        };
        self.change(|all| all.push(place))?;
        self.prepare(host, &id)
    }

    /// Its server, for another attempt to bring the receiver there.
    pub(super) fn server(&self, id: &str) -> Result<String> {
        Ok(self.place(id).ok_or(Code::AgentsNoTarget)?.server)
    }

    pub(super) fn prepare(self: &Arc<Self>, host: Host, id: &str) -> Result<()> {
        let place = self.begin(id, "preparing")?;
        let own = self.clone();
        thread::spawn(move || {
            let trouble = own.bring(&host, &place).err();
            own.done(&place.id, trouble, None);
        });
        Ok(())
    }

    /// The key, the way to the server and the receiver there.
    fn bring(&self, host: &Host, place: &Place) -> std::result::Result<(), &'static str> {
        let own = self.own(&place.id);
        private(&own).map_err(|_| "disk")?;
        let key = own.join("key");
        if !key.exists() {
            // It makes the file for this account only.
            let mut make = Command::new("/usr/bin/ssh-keygen");
            make.args(["-q", "-t", "ed25519", "-N", "", "-C", "", "-f"]);
            let made = make.arg(&key).stdin(Stdio::null()).output();
            let made = made.map_err(|_| trouble(Trouble::NoClient))?;
            made.status.success().then_some(()).ok_or("disk")?;
        }
        let (address, port) = whereabouts(host).map_err(trouble)?;
        let (file, digest) = self.receiver.as_ref().ok_or("damaged")?;
        let digest = Fingerprint::try_from(digest.clone()).map_err(|_| "damaged")?;
        let program = put_receiver(host, file, digest).map_err(trouble)?;
        let written = self.change(|all| {
            if let Some(one) = all.iter_mut().find(|one| one.id == place.id) {
                one.address = address;
                one.port = port;
                one.program = Some(program);
            }
        });
        written.map_err(|_| "disk")
    }

    /// The owner has brought what the receiver has printed, alone or with what stands
    /// around it.
    pub(super) fn line(self: &Arc<Self>, id: &str, text: &str) -> Result<()> {
        let place = self.place(id).ok_or(Code::AgentsNoTarget)?;
        let mut targets = text.lines().rev().filter_map(Target::parse);
        let own = targets.find(|target| {
            (&target.target_id, &target.service, &target.path)
                == (&place.name, &place.service, &place.file)
        });
        let line = own.ok_or(Code::AgentsLine)?.line();
        self.change(|all| {
            if let Some(one) = all.iter_mut().find(|one| one.id == id) {
                one.line = Some(line);
            }
        })?;
        self.check(id)
    }

    /// Ask the receiver for a plan that nobody carries out. Nothing changes there.
    pub(super) fn check(self: &Arc<Self>, id: &str) -> Result<()> {
        let sender = self.sender(id).ok_or(Code::AgentsNoTarget)?;
        self.begin(id, "checking")?;
        let (own, id) = (self.clone(), id.to_owned());
        thread::spawn(move || {
            let turn = own.turn(&id);
            let turn = lock(&turn);
            let found = sender.plan(&[]);
            drop(turn);
            let found = found.as_ref().map_or_else(word, |_| "fine");
            own.done(&id, None, Some(found));
        });
        Ok(())
    }

    /// Forget a target with its key. The caller has made sure that no action uses it.
    pub(super) fn remove(&self, id: &str) -> Result<()> {
        self.begin(id, "removing")?;
        let removed = match self.open_there(id, None) {
            // Its end could not be found out any more.
            true => Err(Code::AgentsTargetUsed.into()),
            false => self.change(|all| all.retain(|one| one.id != id)),
        };
        self.done(id, None, None);
        removed?;
        match fs::remove_dir_all(self.own(id)) {
            Err(error) if error.kind() != ErrorKind::NotFound => {
                Err(Failure::new(Code::Disk, error))
            }
            _ => Ok(()),
        }
    }

    // What has been sent, and how it has ended.

    /// The requests that have begun and have no known end.
    fn open_requests(&self) -> Option<HashSet<String>> {
        let controller = self.controller.get()?.upgrade()?;
        let mut all = controller.running().ok()?;
        all.extend(controller.unsettled().ok()?);
        Some(all.into_iter().map(|one| one.request).collect())
    }

    /// The requests that this target remembers, each with its file.
    fn remembered(&self, id: &str) -> Vec<(String, PathBuf)> {
        let files = fs::read_dir(self.own(id)).into_iter().flatten().flatten();
        let own = |file: fs::DirEntry| {
            let name = file.file_name().into_string().ok()?;
            Some((name.strip_prefix(MAPPED)?.to_owned(), file.path()))
        };
        files.filter_map(own).collect()
    }

    /// Whether a delivery to this target, other than this one, has no known end. The
    /// sender remembers only the last one, so the next has to wait for it.
    fn open_there(&self, id: &str, except: Option<&str>) -> bool {
        // If nobody can tell, it counts as open.
        let Some(open) = self.open_requests() else {
            return true;
        };
        let mut all = self.remembered(id).into_iter();
        all.any(|(request, _)| Some(&*request) != except && open.contains(&request))
    }

    /// Before anything leaves: which delivery belongs to this request.
    fn remember(&self, id: &str, request: &str, delivery: &str) -> std::io::Result<()> {
        if let Some(open) = self.open_requests() {
            for (former, file) in self.remembered(id) {
                if !open.contains(&former) {
                    let _ = fs::remove_file(file);
                }
            }
        }
        let file = self.own(id).join(format!("{MAPPED}{request}"));
        let mut file = fs::File::create(file)?;
        std::io::Write::write_all(&mut file, delivery.as_bytes())?;
        file.sync_all()?;
        fs::File::open(self.own(id))?.sync_all()
    }

    fn send(&self, request: &str, deploy: &Deployment, settings: Vec<(String, Secret)>) -> Report {
        let not = |reason| Report {
            request_id: String::new(),
            end: End::NotSent,
            reason: Some(reason),
        };
        // Taken out, so nothing is sent a second time.
        let approved = lock(&self.approved).remove(request);
        let Some((target, planned)) = approved.filter(|(own, _)| *own == deploy.target) else {
            return not(Reason::Stale);
        };
        let Some(sender) = self.sender(&target) else {
            return not(Reason::OtherTarget);
        };
        let values = match wiped(settings) {
            Ok(values) => values,
            Err(reason) => return not(reason),
        };
        let turn = self.turn(&target);
        let _turn = lock(&turn);
        if self.open_there(&target, Some(request)) {
            return not(Reason::Unsettled);
        }
        if self
            .remember(&target, request, planned.request_id())
            .is_err()
        {
            return not(Reason::Memory);
        }
        sender.deliver(&planned, &values.0)
    }

    /// Ask the receiver how this delivery has ended. Nothing is sent again.
    pub(super) fn find_out(self: &Arc<Self>, request: &str) -> Result<()> {
        let controller = self.controller.get().and_then(Weak::upgrade);
        let controller = controller.ok_or(Code::AgentsUnusable)?;
        let mut checks = lock(&self.checks);
        if matches!(checks.get(request), Some(Check::Asking)) {
            return Err(Code::Busy.into());
        }
        checks.insert(request.into(), Check::Asking);
        drop(checks);
        let (own, request) = (self.clone(), request.to_owned());
        thread::spawn(move || {
            let found = own.outcome(&request);
            let settled = match found.outcome {
                Outcome::Unknown => false,
                outcome => {
                    let succeeded = outcome == Outcome::Succeeded;
                    controller
                        .settle_as(&request, succeeded, found.reason)
                        .is_ok()
                }
            };
            let mut checks = lock(&own.checks);
            match settled {
                true => checks.remove(&request),
                false => checks.insert(request, Check::Open(found.reason)),
            };
        });
        Ok(())
    }

    pub(super) fn outcome(&self, request: &str) -> Delivered {
        let never = told(End::NotSent, Some(&Reason::Stale));
        let ids: Vec<_> = lock(&self.places)
            .all
            .iter()
            .map(|one| one.id.clone())
            .collect();
        let mut files = ids.into_iter().flat_map(|id| {
            let all = self.remembered(&id).into_iter();
            all.map(move |(request, file)| (id.clone(), request, file))
        });
        // It is written before anything leaves.
        let Some((id, _, file)) = files.find(|(_, own, _)| own == request) else {
            return never;
        };
        let turn = self.turn(&id);
        let _turn = lock(&turn);
        let Ok(delivery) = fs::read_to_string(file) else {
            return told(End::Unknown, Some(&Reason::Memory));
        };
        let Some(sender) = self.sender(&id) else {
            return told(End::Unknown, Some(&Reason::Memory));
        };
        match sender.check() {
            Err(reason) => told(End::Unknown, Some(&reason)),
            // No other delivery begins while this one has no end. So the sender has not
            // begun with it, and it does that before anything leaves.
            Ok(None) => never,
            Ok(Some(report)) if report.request_id != delivery => never,
            Ok(Some(report)) => told(report.end, report.reason.as_ref()),
        }
    }

    /// What is known about an unknown delivery, for the page.
    pub(super) fn checked(&self, request: &str) -> Value {
        match lock(&self.checks).get(request) {
            None => Value::Null,
            Some(Check::Asking) => json!({ "doing": true }),
            Some(Check::Open(reason)) => json!({ "reason": reason }),
        }
    }

    // The plans.

    /// Forget the plans of requests that do not wait any more.
    pub(super) fn keep(&self, waiting: &HashSet<&str>) {
        lock(&self.plans).retain(|request, _| waiting.contains(&**request));
    }

    pub(super) fn planned(&self, request: &str) -> bool {
        lock(&self.plans).contains_key(request)
    }

    /// Ask the server what this request would do. `settings` gives the values of now:
    /// they are only looked at, and the names go to the server.
    pub(super) fn plan(
        self: &Arc<Self>,
        request: &str,
        target: &str,
        left: u64,
        settings: impl FnOnce() -> Option<Vec<(String, Secret)>> + Send + 'static,
    ) -> Result<()> {
        let mut plans = lock(&self.plans);
        if matches!(plans.get(request), Some(Plan::Asking)) {
            return Err(Code::Busy.into());
        }
        plans.insert(request.into(), Plan::Asking);
        drop(plans);
        let (own, request, target) = (self.clone(), request.to_owned(), target.to_owned());
        thread::spawn(move || {
            let values = settings().ok_or(Reason::Names).and_then(wiped);
            let plan = match values.and_then(|values| own.ask(&target, &values.0)) {
                Err(reason) => Plan::Failed(reason),
                Ok(planned) => Plan::Ready {
                    number: own.numbers.fetch_add(1, Ordering::SeqCst),
                    target,
                    planned: Box::new(planned),
                    left,
                },
            };
            // It may have ended meanwhile.
            if let Some(place) = lock(&own.plans).get_mut(&request) {
                *place = plan;
            }
        });
        Ok(())
    }

    fn ask(&self, target: &str, values: &Values) -> std::result::Result<Planned, Reason> {
        let sender = self.sender(target).ok_or(Reason::OtherTarget)?;
        let names: Vec<_> = values.keys().map(String::as_str).collect();
        let turn = self.turn(target);
        let _turn = lock(&turn);
        if self.open_there(target, None) {
            return Err(Reason::Unsettled);
        }
        match sender.plan(&names) {
            // The owner has settled the last one without the server.
            Err(Reason::Unsettled) => match sender.check()? {
                Some(Report {
                    end: End::Unknown,
                    reason: Some(reason),
                    ..
                }) if reason != Reason::NoTrace && reason != Reason::Closed => Err(reason),
                _ => sender.plan(&names),
            },
            planned => planned,
        }
    }

    /// The plan of a request, for its card.
    pub(super) fn preview(&self, request: &str, left: u64) -> Value {
        match lock(&self.plans).get(request) {
            None | Some(Plan::Asking) => json!({ "state": "asking" }),
            Some(Plan::Failed(reason)) => {
                let name = match reason {
                    Reason::Value(name) => Some(name),
                    _ => None,
                };
                json!({ "state": "failed", "reason": word(reason), "name": name })
            }
            Some(Plan::Ready { left: then, .. }) if then.saturating_sub(left) >= FRESH => {
                json!({ "state": "stale" })
            }
            Some(Plan::Ready {
                number, planned, ..
            }) => {
                let names = planned.names();
                json!({
                    "state": "ready",
                    "number": number,
                    "added": names.added,
                    "overwritten": names.overwritten,
                    "removed": names.removed,
                })
            }
        }
    }

    /// The owner allows exactly this plan. From here on no other one takes its place.
    pub(super) fn allow(&self, request: &str, number: Option<u64>, left: u64) -> Result<()> {
        let mut plans = lock(&self.plans);
        let shown = matches!(plans.get(request), Some(Plan::Ready { number: own, left: then, .. })
            if Some(*own) == number && then.saturating_sub(left) < FRESH);
        if !shown {
            return Err(Code::AgentsPlan.into());
        }
        if let Some(Plan::Ready {
            target, planned, ..
        }) = plans.remove(request)
        {
            lock(&self.approved).insert(request.into(), (target, planned));
        }
        Ok(())
    }

    /// Whatever has come of the request, its plan is not used after that.
    pub(super) fn forget(&self, request: &str) {
        lock(&self.approved).remove(request);
    }
}

/// The launcher for programs and calls, and the deliveries next to it.
pub(super) struct Hands {
    pub launcher: Arc<dyn Executor>,
    pub deliveries: Arc<Deliveries>,
}

impl Executor for Hands {
    fn run(&self, program: &Program, inputs: Vec<Input>) -> Outcome {
        self.launcher.run(program, inputs)
    }

    fn call(&self, call: &ApiCall, key: Secret) -> Reply {
        self.launcher.call(call, key)
    }

    fn deliver(
        &self,
        request: &str,
        deploy: &Deployment,
        settings: Vec<(String, Secret)>,
    ) -> Delivered {
        let report = self.deliveries.send(request, deploy, settings);
        told(report.end, report.reason.as_ref())
    }
}
