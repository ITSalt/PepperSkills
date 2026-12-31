//! The whole way of an agent: the real command, the socket, the controller.
#![cfg(unix)]
mod support;

use pepper_vault_access::*;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use support::*;

struct Session {
    world: World,
    socket: std::path::PathBuf,
    server: Option<Server>,
    mcp: Child,
    to: ChildStdin,
    from: BufReader<ChildStdout>,
    /// Everything that the agent has ever received.
    seen: String,
}

fn command(socket: &std::path::Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_pepper-vault"));
    command
        .env_clear()
        .env(client::SOCKET, socket)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

impl Session {
    fn new() -> Self {
        let world = World::new();
        let socket = world.directory.0.join("s");
        let listener = UnixListener::bind(&socket).unwrap();
        let server = Server::start(listener, world.controller.clone()).unwrap();
        let mut mcp = command(&socket).arg("mcp").spawn().unwrap();
        let mut session = Self {
            to: mcp.stdin.take().unwrap(),
            from: BufReader::new(mcp.stdout.take().unwrap()),
            world,
            socket,
            server: Some(server),
            mcp,
            seen: String::new(),
        };
        let hello = json!({"protocolVersion": "2025-11-25", "capabilities": {},
            "clientInfo": {"name": "test", "version": "0"}});
        let answer = session.rpc("initialize", &hello);
        assert_eq!(answer["result"]["protocolVersion"], "2025-11-25");
        let ready = json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
        writeln!(session.to, "{ready}").unwrap();
        session
    }

    fn rpc(&mut self, method: &str, params: &Value) -> Value {
        let call = json!({"jsonrpc": "2.0", "id": 7, "method": method, "params": params});
        self.line(&call.to_string())
    }

    fn line(&mut self, line: &str) -> Value {
        writeln!(self.to, "{line}").unwrap();
        let mut answer = String::new();
        self.from.read_line(&mut answer).unwrap();
        self.seen += &answer;
        serde_json::from_str(&answer).unwrap()
    }

    fn cli(&mut self, method: &str, input: &str) -> (Value, i32) {
        let mut child = command(&self.socket)
            .args([method, "--json"])
            .spawn()
            .unwrap();
        // It may refuse a long input before it has read all of it.
        let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
        let output = child.wait_with_output().unwrap();
        assert!(output.stderr.is_empty());
        let text = String::from_utf8(output.stdout).unwrap();
        self.seen += &text;
        let answer = serde_json::from_str(&text).unwrap();
        (answer, output.status.code().unwrap())
    }

    /// Ask both ways and expect one answer.
    fn both(&mut self, method: &str, input: &Value) -> (Value, i32) {
        let (answer, code) = self.cli(method, &input.to_string());
        let params = json!({"name": format!("vault_{method}"), "arguments": input});
        let tool = self.rpc("tools/call", &params);
        assert_eq!(tool["id"], 7);
        let result = &tool["result"];
        assert_eq!(result["structuredContent"], answer);
        let text = result["content"][0]["text"].as_str().unwrap();
        assert_eq!(serde_json::from_str::<Value>(text).unwrap(), answer);
        assert_eq!(result["isError"], code != 0);
        (answer, code)
    }

    fn state(&mut self, method: &str, input: &Value) -> String {
        let (answer, code) = self.both(method, input);
        assert_eq!((code, &answer["version"]), (0, &json!("1")));
        assert_eq!(answer["request_id"], input["request_id"]);
        assert_eq!(answer.as_object().unwrap().len(), 3);
        answer["state"].as_str().unwrap().into()
    }

    fn error(&mut self, method: &str, input: &Value) -> (String, i32) {
        let (answer, code) = self.both(method, input);
        assert_eq!(answer.as_object().unwrap().len(), 2);
        (answer["error"].as_str().unwrap().into(), code)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.mcp.kill();
        let _ = self.mcp.wait();
    }
}

fn ask(number: u32) -> Value {
    json!({"version": "1", "task_id": "WP-APP-01", "attempt_id": ATTEMPT,
        "request_id": id(number), "project": "demo", "environment": "stage",
        "operation": "run.profile", "profile": "smoke"})
}

fn look(number: u32) -> Value {
    json!({"version": "1", "request_id": id(number)})
}

/// Every file of the controller, as it lies on the disk, and what the owner's
/// side prints about itself.
fn everything(session: &Session) -> String {
    let mut all = session.seen.clone();
    for entry in std::fs::read_dir(&session.world.directory.0).unwrap() {
        let path = entry.unwrap().path();
        if path.is_file() {
            let bytes = std::fs::read(path).unwrap();
            all += &String::from_utf8_lossy(&bytes);
        }
    }
    let controller = &session.world.controller;
    all += &format!("{:?}", controller.journal(&Filter::default(), 1000));
    all += &format!("{:?} {:?}", controller.waiting(), controller.profiles());
    all += &format!("{:?}", controller.approve(&id(1)));
    all
}

const INSIDE: &str = "PEPPER_VAULT_TEST_INSIDE";

/// The controller has a process of its own here, so that everything it prints
/// can be searched.
#[test]
fn an_action_goes_through_every_state_and_the_value_stays_inside() {
    if std::env::var_os(INSIDE).is_some() {
        return every_state();
    }
    let name = "an_action_goes_through_every_state_and_the_value_stays_inside";
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture"])
        .env(INSIDE, "1")
        .output()
        .unwrap();
    let printed = |bytes: &[u8]| {
        let text = String::from_utf8_lossy(bytes).into_owned();
        // Not in the message: it would print what must not be printed.
        assert!(!text.contains(MARKER), "a value was printed");
        text
    };
    let (out, err) = (printed(&output.stdout), printed(&output.stderr));
    assert!(output.status.success(), "{out}{err}");
    let known = "the action ended without a known result";
    assert_eq!(err.matches(known).count(), 2, "{err}");
    // Other panics of the application are still reported, before and after.
    assert_eq!(err.matches("an ordinary panic").count(), 2, "{err}");
}

/// On the thread that also runs the action.
fn ordinary_panic() {
    assert!(std::panic::catch_unwind(|| panic!("an ordinary panic")).is_err());
}

fn every_state() {
    let mut session = Session::new();
    let (can, code) = session.both("capabilities", &json!({}));
    let expected = json!({"version": "1", "operations": ["run.profile", "api.call", "deploy.env"], "mode": "bound"});
    assert_eq!((can, code), (expected, 0));

    // The second way repeats the request of the first one.
    assert_eq!(session.state("request", &ask(1)), "pending");
    assert_eq!(session.state("status", &look(1)), "pending");
    assert_eq!(session.world.controller.waiting().unwrap().len(), 1);
    let grant = session.world.controller.approve(&id(1)).unwrap();
    assert_eq!(session.state("status", &look(1)), "approved");

    session.world.around.open_gate(false);
    let controller = session.world.controller.clone();
    let action = std::thread::spawn(move || controller.run(grant));
    while session.world.around.runs() == 0 {
        std::thread::yield_now();
    }
    assert_eq!(session.state("status", &look(1)), "executing");
    // It has begun, so this stops nothing.
    assert_eq!(session.state("cancel", &look(1)), "executing");
    session.world.around.open_gate(true);
    assert_eq!(action.join().unwrap(), Ok(State::Succeeded));
    assert_eq!(session.state("status", &look(1)), "succeeded");
    assert_eq!(session.state("request", &ask(1)), "succeeded");
    assert_eq!(session.world.around.runs(), 1);

    // A failed, an unknown and a cancelled one, for the search below.
    *session.world.around.outcome.lock().unwrap() = Outcome::Failed;
    assert_eq!(session.state("request", &ask(2)), "pending");
    let grant = session.world.controller.approve(&id(2)).unwrap();
    session.world.controller.run(grant).unwrap();
    assert_eq!(session.state("status", &look(2)), "failed");
    assert_eq!(session.state("request", &ask(3)), "pending");
    assert_eq!(session.state("cancel", &look(3)), "revoked");
    ordinary_panic();
    *session.world.around.on_run.lock().unwrap() = Some(|| {
        // A thread of the executor, then the executor itself.
        let thread = std::thread::spawn(|| quietly(|| panic!("{MARKER}")));
        assert!(thread.join().unwrap().is_none());
        panic!("{MARKER}")
    });
    assert_eq!(session.state("request", &ask(4)), "pending");
    let grant = session.world.controller.approve(&id(4)).unwrap();
    session.world.controller.run(grant).unwrap();
    assert_eq!(session.state("status", &look(4)), "unknown");
    ordinary_panic();
    assert_eq!(session.error("request", &ask(5)), ("BUSY".into(), 4));

    // The program did get the value, and nobody else did.
    let received = session.world.around.received.lock().unwrap().clone();
    assert_eq!(received, [MARKER.as_bytes(); 3]);
    let all = everything(&session);
    assert!(all.contains("DEMO_PASSWORD") && all.contains("succeeded"));
    assert!(!all.contains(MARKER));
}

#[test]
fn what_belongs_to_others_looks_like_nothing() {
    let mut session = Session::new();
    let foreign = profile("vault://hidden-project/stage/smoke");
    session.world.controller.save_profile(&foreign).unwrap();
    assert_eq!(session.state("request", &ask(1)), "pending");

    let nothing = ("NOT_FOUND".to_owned(), 3);
    let mut hidden = ask(2);
    hidden["project"] = "hidden-project".into();
    assert_eq!(session.error("request", &hidden), nothing);
    let mut missing = ask(2);
    missing["project"] = "no-such-project".into();
    assert_eq!(session.error("request", &missing), nothing);
    let mut allowed = ask(2);
    allowed["profile"] = "missing".into();
    assert_eq!(session.error("request", &allowed), nothing);
    assert_eq!(session.error("status", &look(9)), nothing);

    // Another attempt of the same account, and another account.
    for change in [
        (|caller| caller.attempt = OTHER_ATTEMPT.into()) as fn(&mut Caller),
        |caller| caller.account = "other".into(),
    ] {
        let mut other = caller();
        change(&mut other);
        let mut repeated = ask(1);
        repeated["attempt_id"] = other.attempt.clone().into();
        *session.world.around.caller.lock().unwrap() = Some(other);
        for method in ["status", "cancel"] {
            assert_eq!(session.error(method, &look(1)), nothing);
        }
        assert_eq!(session.error("request", &repeated), nothing);
    }
    *session.world.around.caller.lock().unwrap() = Some(caller());
    assert_eq!(session.state("status", &look(1)), "pending");

    let tools = session.rpc("tools/list", &json!({}));
    let names: Vec<_> = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    let expected = [
        "vault_capabilities",
        "vault_request",
        "vault_status",
        "vault_cancel",
    ];
    assert_eq!(names, expected);
    session.both("capabilities", &json!({}));
    assert!(!session.seen.contains("hidden-project") && !session.seen.contains("smoke"));

    *session.world.around.caller.lock().unwrap() = None;
    let refused = ("FORBIDDEN".to_owned(), 3);
    assert_eq!(session.error("capabilities", &json!({})), refused);
}

#[test]
fn bad_input_is_refused_both_ways() {
    let mut session = Session::new();
    let invalid = ("INVALID".to_owned(), 2);
    let mut more = ask(1);
    more["secret"] = "x".into();
    assert_eq!(session.error("request", &more), invalid);
    // As text, since a value cannot hold one name twice.
    let twice = ask(1).to_string().replacen('{', r#"{"version":"1","#, 1);
    assert_eq!(session.cli("request", &twice).1, 2);
    let call = r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"vault_request","arguments":"#;
    let tool = session.line(&format!("{call}{twice}}}}}"));
    assert_eq!(tool["result"]["structuredContent"]["error"], "INVALID");
    let long = format!("{{{}}}", " ".repeat(wire::LIMIT));
    assert_eq!(session.cli("capabilities", &long).1, 2);
    let long = session.line(&format!("{call}{}}}}}", " ".repeat(5 * wire::LIMIT)));
    assert_eq!(long["error"]["code"], -32600);

    // The session goes on after each of them.
    assert_eq!(session.line("{")["error"]["code"], -32700);
    assert_eq!(session.line("[]")["error"]["code"], -32600);
    assert_eq!(
        session.rpc("vault/read", &json!({}))["error"]["code"],
        -32601
    );
    let unknown = session.rpc("tools/call", &json!({"name": "vault_approve"}));
    assert_eq!(unknown["error"]["code"], -32602);
    assert_eq!(session.rpc("ping", &json!({}))["result"], json!({}));
}

#[test]
fn the_server_trusts_no_client_and_ends() {
    let mut session = Session::new();
    let send = |bytes: &[u8]| {
        let mut stream = UnixStream::connect(&session.socket).unwrap();
        stream.write_all(bytes).unwrap();
        stream.shutdown(std::net::Shutdown::Write).unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).unwrap();
        serde_json::from_str::<Value>(&answer).unwrap()
    };
    let invalid = json!({"version": "1", "error": "INVALID"});
    for bytes in [
        "",
        "capabilities",
        "approve\n{}",
        "capabilities\n[]",
        "status\n{}",
    ] {
        assert_eq!(send(bytes.as_bytes()), invalid, "{bytes}");
    }
    assert_eq!(send(b"capabilities\n{}")["mode"], "bound");
    // Somebody who says nothing does not hold the others.
    let silent = UnixStream::connect(&session.socket).unwrap();
    assert_eq!(send(b"capabilities\n{}")["mode"], "bound");
    drop(silent);

    session.world.controller.stop_all().unwrap();
    let (answer, _) = session.both("capabilities", &json!({}));
    let disabled = json!({"version": "1", "operations": [], "mode": "disabled"});
    assert_eq!(answer, disabled);
    session.server = None;
    let gone = ("UNAVAILABLE".to_owned(), 4);
    assert_eq!(session.error("capabilities", &json!({})), gone);
}
