//! Shows the page in a browser on this computer, over the same logic as the
//! application. For development and the page test: no part of the build.
//!
//! `pepper-vault-desktop-dev FOLDER [standin]` prints its address. With
//! `standin` the file is readable JSON and nothing is encrypted. The dialog picks
//! `base/demo.kdbx` in that folder, and `old/passwords.txt` or the file that
//! `/test/import` names for an import. Backups go to `copies`, and the last one there
//! is checked. The clipboard is a variable, and
//! `/test/…` moves the clock, reads the clipboard, locks as the system does and
//! writes the database as another program would.
//!
//! With `UPDATE_KEY` and `UPDATE_PORT` the page finds updates on a server of this
//! computer, and `program/Pepper Vault` in the folder is what they replace.
//!
//! The action of an agent starts nothing here. `/test/ran` tells what each program
//! would have been given, and `/test/outcome` how the next ones end: `succeeded`,
//! `failed`, `unknown`, or `hold` until another word. A call of an API is made for real,
//! by the launcher, to a server whose certificate `API_CERTIFICATE` names. `SSH_SETTINGS` names a file in
//! place of the settings of the user, and `AGENT_COMMAND` what is installed on a
//! server. A delivery of settings is made for real too: `RECEIVER` names what goes there.
#[path = "../../tests/another.rs"]
mod another;

use another::Another;
use pepper_vault_access::{ApiCall, Delivery, Executor, Input, Outcome, Program as Action, Reply};
use pepper_vault_codec::{Edit, Key, Secret, Uuid};
use pepper_vault_desktop_logic::agents::{self, Agents, Setup};
use pepper_vault_desktop_logic::update::{self, Program, Source, Updates};
use pepper_vault_desktop_logic::{
    Clipboard, Desk, Engine, Host, Kdbx, Language, Moment, Pick, Standin,
};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const BRIDGE: &str = "window.__TAURI__ = { core: { invoke: async (command, { request }) => \
    (await fetch('/' + command, { method: 'POST', body: JSON.stringify(request) })).json() } };";

struct Browser {
    folder: PathBuf,
    file: PathBuf,
    /// The file to import. `None` as if the owner cancelled.
    old: Mutex<Option<PathBuf>>,
    clipboard: Mutex<Option<String>>,
}

impl Clipboard for Browser {
    fn set(&self, text: &str) -> Result<(), String> {
        *self.clipboard.lock().unwrap() = Some(text.into());
        Ok(())
    }

    fn get(&self) -> Result<Option<String>, String> {
        Ok(self.clipboard.lock().unwrap().clone())
    }

    fn clear(&self) -> Result<(), String> {
        *self.clipboard.lock().unwrap() = None;
        Ok(())
    }
}

impl Host for Browser {
    fn pick(&self, what: Pick, _language: Language) -> Option<PathBuf> {
        match what {
            Pick::Import => self.old.lock().unwrap().clone(),
            Pick::New | Pick::Database => Some(self.file.clone()),
            Pick::Backups => Some(another::copies(&self.folder)),
            Pick::Backup => another::copy(&self.folder),
            // Each system has it, and no other account can write there.
            Pick::Program => Some("/usr/bin/env".into()),
        }
    }
}

/// In place of the launcher.
#[derive(Default)]
struct Pretended {
    ran: Mutex<Vec<Value>>,
    outcome: Mutex<String>,
}

impl Executor for Pretended {
    fn run(&self, program: &Action, inputs: Vec<Input>) -> Outcome {
        let given = inputs.iter().map(|input| {
            let to = match &input.to {
                Delivery::Variable(name) => name,
                Delivery::Stdin => "",
            };
            json!([to, String::from_utf8_lossy(input.value.expose())])
        });
        self.ran.lock().unwrap().push(json!({
            "program": program.path,
            "arguments": program.arguments,
            "given": given.collect::<Vec<_>>(),
        }));
        loop {
            match self.outcome.lock().unwrap().as_str() {
                "hold" => (),
                "failed" => return Outcome::Failed,
                "unknown" => return Outcome::Unknown,
                _ => return Outcome::Succeeded,
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// The certificate is all that differs from the application.
    #[cfg(unix)]
    fn call(&self, call: &ApiCall, key: Secret) -> Reply {
        let Some(certificate) = std::env::var_os("API_CERTIFICATE") else {
            return Reply::NotSent;
        };
        let (request, key) = (agents::asks(call), key.expose().to_vec());
        let ended = pepper_vault_launcher::call_trusting(&request, key, certificate.as_ref());
        agents::reply(&ended)
    }

    #[cfg(not(unix))]
    fn call(&self, _: &ApiCall, _: Secret) -> Reply {
        Reply::NotSent
    }
}

struct Server<E: Engine> {
    engine: E,
    desk: Arc<Desk<E, Browser>>,
    updates: Updates,
    agents: Agents,
    pretended: Arc<Pretended>,
    start: Instant,
    /// Seconds that a test has added to the clock.
    later: Arc<AtomicU64>,
    another: Another,
    folder: PathBuf,
    page: PathBuf,
    policy: String,
}

impl<E: Engine> Server<E> {
    fn now(&self) -> Moment {
        Moment::now(self.start).after(self.later.load(Ordering::Relaxed))
    }

    /// A new database with one entry, whose fields have the flags of another
    /// program: `{"phrase": …, "fields": [[name, value, protected], …]}`.
    fn foreign(&self, wanted: &Value) -> Option<()> {
        let key = Key {
            passphrase: wanted["phrase"].as_str()?.to_owned().into(),
            key_file: None,
        };
        let (entry, now) = (Uuid([0x4e; 16]), 1_800_000_000);
        let empty = || String::new().into();
        let new = self.engine.create(&key, "demo", now).ok()?;
        let new = self.engine.open(&new, &key).ok()?;
        let mut edits = vec![Edit::AddEntry {
            entry,
            group: self.engine.outline(&new).ok()?.root,
            title: empty(),
            username: empty(),
            password: empty(),
            url: empty(),
            notes: empty(),
        }];
        for field in wanted["fields"].as_array()? {
            edits.push(Edit::SetField {
                entry,
                name: field[0].as_str()?.into(),
                value: field[1].as_str()?.to_owned().into(),
                protected: field[2].as_bool()?,
            });
        }
        let new = self.engine.edit(&new, &edits, now).ok()?;
        let new = self.engine.encode(&new, &key).ok()?;
        std::fs::write(&self.desk.host().file, new).ok()
    }

    fn answer(&self, path: &str, body: &[u8]) -> Option<(&'static str, Vec<u8>)> {
        let json = |value: Value| Some(("application/json", value.to_string().into_bytes()));
        match path {
            "/" => {
                let page = std::fs::read_to_string(self.page.join("index.html")).ok()?;
                let bridge = "<script src=\"bridge.js\"></script>\n  <script type";
                let page = page.replacen("<script type", bridge, 1);
                Some(("text/html", page.into_bytes()))
            }
            // The browser asks for it by itself.
            "/favicon.ico" => Some(("image/x-icon", Vec::new())),
            "/bridge.js" => Some(("text/javascript", BRIDGE.into())),
            "/call" => {
                let request = serde_json::from_slice(body).ok()?;
                if agents::concerns(&request) {
                    return json(self.agents.call(request));
                }
                let answer = match update::concerns(&request) {
                    true => self.updates.call(request, &self.desk, self.now()),
                    false => self.desk.call(request, self.now()),
                };
                self.agents.notice();
                json(answer)
            }
            "/test/later" => {
                let seconds: u64 = serde_json::from_slice(body).ok()?;
                self.later.fetch_add(seconds, Ordering::Relaxed);
                self.desk.tick(self.now());
                self.agents.notice();
                json(json!(null))
            }
            "/test/ran" => json(json!(*self.pretended.ran.lock().unwrap())),
            "/test/outcome" => {
                *self.pretended.outcome.lock().unwrap() = serde_json::from_slice(body).ok()?;
                json(json!(null))
            }
            "/test/import" => {
                let name: Option<String> = serde_json::from_slice(body).ok()?;
                let mut old = self.desk.host().old.lock().unwrap();
                *old = name.map(|name| self.folder.join("old").join(name));
                json(json!(null))
            }
            "/test/event" => {
                let name: Option<String> = serde_json::from_slice(body).unwrap_or_default();
                let (file, old) = (&self.desk.host().file, self.folder.join("old"));
                let name = name.unwrap_or_default();
                match self.another.act(&self.engine, &name, file, &old) {
                    Some(done) => json(json!(done.err())),
                    None => {
                        let locked = self.desk.lock_now();
                        self.agents.notice();
                        json(json!(locked))
                    }
                }
            }
            "/test/foreign" => json(json!(self.foreign(&serde_json::from_slice(body).ok()?)?)),
            "/test/clipboard" => json(json!(self.desk.host().get().ok()?)),
            _ => {
                let kind = match path {
                    "/style.css" => "text/css",
                    "/agents.js" | "/app.js" | "/backup.js" | "/choose.js" | "/import.js"
                    | "/texts.js" | "/update.js" => "text/javascript",
                    _ => return None,
                };
                Some((kind, std::fs::read(self.page.join(&path[1..])).ok()?))
            }
        }
    }

    fn serve(&self, mut stream: TcpStream) -> std::io::Result<()> {
        let mut reader = BufReader::new(stream.try_clone()?);
        let mut first = String::new();
        reader.read_line(&mut first)?;
        let mut length = 0;
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line)? <= 2 {
                break;
            }
            if let Some((name, value)) = line.split_once(':')
                && name.eq_ignore_ascii_case("content-length")
            {
                length = value.trim().parse().unwrap_or(0);
            }
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body)?;
        let path = first.split(' ').nth(1).unwrap_or("/");
        let (status, kind, content) = match self.answer(path, &body) {
            Some((kind, content)) => ("200 OK", kind, content),
            None => ("404 Not Found", "text/plain", Vec::new()),
        };
        write!(
            stream,
            "HTTP/1.1 {status}\r\nContent-Type: {kind}; charset=utf-8\r\nContent-Length: {}\r\n\
             Content-Security-Policy: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
            content.len(),
            self.policy
        )?;
        stream.write_all(&content)
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    match std::env::args().nth(2).as_deref() {
        None => run(Kdbx),
        Some("standin") => run(Standin),
        Some(_) => Err("FOLDER [standin]".into()),
    }
}

/// What the page installs on a server, with its SHA-256 from the file next to it.
fn installed(name: &str) -> std::io::Result<Option<(Vec<u8>, String)>> {
    let Ok(file) = std::env::var(name) else {
        return Ok(None);
    };
    let sum = std::fs::read_to_string(format!("{file}.sha256"))?;
    let sum = sum.split_whitespace().next().unwrap_or_default().into();
    Ok(Some((std::fs::read(file)?, sum)))
}

fn run<E: Engine + Sync>(engine: E) -> Result<(), Box<dyn std::error::Error>> {
    let folder = std::env::args_os().nth(1).ok_or("which folder?")?;
    let folder = PathBuf::from(folder);
    std::fs::create_dir_all(folder.join("base"))?;
    let desktop = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    // The policy of the application. Only the bridge needs more.
    let config = std::fs::read(desktop.join("shell/tauri.conf.json"))?;
    let config: Value = serde_json::from_slice(&config)?;
    let policy = config["app"]["security"]["csp"]
        .as_str()
        .ok_or("no policy")?;
    let start = Instant::now();
    std::fs::create_dir_all(another::copies(&folder))?;
    let browser = Browser {
        folder: folder.clone(),
        file: folder.join("base/demo.kdbx"),
        old: Mutex::new(Some(folder.join("old/passwords.txt"))),
        clipboard: Mutex::default(),
    };
    let program = folder.join("program").join("Pepper Vault");
    std::fs::create_dir_all(folder.join("program"))?;
    std::fs::write(&program, "the former version")?;
    let wanted = |name| std::env::var(name).ok();
    let port = wanted("UPDATE_PORT").and_then(|port| port.parse().ok());
    let source = wanted("UPDATE_KEY").and_then(|key| Source::local(&key, port?));
    // There is no window here that could open again.
    let restart = |_: &Program| Ok(());
    let (program, data) = (Ok(Program::at(program)), folder.join("data"));
    let desk = Desk::new(engine.clone(), browser, data.clone(), Moment::now(start))?;
    let (desk, later) = (Arc::new(desk), Arc::new(AtomicU64::new(0)));
    let pretended = Arc::new(Pretended::default());
    let clock = {
        let later = later.clone();
        move || {
            let more = Duration::from_secs(later.load(Ordering::Relaxed));
            let wall = SystemTime::now().duration_since(UNIX_EPOCH);
            pepper_vault_access::Moment::new(
                start.elapsed() + more,
                wall.unwrap_or_default() + more,
            )
        }
    };
    let setup = Setup {
        command: installed("AGENT_COMMAND")?,
        receiver: installed("RECEIVER")?,
        ssh: wanted("SSH_SETTINGS").map(PathBuf::from),
        executor: Some(pretended.clone()),
        clock: Some(Box::new(clock)),
    };
    let server = Arc::new(Server {
        engine,
        updates: Updates::new("0.0.1", source, program, &data, restart),
        agents: Agents::new(desk.clone(), &data, setup),
        desk,
        pretended,
        start,
        later,
        another: Another::default(),
        page: desktop.join("page"),
        folder,
        policy: policy.replace("connect-src", "connect-src 'self'"),
    });
    let listener = TcpListener::bind("127.0.0.1:0")?;
    println!("http://{}", listener.local_addr()?);
    let ticking = server.clone();
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(Duration::from_secs(1));
            ticking.desk.tick(ticking.now());
            ticking.agents.tick();
        }
    });
    for stream in listener.incoming() {
        let server = server.clone();
        std::thread::spawn(move || stream.and_then(|stream| server.serve(stream)));
    }
    Ok(())
}
