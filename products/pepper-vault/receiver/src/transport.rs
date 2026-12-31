//! The way of a call through the server. sshd starts `front` as the account for
//! deliveries, whose key can run nothing else. It checks that the call is for
//! its own target, and sudo starts `worker` as the account of the service.
//! One rule of sudoers allows this for the four operations of one target.
use crate::install::{PROGRAM, Place};
use crate::target::Target;
use crate::{Error, Frame, MAX_FRAME, Receiver, Result, Sender, Ticket};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::io::{Read, Write};
use std::os::unix::process::CommandExt;
use std::{env, io, process::Command};

pub(crate) const OPERATIONS: [&str; 4] = ["plan", "apply", "receipt", "ack"];
/// The key of a target. Another one needs another target.
const SENDER: Sender = Sender(1);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Preview {
    target_id: String,
    request_id: String,
    names: Vec<String>,
}

pub(crate) fn read<T: DeserializeOwned>() -> Result<T> {
    let mut bytes = Vec::new();
    io::stdin()
        .take(MAX_FRAME as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_FRAME {
        return Err(Error::Invalid);
    }
    serde_json::from_slice(&bytes).map_err(|_| Error::Invalid)
}

fn reply(value: impl Serialize) -> Result<()> {
    serde_json::to_writer(io::stdout().lock(), &value).map_err(|_| Error::Unavailable)
}

/// The program is the shell of the account, so sshd passes the forced command
/// after `-c`. Returns only if the call was refused.
pub fn front(forced: &str) -> Error {
    let call = || {
        if env::var_os("SSH_AUTH_SOCK").is_some() || env::var_os("SSH_TTY").is_some() {
            return Err(Error::Invalid);
        }
        let name = forced.strip_prefix("deliver ").ok_or(Error::Invalid)?;
        let target = Place::new(name).ok_or(Error::Invalid)?.target()?;
        let command = env::var("SSH_ORIGINAL_COMMAND").map_err(|_| Error::Invalid)?;
        let (operation, digest) = command.split_once(' ').ok_or(Error::Invalid)?;
        if !OPERATIONS.contains(&operation) {
            return Err(Error::Invalid);
        }
        if digest != target.digest() {
            return Err(Error::NotFound);
        }
        // sudo reads nothing of the call. The worker gets the pipes as they are.
        let mut sudo = Command::new("/usr/bin/sudo");
        sudo.args(["-n", "-u", &target.service, "--", PROGRAM, "worker"])
            .args([name, operation])
            .env_clear();
        Err(sudo.exec().into())
    };
    call().unwrap_or_else(|error: Error| error)
}

/// As the account of the service.
pub fn worker(name: &str, operation: &str) -> Result<()> {
    let (target, receiver) = Place::new(name).ok_or(Error::Invalid)?.open()?;
    match dispatch(&target, &receiver, operation) {
        Ok(()) => Ok(()),
        Err(Error::InvalidValue(name)) => reply(serde_json::json!({"invalid_field":name})),
        Err(error) => reply(serde_json::json!({"error":format!("{error:?}")})),
    }
}

fn dispatch(target: &Target, receiver: &Receiver, operation: &str) -> Result<()> {
    let check = |id: &str| {
        let own = id == target.target_id;
        own.then_some(()).ok_or(Error::NotFound)
    };
    match operation {
        "plan" => {
            let request: Preview = read()?;
            check(&request.target_id)?;
            let names: Vec<_> = request.names.iter().map(String::as_str).collect();
            reply(receiver.plan(SENDER, &target.target_id, &request.request_id, &names)?)
        }
        "apply" => {
            // The sender has not yet given any part of the frame to anybody.
            io::stdout().write_all(b"ready\n")?;
            io::stdout().flush()?;
            let frame = Frame::read(io::stdin().lock())?;
            crate::journal::checkpoint("frame-read");
            check(&frame.ticket.target_id)?;
            reply(receiver.apply_file(SENDER, frame)?)
        }
        "receipt" | "ack" => {
            let ticket: Ticket = read()?;
            check(&ticket.target_id)?;
            if operation == "receipt" {
                reply(receiver.receipt(SENDER, &ticket)?)
            } else {
                receiver.ack(SENDER, &ticket)?;
                reply("acknowledged")
            }
        }
        _ => Err(Error::Invalid),
    }
}

/// The job of the timer, as the account of the service.
pub fn maintain(name: &str) -> Result<()> {
    let (_, receiver) = Place::new(name).ok_or(Error::Invalid)?.open()?;
    match receiver.maintain() {
        // A delivery is running. The next run comes soon enough.
        Err(Error::Busy) => Ok(()),
        result => result,
    }
}
