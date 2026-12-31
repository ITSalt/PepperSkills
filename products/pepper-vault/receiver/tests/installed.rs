//! The receiver as an owner installs it: a disposable machine with systemd,
//! sudo and the sshd of the system. `ci/installed` starts these tests on GitHub
//! and nowhere else, one after the other.
#![cfg(target_os = "linux")]
use pepper_vault_receiver::sender::{End, Planned, Reason, Report, Sender};
use pepper_vault_receiver::{Values, target::Target};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant, SystemTime};

const MARKER: &str = "PV_SYNTHETIC_90210";
const PROGRAM: &str = "/usr/local/bin/pepper-vault-receiver";
const FAULTS: &str = "/run/pepper-vault-faults";
const ROOT: &str = "/srv/pv-test";
const BEFORE: &str = "KEEP=same\nOLD=first\n";
/// Everything that any command has printed.
static PRINTED: Mutex<Vec<u8>> = Mutex::new(Vec::new());

fn feed(command: &mut Command, input: &str) -> Output {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
    let output = child.wait_with_output().unwrap();
    let mut printed = PRINTED.lock().unwrap();
    printed.extend(&output.stdout);
    printed.extend(&output.stderr);
    output
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn sudo(words: &[&str]) -> Command {
    let mut command = Command::new("sudo");
    command.arg("-n").args(words);
    command
}

fn root(words: &[&str]) -> String {
    let output = feed(&mut sudo(words), "");
    assert!(output.status.success(), "{words:?}: {output:?}");
    text(&output.stdout)
}

fn fails(words: &[&str]) {
    let output = feed(&mut sudo(words), "");
    assert!(!output.status.success(), "{words:?}");
    assert!(output.stdout.is_empty(), "{words:?}");
}

/// The owner at the console. Returns whether it worked, and the text.
fn console(program: &str, words: &[&str], answer: &str) -> (bool, String) {
    let output = feed(sudo(&[program]).args(words), answer);
    let told = text(&output.stdout) + &text(&output.stderr);
    println!("$ {}\n{told}", words.join(" "));
    (output.status.success(), told)
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed().as_secs() < 30, "waited in vain: {what}");
        thread::sleep(Duration::from_millis(20));
    }
}

fn values(token: &str) -> Values {
    let values = [("KEEP", "same"), ("TOKEN", token)];
    Values::from(values.map(|(name, value)| (name.into(), value.into())))
}

fn after(token: &str) -> String {
    format!("KEEP=same\nTOKEN={token}\n")
}

/// What a report says, without the number of the delivery.
type Said = (End, Option<Reason>);

fn said(report: Report) -> Said {
    (report.end, report.reason)
}

fn applied() -> Said {
    (End::Applied, None)
}

fn ended(end: End, reason: Reason) -> Said {
    (end, Some(reason))
}

/// A service with a file, and the key of an owner for it.
struct Demo {
    name: &'static str,
    user: String,
    file: String,
    own: PathBuf,
}

impl Demo {
    fn new(name: &'static str) -> Self {
        let actions = std::env::var("GITHUB_ACTIONS").as_deref() == Ok("true");
        let hosted = std::env::var("RUNNER_ENVIRONMENT").as_deref() == Ok("github-hosted");
        assert!(actions && hosted, "only for a disposable machine on GitHub");
        let demo = Self {
            name,
            user: format!("pvtest-{name}"),
            file: format!("{ROOT}/{name}/app.env"),
            own: std::env::temp_dir().join(format!("owner-{name}")),
        };
        let folder = format!("{ROOT}/{name}");
        root(&[
            "useradd",
            "--system",
            "--shell",
            "/usr/sbin/nologin",
            &demo.user,
        ]);
        root(&["install", "-d", ROOT]);
        root(&["install", "-d", "-o", &demo.user, "-m", "755", &folder]);
        root(&[
            "install",
            "-o",
            &demo.user,
            "-m",
            "600",
            "/dev/null",
            &demo.file,
        ]);
        demo.write(BEFORE);
        fs::create_dir(&demo.own).unwrap();
        let key = demo.own.join("key");
        let mut keygen = Command::new("ssh-keygen");
        let keygen = keygen.args([
            "-q",
            "-t",
            "ed25519",
            "-N",
            "",
            "-C",
            "me@example.com",
            "-f",
        ]);
        assert!(keygen.arg(key).status().unwrap().success());
        demo
    }

    /// As the owner does it with an editor.
    fn write(&self, text: &str) {
        // `tee` repeats the file, and the receiver has not said that.
        let mut tee = sudo(&["tee", &self.file]);
        let mut tee = tee
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        tee.stdin
            .take()
            .unwrap()
            .write_all(text.as_bytes())
            .unwrap();
        assert!(tee.wait().unwrap().success());
    }

    fn read(&self) -> String {
        let output = sudo(&["cat", &self.file]).output().unwrap();
        assert!(output.status.success());
        text(&output.stdout)
    }

    /// Changes with every replacement of the file.
    fn inode(&self) -> String {
        root(&["stat", "-c", "%i %U %a", &self.file])
    }

    fn slots(&self) -> Vec<String> {
        let folder = Path::new(&self.file).parent().unwrap();
        let entries = fs::read_dir(folder).unwrap();
        let names = entries.map(|entry| entry.unwrap().file_name().into_string().unwrap());
        names.filter(|name| name != "app.env").collect()
    }

    fn add(&self, program: &str, answer: &str) -> (bool, String) {
        let key = fs::read_to_string(self.own.join("key.pub")).unwrap();
        let words = [
            "add", self.name, "--user", &self.user, "--file", &self.file, "--key",
        ];
        console(program, &[&words[..], &[key.trim()]].concat(), answer)
    }

    fn sender(&self, line: &str) -> Sender {
        let directory = self.own.join("sender");
        fs::create_dir_all(&directory).unwrap();
        Sender {
            target: Target::parse(line).unwrap(),
            address: "127.0.0.1".into(),
            port: None,
            key: self.own.join("key"),
            directory,
        }
    }

    fn installed(&self, program: &str) -> Sender {
        let (done, told) = self.add(program, "yes\n");
        assert!(done, "{told}");
        self.sender(told.lines().last().unwrap())
    }

    fn remove(&self) {
        let (done, told) = console(PROGRAM, &["remove", self.name], "yes\n");
        assert!(done && !told.contains("NOTE"), "{told}");
    }
}

fn given(name: &str) -> String {
    std::env::var(name).unwrap()
}

fn plan(sender: &Sender) -> Planned {
    sender.plan(&["TOKEN", "KEEP"]).unwrap()
}

fn deliver(sender: &Sender, token: &str) -> Said {
    said(sender.deliver(&plan(sender), &values(token)))
}

fn check(sender: &Sender) -> Said {
    said(sender.check().unwrap().unwrap())
}

/// Whatever there is of the receiver on this machine.
fn traces(name: &str) -> Vec<String> {
    let mut found = Vec::new();
    for path in [
        PROGRAM.to_owned(),
        "/etc/pepper-vault-receiver".into(),
        "/var/lib/pepper-vault-receiver".into(),
        format!("/etc/pepper-vault-receiver/{name}.json"),
        format!("/var/lib/pepper-vault-receiver/{name}"),
        format!("/etc/sudoers.d/pepper-vault-receiver-{name}"),
        format!("/etc/systemd/system/pepper-vault-receiver-{name}.service"),
        format!("/etc/systemd/system/pepper-vault-receiver-{name}.timer"),
        format!("/var/lib/systemd/timers/stamp-pepper-vault-receiver-{name}.timer"),
    ] {
        if sudo(&["test", "-e", &path]).status().unwrap().success() {
            found.push(path);
        }
    }
    let units = root(&["systemctl", "list-units", "--all", "--plain", "--no-legend"]);
    let unit = format!("pepper-vault-receiver-{name}.");
    found.extend(
        units
            .lines()
            .filter(|line| line.contains(&unit))
            .map(String::from),
    );
    for base in ["passwd", "group"] {
        let account = format!("pv-{name}");
        let known = Command::new("getent")
            .args([base, &account])
            .output()
            .unwrap();
        if known.status.success() {
            found.push(format!("{base} {account}"));
        }
    }
    found
}

/// Use the key for something else than a delivery.
fn probe(sender: &Sender, options: &[&str], request: &[&str], input: &str) -> Output {
    let known = sender.directory.join("known_hosts");
    let mut ssh = Command::new("ssh");
    ssh.args([
        "-F",
        "/dev/null",
        "-o",
        "BatchMode=yes",
        "-o",
        "IdentitiesOnly=yes",
    ])
    .args(["-o", "HostKeyAlias=pepper-vault-target", "-o"])
    .arg(format!("UserKnownHostsFile={}", known.display()))
    .arg("-i")
    .arg(&sender.key)
    .args(["-l", &sender.target.account])
    .args(options)
    .arg("127.0.0.1")
    .args(request);
    feed(&mut ssh, input)
}

fn digest(sender: &Sender) -> String {
    let mut sum = Command::new("sha256sum");
    let output = feed(&mut sum, &sender.target.line());
    text(&output.stdout)[..64].into()
}

fn a_key_can_only_deliver_to_its_own_target(sender: &Sender, other: &Sender) {
    let call = r#"{"target_id":"TARGET","request_id":"00000000-0000-4000-8000-000000000001","names":["A"]}"#;
    let own = format!("plan {}", digest(sender));
    // The control: the same way lets a proper call through.
    let output = probe(sender, &[], &[&own], &call.replace("TARGET", "app"));
    assert!(text(&output.stdout).contains("ticket"), "{output:?}");

    for request in [&[][..], &["id"], &["sh -c id"], &["plan"], &["maintain x"]] {
        let output = probe(sender, &["-T"], request, "id\n");
        assert_eq!(output.status.code(), Some(1), "{request:?} {output:?}");
        assert!(output.stdout.is_empty());
    }
    let output = probe(sender, &["-s"], &["sftp"], "");
    assert!(!output.status.success() && output.stdout.is_empty());
    let output = probe(sender, &["-tt"], &[&own], "");
    assert!(text(&output.stderr).contains("PTY allocation request failed"));
    let output = probe(sender, &["-W", "127.0.0.1:22"], &[], "");
    assert!(text(&output.stderr).contains("administratively prohibited"));
    let options = [
        "-N",
        "-o",
        "ExitOnForwardFailure=yes",
        "-R",
        "0:127.0.0.1:22",
    ];
    let output = probe(sender, &options, &[], "");
    assert!(text(&output.stderr).contains("remote port forwarding failed"));

    // The target of somebody else, by its line and by its name.
    let foreign = format!("plan {}", digest(other));
    let output = probe(sender, &[], &[&foreign], &call.replace("TARGET", "other"));
    assert_eq!(output.status.code(), Some(3));
    assert!(output.stdout.is_empty());
    let output = probe(sender, &[], &[&own], &call.replace("TARGET", "other"));
    assert_eq!(text(&output.stdout), r#"{"error":"NotFound"}"#);
}

fn only_the_service_can_read(demo: &Demo) {
    let (user, file) = (&*demo.user, &*demo.file);
    let previous = format!("{ROOT}/{}/{}", demo.name, demo.slots()[0]);
    let state = format!(
        "/var/lib/pepper-vault-receiver/{}/state/journal/journal",
        demo.name
    );
    let account = format!("pv-{}", demo.name);
    for path in [file, &previous, &state] {
        root(&["-u", user, "test", "-r", path]);
        for stranger in ["nobody", "pvtest-agent", &account] {
            fails(&["-u", stranger, "cat", path]);
        }
    }
    // The rule is for four commands, and for this account only.
    let inner = ["sudo", "-n", "-u", user, "--"];
    let worker = [PROGRAM, "worker", demo.name];
    for (who, command) in [
        (&*account, &["cat", file][..]),
        (&account, &[PROGRAM, "worker", "other", "plan"]),
        (&account, &[PROGRAM, "service", demo.name, "accept"]),
        (&account, &worker),
        ("pvtest-agent", &[&worker[..], &["plan"]].concat()),
    ] {
        fails(&[&["-u", who], &inner[..], command].concat());
    }
    let call = format!("deliver {}", demo.name);
    fails(&["-u", "pvtest-agent", PROGRAM, "-c", &call]);
}

fn nothing_has_told_a_value(since: SystemTime) {
    let since = since
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let journal = root(&["journalctl", "--no-pager", "--since", &format!("@{since}")]);
    // The controls: the search is where the receiver leaves its traces.
    assert!(journal.contains("pv-app") && journal.contains(PROGRAM));
    let printed = text(&PRINTED.lock().unwrap());
    assert!(printed.contains("TOKEN"));
    assert!(!journal.contains(MARKER) && !printed.contains(MARKER));
    let pattern = std::env::temp_dir().join("marker");
    fs::write(&pattern, MARKER).unwrap();
    let pattern = pattern.to_str().unwrap();
    let search = |place: &str| {
        let words = ["grep", "-rlaF", "-f", pattern, place];
        text(&sudo(&words).output().unwrap().stdout)
    };
    assert!(search(ROOT).contains("app.env"));
    for place in ["/var/log", "/var/lib/pepper-vault-receiver", "/etc"] {
        assert_eq!(search(place), "");
    }
}

#[test]
#[ignore = "changes the machine: ci/installed"]
fn an_owner_installs_delivers_restores_and_removes() {
    let (since, program) = (SystemTime::now(), given("RECEIVER_PROGRAM"));
    let (demo, second) = (Demo::new("app"), Demo::new("other"));
    root(&["useradd", "--system", "pvtest-agent"]);

    // A file that the format does not allow, and an owner who says no.
    let odd = format!("KEEP=same\n# note\nQUOTED=\"{MARKER}\"\n{MARKER}\n");
    demo.write(&odd);
    let (done, told) = demo.add(&program, "yes\n");
    assert!(!done && told.contains("line 2: a comment"), "{told}");
    assert!(
        told.contains("line 3, QUOTED: ") && told.contains("line 4: "),
        "{told}"
    );
    assert_eq!(demo.read(), odd);
    demo.write(BEFORE);
    let (done, told) = demo.add(&program, "no\n");
    assert!(!done && told.contains("KEEP, OLD"), "{told}");
    assert_eq!(traces("app"), [""; 0]);

    let sender = demo.installed(&program);
    let other = second.installed(&program);
    assert_eq!((demo.read(), second.read()), (BEFORE.into(), BEFORE.into()));
    let (done, told) = demo.add(PROGRAM, "yes\n");
    assert!(!done && told.contains("remove app first"), "{told}");

    let first = plan(&sender);
    assert_eq!(first.names().added, ["TOKEN"]);
    assert_eq!(first.names().overwritten, ["KEEP"]);
    assert_eq!(first.names().removed, ["OLD"]);
    let token = format!("{MARKER}_1");
    assert_eq!(said(sender.deliver(&first, &values(&token))), applied());
    assert_eq!(demo.read(), after(&token));

    // The service of the owner, with its own account, reads the new values.
    let unit = format!(
        "[Service]\nType=oneshot\nUser={}\nEnvironmentFile={}\nExecStart=/usr/bin/env\n\
         StandardOutput=truncate:{ROOT}/seen\n",
        demo.user, demo.file
    );
    let path = "/etc/systemd/system/pv-test.service";
    assert!(feed(&mut sudo(&["tee", path]), &unit).status.success());
    root(&["systemctl", "daemon-reload"]);
    root(&["systemctl", "start", "pv-test.service"]);
    let seen = fs::read_to_string(format!("{ROOT}/seen")).unwrap();
    assert!(seen.contains(&format!("TOKEN={token}\n")) && !seen.contains("OLD="));

    a_key_can_only_deliver_to_its_own_target(&sender, &other);
    only_the_service_can_read(&demo);

    // Two computers with this key at once: one delivery wins as a whole.
    let mut twin = sender.clone();
    twin.directory = demo.own.join("twin");
    fs::create_dir(&twin.directory).unwrap();
    let both = [
        (&sender, format!("{MARKER}_a")),
        (&twin, format!("{MARKER}_b")),
    ];
    let plans = [plan(&sender), plan(&twin)];
    let ends = thread::scope(|scope| {
        let run = |i: usize| {
            let (sender, token) = &both[i];
            let plan = &plans[i];
            scope.spawn(move || sender.deliver(plan, &values(token)).end)
        };
        [run(0), run(1)].map(|thread| thread.join().unwrap())
    });
    let winner = ends.iter().position(|end| *end == End::Applied).unwrap();
    assert_eq!(ends[1 - winner], End::Rejected);
    assert_eq!(demo.read(), after(&both[winner].1));

    // A change by hand stays until the owner accepts it.
    let by_hand = format!("BY_HAND={MARKER}\n");
    demo.write(&by_hand);
    let changed = ended(End::Rejected, Reason::Changed);
    assert_eq!(deliver(&sender, "lost"), changed);
    let bad = format!("{by_hand}bad line {MARKER}\n");
    demo.write(&bad);
    let (done, told) = console(PROGRAM, &["accept", "app"], "yes\n");
    assert!(!done && told.contains("line 2: "), "{told}");
    assert_eq!(demo.read(), bad);
    demo.write(&by_hand);
    let (done, told) = console(PROGRAM, &["accept", "app"], "");
    assert!(!done && told.contains("nothing was accepted"), "{told}");
    assert_eq!(deliver(&sender, "lost"), changed);
    let (done, told) = console(PROGRAM, &["accept", "app"], "yes\n");
    assert!(done && told.contains("BY_HAND"), "{told}");
    assert_eq!(demo.read(), by_hand);
    let token = format!("{MARKER}_2");
    assert_eq!(deliver(&sender, &token), applied());

    // Back to the version before, and forward again by the same command.
    let (_, told) = console(PROGRAM, &["list"], "");
    assert!(told.contains("can be restored for 24 h"), "{told}");
    assert!(!console(PROGRAM, &["restore", "app"], "no\n").0);
    assert_eq!(demo.read(), after(&token));
    let (done, told) = console(PROGRAM, &["restore", "app"], "yes\n");
    assert!(done && told.contains("BY_HAND"), "{told}");
    assert_eq!(demo.read(), by_hand);
    assert_eq!(demo.slots().len(), 1);

    // The timer runs the job as the service. A day later the version is gone.
    root(&["systemctl", "is-active", "pepper-vault-receiver-app.timer"]);
    root(&["systemctl", "is-enabled", "pepper-vault-receiver-app.timer"]);
    let job = "pepper-vault-receiver-app.service";
    root(&["systemctl", "start", job]);
    assert_eq!(demo.slots().len(), 1);
    let age = "import json, sys\nwith open(sys.argv[1], 'r+') as f:\n state = json.load(f)\n \
        for t in state['targets'].values(): t['file']['previous']['since'] -= 86400\n \
        f.seek(0); f.truncate(); json.dump(state, f)";
    let state = "/var/lib/pepper-vault-receiver/app/state/journal/journal";
    root(&["python3", "-c", age, state]);
    root(&["systemctl", "start", job]);
    assert_eq!(demo.slots(), [""; 0]);
    let (done, told) = console(PROGRAM, &["restore", "app"], "yes\n");
    assert!(!done && told.contains("no previous version"), "{told}");

    nothing_has_told_a_value(since);

    // One target goes, with its previous version. The other one works on.
    assert_eq!(deliver(&sender, &token), applied());
    assert_eq!(demo.slots().len(), 1);
    demo.remove();
    assert_eq!((demo.read(), demo.slots()), (after(&token), vec![]));
    assert_eq!(traces("app").len(), 3, "{:?}", traces("app"));
    assert_eq!(sender.plan(&["TOKEN"]).unwrap_err(), Reason::Refused);
    assert_eq!(deliver(&other, &token), applied());
    second.remove();
    assert_eq!(second.read(), after(&token));
    for name in ["app", "other"] {
        assert_eq!(traces(name), [""; 0]);
    }
}

/// Stop the worker at `step` of a delivery, and do something then.
fn at(sender: &Sender, step: &str, token: &str, act: impl FnOnce()) -> Said {
    let plan = plan(sender);
    paused(step, || said(sender.deliver(&plan, &values(token))), act)
}

/// Stop the program with faults at `step` of `run`, and do something then.
fn paused<T: Send>(step: &str, run: impl FnOnce() -> T + Send, act: impl FnOnce()) -> T {
    let file = |name: &str| Path::new(FAULTS).join(name);
    let _ = feed(
        &mut sudo(&["rm", "-f", file("paused").to_str().unwrap()]),
        "",
    );
    fs::write(file("pause"), step).unwrap();
    thread::scope(|scope| {
        let run = scope.spawn(run);
        until(step, || {
            fs::read_to_string(file("paused")).is_ok_and(|text| text == step)
        });
        act();
        fs::remove_file(file("pause")).unwrap();
        run.join().unwrap()
    })
}

fn no_process_shows_a_value() {
    let pattern = std::env::temp_dir().join("marker");
    fs::write(&pattern, MARKER).unwrap();
    let search = "exec grep -laF -f \"$0\" /proc/[0-9]*/cmdline /proc/[0-9]*/environ";
    let search = || {
        let words = ["sh", "-c", search, pattern.to_str().unwrap()];
        text(&sudo(&words).output().unwrap().stdout)
    };
    assert_eq!(search(), "");
    let mut control = Command::new("sleep");
    let mut control = control.arg("60").env("CONTROL", MARKER).spawn().unwrap();
    until("the control", || {
        search().contains(&format!("/{}/", control.id()))
    });
    control.kill().unwrap();
    control.wait().unwrap();
}

#[test]
#[ignore = "changes the machine: ci/installed"]
fn a_lost_connection_and_a_killed_worker_leave_a_whole_file() {
    let demo = Demo::new("cut");
    root(&["install", "-d", "-m", "777", FAULTS]);
    // As soon as the service gets the directory of the state, root is done there.
    let install = || demo.installed(&given("RECEIVER_FAULTS"));
    let mut planted = false;
    let sender = paused("state-given", install, || {
        let journal = "/var/lib/pepper-vault-receiver/cut/state/journal";
        let link = Command::new("sudo")
            .args(["-n", "-u", &demo.user, "ln", "-sT", ROOT, journal])
            .status()
            .unwrap();
        planted = link.success();
    });
    assert!(!planted, "the service could put a link there");
    let mut before = BEFORE.to_owned();
    for step in [
        "frame-read",
        "prepared",
        "file-created",
        "file-written",
        "file-synced",
        "stage-synced",
        "file-intent",
        "file-exchanged",
        "exchange-synced",
        "previous-renamed",
        "previous-synced",
        "effect",
        "receipt",
    ] {
        // The connection breaks. The receiver finishes, and the owner asks.
        let token = format!("{MARKER}_{step}_lost");
        let report = at(&sender, step, &token, || {
            no_process_shows_a_value();
            assert!([&before, &after(&token)].contains(&&demo.read()));
            let client = "^/usr/bin/ssh .*pv-cut";
            assert!(
                Command::new("pkill")
                    .args(["-KILL", "-f", client])
                    .status()
                    .unwrap()
                    .success()
            );
        });
        assert_eq!(report, ended(End::Unknown, Reason::Lost), "{step}");
        until("the end of the delivery", || {
            check(&sender).0 != End::Unknown
        });
        assert_eq!(demo.read(), after(&token), "{step}");
        let inode = demo.inode();
        assert_eq!(check(&sender), applied(), "{step}");
        assert_eq!(demo.inode(), inode);
        before = after(&token);

        // The worker is killed. Nobody carries on by himself.
        let token = format!("{MARKER}_{step}_killed");
        let report = at(&sender, step, &token, || {
            root(&[
                "pkill",
                "-KILL",
                "-f",
                "^/usr/local/bin/pepper-vault-receiver worker cut",
            ]);
        });
        assert_eq!(report, ended(End::Unknown, Reason::Lost), "{step}");
        let (now, inode) = (demo.read(), demo.inode());
        let end = check(&sender);
        if step == "frame-read" {
            // The server had the values, and nothing there tells of them.
            assert_eq!(end, ended(End::Unknown, Reason::NoTraceYet));
            assert_eq!(now, before);
            let journal = sender.directory.join("journal");
            let mut memory: serde_json::Value =
                serde_json::from_slice(&fs::read(&journal).unwrap()).unwrap();
            memory["since"] = (memory["since"].as_u64().unwrap() - 420).into();
            fs::write(&journal, memory.to_string()).unwrap();
            assert_eq!(check(&sender), ended(End::Unknown, Reason::NoTrace));
        } else if step == "receipt" {
            assert_eq!((end, &now), (applied(), &after(&token)));
        } else {
            assert_eq!(end, ended(End::Unknown, Reason::Interrupted), "{step}");
            assert!([&before, &after(&token)].contains(&&now), "{step}");
            assert_eq!(sender.plan(&["TOKEN"]).unwrap_err(), Reason::Unsettled);
            let (done, told) = console(PROGRAM, &["accept", "cut"], "yes\n");
            assert!(done && told.contains("interrupted"), "{told}");
            assert_eq!(check(&sender), ended(End::Unknown, Reason::Closed));
        }
        assert_eq!((demo.read(), demo.inode()), (now.clone(), inode), "{step}");
        before = now;
    }
    assert!(!text(&PRINTED.lock().unwrap()).contains(MARKER));
    demo.remove();
    assert_eq!((demo.read(), demo.slots()), (before, vec![]));
    assert_eq!(traces("cut"), [""; 0]);
}

#[test]
#[ignore = "changes the machine: ci/installed"]
fn a_full_or_closed_disk_leaves_the_file_as_it_was() {
    let demo = Demo::new("full");
    let folder = format!("{ROOT}/full");
    let options = format!("size=1M,mode=755,uid={}", demo.user);
    root(&["mount", "-t", "tmpfs", "-o", &options, "tmpfs", &folder]);
    root(&[
        "install",
        "-o",
        &demo.user,
        "-m",
        "600",
        "/dev/null",
        &demo.file,
    ]);
    demo.write(BEFORE);
    let sender = demo.installed(&given("RECEIVER_PROGRAM"));
    let filler = format!("of={folder}/filler");
    let accepted = || {
        let (done, told) = console(PROGRAM, &["accept", "full"], "yes\n");
        assert!(done, "{told}");
        assert_eq!(check(&sender), ended(End::Unknown, Reason::Closed));
    };
    for close in [
        &["dd", "if=/dev/zero", &filler, "bs=4k"][..],
        &["mount", "-o", "remount,ro", &folder],
    ] {
        let _ = feed(&mut sudo(close), "");
        let inode = demo.inode();
        let report = deliver(&sender, MARKER);
        assert_eq!(report, ended(End::Unknown, Reason::Interrupted));
        assert_eq!((demo.read(), demo.inode()), (BEFORE.into(), inode));
        root(&["mount", "-o", "remount,rw", &folder]);
        root(&["rm", "-f", &format!("{folder}/filler")]);
        accepted();
    }
    assert_eq!(deliver(&sender, MARKER), applied());
    demo.remove();
    assert_eq!(demo.read(), after(MARKER));
}

/// Something that somebody else has put on the machine.
struct Foreign(String);

impl Foreign {
    fn new(path: &str) -> (Self, String) {
        let folder = Path::new(path).parent().unwrap().to_str().unwrap();
        root(&["mkdir", "-p", folder]);
        let note = "# This is from somebody else.\n";
        assert!(feed(&mut sudo(&["tee", path]), note).status.success());
        root(&["chmod", "440", path]);
        let foreign = Self(path.into());
        let state = foreign.state();
        assert!(state.contains(note));
        (foreign, state)
    }

    fn state(&self) -> String {
        root(&["stat", "-c", "%i %a %U %y", &self.0]) + &root(&["cat", &self.0])
    }
}

/// Answer the question of `add` with yes, but do something before.
fn late(demo: &Demo, program: &str, act: impl FnOnce()) -> (bool, String) {
    let key = fs::read_to_string(demo.own.join("key.pub")).unwrap();
    let mut add = sudo(&[program, "add", demo.name, "--user", &demo.user]);
    let mut add = add
        .args(["--file", &demo.file, "--key", key.trim()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let (mut told, mut byte) = (Vec::new(), [0]);
    while !told.ends_with(b"go on: ") {
        let read = add.stdout.as_mut().unwrap().read(&mut byte).unwrap();
        assert_eq!(read, 1, "no question: {}", text(&told));
        told.push(byte[0]);
    }
    act();
    let _ = add.stdin.take().unwrap().write_all(b"yes\n");
    let output = add.wait_with_output().unwrap();
    told.extend(output.stdout);
    told.extend(output.stderr);
    println!("$ add {}\n{}", demo.name, text(&told));
    (output.status.success(), text(&told))
}

#[test]
#[ignore = "changes the machine: ci/installed"]
fn what_somebody_else_has_put_there_stays_as_it_is() {
    let demo = Demo::new("taken");
    let program = given("RECEIVER_PROGRAM");
    let unit = |kind: &str| format!("/etc/systemd/system/pepper-vault-receiver-taken.{kind}");
    let rule = "/etc/sudoers.d/pepper-vault-receiver-taken".to_owned();
    let directory = "/var/lib/pepper-vault-receiver";
    let clear = |path: &str| {
        root(&["rm", path]);
        root(&["systemctl", "daemon-reload"]);
        assert_eq!(traces("taken"), [""; 0], "{path}");
        assert_eq!((demo.read(), demo.slots()), (BEFORE.into(), vec![]));
    };

    // It was there before: no question, no change, and `remove` keeps off too.
    let state_file = format!("{directory}/taken/state/note");
    let packaged = "/usr/lib/systemd/system/pepper-vault-receiver-taken.service";
    for path in [
        &unit("service"),
        &unit("timer"),
        &rule,
        PROGRAM,
        packaged,
        &state_file,
    ] {
        let (foreign, state) = Foreign::new(path);
        root(&["systemctl", "daemon-reload"]);
        let (done, told) = demo.add(&program, "yes\n");
        assert_eq!(foreign.state(), state);
        assert!(!done && !told.contains("Type yes"), "{told}");
        assert!(told.contains("nothing was changed"), "{told}");
        let (done, told) = console(&program, &["remove", "taken"], "yes\n");
        assert!(!done && told.contains("there is no target"), "{told}");
        assert_eq!(foreign.state(), state);
        if path == state_file {
            root(&["rm", "-r", &format!("{directory}/taken/state")]);
            root(&["rmdir", &format!("{directory}/taken"), directory]);
            assert_eq!(traces("taken"), [""; 0]);
        } else {
            clear(path);
        }
    }

    // It comes while the owner reads the question. What was added by then goes.
    for path in [&unit("service"), &unit("timer"), &rule, PROGRAM] {
        let mut foreign = None;
        let (done, told) = late(&demo, &program, || foreign = Some(Foreign::new(path)));
        let (foreign, state) = foreign.unwrap();
        assert_eq!(foreign.state(), state);
        assert!(!done && told.contains("Taking back"), "{told}");
        let reason = told.contains("File exists") || told.contains("has just come");
        assert!(reason, "{told}");
        clear(path);
    }

    // The owner has put the program there, and there is a group of this name.
    root(&["install", "-m", "755", &program, PROGRAM]);
    root(&["install", "-d", "-m", "750", directory]);
    root(&["groupadd", "pv-taken"]);
    let state = || root(&["stat", "-c", "%i %a %U %s %y", PROGRAM]);
    let before = state();
    let (done, told) = demo.add(PROGRAM, "yes\n");
    assert!(!done && told.contains("useradd"), "{told}");
    assert_eq!(state(), before);
    assert!(root(&["stat", "-c", "%a", directory]).starts_with("750"));
    root(&["groupdel", "pv-taken"]);
    root(&["rmdir", directory]);
    clear(PROGRAM);
}
