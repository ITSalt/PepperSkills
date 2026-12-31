//! `--probe FOLDER` tries a finished build: the window opens, a script walks
//! through the page with invented data in that folder, and the program ends
//! with a report there. The data of the owner is not touched.
//!
//! `--probe-copy FOLDER` goes on with it on a clean folder: the only database there is
//! the last backup of that walk, and `expected.json` is its report.
//!
//! `--probe-update FOLDER` tries the update in the same way: this version replaces
//! itself with a newer one, which starts with the same words and writes the report.
//!
//! `--probe-agents FOLDER` tries the action of an agent over the sshd of this
//! computer: see ../../ci/agents.
#[path = "../../tests/another.rs"]
mod another;

use crate::system;
use another::Another;
pub use another::{copies, copy};
use pepper_vault_desktop_logic::Kdbx;
use serde_json::{Value, json};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tauri::{AppHandle, State, WebviewWindow};

/// The folder of the trial, if this is one.
pub struct Trial(pub Option<Asked>);

/// What is tried.
#[derive(Clone, Copy, PartialEq, Eq)]
enum What {
    Owner,
    Copy,
    Update,
    Agents,
}

#[derive(Clone)]
pub struct Asked {
    pub folder: PathBuf,
    what: What,
}

const WORDS: [(&str, What); 4] = [
    ("--probe", What::Owner),
    ("--probe-copy", What::Copy),
    ("--probe-update", What::Update),
    ("--probe-agents", What::Agents),
];

impl Asked {
    /// The words that ask for the same.
    pub fn arguments(&self) -> Vec<OsString> {
        let own = WORDS.iter().find(|(_, what)| *what == self.what);
        let name = own.map(|(name, _)| *name).unwrap_or_default();
        vec![name.into(), self.folder.clone().into()]
    }

    /// Only this trial has a server for updates.
    pub fn updates(&self) -> bool {
        self.what == What::Update
    }

    /// The settings of SSH in place of those of the owner.
    pub fn ssh(&self) -> Option<PathBuf> {
        (self.what == What::Agents).then(|| self.folder.join("ssh.conf"))
    }

    /// What ci/agents has put in place of the receiver, with its SHA-256.
    pub fn receiver(&self) -> Option<(Vec<u8>, String)> {
        let read = |name| std::fs::read(self.folder.join(name)).ok();
        let agents = self.what == What::Agents;
        let (file, sum) = agents.then(|| read("receiver").zip(read("receiver.sha256")))??;
        let sum = String::from_utf8(sum).ok()?;
        Some((file, sum.split_whitespace().next()?.to_owned()))
    }

    /// The database as it was before the update.
    fn before(&self) -> PathBuf {
        self.folder.join("before.kdbx")
    }
}

/// Whether the events of the system reach this program.
pub struct Watched(pub Result<(), String>);

/// Invented passwords for the import of the walk.
const OLD: &[u8] = include_bytes!("../../tests/import.txt");

pub fn requested() -> Option<Asked> {
    let mut arguments = std::env::args_os().skip(1);
    let first = arguments.next()?;
    let (_, what) = *WORDS.iter().find(|(word, _)| first == *word)?;
    let folder = PathBuf::from(arguments.next()?);
    // A computer with nothing but the backup stays one.
    if what != What::Copy {
        // Without them the walk says what it cannot read.
        let old = old(&folder);
        let _ = old.parent().map(std::fs::create_dir_all);
        let _ = std::fs::write(old, OLD);
        let _ = std::fs::create_dir_all(copies(&folder));
    }
    let late = folder.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(300));
        finish(&late, &json!({ "failed": "no report after 300 seconds" }));
    });
    Some(Asked { folder, what })
}

/// The program of the action.
pub fn program(folder: &Path) -> PathBuf {
    folder.join("stand")
}

pub fn file(folder: &Path) -> PathBuf {
    folder.join("base").join("probe.kdbx")
}

/// The file for the import.
pub fn old(folder: &Path) -> PathBuf {
    folder.join("old").join("passwords.txt")
}

pub fn start(window: &WebviewWindow, trial: &Asked) {
    if trial.what == What::Agents {
        let walk = include_str!("../../tests/agents-walk.js");
        let account = json!(std::env::var("USER").unwrap_or_default());
        // The address of a test server for the call of an API, if there is one.
        let api = std::fs::read_to_string(trial.folder.join("api")).ok();
        let api = json!(api.as_deref().map(str::trim));
        // The file of the settings.
        let file = json!(trial.folder.join("app.env"));
        let _ = window.eval(format!(
            "{walk}\n{{ const {{ invoke }} = window.__TAURI__.core;
            const event = (name) => invoke('probe_event', {{ name }});
            walkAgents({account}, {api}, {file}, () => event('agent'), (command) => event(`owner ${{command}}`))
                .then((report) => invoke('probe', {{ report }})); }}"
        ));
        return;
    }
    if trial.what == What::Update {
        let walk = include_str!("../../tests/update-walk.js");
        let _ = window.eval(format!(
            "{walk}\n{{ const {{ invoke }} = window.__TAURI__.core;
            walkUpdate({}, () => invoke('probe_event', {{ name: 'update' }}))
                .then((report) => invoke('probe', {{ report }})); }}",
            trial.before().exists()
        ));
        return;
    }
    let walk = include_str!("../../tests/walk.js");
    // Without records the walk does not match and says so.
    let expected = match trial.what {
        What::Copy => std::fs::read(trial.folder.join("expected.json"))
            .ok()
            .and_then(|report| serde_json::from_slice::<Value>(&report).ok())
            .map_or_else(|| json!([]), |report| report["records"].clone()),
        _ => Value::Null,
    };
    let _ = window.eval(format!(
        "{walk}\n{{ const {{ invoke }} = window.__TAURI__.core;
        walk((name) => invoke('probe_event', {{ name }}), {expected}).then((report) => invoke('probe', {{ report }})); }}"
    ));
}

/// The other program of the walk.
#[derive(Default)]
pub struct Other(Another);

/// The walk asks for an event as the system would send it, or for a change by
/// another program. Only the command of the owner has an answer.
#[tauri::command]
pub fn probe_event(
    trial: State<'_, Trial>,
    other: State<'_, Other>,
    name: &str,
) -> Result<String, String> {
    let Some(asked) = &trial.0 else {
        return Err("no trial".into());
    };
    let folder = &asked.folder;
    if name == "update" {
        let kept = std::fs::copy(file(folder), asked.before());
        let kept = kept.map(|_| String::new());
        return kept.map_err(|error| error.to_string());
    }
    // ci/agents says so when the agent has seen the result.
    if name == "agent" {
        let seen = folder.join("seen").exists();
        return seen.then(String::new).ok_or("not yet".into());
    }
    // ci/agents runs it as the owner does on the server, and this is what it prints.
    if let Some(command) = name.strip_prefix("owner ") {
        let file = folder.join("command");
        if !file.exists() {
            std::fs::write(file, command).map_err(|error| error.to_string())?;
        }
        return std::fs::read_to_string(folder.join("printed")).map_err(|_| "not yet".into());
    }
    let aside = folder.join("old");
    let acted = other.0.act(&Kdbx, name, &file(folder), &aside);
    let acted = acted.unwrap_or_else(|| system::imitate(name));
    acted.map(|()| String::new())
}

#[tauri::command]
pub fn probe(
    app: AppHandle,
    trial: State<'_, Trial>,
    watched: State<'_, Watched>,
    mut report: Value,
) {
    if let Some(Asked { folder, what }) = &trial.0 {
        report["system"] = json!(std::env::consts::OS);
        report["webview"] = json!(tauri::webview_version().unwrap_or_default());
        report["version"] = json!(app.package_info().version.to_string());
        if matches!(what, What::Agents | What::Copy) {
            finish(folder, &report);
        }
        if *what == What::Update {
            let same =
                std::fs::read(file(folder)).ok() == std::fs::read(folder.join("before.kdbx")).ok();
            if !same && report["failed"].is_null() {
                report["failed"] = json!("the database file is another one");
            }
            finish(folder, &report);
        }
        let good = |text: &str| Ok(text.to_owned());
        for (name, found) in [
            (
                "file",
                encrypted(&file(folder))
                    .map_or_else(|e| Err(e.into()), |()| good("encrypted KDBX 4")),
            ),
            (
                "import",
                untouched(folder).map_or_else(
                    |e| Err(e.into()),
                    |()| good("the file is as it was, and no other has its values or a phrase"),
                ),
            ),
            (
                "events",
                watched.0.clone().and_then(|()| good("subscribed")),
            ),
            ("dumps", system::dumps()),
        ] {
            report[name] = json!(found.as_ref().unwrap_or_else(|wrong| wrong));
            // What stopped the walk comes first.
            if let Err(wrong) = found
                && report["failed"].is_null()
            {
                report["failed"] = json!(wrong);
            }
        }
        finish(folder, &report);
    }
}

/// The walk leaves a KDBX 4 file without its texts in the open.
fn encrypted(file: &Path) -> Result<(), &'static str> {
    const KDBX: [u8; 8] = [0x03, 0xd9, 0xa2, 0x9a, 0x67, 0xfb, 0x4b, 0xb5];
    let bytes = std::fs::read(file).map_err(|_| "no database file")?;
    if !bytes.starts_with(&KDBX) || bytes.get(10) != Some(&4) {
        return Err("not a KDBX 4 file");
    }
    let open = |text: &str| {
        bytes
            .windows(text.len())
            .any(|part| part == text.as_bytes())
    };
    let texts = [
        "demo-user",
        "synthetic-first",
        "second line",
        "Synthetic bank",
        "invented-import",
    ];
    match texts.into_iter().any(open) {
        true => Err("a value is in the open in the file"),
        false => Ok(()),
    }
}

/// The import only reads its file. No copy of its values and no phrase is anywhere
/// in the folder of the trial, with the state of the program and the backups.
fn untouched(folder: &Path) -> Result<(), &'static str> {
    let old = old(folder);
    if std::fs::read(&old).ok().as_deref() != Some(OLD) {
        return Err("the import has changed its file");
    }
    let mut waiting = vec![folder.to_owned()];
    while let Some(path) = waiting.pop() {
        if path == old {
            continue;
        }
        if path.is_dir() {
            let entries = std::fs::read_dir(&path).map_err(|_| "a folder cannot be read")?;
            waiting.extend(entries.flatten().map(|entry| entry.path()));
            continue;
        }
        // Windows lets nobody read the file of the lock.
        let bytes = std::fs::read(&path).unwrap_or_default();
        for value in ["invented-import", "invented phrase", "changed phrase"] {
            let value = value.as_bytes();
            if bytes.windows(value.len()).any(|part| part == value) {
                return Err("a value of the import or a phrase is in the open in a file");
            }
        }
    }
    Ok(())
}

fn finish(folder: &Path, report: &Value) -> ! {
    let written = std::fs::write(folder.join("report.json"), format!("{report:#}"));
    let passed = report["failed"].is_null() && written.is_ok();
    std::process::exit(i32::from(!passed));
}
