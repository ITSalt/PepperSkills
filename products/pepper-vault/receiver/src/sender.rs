//! The side of the owner: plan a delivery, make it, find out how it ended.
//!
//! The SSH client of the system carries the calls, with the key for deliveries
//! and nothing else of the owner: no settings, no agent, no forwarding. The host
//! key is the one from the line of the target. Values go through the standard
//! input of that client and nowhere else, and only after the server has shown
//! that it means the same target.
//!
//! ```rust,ignore
//! let sender = Sender { target: Target::parse(line)?, address, port: None, key, directory };
//! let plan = sender.plan(&names)?;            // show plan.names(), ask the owner
//! let report = sender.deliver(&plan, &values); // once
//! let last = sender.check()?;                 // the last delivery, also after a restart
//! ```
//!
//! `directory` remembers the last delivery to this one target and how it ended,
//! without values, until the next delivery begins. It is private to the owner, and
//! every line of a receiver needs its own. As long as the server can still tell an
//! end that is not known here, the next plan is refused. Nothing is ever sent again.
use crate::frame::{self, MAX_FRAME, Values};
use crate::journal::Journal;
use crate::target::{Target, valid_account};
use crate::{Changes, Error, Outcome, Plan, Receipt, Ticket, dialect};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fmt;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

/// These would otherwise come from the settings of the system or a default.
const OPTIONS: [&str; 20] = [
    "BatchMode=yes",
    "IdentitiesOnly=yes",
    "IdentityAgent=none",
    "PreferredAuthentications=publickey",
    "ClearAllForwardings=yes",
    "PermitLocalCommand=no",
    "ControlMaster=no",
    "ControlPath=none",
    "StrictHostKeyChecking=yes",
    "HostKeyAlgorithms=ssh-ed25519",
    "GlobalKnownHostsFile=/dev/null",
    "CheckHostIP=no",
    "UpdateHostKeys=no",
    "VerifyHostKeyDNS=no",
    "ConnectTimeout=15",
    "ConnectionAttempts=1",
    "ServerAliveInterval=5",
    "ServerAliveCountMax=3",
    "HostKeyAlias=pepper-vault-target",
    // Its messages tell what is wrong.
    "LogLevel=ERROR",
];
/// A delivery takes no longer, whatever has become of it.
const LIMIT: Duration = Duration::from_secs(60);
/// A plan holds for 300 seconds on the server. A delivery that has left no trace
/// by then cannot arrive any more. The rest is for clocks and slow disks.
const PLAN_ENDS: u64 = 420;
const READY: &[u8] = b"ready\n";

#[derive(Clone, Debug)]
pub struct Sender {
    pub target: Target,
    /// The name or the number of the server.
    pub address: String,
    pub port: Option<u16>,
    /// The file with the private key for deliveries to this target.
    pub key: PathBuf,
    pub directory: PathBuf,
}

/// What a delivery would do, as the owner has seen it. It is good for one delivery
/// to the server that has made it, so it can be neither copied nor stored.
#[derive(Debug)]
pub struct Planned {
    plan: Plan,
    /// The registration and the way to the server.
    destination: (String, String, Option<u16>),
    used: AtomicBool,
}

impl Planned {
    pub fn names(&self) -> &Changes {
        &self.plan.names
    }
    /// The same as in the report about this delivery.
    pub fn request_id(&self) -> &str {
        &self.plan.ticket.request_id
    }
}

/// How a delivery ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum End {
    /// The file has the new values.
    Applied,
    /// The server has refused, and the file is as it was.
    Rejected,
    /// The values have not left this computer.
    NotSent,
    /// The file is whole, with the former or the new values.
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    /// Which delivery this is about: see `Planned::request_id`.
    pub request_id: String,
    pub end: End,
    /// Always there, except for `Applied`.
    pub reason: Option<Reason>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Reason {
    /// The address, or a path that SSH would not take as it is.
    Invalid,
    /// The names are not valid, or not those of the plan.
    Names,
    /// The value of this name has a character that the format does not allow.
    Value(String),
    TooLarge,
    /// The plan was made for another target or server.
    ForeignPlan,
    /// The plan was carried out before.
    UsedPlan,
    /// The directory remembers the deliveries to another target.
    ForeignMemory,
    /// The directory of the sender cannot be read or written.
    Memory,
    /// The end of the last delivery is unknown: `check` first.
    Unsettled,
    NoClient,
    NoKey,
    HostKey,
    Refused,
    Unreachable,
    /// The server has another target under this name, or none.
    OtherTarget,
    /// A former delivery has not ended there.
    Busy,
    /// The plan is too old, or another one was carried out since.
    Stale,
    /// The file on the server is not as the receiver has left it.
    Changed,
    /// The receiver cannot work, for example because the disk is full.
    Receiver,
    /// The connection or the time was over before the answer.
    Lost,
    /// The receiver was interrupted and does not know the end either.
    Interrupted,
    /// There is no trace of the delivery yet, and it can still arrive.
    NoTraceYet,
    /// The values have left, but the server has not recorded the delivery, and it
    /// cannot arrive any more. The next delivery is possible.
    NoTrace,
    /// The owner has accepted the file on the server as it was.
    Closed,
}

impl fmt::Display for Reason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Invalid => "the address of the server or a path is not valid",
            Self::Names => "the names are not valid or not those of the plan",
            Self::Value(name) => {
                return write!(f, "the value of {name} has a character that is not allowed");
            }
            Self::TooLarge => "the settings are too large",
            Self::ForeignPlan => "the plan was made for another target",
            Self::UsedPlan => "the plan was already carried out. Make a new one",
            Self::ForeignMemory => "the directory of the sender belongs to another target",
            Self::Memory => "the last delivery cannot be read or written down on this computer",
            Self::Unsettled => "it is not known yet how the last delivery ended",
            Self::NoClient => "this computer has no SSH client",
            Self::NoKey => "the key for deliveries cannot be read",
            Self::HostKey => "the host key of the server is not the one of this target",
            Self::Refused => "the server refuses the key for deliveries",
            Self::Unreachable => "the server cannot be reached",
            Self::OtherTarget => "the server does not have this target. Add it there again",
            Self::Busy => {
                "an earlier delivery has not ended on the server. \
                 If it stays so, use accept there"
            }
            Self::Stale => "the plan is out of date. Make a new one",
            Self::Changed => "the file on the server was changed by hand. Use accept there",
            Self::Receiver => "the receiver on the server has failed",
            Self::Lost => "the connection was lost before the answer",
            Self::Interrupted => "the delivery was interrupted on the server. Use accept there",
            Self::NoTraceYet => {
                "the server has no trace of the delivery, but it can still arrive. \
                 Check again in a few minutes"
            }
            Self::NoTrace => {
                "the server has not recorded this delivery. The file is most likely \
                 as it was. Look at it with list there"
            }
            Self::Closed => "the owner has accepted the file on the server as it was",
        })
    }
}

impl std::error::Error for Reason {}

/// The last delivery, as the directory remembers it. It is written down before
/// anything leaves this computer, and stays until the next one begins.
#[derive(Serialize, Deserialize)]
struct Attempt {
    /// The digest of the registration it went to.
    target: String,
    ticket: Ticket,
    /// When it was made, in seconds since 1970.
    since: u64,
    /// None as long as the server can still tell more.
    report: Option<Report>,
    /// The server waits for the word that the report is written down.
    owed: bool,
}

impl Attempt {
    fn told(&self, end: End, reason: impl Into<Option<Reason>>) -> Report {
        Report {
            request_id: self.ticket.request_id.clone(),
            end,
            reason: reason.into(),
        }
    }

    /// Nothing more will be known about it, and the server waits for nothing.
    fn close(&mut self, journal: &Journal<'_>, end: End, reason: Reason) -> Report {
        let report = self.told(end, reason);
        self.report = Some(report.clone());
        // Otherwise the next `check` asks once more, and that does no harm.
        let _ = journal.commit(self, "closed");
        report
    }
}

/// Why there is no answer. `sent` tells whether a part of the call has left.
struct Failure {
    sent: bool,
    reason: Reason,
}

impl Failure {
    fn before(reason: Reason) -> Self {
        Self {
            sent: false,
            reason,
        }
    }
}

/// Whether a field of this name is a setting.
pub fn is_name(name: &str) -> bool {
    frame::valid_name(name)
}

/// Whether the format takes these settings, before there is a plan. It names the one
/// that does not fit, and never its value.
pub fn fit(values: &Values) -> Result<(), Reason> {
    if values.is_empty() || !values.keys().all(|name| is_name(name)) {
        return Err(Reason::Names);
    }
    if let Err(Error::InvalidValue(name)) = dialect::validate(values) {
        return Err(Reason::Value(name));
    }
    // What stands around each of them in the frame, and then around all.
    let size = |(name, value): (&String, &String)| name.len() + value.len() + 6;
    let whole = 512 + values.iter().map(size).sum::<usize>();
    let fine = values.len() <= frame::MAX_NAMES && whole <= MAX_FRAME;
    fine.then_some(()).ok_or(Reason::TooLarge)
}

fn now() -> u64 {
    let since = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    since.map_or(0, |since| since.as_secs())
}

impl Sender {
    /// Ask the server what a delivery of these names would do. No value is
    /// needed for this, and nothing changes. The plan holds for five minutes.
    pub fn plan(&self, names: &[&str]) -> Result<Planned, Reason> {
        let all: std::collections::BTreeSet<_> = names.iter().collect();
        if all.len() != names.len() || !names.iter().all(|name| frame::valid_name(name)) {
            return Err(Reason::Names);
        }
        let journal = self.memory()?;
        if let Some(mut last) = self.last(&journal)? {
            if last.report.is_none() {
                return Err(Reason::Unsettled);
            }
            if last.owed {
                self.confirm(&journal, &mut last)?;
            }
        }
        let request = frame::new_request().map_err(|_| Reason::Memory)?;
        let call =
            json!({"target_id": self.target.target_id, "request_id": request, "names": names});
        let answer = self.call("plan", call.to_string().into_bytes());
        let answer = answer.map_err(|failure| failure.reason)?;
        if let Some(reason) = refusal(&answer) {
            return Err(reason);
        }
        let plan: Plan = serde_json::from_value(answer).map_err(|_| Reason::Receiver)?;
        let own =
            plan.ticket.request_id == request && plan.ticket.target_id == self.target.target_id;
        if !own {
            return Err(Reason::Receiver);
        }
        Ok(Planned {
            plan,
            destination: self.destination(),
            used: AtomicBool::new(false),
        })
    }

    fn destination(&self) -> (String, String, Option<u16>) {
        (self.target.digest(), self.address.clone(), self.port)
    }

    /// Carry the plan out, once. The values are needed only now.
    pub fn deliver(&self, planned: &Planned, values: &Values) -> Report {
        let plan = &planned.plan;
        let mut attempt = Attempt {
            target: self.target.digest(),
            ticket: plan.ticket.clone(),
            since: now(),
            report: None,
            owed: false,
        };
        let not = |reason| Report {
            request_id: plan.ticket.request_id.clone(),
            end: End::NotSent,
            reason: Some(reason),
        };
        if planned.destination != self.destination() {
            return not(Reason::ForeignPlan);
        }
        let mut names: Vec<&String> = plan.names.added.iter().collect();
        names.extend(&plan.names.overwritten);
        names.sort();
        if !names.into_iter().eq(values.keys()) {
            return not(Reason::Names);
        }
        if let Err(Error::InvalidValue(name)) = dialect::validate(values) {
            return not(Reason::Value(name));
        }
        let ticket = &plan.ticket;
        let frame = json!({
            "version": "1",
            "target_id": ticket.target_id,
            "request_id": ticket.request_id,
            "generation": ticket.generation,
            "expected_revision": plan.expected_revision,
            "values": values,
        });
        let frame = frame.to_string().into_bytes();
        if frame.len() > MAX_FRAME {
            return not(Reason::TooLarge);
        }
        let journal = match self.memory() {
            Ok(journal) => journal,
            Err(reason) => return not(reason),
        };
        match self.last(&journal) {
            Ok(Some(last)) if last.report.is_none() || last.owed => {
                return not(Reason::Unsettled);
            }
            Err(reason) => return not(reason),
            Ok(_) => (),
        }
        // The server would answer a second time with the end of the first one,
        // whatever the values are now.
        if planned.used.swap(true, Ordering::SeqCst) {
            return not(Reason::UsedPlan);
        }
        if journal.commit(&attempt, "pending").is_err() {
            return not(Reason::Memory);
        }
        match self.call("apply", frame) {
            Ok(answer) => self.settle(&journal, &mut attempt, &answer),
            Err(Failure { sent: true, reason }) => attempt.told(End::Unknown, reason),
            Err(Failure { reason, .. }) => attempt.close(&journal, End::NotSent, reason),
        }
    }

    /// Tell how the last delivery ended, and ask the server if that is not known
    /// yet. Values are neither needed nor sent. The answer is the same until the
    /// next delivery begins. None if there was no delivery.
    pub fn check(&self) -> Result<Option<Report>, Reason> {
        let journal = self.memory()?;
        let Some(mut last) = self.last(&journal)? else {
            return Ok(None);
        };
        if let Some(report) = last.report.clone() {
            if last.owed {
                let _ = self.confirm(&journal, &mut last);
            }
            return Ok(Some(report));
        }
        // Before the call: the age has to be there when the server answers.
        let late = now()
            .checked_sub(last.since)
            .is_some_and(|age| age >= PLAN_ENDS);
        let answer = match self.call("receipt", ticket(&last.ticket)) {
            Ok(answer) => answer,
            Err(failure) => return Ok(Some(last.told(End::Unknown, failure.reason))),
        };
        Ok(Some(if answer == json!({"error": "NotFound"}) {
            // The values have left this computer, so this proves nothing about
            // them. It only shows that nothing holds up the next delivery.
            match late {
                true => last.close(&journal, End::Unknown, Reason::NoTrace),
                false => last.told(End::Unknown, Reason::NoTraceYet),
            }
        } else if let Some(reason) = refusal(&answer) {
            last.told(End::Unknown, reason)
        } else {
            self.settle(&journal, &mut last, &answer)
        }))
    }

    /// The server has answered to a delivery or to the question about it.
    fn settle(&self, journal: &Journal<'_>, attempt: &mut Attempt, answer: &Value) -> Report {
        if let Ok(receipt) = Receipt::deserialize(answer) {
            let report = match receipt.outcome {
                Outcome::Applied => attempt.told(End::Applied, None),
                Outcome::Rejected => attempt.told(End::Rejected, Reason::Changed),
                Outcome::OwnerClosedUnknown => attempt.told(End::Unknown, Reason::Closed),
            };
            attempt.report = Some(report.clone());
            attempt.owed = true;
            // Without this the server gets no word, and `check` can ask again.
            if journal.commit(attempt, "recorded").is_ok() {
                let _ = self.confirm(journal, attempt);
            }
            return report;
        }
        match refusal(answer) {
            Some(Reason::Interrupted) => attempt.told(End::Unknown, Reason::Interrupted),
            // Every other refusal comes before the server has begun.
            Some(reason) => attempt.close(journal, End::Rejected, reason),
            None => attempt.told(End::Unknown, Reason::Lost),
        }
    }

    /// Tell the server that the end is written down here. Only then does it
    /// take the next delivery.
    fn confirm(&self, journal: &Journal<'_>, attempt: &mut Attempt) -> Result<(), Reason> {
        let answer = self.call("ack", ticket(&attempt.ticket));
        let answer = answer.map_err(|failure| failure.reason)?;
        match refusal(&answer) {
            // It has forgotten the delivery, so nothing waits for this word.
            None | Some(Reason::OtherTarget) => attempt.owed = false,
            Some(reason) => return Err(reason),
        }
        // The report stays: whoever has asked may not have got it yet.
        let _ = journal.commit(attempt, "confirmed");
        Ok(())
    }

    fn memory(&self) -> Result<Journal<'_>, Reason> {
        Journal::lock(&self.directory).map_err(|_| Reason::Memory)
    }

    fn last(&self, journal: &Journal<'_>) -> Result<Option<Attempt>, Reason> {
        let attempt: Attempt = match journal.load() {
            Ok(attempt) => attempt,
            Err(Error::MissingJournal) => return Ok(None),
            Err(_) => return Err(Reason::Memory),
        };
        let own = attempt.target == self.target.digest();
        own.then_some(Some(attempt)).ok_or(Reason::ForeignMemory)
    }

    fn ssh(&self, operation: &str) -> Result<Command, Reason> {
        let known = |byte: u8| byte.is_ascii_alphanumeric() || b"._-:".contains(&byte);
        let address = &self.address;
        let fine = !address.is_empty() && !address.starts_with('-') && address.bytes().all(known);
        if !fine || !valid_account(&self.target.account) {
            return Err(Reason::Invalid);
        }
        std::fs::File::open(&self.key).map_err(|_| Reason::NoKey)?;
        let pin = self.directory.join("known_hosts");
        let line = format!("pepper-vault-target {}\n", self.target.host_key);
        std::fs::write(&pin, line).map_err(|_| Reason::Memory)?;

        let mut ssh = Command::new("/usr/bin/ssh");
        ssh.args(["-F", "/dev/null", "-T", "-a", "-x"]);
        for option in OPTIONS {
            ssh.args(["-o", option]);
        }
        // Not `-i`: that looks for the file before it replaces `%%`.
        for (option, path) in [("UserKnownHostsFile", &pin), ("IdentityFile", &self.key)] {
            ssh.arg("-o").arg(format!("{option}=\"{}\"", plain(path)?));
        }
        if let Some(port) = self.port {
            ssh.args(["-p", &port.to_string()]);
        }
        ssh.args(["-l", &self.target.account, "--", address])
            .arg(format!("{operation} {}", self.target.digest()))
            .env_clear()
            .env("LC_ALL", "C")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        Ok(ssh)
    }

    fn call(&self, operation: &str, body: Vec<u8>) -> Result<Value, Failure> {
        let until = Instant::now() + LIMIT;
        let mut ssh = self.ssh(operation).map_err(Failure::before)?;
        let mut ssh = Running(ssh.spawn().map_err(|_| Failure::before(Reason::NoClient))?);
        let pipes = (ssh.0.stdin.take(), ssh.0.stdout.take(), ssh.0.stderr.take());
        let (Some(mut input), Some(output), Some(errors)) = pipes else {
            unreachable!("all three are pipes");
        };
        let (output, errors) = (chunks(output), chunks(errors));
        let mut answer = Vec::new();
        if operation == "apply" {
            // Not a byte is given even to the client before the server has
            // checked its own side.
            while answer.len() < READY.len() && more(&output, &mut answer, until) {}
            if answer != READY {
                return Err(Failure::before(ssh.trouble(&errors)));
            }
            answer.clear();
        }
        let failed = |reason| Failure { sent: true, reason };
        thread::spawn(move || {
            // If this fails, the client has ended, and its status says more.
            let _ = input.write_all(&body);
        });
        while more(&output, &mut answer, until) {}
        if let Ok(answer) = serde_json::from_slice(&answer) {
            return Ok(answer);
        }
        Err(failed(match operation {
            // Whatever the client says now, it does not tell the end.
            "apply" => Reason::Lost,
            _ => ssh.trouble(&errors),
        }))
    }
}

fn ticket(ticket: &Ticket) -> Vec<u8> {
    json!(ticket).to_string().into_bytes()
}

/// The reason in an answer that is not a result.
fn refusal(answer: &Value) -> Option<Reason> {
    if let Some(name) = answer.get("invalid_field") {
        return Some(Reason::Value(name.as_str().unwrap_or_default().into()));
    }
    Some(match answer.get("error")?.as_str().unwrap_or_default() {
        "Unknown" => Reason::Interrupted,
        "Busy" => Reason::Busy,
        "Conflict" => Reason::Stale,
        "NotFound" => Reason::OtherTarget,
        _ => Reason::Receiver,
    })
}

/// A path as SSH takes it: it would replace `%` and `$`, and a quote ends it.
fn plain(path: &Path) -> Result<String, Reason> {
    let text = path.to_str().ok_or(Reason::Invalid)?;
    let odd = |c: char| c.is_control() || matches!(c, '"' | '\\' | '$');
    if !path.is_absolute() || text.contains(odd) {
        return Err(Reason::Invalid);
    }
    Ok(text.replace('%', "%%"))
}

/// Read in a thread, so that waiting for it can end.
fn chunks(mut from: impl Read + Send + 'static) -> Receiver<Vec<u8>> {
    let (sender, chunks) = channel();
    thread::spawn(move || {
        let mut buffer = [0; 4096];
        while let Ok(length @ 1..) = from.read(&mut buffer) {
            if sender.send(buffer[..length].to_vec()).is_err() {
                break;
            }
        }
    });
    chunks
}

/// False at the end, when the time is over, or if there is far too much.
fn more(from: &Receiver<Vec<u8>>, to: &mut Vec<u8>, until: Instant) -> bool {
    let left = until.saturating_duration_since(Instant::now());
    match from.recv_timeout(left) {
        Ok(chunk) => {
            to.extend(chunk);
            to.len() <= 2 * MAX_FRAME
        }
        Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => false,
    }
}

/// The client does not outlive the call.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Running {
    fn status(&mut self) -> Option<ExitStatus> {
        let until = Instant::now() + Duration::from_secs(2);
        loop {
            match self.0.try_wait() {
                Ok(None) if Instant::now() < until => thread::sleep(Duration::from_millis(10)),
                Ok(status) => return status,
                Err(_) => return None,
            }
        }
    }

    /// SSH ends with 255 for reasons of its own, else with the code of the command.
    fn trouble(&mut self, errors: &Receiver<Vec<u8>>) -> Reason {
        match self.status().and_then(|status| status.code()) {
            Some(3) => Reason::OtherTarget,
            Some(255) | None => {
                let (mut text, until) = (Vec::new(), Instant::now() + Duration::from_secs(1));
                while more(errors, &mut text, until) {}
                let text = String::from_utf8_lossy(&text);
                let says = |part: &str| text.contains(part);
                if says("Host key verification failed") || says("no matching host key type") {
                    Reason::HostKey
                } else if says("Permission denied") || says("Too many authentication failures") {
                    Reason::Refused
                } else {
                    Reason::Unreachable
                }
            }
            Some(_) => Reason::Receiver,
        }
    }
}

#[cfg(test)]
mod tests;
