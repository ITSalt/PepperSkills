//! The decision without a server: an agent asks the controller as a session would.
//! The way over SSH is in tests/page.test.mjs.
use super::*;
use crate::desk::{Moment, Pick};
use crate::{Clipboard, Language, Standin};
use pepper_vault_access::Operation;
use pepper_vault_access::wire::{Call, Request as Ask};

const PHRASE: &str = "invented phrase 7319";
const MARKER: &str = "synthetic-marker-7319";
const ATTEMPT: &str = "f83e37d8-66d4-4fd7-8cb4-aab4dac13b98";
const ADDRESS: &str = "vault://demo/stage/smoke";

struct Fake(PathBuf);

impl Clipboard for Fake {
    fn set(&self, _text: &str) -> std::result::Result<(), String> {
        Ok(())
    }

    fn get(&self) -> std::result::Result<Option<String>, String> {
        Ok(None)
    }

    fn clear(&self) -> std::result::Result<(), String> {
        Ok(())
    }
}

impl System for Fake {
    fn pick(&self, what: Pick, _language: Language) -> Option<PathBuf> {
        Some(match what {
            Pick::Program => "/usr/bin/env".into(),
            _ => self.0.join("base/demo.kdbx"),
        })
    }
}

/// A session that runs as long as the test.
struct Everybody;

impl Subject for Everybody {
    fn identify(&self, _peer: &UnixStream) -> Option<Caller> {
        None
    }

    fn active(&self, _account: &str, _attempt: &str) -> bool {
        true
    }
}

mod deliveries;

type Run = (Program, Vec<(Delivery, String)>);

/// Writes down what it was given.
#[derive(Default)]
struct Recorder(Mutex<Vec<Run>>, Mutex<Vec<(ApiCall, String)>>);

impl Executor for Recorder {
    fn run(&self, program: &Program, inputs: Vec<Input>) -> Outcome {
        let text = |value: &Secret| String::from_utf8(value.expose().to_vec()).unwrap();
        let inputs = inputs.iter().map(|one| (one.to.clone(), text(&one.value)));
        lock(&self.0).push((program.clone(), inputs.collect()));
        Outcome::Succeeded
    }

    fn call(&self, call: &ApiCall, key: Secret) -> Reply {
        let key = String::from_utf8(key.expose().to_vec()).unwrap();
        lock(&self.1).push((call.clone(), key));
        Reply::Accepted
    }
}

struct Trial {
    folder: PathBuf,
    desk: Arc<Desk<Standin, Fake>>,
    agents: Agents,
    recorder: Arc<Recorder>,
    later: Arc<AtomicU64>,
    entry: String,
    answers: Mutex<String>,
}

impl Drop for Trial {
    fn drop(&mut self) {
        self.agents.close();
        let _ = fs::remove_dir_all(&self.folder);
    }
}

fn now() -> Moment {
    Moment::new(Duration::ZERO, Duration::from_secs(1_800_000_000))
}

fn agents(
    desk: &Arc<Desk<Standin, Fake>>,
    folder: &Path,
    recorder: &Arc<Recorder>,
    later: &Arc<AtomicU64>,
) -> Agents {
    let later = later.clone();
    let clock = move || {
        let after = Duration::from_secs(later.load(Ordering::SeqCst));
        let wall = Duration::from_secs(1_800_000_000);
        pepper_vault_access::Moment::new(after, wall + after)
    };
    // Only where the test has made a server.
    let ssh = Some(folder.join("server/ssh.conf")).filter(|file| file.exists());
    let command = std::env::var("AGENT_COMMAND").ok();
    let setup = Setup {
        command: command.map(|file| deliveries::carried(&file)),
        receiver: ssh.is_some().then(deliveries::receiver),
        ssh,
        executor: Some(recorder.clone()),
        clock: Some(Box::new(clock)),
    };
    Agents::with(
        desk.clone(),
        &folder.join("data"),
        setup,
        Arc::new(Everybody),
    )
}

impl Trial {
    /// An open database with one entry, one action for it, and requests are accepted.
    fn new() -> Self {
        static NUMBER: AtomicUsize = AtomicUsize::new(0);
        let number = NUMBER.fetch_add(1, Ordering::Relaxed);
        let folder = format!("pepper-vault-agents-{}-{number}", std::process::id());
        let folder = std::env::temp_dir().join(folder);
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(folder.join("base")).unwrap();
        let desk = Desk::new(Standin, Fake(folder.clone()), folder.join("data"), now());
        let desk = Arc::new(desk.unwrap());
        let (recorder, later) = (Arc::default(), Arc::default());
        let mut trial = Self {
            agents: agents(&desk, &folder, &recorder, &later),
            folder,
            desk,
            recorder,
            later,
            entry: String::new(),
            answers: Mutex::default(),
        };
        trial.desk(json!({ "op": "pick", "new": true }));
        let state = trial.desk(json!({ "op": "create", "phrase": PHRASE, "locks": 0 }));
        let entry = trial.desk(json!({
            "op": "add", "group": state["root"], "title": "Stage server", "username": "deployer",
            "password": MARKER, "url": "", "notes": "",
        }));
        trial.entry = entry.as_str().unwrap().into();
        trial.save(json!({}));
        trial.ok(json!({ "op": "agents_start" }));
        trial
    }

    /// The program ends and starts again, with the same open database.
    fn restart(&mut self) {
        self.agents.close();
        self.agents = Agents(Err("closed".into()));
        let start = Instant::now();
        loop {
            self.agents = agents(&self.desk, &self.folder, &self.recorder, &self.later);
            if self.agents.0.is_ok() {
                break;
            }
            // The check of a server still holds the former one.
            assert!(start.elapsed().as_secs() < 30, "{}", self.state());
            thread::sleep(Duration::from_millis(50));
        }
    }

    /// As the application does it: every request is followed by a look.
    #[track_caller]
    fn desk(&self, request: Value) -> Value {
        let mut answer = self.desk.call(request, now());
        self.agents.notice();
        assert!(answer.get("failure").is_none(), "{answer}");
        answer["ok"].take()
    }

    fn call(&self, request: Value) -> Value {
        let answer = self.agents.call(request);
        *lock(&self.answers) += &answer.to_string();
        answer
    }

    #[track_caller]
    fn ok(&self, request: Value) -> Value {
        let mut answer = self.call(request);
        assert!(answer.get("failure").is_none(), "{answer}");
        answer["ok"].take()
    }

    #[track_caller]
    fn refused(&self, request: Value, code: &str) {
        let answer = self.call(request);
        assert_eq!(answer["failure"]["code"], code, "{answer}");
    }

    fn wanted(&self, other: Value) -> Value {
        let picked = self.ok(json!({ "op": "agents_program" }));
        let mut wanted = json!({
            "op": "agents_action_save", "former": null, "project": "demo", "environment": "stage",
            "name": "smoke", "entry": self.entry, "arguments": ["--quick", "two words"],
            "fields": [{ "name": "Password", "variable": "TOKEN" }, { "name": "UserName", "variable": null }],
            "program": picked["number"], "servers": [],
        });
        for (name, value) in other.as_object().unwrap() {
            wanted[name] = value.clone();
        }
        wanted
    }

    #[track_caller]
    fn save(&self, other: Value) {
        self.ok(self.wanted(other));
    }

    fn state(&self) -> Value {
        self.ok(json!({ "op": "agents_state" }))
    }

    /// An agent asks. The state, or why it was refused.
    fn ask(&self, number: u32) -> String {
        self.ask_for(number, Operation::Run)
    }

    fn ask_for(&self, number: u32, operation: Operation) -> String {
        self.ask_at(number, operation, ADDRESS.parse().unwrap())
    }

    fn ask_at(&self, number: u32, operation: Operation, address: Address) -> String {
        let caller = Caller {
            source: Source::Session,
            account: "agent".into(),
            attempt: ATTEMPT.into(),
            task: "WP-DEMO-01".into(),
            actions: vec![address.clone()],
        };
        let call = Call::Request(Ask {
            id: id(number),
            task: "WP-DEMO-01".into(),
            attempt: ATTEMPT.into(),
            operation,
            address,
        });
        let controller = &self.agents.0.as_ref().unwrap().controller;
        let answer = controller.answer(&caller, &call);
        let answer = pepper_vault_access::wire::encode(&answer);
        let text = answer.get("state").or(answer.get("error")).unwrap();
        text.as_str().unwrap().into()
    }

    fn runs(&self) -> usize {
        lock(&self.recorder.0).len()
    }

    /// Nothing waits, nothing has run, and the window can say why.
    #[track_caller]
    fn ended(&self, number: u32, state: &str, reason: &str) {
        let now = self.state();
        assert_eq!(now["waiting"], json!([]));
        let latest = now["latest"].as_array().unwrap();
        let last = latest.iter().find(|one| one["request"] == id(number));
        let last = last.unwrap();
        assert_eq!(
            (&last["state"], &last["reason"]),
            (&json!(state), &json!(reason))
        );
        self.refused(
            json!({ "op": "agents_approve", "request": id(number) }),
            "agents_gone",
        );
        assert_eq!(self.runs(), 0);
    }
}

fn id(number: u32) -> String {
    format!("{number:08x}-ab20-4191-9694-a2c7d7a11ede")
}

fn contents(folder: &Path) -> Vec<u8> {
    let mut all = Vec::new();
    for entry in fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        match path.is_dir() {
            true => all.extend(contents(&path)),
            false => all.extend(fs::read(&path).unwrap()),
        }
    }
    all
}

#[test]
fn an_approved_action_runs_once_exactly_as_it_was_shown_and_leaves_no_value() {
    let trial = Trial::new();
    assert_eq!(trial.ask(1), "pending");
    let shown = trial.state()["waiting"][0].clone();
    assert_eq!(shown["address"], ADDRESS);
    assert_eq!(shown["entry"]["title"], "Stage server");
    assert_eq!(shown["entry"]["username"], "deployer");
    assert_eq!(
        (&shown["base"], &shown["task"]),
        (&json!("demo"), &json!("WP-DEMO-01"))
    );
    assert_eq!(shown["seconds"], 300);

    trial.ok(json!({ "op": "agents_approve", "request": id(1) }));
    let start = Instant::now();
    while trial.ask(1) != "succeeded" {
        assert!(start.elapsed().as_secs() < 20, "{}", trial.ask(1));
        thread::sleep(Duration::from_millis(5));
    }
    trial.refused(
        json!({ "op": "agents_approve", "request": id(1) }),
        "agents_gone",
    );
    let runs = lock(&trial.recorder.0).clone();
    let [(program, inputs)] = &runs[..] else {
        panic!("{runs:?}")
    };
    assert_eq!(shown["program"], json!(program.path));
    assert_eq!(
        shown["fingerprint"],
        json!(String::from(program.fingerprint))
    );
    assert_eq!(shown["arguments"], json!(program.arguments));
    let names = shown["fields"].as_array().unwrap();
    assert_eq!(names[0], json!({ "name": "Password", "variable": "TOKEN" }));
    assert_eq!(names[1], json!({ "name": "UserName", "variable": null }));
    let token = Delivery::Variable("TOKEN".into());
    let given = [(token, MARKER.into()), (Delivery::Stdin, "deployer".into())];
    assert_eq!(inputs[..], given);

    // The value is in the database, which the stand-in does not encrypt, and nowhere else.
    trial.ok(json!({ "op": "agents_journal", "project": "demo" }));
    let find = |bytes: &[u8]| {
        let mut parts = bytes.windows(MARKER.len());
        parts.any(|part| part == MARKER.as_bytes())
    };
    assert!(find(&contents(&trial.folder.join("base"))));
    assert!(!find(&contents(&trial.folder.join("data/access"))));
    assert!(!find(lock(&trial.answers).as_bytes()));
}

#[test]
fn nothing_runs_after_a_refusal_the_end_of_the_time_a_lock_or_a_stop() {
    let trial = Trial::new();
    trial.ask(1);
    trial.ok(json!({ "op": "agents_deny", "request": id(1) }));
    trial.ended(1, "denied", "denied");

    trial.ask(2);
    trial.later.fetch_add(300, Ordering::SeqCst);
    trial.ended(2, "expired", "out of time");

    trial.ask(3);
    trial.desk(json!({ "op": "lock" }));
    trial.ended(3, "revoked", "the database was closed or changed");
    assert_eq!(trial.ask(4), "LOCKED");
    let locks = trial.desk(json!({ "op": "state" }))["locks"].clone();
    trial.desk(json!({ "op": "unlock", "phrase": PHRASE, "locks": locks }));

    // An event of the system locks without a request of the page.
    trial.ask(5);
    assert!(trial.desk.lock_now());
    assert!(!trial.agents.tick());
    trial.ended(5, "revoked", "the database was closed or changed");
    let locks = trial.desk(json!({ "op": "state" }))["locks"].clone();
    trial.desk(json!({ "op": "unlock", "phrase": PHRASE, "locks": locks }));

    trial.ask(6);
    trial.ok(json!({ "op": "agents_stop" }));
    trial.ended(6, "revoked", "everything was stopped");
    assert_eq!(trial.ask(7), "UNAVAILABLE");
    trial.ok(json!({ "op": "agents_start" }));
    assert_eq!(trial.ask(8), "pending");
}

#[test]
fn a_database_that_was_closed_and_opened_again_gives_nothing_to_an_older_request() {
    let trial = Trial::new();
    trial.ask(1);
    let (base, revision) = trial.desk.held().unwrap();
    // Nobody looks in between, and the file is the same.
    trial.desk.lock_now();
    let unlock = json!({ "op": "unlock", "phrase": PHRASE, "locks": 1 });
    assert_eq!(trial.desk.call(unlock, now())["ok"]["session"], "open");
    let entry = uuid(&trial.entry).unwrap();
    let fields = ["Password".to_owned()];
    assert!(trial.desk.take(&base, &revision, entry, &fields).is_none());
    let (_, revision) = trial.desk.held().unwrap();
    assert!(trial.desk.take(&base, &revision, entry, &fields).is_some());
    assert!(
        trial
            .desk
            .take("other", &revision, entry, &fields)
            .is_none()
    );
    trial.agents.notice();
    trial.ended(1, "revoked", "the database was closed or changed");
}

#[test]
fn a_change_of_the_action_or_of_the_database_revokes_the_request() {
    let trial = Trial::new();
    trial.ask(1);
    trial.save(json!({ "former": ADDRESS, "arguments": ["--other"] }));
    trial.ended(1, "revoked", "the profile was changed");

    trial.ask(2);
    let fields = json!([{ "name": "Password", "value": "another" }]);
    trial.desk(json!({ "op": "change", "id": trial.entry, "fields": fields }));
    trial.ended(2, "revoked", "the database was closed or changed");

    // An entry in the recycle bin gives nothing.
    trial.desk(json!({ "op": "remove", "id": trial.entry }));
    assert_eq!(trial.ask(3), "pending");
    assert_eq!(trial.state()["waiting"][0]["entry"], Value::Null);
    trial.refused(
        json!({ "op": "agents_approve", "request": id(3) }),
        "agents_entry",
    );

    trial.ok(json!({ "op": "agents_action_remove", "address": ADDRESS }));
    trial.ended(3, "revoked", "the profile was removed");
    assert_eq!(trial.ask(4), "NOT_FOUND");
}

#[test]
fn an_action_that_does_not_fit_is_refused() {
    let trial = Trial::new();
    let refused = |other: Value, code: &str| trial.refused(trial.wanted(other), code);
    refused(json!({}), "agents_taken");
    refused(json!({ "environment": "prod" }), "agents_fields");
    for (name, value) in [
        ("project", "Demo"),
        ("name", ""),
        ("environment", "production"),
    ] {
        refused(json!({ name: value }), "agents_address");
    }
    refused(json!({ "name": "new", "entry": "00" }), "agents_entry");
    refused(json!({ "name": "new", "program": 99 }), "agents_program");
    refused(json!({ "name": "new", "program": null }), "agents_program");
    let field = |name: &str, variable: Option<&str>| json!({ "name": name, "variable": variable });
    for fields in [
        json!([]),
        json!([field("Missing", None)]),
        json!([field("Password", Some("lower"))]),
        json!([field("Password", Some("_HIDDEN"))]),
        json!([field("Password", Some("LD_PRELOAD"))]),
        json!([field("Password", None), field("UserName", None)]),
    ] {
        refused(json!({ "name": "new", "fields": fields }), "agents_fields");
    }

    // Another name is the same action, and it keeps its program.
    trial.save(json!({ "former": ADDRESS, "name": "other", "program": null }));
    let actions = trial.state()["actions"].clone();
    assert_eq!(actions.as_array().unwrap().len(), 1);
    assert_eq!(actions[0]["address"], "vault://demo/stage/other");
    trial.desk(json!({ "op": "lock" }));
    refused(json!({ "name": "new" }), "not_open");
    assert_eq!(trial.state()["actions"][0]["entry"], Value::Null);
}

#[test]
fn servers_stay_and_the_reception_does_not() {
    let mut trial = Trial::new();
    let add = |name: &str, address: &str| {
        json!({
            "op": "agents_server_add", "name": name, "address": address, "port": 1, "account": "agent",
        })
    };
    // Nobody listens there, and nothing is asked of a name service.
    trial.ok(add("Build", "127.0.0.1"));
    trial.refused(add(" Build ", "127.0.0.1"), "agents_taken");
    for (name, address) in [
        ("", "host"),
        ("Two", "-oProxyCommand=x"),
        ("Two", "a b"),
        ("Two", "u@h"),
    ] {
        trial.refused(add(name, address), "agents_server");
    }
    trial.save(json!({ "former": ADDRESS, "servers": ["Build"] }));
    assert_eq!(trial.state()["servers"][0]["actions"], json!([ADDRESS]));
    trial.refused(
        json!({ "op": "agents_server_install", "name": "Build" }),
        "agents_no_file",
    );
    trial.ask(1);

    trial.restart();
    let state = trial.state();
    assert_eq!(
        (&state["accepting"], &state["waiting"]),
        (&json!(false), &json!([]))
    );
    assert_eq!(state["servers"][0]["actions"], json!([ADDRESS]));
    assert_eq!(trial.ask(2), "UNAVAILABLE");
    trial.save(json!({ "former": ADDRESS, "servers": [] }));
    assert_eq!(trial.state()["servers"][0]["actions"], json!([]));
    trial.ok(json!({ "op": "agents_server_remove", "name": "Build" }));
    assert_eq!(trial.state()["servers"], json!([]));
}

#[test]
fn a_list_of_servers_that_cannot_be_read_is_not_written_over() {
    let trial = Trial::new();
    let folder = trial.folder.join("other");
    fs::create_dir_all(folder.join("data")).unwrap();
    fs::write(folder.join("data/servers.json"), "[{").unwrap();
    let agents = agents(&trial.desk, &folder, &trial.recorder, &trial.later);
    let state = agents.call(json!({ "op": "agents_state" }));
    assert!(state["ok"]["broken"].is_string(), "{state}");
    let start = agents.call(json!({ "op": "agents_start" }));
    assert_eq!(start["failure"]["code"], "agents_unusable");
    assert_eq!(fs::read(folder.join("data/servers.json")).unwrap(), b"[{");
}

#[test]
fn only_the_chosen_program_is_started() {
    let path = fs::canonicalize("/usr/bin/env").unwrap();
    let mut program = Program {
        fingerprint: Fingerprint(launcher::digest(&path).unwrap()),
        path,
        arguments: Vec::new(),
    };
    assert!(pinned(&program).is_ok());
    program.fingerprint.0[0] ^= 1;
    assert_eq!(pinned(&program).unwrap_err().code, Code::AgentsChanged);
    assert_eq!(Launcher.run(&program, Vec::new()), Outcome::Failed);
    program.path = "/usr/bin/there-is-no-such-program".into();
    assert_eq!(pinned(&program).unwrap_err().code, Code::AgentsProgram);
    assert_eq!(Launcher.run(&program, Vec::new()), Outcome::Failed);
}

fn api(call: Value) -> Value {
    let mut whole = json!({
        "url": "https://api.example.com/health", "authorization": "bearer", "accepted": [],
        "private": false, "field": "Password",
    });
    for (name, value) in call.as_object().unwrap() {
        whole[name] = value.clone();
    }
    whole
}

/// AC-3, AC-4. What the card shows is what the executor gets, with the key of one field.
#[test]
fn a_call_goes_out_as_it_was_shown_and_only_for_its_own_operation() {
    let trial = Trial::new();
    // The program of the former action goes with it.
    let call = api(json!({ "authorization": { "header": "X-Key" }, "accepted": [200, 404] }));
    trial.save(json!({ "former": ADDRESS, "program": null, "call": call }));
    assert_eq!(trial.ask(1), "NOT_FOUND");
    assert_eq!(trial.ask_for(2, Operation::Call), "pending");
    let shown = trial.state()["waiting"][0].clone();
    assert_eq!(shown["call"], call);
    assert_eq!(shown["entry"]["title"], "Stage server");
    assert_eq!(shown["program"], Value::Null);
    // A change after the request is another action.
    let other = api(json!({ "url": "https://other.example.com/" }));
    trial.save(json!({ "former": ADDRESS, "call": other }));
    trial.ended(2, "revoked", "the profile was changed");

    assert_eq!(trial.ask_for(3, Operation::Call), "pending");
    let shown = trial.state()["waiting"][0]["call"].clone();
    trial.ok(json!({ "op": "agents_approve", "request": id(3) }));
    let start = Instant::now();
    while trial.ask_for(3, Operation::Call) != "succeeded" {
        assert!(start.elapsed().as_secs() < 20);
        thread::sleep(Duration::from_millis(5));
    }
    let called = lock(&trial.recorder.1).clone();
    let [(call, key)] = &called[..] else {
        panic!("not one call")
    };
    assert_eq!((json!(call), &**key), (shown, MARKER));
    let latest = trial.state()["latest"][0].clone();
    assert_eq!(latest["reason"], "the server accepted the request");
    assert_eq!(trial.runs(), 0);
    assert!(!lock(&trial.answers).contains(MARKER));

    // Back to a program, which has to be chosen again.
    let program = |program: Value| trial.wanted(json!({ "former": ADDRESS, "program": program }));
    trial.refused(program(Value::Null), "agents_program");
    trial.save(json!({ "former": ADDRESS }));
    assert_eq!(trial.ask(4), "pending");
}

#[test]
fn a_call_that_the_launcher_would_not_take_is_refused_when_it_is_saved() {
    let trial = Trial::new();
    let refused = |call: Value, code: &str| {
        let wanted = json!({ "name": "new", "call": api(call) });
        trial.refused(trial.wanted(wanted), code);
    };
    for url in [
        "http://api.example.com/",
        "https://api.example.com/?key=1",
        "https://me@api.example.com/",
        "",
    ] {
        refused(json!({ "url": url }), "agents_url");
    }
    for name in ["", "Host", "X Key"] {
        refused(
            json!({ "authorization": { "header": name } }),
            "agents_header",
        );
    }
    refused(
        json!({ "authorization": { "basic": "a:b" } }),
        "agents_header",
    );
    refused(json!({ "accepted": [302] }), "agents_statuses");
    // AC-6, F-1. The window shows these, or can show them, in the open.
    for field in ["UserName", "Title", "URL", "Notes", "Missing"] {
        refused(json!({ "field": field }), "agents_key");
    }
    let dev = json!({ "name": "new", "environment": "dev", "call": api(json!({})) });
    trial.refused(trial.wanted(dev), "agents_fields");
    assert_eq!(trial.state()["actions"].as_array().unwrap().len(), 1);
}

/// AC-5. What the launcher knows, in the words of the journal.
#[test]
fn only_what_is_proven_counts_as_a_refusal() {
    use launcher::{Answer, Declined};
    for (ended, expected) in [
        (Ok(Answer::Accepted(200)), Reply::Accepted),
        (Ok(Answer::Rejected(401)), Reply::Rejected),
        (Ok(Answer::NotSent), Reply::NotSent),
        (Err(Declined::Key), Reply::NotSent),
        (Ok(Answer::Broken), Reply::NoAnswer),
        (Ok(Answer::TimedOut), Reply::NoAnswer),
    ] {
        assert_eq!(reply(&ended), expected, "{ended:?}");
    }
    // The real launcher, with a name that no server has.
    let call: ApiCall = serde_json::from_value(api(json!({
        "url": "https://nobody.invalid/",
    })))
    .unwrap();
    let key = || Secret::from(String::from(MARKER));
    assert_eq!(Launcher.call(&call, key()), Reply::NotSent);
}

/// The section over the files of a former version.
fn over(trial: &Trial, former: &[u8]) -> Value {
    let folder = trial.folder.join("other");
    let access = folder.join("data/access");
    fs::create_dir_all(&access).unwrap();
    let rights = |path: &Path, mode| {
        let mode = std::os::unix::fs::PermissionsExt::from_mode(mode);
        fs::set_permissions(path, mode).unwrap();
    };
    rights(&access, 0o700);
    let file = access.join("access.sqlite");
    fs::write(&file, former).unwrap();
    rights(&file, 0o600);
    let list = json!([{ "name": "Build", "address": "127.0.0.1", "port": 1, "account": "agent",
        "actions": [ADDRESS] }]);
    fs::write(folder.join("data/servers.json"), list.to_string()).unwrap();
    let agents = agents(&trial.desk, &folder, &trial.recorder, &trial.later);
    let mut state = agents.call(json!({ "op": "agents_state" }))["ok"].take();
    assert_eq!(state["broken"], Value::Null, "{state}");
    let journal = json!({ "op": "agents_journal", "project": null });
    state["journal"] = agents.call(journal)["ok"]["events"].take();
    state
}

#[test]
fn the_actions_of_each_former_version_are_there_after_the_update() {
    let trial = Trial::new();
    let with_calls = include_bytes!("../../../../../core/access/tests/calls.sqlite");
    let state = over(&trial, with_calls);
    let actions = state["actions"].as_array().unwrap();
    assert_eq!(actions.len(), 2);
    assert_eq!(actions[0]["program"], "/opt/example/check");
    assert_eq!(actions[1]["call"]["url"], "https://api.example.com/health");
    assert_eq!(state["targets"], json!([]));
    let journal = state["journal"].as_array().unwrap();
    let accepted = |one: &&Value| one["reason"] == "the server accepted the request";
    assert_eq!(journal.iter().filter(accepted).count(), 1);
    fs::remove_dir_all(trial.folder.join("other")).unwrap();

    // Before there were calls.
    let programs = include_bytes!("../../../../../core/access/tests/former.sqlite");
    let state = over(&trial, programs);
    let action = &state["actions"][1];
    assert_eq!(action["address"], ADDRESS);
    assert_eq!(action["program"], "/opt/example/check");
    assert_eq!(action["arguments"], json!(["--quick"]));
    let field = json!({ "name": "Password", "variable": "DEMO_PASSWORD" });
    assert_eq!(action["fields"], json!([field]));
    assert_eq!(state["servers"][0]["actions"], json!([ADDRESS]));
}

/// F-1. An action that this program would not save, in the registry all the same: the
/// flag of a field can also change later. The names of the entry are the key here, so the
/// window does not get them, and nothing is sent.
#[test]
fn a_key_that_the_window_shows_is_neither_shown_as_a_name_nor_sent() {
    const KEY: &str = "synthetic-key-in-a-name";
    let trial = Trial::new();
    let (base, _) = trial.desk.held().unwrap();
    for (number, field) in ["Title", "UserName"].into_iter().enumerate() {
        let number = number as u32 + 1;
        let fields = json!([{ "name": field, "value": KEY }]);
        trial.desk(json!({ "op": "change", "id": trial.entry, "fields": fields }));
        let call = serde_json::from_value(api(json!({ "field": field }))).unwrap();
        let profile = Profile {
            address: ADDRESS.parse().unwrap(),
            base: base.clone(),
            entry: uuid(&trial.entry).unwrap(),
            action: Action::Call { call },
            rule: Rule::Ask,
        };
        let controller = &trial.agents.0.as_ref().unwrap().controller;
        controller.save_profile(&profile).unwrap();
        assert_eq!(trial.ask_for(number, Operation::Call), "pending");
        let state = trial.state();
        assert!(!state.to_string().contains(KEY), "{field}");
        for place in ["waiting", "actions"] {
            let shown = &state[place][0];
            assert_eq!(shown["exposed"], true, "{place} {field}");
            assert_eq!(shown["entry"], Value::Null, "{place} {field}");
        }
        let approve = json!({ "op": "agents_approve", "request": id(number) });
        trial.refused(approve, "agents_key");
        trial.ok(json!({ "op": "agents_deny", "request": id(number) }));
        // The name of the other field is no key any more.
        let fields = json!([{ "name": field, "value": "plain" }]);
        trial.desk(json!({ "op": "change", "id": trial.entry, "fields": fields }));
    }
    assert!(lock(&trial.recorder.1).is_empty());
    // A program gets any field, and its card shows the entry as before.
    trial.save(json!({ "former": ADDRESS }));
    assert_eq!(trial.ask(9), "pending");
    let shown = trial.state()["waiting"][0].clone();
    assert_eq!(
        (&shown["exposed"], &shown["entry"]["title"]),
        (&json!(false), &json!("plain"))
    );
}
