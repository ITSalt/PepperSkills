//! Prototype command for the save chain. Unsigned, for invented data only.
//!
//! It opens a KDBX file through the guard, shows what is in it without the
//! values, changes one thing, saves through the durable store, records the
//! accepted revision and compares versions. Whenever the file, the registry
//! and the kept copies disagree, it stops and waits for the owner.
mod chain;
mod guard;
#[cfg(test)]
mod tests;

use chain::{Decision, Disk, Failure, Place};
use guard::{Guard, Key, Process};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::process::ExitCode;

const USAGE: &str = "\
pepper-vault-chain COMMAND --state DIR --file FILE [--key-file FILE] ...

Unsigned prototype. Use it with invented data only.
The password is the first line of standard input, except for status and
forget.

  init                         check FILE and accept it as revision 1
  status                       state, revision, fingerprints and blocks
  show                         groups, entries, names of fields and attachments
  read --entry ID --field NAME print one value
  set --entry ID --field NAME [--protect]
                               the value is the rest of standard input
  remove-field --entry ID --field NAME
  add-entry --group ID         then four lines: title, user name, password,
                               URL. The rest of standard input is the notes
  remove-entry --entry ID
  attach --entry ID --name NAME --from PATH
  detach --entry ID --name NAME
  verify                       file, registry and kept copies against each other
  compare A B                  the whole fingerprints of both versions, then
                               the paths that differ. A version is live,
                               accepted, the start of a fingerprint or @PATH.
                               A version that is new here is kept before it
                               is shown, at most four at a time
  reconcile --accept FINGERPRINT [--replacing FINGERPRINT|missing]
            [--new-registry]   the owner's decision after a block, for exact
                               versions: whole fingerprints as status and
                               compare print them. Without --replacing the
                               file must hold the accepted version. With it
                               the file must hold the named version, or be
                               gone, and the accepted one is put in its
                               place. If the file is anything else, nothing
                               is accepted
  forget FINGERPRINT           drop a version that compare kept and that no
                               decision took. No password

DIR is the state directory of this one file. Keep it outside synchronization.
IDs are in base64 as show prints them.
";

struct Arguments {
    command: String,
    options: HashMap<String, String>,
    flags: Vec<String>,
    rest: Vec<String>,
}

const VALUED: [&str; 10] = [
    "--state",
    "--file",
    "--key-file",
    "--entry",
    "--field",
    "--group",
    "--name",
    "--from",
    "--accept",
    "--replacing",
];
const FLAGS: [&str; 2] = ["--protect", "--new-registry"];

impl Arguments {
    fn parse(mut words: impl Iterator<Item = String>) -> Option<Self> {
        let mut arguments = Self {
            command: words.next()?,
            options: HashMap::new(),
            flags: Vec::new(),
            rest: Vec::new(),
        };
        while let Some(word) = words.next() {
            if VALUED.contains(&word.as_str()) {
                if arguments.options.insert(word, words.next()?).is_some() {
                    return None;
                }
            } else if FLAGS.contains(&word.as_str()) {
                arguments.flags.push(word);
            } else if word.starts_with("--") {
                return None;
            } else {
                arguments.rest.push(word);
            }
        }
        Some(arguments)
    }

    fn value(&self, name: &str) -> Result<&str, Failure> {
        self.options
            .get(name)
            .map(String::as_str)
            .ok_or_else(|| usage(&format!("{name} is missing")))
    }

    fn id(&self, name: &str) -> Result<[u8; 16], Failure> {
        unbase64(self.value(name)?)
            .and_then(|bytes| bytes.try_into().ok())
            .ok_or_else(|| usage(&format!("{name} is not an identity in base64")))
    }
}

fn usage(reason: &str) -> Failure {
    Failure::Other(format!("usage: {reason}"))
}

/// A decision names a version by all 64 characters of its fingerprint. A
/// word such as live would mean whatever the file holds a moment later.
fn fingerprint(text: &str) -> Result<pepper_vault_durable::Digest, Failure> {
    chain::unhex(text).ok_or_else(|| {
        usage(
            "a decision names a whole fingerprint of 64 characters, as status and compare print it",
        )
    })
}

fn unbase64(text: &str) -> Option<Vec<u8>> {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let digits = text.trim_end_matches('=');
    if !text.len().is_multiple_of(4) || text.len() - digits.len() > 2 {
        return None;
    }
    let (mut bytes, mut bits, mut count) = (Vec::new(), 0u32, 0);
    for digit in digits.bytes() {
        bits = bits << 6 | ALPHABET.iter().position(|c| *c == digit)? as u32;
        count += 6;
        if count >= 8 {
            count -= 8;
            bytes.push((bits >> count) as u8);
        }
    }
    // No stray bits after the last byte.
    (bits & ((1 << count) - 1) == 0).then_some(bytes)
}

/// Components of a length and that many bytes, as the guard reads them.
fn framed(parts: &[&[u8]]) -> Vec<u8> {
    let mut frame = Vec::new();
    for part in parts {
        frame.extend((part.len() as u32).to_le_bytes());
        frame.extend(*part);
    }
    frame
}

/// One operation of compat/policy.py edit_script, stamped with the time.
fn script(name: &str, parts: &[&[u8]]) -> Vec<u8> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |passed| passed.as_secs() as i64);
    let mut all: Vec<&[u8]> = vec![];
    let stamp = now.to_le_bytes();
    all.push(&stamp);
    all.push(name.as_bytes());
    all.extend(parts);
    framed(&all)
}

/// The password line, and whatever follows it untouched.
fn input() -> Result<(Vec<u8>, Vec<u8>), Failure> {
    let mut bytes = Vec::new();
    std::io::stdin().lock().read_to_end(&mut bytes)?;
    let (line, rest) = match bytes.iter().position(|byte| *byte == b'\n') {
        Some(end) => (&bytes[..end], &bytes[end + 1..]),
        None => (&bytes[..], &[][..]),
    };
    Ok((
        line.strip_suffix(b"\r").unwrap_or(line).to_vec(),
        rest.to_vec(),
    ))
}

fn run(arguments: &Arguments) -> Result<Vec<u8>, Failure> {
    let place = Place {
        file: arguments.value("--file")?.into(),
        state: arguments.value("--state")?.into(),
    };
    let text = |lines: Vec<String>| {
        lines
            .into_iter()
            .flat_map(|line| (line + "\n").into_bytes())
            .collect()
    };
    if arguments.command == "status" {
        let (ready, lines) = chain::status(&place);
        return if ready {
            Ok(text(lines))
        } else {
            // The whole report, so that the owner sees what is kept.
            std::io::stdout().lock().write_all(&text(lines)).ok();
            Err(Failure::Blocked(Vec::new()))
        };
    }
    if arguments.command == "forget" {
        return match arguments.rest.as_slice() {
            [version] => Ok(text(chain::forget(&place, &fingerprint(version)?)?)),
            _ => Err(usage("forget takes one fingerprint")),
        };
    }
    let (password, rest) = input()?;
    let key = Key {
        password,
        keyfile: match arguments.options.get("--key-file") {
            Some(path) => std::fs::read(path)?,
            None => Vec::new(),
        },
    };
    let guard = Process::locate()?;
    let guard: &dyn Guard = &guard;
    let edit = |script: Vec<u8>| {
        let saved = chain::edit(&place, guard, &key, &script)?;
        let mut lines = vec![
            format!("revision {}", saved.accepted.revision),
            format!("accepted {}", chain::hex(&saved.accepted.digest)),
        ];
        lines.extend(saved.lines);
        // Written and accepted. Only temporary files are left for later.
        lines.extend(
            saved
                .unfinished
                .map(|cause| format!("cleanup-unfinished {cause}")),
        );
        Ok(text(lines))
    };
    let accepted = |accepted: pepper_vault_durable::registry::Accepted| {
        text(vec![
            format!("revision {}", accepted.revision),
            format!("accepted {}", chain::hex(&accepted.digest)),
        ])
    };
    match arguments.command.as_str() {
        "init" => Ok(accepted(chain::init(&place, guard, &key)?)),
        "show" => Ok(text(chain::show(&place, guard, &key)?)),
        "read" => chain::read(
            &place,
            guard,
            &key,
            &arguments.id("--entry")?,
            arguments.value("--field")?,
        ),
        "verify" => Ok(text(chain::verify(&place, guard, &key)?)),
        "compare" => match arguments.rest.as_slice() {
            [first, second] => Ok(text(chain::compare(&place, guard, &key, first, second)?)),
            _ => Err(usage("compare takes two versions")),
        },
        "reconcile" => {
            let decision = Decision {
                accept: fingerprint(arguments.value("--accept")?)?,
                replacing: match arguments.options.get("--replacing").map(String::as_str) {
                    None => None,
                    Some("missing") => Some(Disk::Missing),
                    Some(version) => Some(Disk::Version(fingerprint(version)?)),
                },
                new_registry: arguments.flags.iter().any(|flag| flag == "--new-registry"),
            };
            let done = chain::reconcile(&place, guard, &key, &decision)?;
            let mut lines = vec![
                format!("revision {}", done.revision),
                format!("accepted {}", chain::hex(&done.digest)),
            ];
            // What the decision put aside is a copy of the store from now on.
            if let Some(Disk::Version(aside)) = decision.replacing
                && aside != done.digest
            {
                lines.push(format!("copy {}", chain::hex(&aside)));
            }
            Ok(text(lines))
        }
        "set" => {
            let protect = [arguments.flags.iter().any(|flag| flag == "--protect") as u8];
            let parts: [&[u8]; 4] = [
                &arguments.id("--entry")?,
                arguments.value("--field")?.as_bytes(),
                &rest,
                &protect,
            ];
            edit(script("set-field", &parts))
        }
        "remove-field" => edit(script(
            "remove-field",
            &[
                &arguments.id("--entry")?,
                arguments.value("--field")?.as_bytes(),
            ],
        )),
        "add-entry" => {
            let mut fields: Vec<&[u8]> = rest.splitn(5, |byte| *byte == b'\n').collect();
            fields.resize(5, &[]);
            let group = arguments.id("--group")?;
            let mut parts: Vec<&[u8]> = vec![&group];
            // A line may end as Windows ends it. The notes stay as they are.
            parts.extend(
                fields[..4]
                    .iter()
                    .map(|line| line.strip_suffix(b"\r").unwrap_or(line)),
            );
            parts.push(fields[4]);
            edit(script("add-entry", &parts))
        }
        "remove-entry" => edit(script("remove-entry", &[&arguments.id("--entry")?])),
        "attach" => {
            let content = std::fs::read(arguments.value("--from")?)?;
            let parts: [&[u8]; 3] = [
                &arguments.id("--entry")?,
                arguments.value("--name")?.as_bytes(),
                &content,
            ];
            edit(script("set-attachment", &parts))
        }
        "detach" => edit(script(
            "remove-attachment",
            &[
                &arguments.id("--entry")?,
                arguments.value("--name")?.as_bytes(),
            ],
        )),
        _ => Err(usage("unknown command")),
    }
}

fn main() -> ExitCode {
    let Some(arguments) = Arguments::parse(std::env::args().skip(1)) else {
        eprint!("{USAGE}");
        return ExitCode::from(2);
    };
    match run(&arguments) {
        Ok(output) => {
            let mut stdout = std::io::stdout().lock();
            match stdout.write_all(&output).and_then(|()| stdout.flush()) {
                Ok(()) => ExitCode::SUCCESS,
                Err(_) => ExitCode::FAILURE,
            }
        }
        Err(failure) => {
            let lines = failure.lines();
            for line in &lines {
                eprintln!("{line}");
            }
            if lines.iter().any(|line| line.starts_with("failed usage:")) {
                eprint!("{USAGE}");
                return ExitCode::from(2);
            }
            ExitCode::FAILURE
        }
    }
}
