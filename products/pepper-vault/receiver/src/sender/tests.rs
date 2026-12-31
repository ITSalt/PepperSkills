//! The real SSH client and the real sshd, on macOS too. A script in place of
//! the receiver writes down what it gets and gives the answers of the test. The
//! real receiver is on the other side in `tests/installed.rs`.
use super::*;
use std::collections::BTreeMap;
use std::fs;
use std::net::{TcpListener, TcpStream};
use std::os::fd::OwnedFd;
use std::os::unix::process::CommandExt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

const MARKER: &str = "PV_SYNTHETIC_4711";
const EPOCH: &str = "0123456789abcdef0123456789abcdef";
const APPLIED: &str = r#"{"outcome":"Applied","revision":8}"#;

/// The sshd of macOS gives each session an audit session, which takes root.
const RIGHTS: &[&str] = match cfg!(target_os = "macos") {
    true => &["sudo", "-n"],
    false => &["env"],
};

const SCRIPT: &str = r#"set -- $SSH_ORIGINAL_COMMAND
echo "$1 $2" >> calls
[ ! -f refuse ] || exit 3
[ "$1" != apply ] || echo ready
cat > "got-$1"
id=$(sed 's/.*"request_id":"\([^"]*\)".*/\1/' "got-$1")
sed "s/REQUEST/$id/" "answer-$1"
"#;

struct Server {
    directory: PathBuf,
    closed: Arc<AtomicBool>,
    sender: Sender,
}

fn run(program: &str, arguments: &[&str]) -> String {
    let output = Command::new(program).args(arguments).output().unwrap();
    assert!(output.status.success(), "{program}: {output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

impl Server {
    fn new() -> Self {
        let id = frame::new_request().unwrap();
        let directory = std::env::temp_dir().join(format!("sender-{id}"));
        // SSH reads its options word by word and replaces what follows a `%`.
        let own = directory.join("of the owner %h");
        fs::create_dir_all(own.join("app")).unwrap();
        let path = |name: &str| directory.join(name).to_str().unwrap().to_owned();
        for key in ["host", "of the owner %h/key", "other"] {
            let arguments = ["-q", "-t", "ed25519", "-N", "", "-C", "", "-f"];
            run("ssh-keygen", &[&arguments[..], &[&path(key)]].concat());
        }
        let public = |key: &str| {
            let text = fs::read_to_string(path(&format!("{key}.pub"))).unwrap();
            crate::target::key(&text).unwrap()
        };
        fs::write(path("script"), format!("cd {}\n{SCRIPT}", path(""))).unwrap();
        let key = public("of the owner %h/key");
        let line = format!("restrict,command=\"sh {}\" {key}\n", path("script"));
        fs::write(path("authorized"), line).unwrap();
        let settings = format!(
            "HostKey {}\nAuthorizedKeysFile {}\nStrictModes no\nUsePAM no\nPidFile none\n\
             PasswordAuthentication no\nKbdInteractiveAuthentication no\n",
            path("host"),
            path("authorized")
        );
        fs::write(path("sshd.conf"), settings).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let sender = Sender {
            target: Target {
                target_id: "app".into(),
                account: run("id", &["-un"]),
                service: "demo".into(),
                path: "/srv/demo/app.env".into(),
                host_key: public("host"),
            },
            address: "127.0.0.1".into(),
            port: Some(listener.local_addr().unwrap().port()),
            key: own.join("key"),
            directory: own.join("app"),
        };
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
        let server = Self {
            directory,
            closed,
            sender,
        };
        let plan = json!({
            "counts": {"added": 1, "overwritten": 1, "removed": 1},
            "names": {"added": ["TOKEN"], "overwritten": ["KEEP"], "removed": ["OLD"]},
            "ticket": {"target_id": "app", "request_id": "REQUEST", "generation": format!("{EPOCH}-1")},
            "expected_revision": 7
        });
        server.answer("plan", &plan.to_string());
        server.answer("ack", r#""acknowledged""#);
        server
    }

    fn answer(&self, operation: &str, answer: &str) {
        fs::write(self.directory.join(format!("answer-{operation}")), answer).unwrap();
    }

    fn got(&self, operation: &str) -> String {
        fs::read_to_string(self.directory.join(format!("got-{operation}"))).unwrap()
    }

    fn calls(&self) -> Vec<String> {
        let calls = fs::read_to_string(self.directory.join("calls")).unwrap_or_default();
        let _ = fs::remove_file(self.directory.join("calls"));
        let digest = format!(" {}", self.sender.target.digest());
        let own = |line: &str| line.strip_suffix(&digest).unwrap().to_owned();
        calls.lines().map(own).collect()
    }

    fn plan(&self) -> Plan {
        self.sender.plan(&["TOKEN", "KEEP"]).unwrap()
    }

    /// As if the delivery had been made earlier.
    fn age(&self, seconds: u64) {
        let journal = self.sender.memory().unwrap();
        let mut last = self.sender.last(&journal).unwrap().unwrap();
        last.since -= seconds;
        journal.commit(&last, "aged").unwrap();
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
        // What sshd does as root to its own group must not reach the test.
        .process_group(0)
        .spawn()
        .unwrap();
    thread::spawn(move || child.wait());
}

impl Drop for Server {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(("127.0.0.1", self.sender.port.unwrap()));
        let _ = fs::remove_dir_all(&self.directory);
    }
}

fn values() -> Values {
    let values = [("TOKEN", MARKER), ("KEEP", "same")];
    BTreeMap::from(values.map(|(name, value)| (name.into(), value.into())))
}

#[test]
fn a_delivery_goes_out_once_and_its_end_is_confirmed_after_it_is_written_down() {
    let server = Server::new();
    let plan = server.plan();
    assert_eq!(plan.names.removed, ["OLD"]);
    assert!(!server.got("plan").contains(MARKER));
    server.answer("apply", APPLIED);
    let report = server.sender.deliver(&plan, &values());
    assert_eq!((report.end, report.reason), (End::Applied, None));
    assert_eq!(server.calls(), ["plan", "apply", "ack"]);

    let sent: Value = serde_json::from_str(&server.got("apply")).unwrap();
    assert_eq!(sent["values"], json!(values()));
    assert_eq!(sent["expected_revision"], 7);
    assert_eq!(server.got("ack"), json!(plan.ticket).to_string());
    assert_eq!(server.sender.check(), None);
    assert!(server.calls().is_empty());
    for entry in fs::read_dir(&server.sender.directory).unwrap() {
        let text = fs::read_to_string(entry.unwrap().path()).unwrap();
        assert!(!text.contains(MARKER));
    }
}

#[test]
fn nothing_leaves_for_a_server_that_is_not_the_one_of_the_target() {
    let server = Server::new();
    let plan = server.plan();
    server.calls();
    let not = |sender: &Sender, reason: Reason| {
        let expected = report(End::NotSent, reason);
        assert_eq!(sender.deliver(&plan, &values()), expected);
        // It is known that nothing was sent, so nothing is left to find out.
        assert_eq!(sender.check(), None);
    };
    let path = |name: &str| server.directory.join(name);
    let mut other = server.sender.clone();
    let host_key = fs::read_to_string(path("other.pub")).unwrap();
    other.target.host_key = crate::target::key(&host_key).unwrap();
    not(&other, Reason::HostKey);

    let with_key = |name: &str| Sender {
        key: path(name),
        ..server.sender.clone()
    };
    not(&with_key("other"), Reason::Refused);
    not(&with_key("missing"), Reason::NoKey);
    let nobody = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = nobody.local_addr().unwrap().port();
    drop(nobody);
    let elsewhere = |address: &str, port| Sender {
        address: address.into(),
        port: Some(port),
        ..server.sender.clone()
    };
    not(&elsewhere("127.0.0.1", port), Reason::Unreachable);
    not(&elsewhere("-oProxyCommand=true", port), Reason::Invalid);
    assert!(server.calls().is_empty());

    fs::write(path("refuse"), "").unwrap();
    not(&server.sender, Reason::OtherTarget);
    assert_eq!(server.calls(), ["apply"]);
    assert!(!path("got-apply").exists());
}

#[test]
fn values_are_checked_before_anything_is_started() {
    let server = Server::new();
    let plan = server.plan();
    server.calls();
    let mut bad = values();
    bad.insert("TOKEN".into(), "two words".into());
    let report_of = |values: &Values| server.sender.deliver(&plan, values);
    let value = Reason::Value("TOKEN".into());
    assert_eq!(report_of(&bad), report(End::NotSent, value));
    bad.remove("TOKEN");
    assert_eq!(report_of(&bad), report(End::NotSent, Reason::Names));
    for names in [&["token"][..], &["A", "A"], &["A B"]] {
        assert_eq!(server.sender.plan(names), Err(Reason::Names));
    }
    assert!(server.calls().is_empty());
}

#[test]
fn a_refusal_of_the_server_says_that_the_file_is_as_it_was() {
    let server = Server::new();
    for (answer, reason, acknowledged) in [
        (
            r#"{"outcome":"Rejected","revision":7}"#,
            Reason::Changed,
            true,
        ),
        (r#"{"error":"Busy"}"#, Reason::Busy, false),
        (r#"{"error":"Conflict"}"#, Reason::Stale, false),
        (r#"{"error":"Unavailable"}"#, Reason::Receiver, false),
        (
            r#"{"invalid_field":"KEEP"}"#,
            Reason::Value("KEEP".into()),
            false,
        ),
    ] {
        let plan = server.plan();
        server.calls();
        server.answer("apply", answer);
        let end = server.sender.deliver(&plan, &values());
        assert_eq!(end, report(End::Rejected, reason));
        assert_eq!(server.calls().len(), 1 + usize::from(acknowledged));
        assert_eq!(server.sender.check(), None);
    }
}

#[test]
fn a_lost_answer_is_unknown_until_the_server_tells_and_nothing_is_sent_twice() {
    let server = Server::new();
    let lose = |after: &str, expected: Reason| {
        let plan = server.plan();
        server.answer("apply", after);
        let end = server.sender.deliver(&plan, &values());
        assert_eq!(end, report(End::Unknown, expected));
        // Neither a new plan nor the same one can hide it.
        assert_eq!(server.sender.plan(&["TOKEN"]), Err(Reason::Unsettled));
        let again = server.sender.deliver(&plan, &values());
        assert_eq!(again, report(End::NotSent, Reason::Unsettled));
        server.calls();
    };
    let check = |answer: &str| {
        server.answer("receipt", answer);
        let end = server.sender.check();
        (end, server.calls())
    };

    lose("", Reason::Lost);
    let missing = r#"{"error":"NotFound"}"#;
    let early = Some(report(End::Unknown, Reason::NoTraceYet));
    assert_eq!(check(missing), (early, vec!["receipt".into()]));
    let applied = Report {
        end: End::Applied,
        reason: None,
    };
    let both = vec!["receipt".to_owned(), "ack".into()];
    assert_eq!(check(APPLIED), (Some(applied.clone()), both.clone()));

    lose(r#"{"outcome":"App"#, Reason::Lost);
    server.age(PLAN_ENDS);
    let late = Some(report(End::NotSent, Reason::NoTrace));
    assert_eq!(check(missing), (late, vec!["receipt".into()]));

    lose(r#"{"error":"Unknown"}"#, Reason::Interrupted);
    server.age(PLAN_ENDS);
    let interrupted = Some(report(End::Unknown, Reason::Interrupted));
    let (end, _) = check(r#"{"error":"Unknown"}"#);
    assert_eq!(end, interrupted);
    let closed = Some(report(End::Unknown, Reason::Closed));
    let (end, calls) = check(r#"{"outcome":"OwnerClosedUnknown","revision":9}"#);
    assert_eq!((end, calls), (closed, both));

    // The end is known, but the server did not get the word. The next plan
    // brings it, and so does a check.
    server.answer("ack", r#"{"error":"Unavailable"}"#);
    server.answer("apply", APPLIED);
    let plan = server.plan();
    assert_eq!(server.sender.deliver(&plan, &values()), applied);
    assert_eq!(server.sender.plan(&["TOKEN"]), Err(Reason::Receiver));
    assert_eq!(server.sender.check(), Some(applied));
    server.answer("ack", r#""acknowledged""#);
    server.calls();
    server.plan();
    assert_eq!(server.calls(), ["ack", "plan"]);
    assert_eq!(server.sender.check(), None);
}
