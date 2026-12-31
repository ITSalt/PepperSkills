//! The whole way on a server as an owner has it: the command of the agent, the sshd of the
//! system, the receiver installed as root, and a service of systemd that reads the file.
//! It changes the machine, so `ci/delivery` starts it on GitHub and nowhere else.
use super::*;

const FOLDER: &str = "/srv/pv-delivery";
const UNIT: &str = "/etc/systemd/system/pv-delivery.service";

fn root(words: &[&str]) -> String {
    run("sudo", &[&["-n"], words].concat())
}

/// As the owner does it with an editor.
fn edit(file: &str, text: &str) {
    let mut tee = Command::new("sudo");
    let tee = tee.args(["-n", "tee", file]).stdin(Stdio::piped());
    let mut tee = tee.stdout(Stdio::null()).spawn().unwrap();
    let mut input = tee.stdin.take().unwrap();
    input.write_all(text.as_bytes()).unwrap();
    drop(input);
    assert!(tee.wait().unwrap().success());
}

/// The sshd of this machine, with a key for this account.
fn system(folder: PathBuf, file: String) -> Remote {
    fs::create_dir_all(&folder).unwrap();
    let path = |name: &str| folder.join(name).to_str().unwrap().to_owned();
    let login = path("login");
    run(
        "ssh-keygen",
        &["-q", "-t", "ed25519", "-N", "", "-C", "", "-f", &login],
    );
    let own = PathBuf::from(std::env::var("HOME").unwrap()).join(".ssh");
    fs::create_dir_all(&own).unwrap();
    run("chmod", &["700", own.to_str().unwrap()]);
    let keys = own.join("authorized_keys");
    let former = fs::read_to_string(&keys).unwrap_or_default();
    let key = fs::read_to_string(path("login.pub")).unwrap();
    fs::write(&keys, former + &key).unwrap();
    run("chmod", &["600", keys.to_str().unwrap()]);
    let host = fs::read_to_string("/etc/ssh/ssh_host_ed25519_key.pub").unwrap();
    fs::write(path("known"), format!("server {host}")).unwrap();
    let settings = format!(
        "Host server\nHostName 127.0.0.1\nHostKeyAlias server\nIdentityFile {login}\n\
         IdentitiesOnly yes\nIdentityAgent none\nUserKnownHostsFile {}\n\
         GlobalKnownHostsFile /dev/null\n",
        path("known")
    );
    fs::write(path("ssh.conf"), settings).unwrap();
    Remote {
        folder,
        file: file.into(),
        port: 0,
        closed: Arc::default(),
    }
}

/// The agent on the server starts its command, which knows nothing of this process.
fn agent(method: &str, input: Value) -> String {
    let command = PathBuf::from(std::env::var("HOME").unwrap()).join(".local/bin/pepper-vault");
    let mut child = Command::new(command)
        .args([method, "--json"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut to = child.stdin.take().unwrap();
    to.write_all(input.to_string().as_bytes()).unwrap();
    drop(to);
    let output = child.wait_with_output().unwrap();
    let answer: Value = serde_json::from_slice(&output.stdout).unwrap();
    println!("$ pepper-vault {method} --json\n{answer}");
    let state = answer.get("state").or(answer.get("error")).unwrap();
    state.as_str().unwrap().into()
}

/// While the window connects again after a change, nobody is there to answer.
fn asks(number: u32) -> String {
    let question = json!({
        "version": "1", "task_id": "WP-DEMO-01", "attempt_id": ATTEMPT, "request_id": id(number),
        "project": "demo", "environment": "stage", "operation": "deploy.env", "profile": "smoke",
    });
    let start = Instant::now();
    loop {
        let state = agent("request", question.clone());
        if state != "UNAVAILABLE" || start.elapsed().as_secs() > 30 {
            return state;
        }
        thread::sleep(Duration::from_millis(200));
    }
}

/// How it has ended, as the agent sees it.
fn sees(number: u32) -> String {
    let start = Instant::now();
    loop {
        let state = agent(
            "status",
            json!({ "version": "1", "request_id": id(number) }),
        );
        if !["pending", "approved", "executing"].contains(&&*state) {
            return state;
        }
        assert!(start.elapsed().as_secs() < 60, "{state}");
        thread::sleep(Duration::from_millis(200));
    }
}

/// What the service has read at its last start.
fn restarted() -> String {
    root(&["systemctl", "restart", "pv-delivery.service"]);
    root(&["cat", &format!("{FOLDER}/seen")])
}

/// AC-1. From the request of the agent to the service that runs with the new values.
#[test]
#[ignore = "changes the machine: ci/delivery"]
fn the_request_of_an_agent_reaches_the_service_on_a_real_server() {
    let hosted = std::env::var("RUNNER_ENVIRONMENT").as_deref() == Ok("github-hosted");
    assert!(hosted, "only for a disposable machine on GitHub");
    let (home, file) = (format!("{FOLDER}/env"), format!("{FOLDER}/env/app.env"));
    root(&[
        "useradd",
        "--system",
        "--shell",
        "/usr/sbin/nologin",
        "demo",
    ]);
    root(&["install", "-d", FOLDER]);
    root(&["install", "-d", "-o", "demo", "-m", "700", &home]);
    root(&["install", "-o", "demo", "-m", "600", "/dev/null", &file]);
    edit(&file, FORMER);
    let unit = format!(
        "[Service]\nType=oneshot\nUser=demo\nEnvironmentFile={file}\nExecStart=/usr/bin/env\n\
         StandardOutput=truncate:{FOLDER}/seen\n"
    );
    edit(UNIT, &unit);
    root(&["systemctl", "daemon-reload"]);
    let has = |seen: &str, line: &str| seen.lines().any(|one| one == line);
    assert!(has(&restarted(), "OLD=former-7319"));

    let trial = Trial::new();
    let remote = system(trial.folder.join("server"), file.clone());
    let own = Delivering::with(trial, remote);
    let connected = |own: &Delivering| {
        own.until("the server", |own| {
            let server = own.trial.state()["servers"][0].clone();
            (server["link"] == "connected" && server["doing"].is_null()).then_some(())
        });
    };
    own.until("the first look at the server", |own| {
        own.trial.state()["servers"][0]["doing"]
            .is_null()
            .then_some(())
    });
    own.trial
        .ok(json!({ "op": "agents_server_install", "name": "Stand" }));
    connected(&own);
    own.connect();
    own.save(json!({ "servers": ["Stand"] }));
    connected(&own);

    assert_eq!(asks(1), "pending");
    let plan = own.card(1)["plan"].clone();
    assert_eq!(plan["added"], json!(["TOKEN"]));
    assert_eq!(plan["overwritten"], json!(["KEEP"]));
    assert_eq!(plan["removed"], json!(["OLD"]));
    own.trial.ok(Delivering::approve(1, &plan));
    assert_eq!(sees(1), "succeeded");
    assert_eq!(root(&["cat", &file]), NEW.trim());
    assert_eq!(asks(1), "succeeded");
    let seen = restarted();
    for line in NEW.lines() {
        assert!(has(&seen, line), "{line}");
    }
    assert!(!seen.contains("OLD="));

    // Somebody edits the file while the card is there: the edit stays.
    assert_eq!(asks(2), "pending");
    let plan = own.card(2)["plan"].clone();
    assert_eq!(plan["state"], "ready");
    let edited = "KEEP=edited\n";
    edit(&file, edited);
    own.trial.ok(Delivering::approve(2, &plan));
    assert_eq!(sees(2), "failed");
    assert_eq!(own.end(2).1, "delivery rejected changed");
    assert_eq!(root(&["cat", &file]), edited.trim());

    // No value is in what the system has written down.
    let journal = root(&["journalctl", "--no-pager", "--since", "-10min"]);
    assert!(journal.contains("pepper-vault-receiver"));
    assert!(!journal.contains(TOKEN));
    let program = "/usr/local/bin/pepper-vault-receiver";
    let printed = own
        .remote
        .owner(&format!("sudo -n {program} remove app"), "yes\n");
    assert!(printed.status.success(), "{printed:?}");
}
