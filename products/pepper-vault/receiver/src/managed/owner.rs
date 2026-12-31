//! What the owner does on the server with one target. Root starts it as the
//! account of the service, so every file keeps its owner and its rights.
use super::{Binding, DAY, Directory, look};
use crate::install::{Place, agreed};
use crate::target::Target;
use crate::{
    Error, Evidence, FileRegistration, Outcome, Phase, Receiver, Registration, Sender, Ticket,
};
use std::collections::BTreeSet;

type Done<T = ()> = std::result::Result<T, String>;

/// The owner at the console. No key has this number.
const OWNER: Sender = Sender(0);

fn words(error: Error) -> String {
    match error {
        Error::MoveAsideAndRetry(path) => format!(
            "{} is not as the receiver has left it. Move it to a private place and repeat",
            path.display()
        ),
        Error::Busy => "a delivery is running. Repeat in a minute".into(),
        Error::Conflict => "the file has changed meanwhile. Repeat".into(),
        Error::MissingJournal => "the state of this target is lost. Remove it and add it".into(),
        Error::OrphanedFiles => "the directory has files of an earlier receiver".into(),
        Error::Unknown => "it was interrupted, and the result is not known. Use accept".into(),
        other => format!("the receiver has failed: {other:?}"),
    }
}

/// Where a target stands, from the state of the receiver.
struct Standing {
    revision: u64,
    file: Binding,
    /// The last delivery, if it still holds up the next one.
    open: Option<(Sender, Ticket, Phase)>,
    /// The file is the one that the receiver has written or accepted.
    same: bool,
}

pub(crate) fn service(name: &str, verb: &str) -> Done {
    let place = Place::new(name).ok_or("there is no such target")?;
    let (target, receiver) = match verb {
        "register" => place.unopened(),
        _ => place.open(),
    }
    .map_err(words)?;
    match verb {
        "register" => register(&target, &receiver),
        "show" => show(&target, &receiver),
        "accept" => accept(&target, &receiver),
        "restore" => restore(&target, &receiver),
        "forget" => receiver.forget(name).map_err(words),
        _ => Err("there is no such action".into()),
    }
}

fn uid() -> u32 {
    rustix::process::geteuid().as_raw()
}

fn references(names: &BTreeSet<String>) -> Vec<&str> {
    names.iter().map(String::as_str).collect()
}

/// The names come from the parent, which has shown them to the owner.
fn register(target: &Target, receiver: &Receiver) -> Done {
    let names: Vec<String> = crate::transport::read().map_err(words)?;
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let registration = FileRegistration {
        target: Registration {
            path: &target.path,
            aliases: &[&target.target_id],
            revision: 0,
        },
        service_uid: uid(),
        names: &names,
    };
    receiver.register_files(&[registration]).map_err(words)
}

fn show(target: &Target, receiver: &Receiver) -> Done {
    let now = receiver.now().map_err(words)?;
    let standing = receiver.standing(target).map_err(words)?;
    let name = &target.target_id;
    println!("  names:    {}", list(standing.file.names()));
    if standing.open.is_some() {
        println!("  state:    a delivery has not ended. If it stays so: accept {name}");
    } else if !standing.same {
        println!(
            "  state:    the file was changed by hand, so deliveries are refused: accept {name}"
        );
    } else {
        println!("  state:    ready");
    }
    if let Some(previous) = &standing.file.previous
        && !previous.expired(now)
    {
        let left = (previous.since + DAY - now).div_ceil(3600);
        println!("  previous: can be restored for {left} h: restore {name}");
    }
    Ok(())
}

fn accept(target: &Target, receiver: &Receiver) -> Done {
    let names = look(&target.path, &target.service, uid())?;
    let standing = receiver.standing(target).map_err(words)?;
    let (name, known) = (&target.target_id, standing.file.names());
    if standing.open.is_none() && standing.same {
        println!(
            "{} is as the receiver knows it. Nothing to accept.",
            target.path
        );
        return Ok(());
    }
    match &standing.open {
        Some((_, _, Phase::Prepared)) => println!(
            "The last delivery was interrupted, and its result is not known.\n\
             The file is whole: it has either the former or the new values."
        ),
        Some(_) => println!("The computer of the owner has not confirmed the last result."),
        None => (),
    }
    println!("{} has these names:\n  {}", target.path, list(&names));
    for (what, some) in [
        ("New since the last delivery", names.difference(known)),
        ("Gone since the last delivery", known.difference(&names)),
    ] {
        let some: BTreeSet<_> = some.cloned().collect();
        if !some.is_empty() {
            println!("{what}: {}", list(&some));
        }
    }
    println!("The next delivery replaces the whole file as it is now.");
    let names = references(&names);
    // What is looked at here has to be there still when it is accepted.
    let seen = receiver
        .observe_file(name, standing.revision, &names)
        .map_err(words)?;
    if !agreed()? {
        return Err("nothing was accepted".into());
    }
    match standing.open {
        Some((sender, ticket, Phase::Prepared)) => {
            receiver
                .close_and_reconcile_file(sender, &ticket, &seen)
                .map_err(words)?;
        }
        open => {
            let mut revision = standing.revision;
            if let Some((sender, ticket, phase)) = open {
                let outcome = match phase {
                    Phase::Applied => Outcome::Applied,
                    _ => Outcome::Rejected,
                };
                let evidence = Evidence {
                    outcome,
                    observed_revision: revision,
                };
                receiver.close(sender, &ticket, evidence).map_err(words)?;
                revision = receiver.standing(target).map_err(words)?.revision;
            }
            if !standing.same {
                receiver
                    .reconcile_file(name, revision, &names)
                    .map_err(words)?;
            }
        }
    }
    println!("Accepted.");
    Ok(())
}

fn restore(target: &Target, receiver: &Receiver) -> Done {
    let name = &target.target_id;
    let standing = receiver.standing(target).map_err(words)?;
    if standing.open.is_some() || !standing.same {
        return Err(format!(
            "the last delivery has not ended, or the file was changed by hand: accept {name} first"
        ));
    }
    let now = receiver.now().map_err(words)?;
    let Some(previous) = standing.file.previous.filter(|old| !old.expired(now)) else {
        return Err("there is no previous version. It is kept for 24 hours".into());
    };
    let hours = (now - previous.since) / 3600;
    println!(
        "The version before the last change, which was {hours} h ago, has these names:\n  {}\n\
         It replaces {} as a whole. Make sure that its passwords and keys are still valid.",
        list(&previous.stamp.names),
        target.path
    );
    if !agreed()? {
        return Err("nothing was restored".into());
    }
    let (revision, names) = (previous.stamp.revision, references(&previous.stamp.names));
    let request = crate::frame::new_request().map_err(words)?;
    let plan = receiver
        .plan_restore(OWNER, name, &request, revision, &names)
        .map_err(words)?;
    let receipt = receiver
        .restore(OWNER, &plan, revision, &names)
        .map_err(words)?;
    receiver.ack(OWNER, &plan.ticket).map_err(words)?;
    if receipt.outcome != Outcome::Applied {
        return Err(format!(
            "the file has changed meanwhile: accept {name} first"
        ));
    }
    println!("Restored. Restart the service yourself when it suits you.");
    Ok(())
}

pub(crate) fn list(names: &BTreeSet<String>) -> String {
    if names.is_empty() {
        return "none".into();
    }
    references(names).join(", ")
}

impl Receiver {
    fn standing(&self, target: &Target) -> crate::Result<Standing> {
        let (journal, mut state) = self.open()?;
        let (path, own) = state.resolve(&target.target_id)?;
        let path = path.to_owned();
        let open = own.records.last().filter(|record| record.blocked());
        let open = open.map(|record| {
            let ticket = Ticket {
                target_id: target.target_id.clone(),
                request_id: record.intent.request_id.clone(),
                generation: record.intent.generation.clone(),
            };
            (record.intent.sender, ticket, record.phase)
        });
        let file = own.file.take().ok_or(Error::Invalid)?;
        let revision = own.revision;
        drop(journal);
        let key = self.tag_key(false)?;
        let same = Directory::verified(&path, &file, key)
            .and_then(|dir| dir.current(file.revision()))
            .is_ok_and(|current| current == file.current);
        Ok(Standing {
            revision,
            file,
            open,
            same,
        })
    }

    /// Before the state is deleted: no version may stay without an owner. The
    /// live file is whole in every phase, so it is not touched.
    fn forget(&self, alias: &str) -> crate::Result<()> {
        let _guard = self.guard(alias)?;
        // It completes what an interrupted exchange has left. If it cannot, the
        // reserved names go all the same.
        let _ = self.maintain_locked(alias);
        let (_journal, mut state) = self.open()?;
        let (path, own) = state.resolve(alias)?;
        let file = own.file.as_ref().ok_or(Error::Invalid)?;
        let dir = Directory::open(path, file.uid, &file.id, self.tag_key(false)?)?;
        let slots = [&dir.stage, &dir.previous];
        for slot in slots.into_iter().chain(file.leftovers.keys()) {
            dir.remove(slot).map_err(|_| dir.move_aside(slot))?;
        }
        Ok(())
    }
}
