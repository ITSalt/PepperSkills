//! The delivery of settings through the real SSH client and the real sshd, on macOS too.
//! In place of the receiver is ../../../../../tests/receiver.py: it answers as the
//! receiver does, and spoils a delivery where the test says so.
use super::*;
use std::net::{TcpListener, TcpStream};
use std::os::fd::OwnedFd;
use std::os::unix::process::CommandExt;
use std::process::{Command, Output, Stdio};

/// The sshd of macOS gives each session an audit session, which takes root.
const RIGHTS: &[&str] = match cfg!(target_os = "macos") {
    true => &["sudo", "-n"],
    false => &["env"],
};
const RECEIVER: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../tests/receiver.py");

#[cfg(target_os = "linux")]
mod installed;

fn run(program: &str, arguments: &[&str]) -> String {
    let output = Command::new(program).args(arguments).output().unwrap();
    assert!(output.status.success(), "{program}: {output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

/// What the application brings along: the stand-in, or the receiver from ci/delivery.
pub(super) fn receiver() -> (Vec<u8>, String) {
    let file = std::env::var("RECEIVER_PROGRAM").unwrap_or(RECEIVER.into());
    carried(&file)
}

/// A file with its SHA-256.
pub(super) fn carried(file: &str) -> (Vec<u8>, String) {
    let sum = match cfg!(target_os = "macos") {
        true => run("shasum", &["-a", "256", file]),
        false => run("sha256sum", &[file]),
    };
    let sum = sum.split(' ').next().unwrap().into();
    (fs::read(file).unwrap(), sum)
}

/// A server whose home is a directory of the test.
struct Remote {
    folder: PathBuf,
    /// The settings of the service.
    file: PathBuf,
    port: u16,
    closed: Arc<AtomicBool>,
}

impl Remote {
    fn new(folder: PathBuf) -> Self {
        fs::create_dir_all(folder.join("home/receiver")).unwrap();
        fs::create_dir_all(folder.join("bin")).unwrap();
        let path = |name: &str| folder.join(name).to_str().unwrap().to_owned();
        for key in ["host", "login"] {
            let file = path(key);
            run(
                "ssh-keygen",
                &["-q", "-t", "ed25519", "-N", "", "-C", "", "-f", &file],
            );
        }
        fs::copy(path("host.pub"), path("home/receiver/host.pub")).unwrap();
        let host = fs::read_to_string(path("host.pub")).unwrap();
        fs::write(path("known"), format!("server {host}")).unwrap();
        let sshd = format!(
            "HostKey {}\nAuthorizedKeysFile {} {}\nStrictModes no\nUsePAM no\nPidFile none\n\
             PasswordAuthentication no\nKbdInteractiveAuthentication no\nSetEnv HOME={}\n",
            path("host"),
            path("login.pub"),
            path("home/receiver/authorized"),
            path("home")
        );
        fs::write(path("sshd.conf"), sshd).unwrap();
        // The owner runs the command as root there. Here nobody becomes root.
        let mut tools = vec![("sudo", "exec \"$@\"")];
        if cfg!(target_os = "macos") {
            tools.push(("sha256sum", "exec shasum -a 256 \"$@\""));
        }
        for (name, does) in tools {
            fs::write(
                folder.join("bin").join(name),
                format!("#!/bin/sh\n{does}\n"),
            )
            .unwrap();
            run("chmod", &["755", &path(&format!("bin/{name}"))]);
        }
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let settings = format!(
            "Host server\nHostName 127.0.0.1\nPort {port}\nHostKeyAlias server\nIdentityFile {}\n\
             IdentitiesOnly yes\nIdentityAgent none\nUserKnownHostsFile {}\n\
             GlobalKnownHostsFile /dev/null\n",
            path("login"),
            path("known")
        );
        fs::write(path("ssh.conf"), settings).unwrap();
        let closed = Arc::new(AtomicBool::new(false));
        let (inside, settings) = (closed.clone(), path("sshd.conf"));
        thread::spawn(move || {
            for stream in listener.incoming() {
                if inside.load(Ordering::SeqCst) {
                    break;
                }
                serve(stream.unwrap(), &settings);
            }
        });
        Self {
            file: folder.join("app.env"),
            folder,
            port,
            closed,
        }
    }

    fn state(&self, name: &str) -> PathBuf {
        self.folder.join("home/receiver").join(name)
    }

    fn next(&self, what: &str) {
        fs::write(self.state("next"), what).unwrap();
    }

    /// How often the server was asked for this.
    fn calls(&self, operation: &str) -> usize {
        let calls = fs::read_to_string(self.state("calls")).unwrap_or_default();
        calls.lines().filter(|line| *line == operation).count()
    }

    /// The owner runs the command in a terminal there and writes this word.
    fn owner(&self, command: &str, word: &str) -> Output {
        let path = std::env::var("PATH").unwrap();
        let mut shell = Command::new("sh");
        shell
            .args(["-c", command])
            .env("HOME", self.folder.join("home"))
            .env("PATH", format!("{}/bin:{path}", self.folder.display()))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut shell = shell.spawn().unwrap();
        let _ = shell.stdin.take().unwrap().write_all(word.as_bytes());
        shell.wait_with_output().unwrap()
    }
}

impl Drop for Remote {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(("127.0.0.1", self.port));
    }
}

fn serve(stream: TcpStream, settings: &str) {
    let input = OwnedFd::from(stream.try_clone().unwrap());
    let mut child = Command::new(RIGHTS[0])
        .args(&RIGHTS[1..])
        .args(["/usr/sbin/sshd", "-i", "-f", settings])
        .stdin(input)
        .stdout(OwnedFd::from(stream))
        .stderr(Stdio::null())
        // On GitHub the test shares its process group with the runner.
        .process_group(0)
        .spawn()
        .unwrap();
    thread::spawn(move || child.wait());
}

const OTHER: &str = "vault://demo/stage/other";
const TOKEN: &str = "synthetic-token-7319";
const FORMER: &str = "KEEP=former-7319\nOLD=former-7319\n";

/// A trial with a server and an entry with two settings.
struct Delivering {
    // First, so that nothing asks the server any more when it goes.
    trial: Trial,
    remote: Remote,
}

impl Delivering {
    fn new() -> Self {
        let trial = Trial::new();
        let remote = Remote::new(trial.folder.join("server"));
        fs::write(&remote.file, FORMER).unwrap();
        Self::with(trial, remote)
    }

    fn with(mut trial: Trial, remote: Remote) -> Self {
        trial.restart();
        trial.ok(json!({ "op": "agents_start" }));
        trial.ok(json!({
            "op": "agents_server_add", "name": "Stand", "address": "server", "port": null,
            "account": run("id", &["-un"]),
        }));
        let own = Self { trial, remote };
        own.set("TOKEN", TOKEN);
        own.set("KEEP", "https://example.com/7319");
        own
    }

    /// The target is connected, and the action is saved.
    fn ready() -> Self {
        let own = Self::new();
        own.connect();
        own.save(json!({}));
        own
    }

    fn set(&self, name: &str, value: &str) {
        let entry = &self.trial.entry;
        self.trial
            .desk(json!({ "op": "set_setting", "id": entry, "name": name, "value": value }));
    }

    fn target(&self) -> Value {
        self.trial.state()["targets"][0].clone()
    }

    /// Wait until nothing is done for the target.
    #[track_caller]
    fn settled(&self) -> Value {
        self.until("the target", |own| {
            Some(own.target()).filter(|row| row["doing"].is_null())
        })
    }

    #[track_caller]
    fn until<T>(&self, what: &str, look: impl Fn(&Self) -> Option<T>) -> T {
        let start = Instant::now();
        loop {
            if let Some(found) = look(self) {
                return found;
            }
            assert!(
                start.elapsed().as_secs() < 40,
                "{what}: {}",
                self.trial.state()
            );
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn add(&self) -> Value {
        self.trial.ok(json!({
            "op": "agents_target_add", "server": "Stand", "name": "app", "service": "demo",
            "file": self.remote.file,
        }));
        self.settled()
    }

    fn connect(&self) {
        let row = self.add();
        let printed = self.remote.owner(row["command"].as_str().unwrap(), "yes\n");
        assert!(printed.status.success(), "{printed:?}");
        let printed = String::from_utf8(printed.stdout).unwrap();
        self.trial.ok(json!({
            "op": "agents_target_line", "id": row["id"], "line": printed,
        }));
        assert_eq!(self.settled()["checked"], "fine");
    }

    fn wanted(&self, other: Value) -> Value {
        let mut wanted = json!({
            "op": "agents_action_save", "former": ADDRESS, "project": "demo", "environment": "stage",
            "name": "smoke", "entry": self.trial.entry, "program": null, "servers": [],
            "target": self.target()["id"],
        });
        for (name, value) in other.as_object().unwrap() {
            wanted[name] = value.clone();
        }
        wanted
    }

    #[track_caller]
    fn save(&self, other: Value) {
        self.trial.ok(self.wanted(other));
    }

    fn ask(&self, number: u32) -> String {
        self.trial.ask_for(number, Operation::Deploy)
    }

    /// The card as soon as the server has answered.
    #[track_caller]
    fn card(&self, number: u32) -> Value {
        self.until("the plan", |own| {
            let state = own.trial.state();
            let all = state["waiting"].as_array().unwrap();
            let card = all.iter().find(|one| one["request"] == id(number));
            let card = card.unwrap_or_else(|| panic!("{state}"));
            (card["plan"]["state"] != "asking").then(|| card.clone())
        })
    }

    fn approve(number: u32, plan: &Value) -> Value {
        json!({ "op": "agents_approve", "request": id(number), "plan": plan["number"] })
    }

    /// Ask, look at the card and allow it. How it ends, with the reason.
    #[track_caller]
    fn deliver(&self, number: u32) -> (String, String) {
        assert_eq!(self.ask(number), "pending");
        let plan = self.card(number)["plan"].clone();
        assert_eq!(plan["state"], "ready", "{plan}");
        self.trial.ok(Self::approve(number, &plan));
        self.end(number)
    }

    #[track_caller]
    fn end(&self, number: u32) -> (String, String) {
        self.until("the end", |own| {
            let state = own.trial.state();
            let latest = state["latest"].as_array().unwrap();
            let last = latest.iter().find(|one| one["request"] == id(number))?;
            let text = |name: &str| last[name].as_str().unwrap().to_owned();
            let ended = ["succeeded", "failed", "unknown"].contains(&&*text("state"));
            ended.then(|| (text("state"), text("reason")))
        })
    }

    /// «Проверить итог» for the only delivery without a known end.
    fn find_out(&self, number: u32) {
        self.trial
            .ok(json!({ "op": "agents_find_out", "request": id(number) }));
        self.until("the answer", |own| {
            let state = own.trial.state();
            let row = state["unsettled"].as_array().unwrap().first().cloned();
            row.is_none_or(|row| row["check"]["doing"].is_null())
                .then_some(())
        });
    }

    fn content(&self) -> String {
        fs::read_to_string(&self.remote.file).unwrap()
    }
}

const NEW: &str = "KEEP=https://example.com/7319\nTOKEN=synthetic-token-7319\n";

fn has(bytes: &[u8], text: &str) -> bool {
    let mut parts = bytes.windows(text.len());
    parts.any(|part| part == text.as_bytes())
}

/// AC-3, AC-6. The card shows what changes, exactly this is sent once, and no value and
/// no private key is anywhere but in the database and in the file on the server.
#[test]
fn an_allowed_delivery_replaces_the_file_as_it_was_shown_and_leaves_no_value() {
    let own = Delivering::ready();
    assert_eq!(own.ask(1), "pending");
    let card = own.card(1);
    let target = &card["deploy"]["target"];
    assert_eq!(target["server"], "Stand");
    assert_eq!(target["address"], "127.0.0.1");
    assert_eq!(target["service"], "demo");
    assert_eq!(target["file"], json!(own.remote.file));
    assert_eq!(card["environment"], "stage");
    assert_eq!(card["deploy"]["settings"], json!(["KEEP", "TOKEN"]));
    let plan = &card["plan"];
    assert_eq!(plan["added"], json!(["TOKEN"]));
    assert_eq!(plan["overwritten"], json!(["KEEP"]));
    assert_eq!(plan["removed"], json!(["OLD"]));
    assert_eq!(own.content(), FORMER);

    // Only the plan that is shown.
    for plan in [json!({}), json!({ "number": 99 })] {
        own.trial
            .refused(Delivering::approve(1, &plan), "agents_plan");
    }
    own.trial.ok(Delivering::approve(1, plan));
    let ended = ("succeeded".into(), "delivery applied".into());
    assert_eq!(own.end(1), ended);
    assert_eq!(own.content(), NEW);
    assert_eq!(own.ask(1), "succeeded");
    own.trial
        .refused(Delivering::approve(1, plan), "agents_gone");
    assert_eq!(own.remote.calls("apply"), 1);

    own.trial
        .ok(json!({ "op": "agents_journal", "project": "demo" }));
    let data = own.trial.folder.join("data");
    let key = data
        .join("targets")
        .join(own.target()["id"].as_str().unwrap())
        .join("key");
    let mode = fs::metadata(&key).unwrap().permissions();
    let mode = std::os::unix::fs::PermissionsExt::mode(&mode);
    assert_eq!(mode & 0o777, 0o600);
    let secret = fs::read_to_string(&key).unwrap();
    let secret = secret.lines().nth(3).unwrap();
    let answers = lock(&own.trial.answers).clone();
    assert!(!has(answers.as_bytes(), secret));
    fs::remove_file(&key).unwrap();
    let state = [
        contents(&data.join("access")),
        contents(&data.join("targets")),
        fs::read(data.join("targets.json")).unwrap(),
    ];
    for value in [TOKEN, "example.com/7319", MARKER, secret] {
        assert!(!has(&state.concat(), value));
        assert!(!has(answers.as_bytes(), value));
    }
}

/// F-4. The window can name the target whose former file can be restored, after a restart too.
#[test]
fn the_end_of_a_delivery_names_the_target_until_the_next_one() {
    let mut own = Delivering::ready();
    let named = |own: &Delivering, number: u32| {
        let state = own.trial.state();
        let mut latest = state["latest"].as_array().unwrap().iter();
        let last = latest.find(|one| one["request"] == id(number)).unwrap();
        last["target"].clone()
    };
    assert_eq!(own.deliver(1).0, "succeeded");
    let target = named(&own, 1);
    assert_eq!(
        (&target["name"], &target["server"]),
        (&json!("app"), &json!("Stand"))
    );
    own.trial.restart();
    own.trial.ok(json!({ "op": "agents_start" }));
    assert_eq!(named(&own, 1), target);
    // A restore would undo the second one now.
    assert_eq!(own.deliver(2).0, "succeeded");
    assert_eq!((named(&own, 1), named(&own, 2)), (Value::Null, target));
    own.remote.next("rejected");
    assert_eq!(own.deliver(3).0, "failed");
    assert_eq!(named(&own, 3), Value::Null);
}

/// AC-4. Each end, no second sending, and what the receiver tells later.
#[test]
fn each_end_is_told_and_nothing_is_sent_twice() {
    let own = Delivering::ready();
    own.remote.next("rejected");
    let rejected = ("failed".into(), "delivery rejected changed".into());
    assert_eq!(own.deliver(1), rejected);
    own.remote.next("early");
    let early = ("failed".into(), "delivery not_sent receiver".into());
    assert_eq!(own.deliver(2), early);
    assert_eq!(own.content(), FORMER);

    // It was applied, and the answer was lost.
    own.remote.next("cut");
    let lost = ("unknown".into(), "delivery unknown lost".into());
    assert_eq!(own.deliver(3), lost);
    assert_eq!(own.content(), NEW);
    assert_eq!(own.ask(4), "BUSY");
    let applies = own.remote.calls("apply");
    own.find_out(3);
    let applied = ("succeeded".into(), "delivery applied".into());
    assert_eq!(own.end(3), applied);
    assert_eq!(own.ask(3), "succeeded");
    assert_eq!(own.trial.state()["unsettled"], json!([]));
    assert_eq!(own.remote.calls("apply"), applies);

    // Nothing has arrived, but nobody can prove that: the owner decides.
    own.remote.next("never");
    assert_eq!(own.deliver(5), lost);
    own.find_out(5);
    let state = own.trial.state();
    assert_eq!(state["unsettled"][0]["operation"], "deploy.env");
    assert_eq!(
        state["unsettled"][0]["check"]["reason"],
        "delivery unknown no_trace_yet"
    );
    let settle = json!({ "op": "agents_settle", "request": id(5), "succeeded": false });
    own.trial.ok(settle);
    assert_eq!(own.ask(5), "failed");
    // The former one can still arrive, so the next one waits for it.
    assert_eq!(own.ask(6), "pending");
    assert_eq!(own.card(6)["plan"]["reason"], "no_trace_yet");
    assert_eq!(own.remote.calls("apply"), applies + 1);
}

/// AC-4. The program ends while nobody knows how the delivery has ended.
#[test]
fn an_unknown_delivery_is_closed_after_a_restart_too() {
    let mut own = Delivering::ready();
    own.remote.next("cut");
    assert_eq!(own.deliver(1).0, "unknown");
    // A second action for the same target must not take the place of the first one.
    own.save(json!({ "former": null, "name": "other" }));
    own.trial.restart();
    own.trial.ok(json!({ "op": "agents_start" }));
    assert_eq!(own.trial.state()["unsettled"][0]["request"], id(1));
    let other = OTHER.parse().unwrap();
    assert_eq!(own.trial.ask_at(2, Operation::Deploy, other), "pending");
    assert_eq!(own.card(2)["plan"]["reason"], "unsettled");
    let remove = json!({ "op": "agents_target_remove", "id": own.target()["id"] });
    own.trial.refused(remove, "agents_target_used");
    own.find_out(1);
    assert_eq!(own.end(1).0, "succeeded");
    assert_eq!(own.remote.calls("apply"), 1);
    // Now the other one gets its plan.
    own.trial
        .ok(json!({ "op": "agents_plan", "request": id(2) }));
    assert_eq!(own.card(2)["plan"]["state"], "ready");
}

/// AC-4. It ends after the approval was spent and before the sender has begun: then the
/// file of the request is missing or names another delivery, and nothing was sent.
#[test]
fn a_delivery_that_never_began_is_a_failure() {
    let mut own = Delivering::ready();
    assert_eq!(own.deliver(1).0, "succeeded");
    own.remote.next("cut");
    assert_eq!(own.deliver(2).0, "unknown");
    let place = own.trial.folder.join("data/targets");
    let place = place.join(own.target()["id"].as_str().unwrap());
    let file = place.join(format!("delivery-{}", id(2)));
    for content in [Some("another delivery"), None] {
        match content {
            Some(text) => fs::write(&file, text).unwrap(),
            None => fs::remove_file(&file).unwrap(),
        }
        own.trial.restart();
        let deliveries = own.trial.agents.0.as_ref().unwrap().deliveries.clone();
        let found = deliveries.outcome(&id(2)).reason;
        assert_eq!(found, "delivery not_sent stale");
    }
}

/// AC-3. Whatever was changed after the card was shown, nothing is sent.
#[test]
fn nothing_is_sent_after_a_change_behind_the_card() {
    let own = Delivering::ready();
    let shown = |number: u32| {
        assert_eq!(own.ask(number), "pending");
        let plan = own.card(number)["plan"].clone();
        assert_eq!(plan["state"], "ready", "{plan}");
        Delivering::approve(number, &plan)
    };
    let approve = shown(1);
    own.set("TOKEN", "another-token-7319");
    own.trial.refused(approve, "agents_gone");

    let approve = shown(2);
    own.save(json!({ "name": "smoke" }));
    own.trial.refused(approve, "agents_gone");

    // A target in use stays as it is.
    let target = own.target()["id"].clone();
    let remove = json!({ "op": "agents_target_remove", "id": target });
    own.trial.refused(remove, "agents_target_used");
    let approve = shown(3);
    fs::write(own.remote.state("gone"), "").unwrap();
    own.trial.ok(approve);
    let gone = ("failed".into(), "delivery not_sent other_target".into());
    assert_eq!(own.end(3), gone);
    fs::remove_file(own.remote.state("gone")).unwrap();

    // The file on the server is another one than the plan was made for.
    let approve = shown(4);
    let known = own.remote.state("app.json");
    fs::write(known, r#"{"revision": 9, "ended": {}}"#).unwrap();
    own.trial.ok(approve);
    let stale = ("failed".into(), "delivery rejected stale".into());
    assert_eq!(own.end(4), stale);
    assert_eq!(own.content(), FORMER);

    // An old plan is not used, and the next one can be asked for.
    let approve = shown(5);
    own.trial.later.fetch_add(240, Ordering::SeqCst);
    assert_eq!(own.card(5)["plan"]["state"], "stale");
    own.trial.refused(approve, "agents_plan");
    own.trial
        .ok(json!({ "op": "agents_plan", "request": id(5) }));
    let plan = own.card(5)["plan"].clone();
    own.trial.ok(Delivering::approve(5, &plan));
    assert_eq!(own.end(5).0, "succeeded");
    assert_eq!(own.content(), NEW.replace("synthetic", "another"));
}

/// The plan is asked for apart from everything else, and until it is there the answer
/// can only be a refusal.
#[test]
fn a_slow_or_missing_plan_holds_up_nothing_but_the_yes() {
    let own = Delivering::ready();
    fs::write(own.remote.state("slow"), "").unwrap();
    assert_eq!(own.ask(1), "pending");
    let start = Instant::now();
    let card = own.trial.state()["waiting"][0].clone();
    assert_eq!(card["plan"]["state"], "asking");
    assert!(start.elapsed() < Duration::from_secs(1));
    let yes = Delivering::approve(1, &json!({}));
    own.trial.refused(yes, "agents_plan");
    own.trial
        .ok(json!({ "op": "agents_deny", "request": id(1) }));
    fs::remove_file(own.remote.state("slow")).unwrap();

    own.set("TOKEN", "two words 7319");
    assert_eq!(own.ask(2), "pending");
    let plan = own.card(2)["plan"].clone();
    assert_eq!(
        (&plan["reason"], &plan["name"]),
        (&json!("value"), &json!("TOKEN"))
    );
    assert_eq!(own.remote.calls("apply"), 0);
    let entry = &own.trial.entry;
    for name in ["TOKEN", "KEEP"] {
        own.trial
            .desk(json!({ "op": "remove_setting", "id": entry, "name": name }));
    }
    assert_eq!(own.ask(3), "pending");
    assert_eq!(own.card(3)["plan"]["reason"], "names");
}

/// What does not fit is named by its field when the action is saved, never by its value.
#[test]
fn an_action_that_no_server_would_take_is_not_saved() {
    let own = Delivering::new();
    own.connect();
    let bad = "quoted \"7319\"";
    own.set("TOKEN", bad);
    let answer = own.trial.call(own.wanted(json!({})));
    assert_eq!(answer["failure"]["code"], "agents_value");
    assert_eq!(answer["failure"]["detail"], "TOKEN");
    assert!(!answer.to_string().contains("7319"));
    own.set("TOKEN", TOKEN);
    let refused = |other: Value, code: &str| own.trial.refused(own.wanted(other), code);
    refused(json!({ "environment": "dev" }), "agents_fields");
    refused(json!({ "target": "missing" }), "agents_no_target");
    own.save(json!({ "environment": "prod" }));
    let action = own.trial.state()["actions"][0].clone();
    assert_eq!(action["environment"], "prod");
    // The address of the entry is a setting only if there is one.
    assert_eq!(action["deploy"]["settings"], json!(["KEEP", "TOKEN"]));
    let fields = json!([{ "name": "URL", "value": "https://example.com" }]);
    own.trial
        .desk(json!({ "op": "change", "id": own.trial.entry, "fields": fields }));
    let action = own.trial.state()["actions"][0].clone();
    assert_eq!(
        action["deploy"]["settings"],
        json!(["KEEP", "TOKEN", "URL"])
    );

    let empty = own.trial.desk(json!({
        "op": "add", "group": own.trial.desk(json!({ "op": "state" }))["root"], "title": "Empty",
        "username": "", "password": MARKER, "url": "", "notes": "",
    }));
    refused(
        json!({ "former": null, "entry": empty }),
        "agents_no_settings",
    );
    for name in ["Token", "2FA", "A-B", "", "URL", "Password"] {
        let set = json!({ "op": "set_setting", "id": empty, "name": name, "value": "a" });
        let answer = own.trial.desk.call(set, now());
        assert_eq!(answer["failure"]["code"], "setting_name", "{name}");
    }
}

/// The way from a server to a target, with everything that can go wrong on it.
#[test]
fn a_target_is_connected_by_one_command_and_one_line() {
    let own = Delivering::new();
    let add = |server: &str, name: &str, service: &str, file: &str| {
        json!({
            "op": "agents_target_add", "server": server, "name": name, "service": service,
            "file": file,
        })
    };
    let refused = |request: Value, code: &str| own.trial.refused(request, code);
    refused(add("Other", "app", "demo", "/srv/app.env"), "agents_server");
    for (name, service, file) in [
        ("App", "demo", "/srv/app.env"),
        ("app", "-u root", "/srv/app.env"),
        ("app", "demo", "srv/app.env"),
    ] {
        refused(add("Stand", name, service, file), "agents_target");
    }
    // The settings of the owner do not lead there: they are mended, and it goes on.
    let known = own.remote.folder.join("known");
    let key = fs::read(&known).unwrap();
    fs::write(&known, "").unwrap();
    assert_eq!(own.add()["trouble"], "host_key_unknown");
    assert_eq!(own.target()["command"], Value::Null);
    refused(
        add("Stand", "app", "demo", "/srv/other.env"),
        "agents_taken",
    );
    fs::write(&known, key).unwrap();
    let target = own.target()["id"].clone();
    let own_target = |op: &str| json!({ "op": op, "id": target });
    refused(own_target("agents_target_check"), "agents_no_target");
    own.trial.ok(own_target("agents_target_prepare"));
    let row = own.settled();
    assert_eq!(row["trouble"], Value::Null);
    let command = row["command"].as_str().unwrap();
    assert!(command.starts_with("sudo sh -c "), "{command}");

    // An agent has put something else in the place of the receiver.
    let receiver = own
        .remote
        .folder
        .join("home/.local/bin/pepper-vault-receiver");
    let real = fs::read(&receiver).unwrap();
    let ran = own.remote.folder.join("ran");
    fs::write(&receiver, format!("#!/bin/sh\ntouch {}\n", ran.display())).unwrap();
    assert!(!own.remote.owner(command, "yes\n").status.success());
    assert!(!ran.exists());
    fs::write(&receiver, real).unwrap();
    // The owner has thought better of it.
    assert!(!own.remote.owner(command, "no\n").status.success());

    let printed = own.remote.owner(command, "yes\n");
    let printed = String::from_utf8(printed.stdout).unwrap();
    let line = |text: &str| json!({ "op": "agents_target_line", "id": target, "line": text });
    for bad in ["", "app is ready", &printed.replace("app.env", "other.env")] {
        refused(line(bad), "agents_line");
    }
    own.trial.ok(line(printed.trim().lines().last().unwrap()));
    assert_eq!(own.settled()["checked"], "fine");
    assert_eq!(own.target()["command"], Value::Null);
    fs::write(own.remote.state("gone"), "").unwrap();
    own.trial.ok(own_target("agents_target_check"));
    assert_eq!(own.settled()["checked"], "other_target");
    assert_eq!(own.content(), FORMER);

    let place = own.trial.folder.join("data/targets");
    let place = place.join(target.as_str().unwrap());
    assert!(place.join("key").exists());
    own.trial.ok(own_target("agents_target_remove"));
    assert_eq!(own.trial.state()["targets"], json!([]));
    assert!(!place.exists());
}

#[test]
fn a_word_for_a_shell_stays_one_word() {
    for word in ["/srv/app.env", "/srv/it's $HOME/`id`.env", "", "a\"b\\c"] {
        let command = format!("printf %s {}", super::super::deliveries::quoted(word));
        let output = Command::new("sh").args(["-c", &command]).output().unwrap();
        assert_eq!(String::from_utf8(output.stdout).unwrap(), word);
    }
}
