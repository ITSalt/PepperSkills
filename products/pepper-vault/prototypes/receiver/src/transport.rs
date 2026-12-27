//! Test transport for one registered service. The root-owned installation
//! directory holds the executable, authorized keys and target.json. Only
//! the dedicated service identity writes the state and managed directories.
use crate::{
    Error, FileRegistration, Frame, MAX_FRAME, Receiver, Registration, Result, Sender, Ticket,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::{env, fs, io};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Target {
    target_id: String,
    host_key: String,
    service: String,
    path: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Preview {
    target_id: String,
    request_id: String,
    names: Vec<String>,
}

fn read<T: DeserializeOwned>() -> Result<T> {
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

fn sender(command: &str) -> Result<Sender> {
    match command {
        "deliver 1" => Ok(Sender(1)),
        "deliver 2" => Ok(Sender(2)),
        _ => Err(Error::Invalid),
    }
}

impl Target {
    fn check(&self, id: &str) -> Result<()> {
        if id != self.target_id {
            return Err(Error::NotFound);
        }
        Ok(())
    }

    fn dispatch(&self, receiver: &Receiver, sender: Sender, operation: &str) -> Result<()> {
        match operation {
            "plan" => {
                let request: Preview = read()?;
                self.check(&request.target_id)?;
                let names: Vec<_> = request.names.iter().map(String::as_str).collect();
                reply(receiver.plan(sender, &self.target_id, &request.request_id, &names)?)
            }
            "apply" => {
                // Transport readiness only. The test client has not yet
                // supplied any part of the single version 1 apply frame.
                io::stdout().write_all(b"ready\n")?;
                io::stdout().flush()?;
                let frame = Frame::read(io::stdin().lock())?;
                self.check(&frame.ticket.target_id)?;
                reply(receiver.apply_file(sender, frame)?)
            }
            "receipt" | "ack" => {
                let ticket: Ticket = read()?;
                self.check(&ticket.target_id)?;
                if operation == "receipt" {
                    reply(receiver.receipt(sender, &ticket)?)
                } else {
                    receiver.ack(sender, &ticket)?;
                    reply("acknowledged")
                }
            }
            _ => Err(Error::Invalid),
        }
    }
}

pub fn run() -> Result<()> {
    let exe = env::current_exe()?;
    let root = exe.parent().ok_or(Error::Invalid)?;
    let config = fs::read(root.join("target.json"))?;
    let target: Target = serde_json::from_slice(&config).map_err(|_| Error::Invalid)?;
    if target.host_key.is_empty() || target.service.is_empty() {
        return Err(Error::Invalid);
    }
    let receiver = Receiver::new(root.join("state/journal"));
    let args: Vec<_> = env::args().skip(1).collect();
    if args == ["register"] && env::var_os("SSH_CONNECTION").is_none() {
        return receiver.register_files(&[FileRegistration {
            target: Registration {
                aliases: &[&target.target_id],
                path: &target.path,
                revision: 0,
            },
            service_uid: rustix::process::geteuid().as_raw(),
            names: &[],
        }]);
    }
    let [flag, forced] = args.as_slice() else {
        return Err(Error::Invalid);
    };
    if flag != "-c" || env::var_os("SSH_AUTH_SOCK").is_some() || env::var_os("SSH_TTY").is_some() {
        return Err(Error::Invalid);
    }
    let sender = sender(forced)?;
    let command = env::var("SSH_ORIGINAL_COMMAND").map_err(|_| Error::Invalid)?;
    let (operation, registration) = command.split_once(' ').ok_or(Error::Invalid)?;
    // Compare public registration metadata only. Paths never come from
    // the wire. Confirm that the receiver journal still binds this path.
    if registration != format!("{:x}", Sha256::digest(&config))
        || receiver.open()?.1.aliases.get(&target.target_id) != Some(&target.path)
    {
        return Err(Error::NotFound);
    }
    match target.dispatch(&receiver, sender, operation) {
        Ok(()) => Ok(()),
        Err(Error::InvalidValue(name)) => reply(serde_json::json!({"invalid_field":name})),
        Err(error) => reply(serde_json::json!({"error":format!("{error:?}")})),
    }
}
