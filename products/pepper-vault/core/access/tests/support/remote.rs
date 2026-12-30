//! A server that is only a directory. The real SSH client starts the real sshd
//! for each connection and talks to it over a pipe, so this needs no port and no
//! rights. `HOME` on the server is the directory `home`.
use super::*;
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::Instant;

pub const COMMAND: &str = env!("CARGO_BIN_EXE_pepper-vault");

pub struct Remote {
    pub directory: Directory,
    pub host: Host,
}

/// Run a program that has to succeed. Returns what it prints.
pub fn run(program: &str, arguments: &[&str]) -> String {
    let output = Command::new(program).args(arguments).output().unwrap();
    assert!(output.status.success(), "{program}: {output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

/// Copy a program in a process of its own. If this process writes it, a child that
/// another test starts just then can hold it open, and it cannot be run.
pub fn copy(from: &Path, to: &Path) {
    run("cp", &[from.to_str().unwrap(), to.to_str().unwrap()]);
    run("chmod", &["755", to.to_str().unwrap()]);
}

pub fn until(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed().as_secs() < 40, "waited in vain: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

pub fn fingerprint(file: &Path) -> Fingerprint {
    let file = file.to_str().unwrap();
    let sum = match cfg!(target_os = "macos") {
        true => run("shasum", &["-a", "256", file]),
        false => run("sha256sum", &[file]),
    };
    let byte = |index: usize| u8::from_str_radix(&sum[2 * index..2 * index + 2], 16).unwrap();
    Fingerprint(std::array::from_fn(byte))
}

/// Give a program its input and wait for its end.
pub fn feed(command: &mut Command, input: &str) -> Output {
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().unwrap();
    let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
    child.wait_with_output().unwrap()
}

impl Remote {
    pub fn new() -> Self {
        let directory = Directory::new();
        let path = |name: &str| directory.0.join(name).to_str().unwrap().to_owned();
        fs::create_dir(path("home")).unwrap();
        for key in ["host", "key", "other"] {
            let file = path(key);
            run(
                "ssh-keygen",
                &["-q", "-t", "ed25519", "-N", "", "-C", "", "-f", &file],
            );
        }
        fs::copy(path("key.pub"), path("authorized")).unwrap();
        let sshd = format!(
            "HostKey {}\nAuthorizedKeysFile {}\nStrictModes no\nUsePAM no\nPidFile none\n\
             PasswordAuthentication no\nKbdInteractiveAuthentication no\nLogLevel DEBUG1\nSetEnv HOME={}\n",
            path("host"),
            path("authorized"),
            path("home")
        );
        fs::write(path("sshd.conf"), sshd).unwrap();
        let proxy = format!(
            "#!/bin/sh\ntest -e {} || exit 1\necho $$ > {}\nexec /usr/sbin/sshd -i -f {} -E {}\n",
            path("up"),
            path("pid"),
            path("sshd.conf"),
            path("log")
        );
        fs::write(path("script"), proxy).unwrap();
        copy(path("script").as_ref(), path("proxy").as_ref());
        // An owner whose settings are more careless than the channel may be.
        let settings = format!(
            "Host server\nProxyCommand {}\nIdentityFile {}\nIdentitiesOnly yes\n\
             IdentityAgent {}\nUserKnownHostsFile {}\nGlobalKnownHostsFile /dev/null\n\
             StrictHostKeyChecking no\nForwardAgent yes\nRemoteForward {} {}\n",
            path("proxy"),
            path("key"),
            path("agent"),
            path("known"),
            path("forwarded"),
            path("nothing")
        );
        fs::write(path("ssh.conf"), settings).unwrap();
        let host = Host {
            name: "Invented server".into(),
            address: "server".into(),
            port: None,
            account: run("id", &["-un"]),
            actions: caller().actions,
            settings: Some(path("ssh.conf").into()),
        };
        let remote = Self { directory, host };
        remote.know("host");
        remote.up(true);
        remote
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.directory.0.join(name)
    }

    /// The owner knows this key as the one of the server.
    pub fn know(&self, key: &str) {
        let key = fs::read_to_string(self.path(&format!("{key}.pub"))).unwrap();
        fs::write(self.path("known"), format!("server {key}")).unwrap();
    }

    /// Whether the server can be reached from now on.
    pub fn up(&self, up: bool) {
        match up {
            true => fs::write(self.path("up"), "").unwrap(),
            false => fs::remove_file(self.path("up")).unwrap(),
        }
    }

    /// To the sshd of the present connection: the process that was started, and
    /// the one that it keeps for the session.
    pub fn signal(&self, signal: &str) {
        let pid = fs::read_to_string(self.path("pid")).unwrap();
        let session = run("pgrep", &["-P", pid.trim()]);
        let mut arguments = vec![signal, pid.trim()];
        arguments.extend(session.lines());
        run("kill", &arguments);
    }

    pub fn install(&self) {
        let file = Path::new(COMMAND);
        let bytes = fs::read(file).unwrap();
        install(&self.host, &bytes, fingerprint(file)).unwrap();
    }

    /// Put a script in place of the command.
    pub fn script(&self, text: &str) {
        let bin = self.path("home/.local/bin");
        fs::create_dir_all(&bin).unwrap();
        let file = self.path("script");
        fs::write(&file, format!("#!/bin/sh\n{text}\n")).unwrap();
        copy(&file, &bin.join("pepper-vault"));
    }

    /// What an agent on the server gets from the command that is installed there.
    pub fn agent(&self, method: &str, input: &str) -> String {
        let home = self.path("home");
        let mut command = Command::new(home.join(".local/bin/pepper-vault"));
        command
            .args([method, "--json"])
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", home);
        let output = feed(&mut command, input);
        assert!(output.stderr.is_empty(), "{output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    pub fn ask(&self, number: u32) -> String {
        let request = format!(
            r#"{{"version":"1","task_id":"WP-CLAIMED","attempt_id":"{OTHER_ATTEMPT}",
            "request_id":"{}","project":"demo","environment":"stage",
            "operation":"run.profile","profile":"smoke"}}"#,
            id(number)
        );
        state(&self.agent("request", &request))
    }

    pub fn status(&self, number: u32) -> String {
        let input = format!(r#"{{"version":"1","request_id":"{}"}}"#, id(number));
        state(&self.agent("status", &input))
    }

    pub fn connect(&self, world: &World) -> Channel {
        let channel = Channel::start(self.host.clone(), world.controller.clone());
        connected(&channel);
        channel
    }
}

/// What both sides of SSH say, if a test has failed.
impl Drop for Remote {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            return;
        }
        let log = fs::read(self.path("log")).unwrap_or_default();
        let log = String::from_utf8_lossy(&log);
        eprintln!("sshd before:\n{log}");
        let mut again = Command::new("ssh");
        again.arg("-vF").arg(self.path("ssh.conf"));
        let settings = self.path("sshd.conf");
        let proxy = format!("/usr/sbin/sshd -i -e -d -f {}", settings.display());
        again.arg("-o").arg(format!("ProxyCommand={proxy}"));
        let output = feed(again.args(["-oBatchMode=yes", "server", "true"]), "");
        eprintln!("once more:\n{}", String::from_utf8_lossy(&output.stderr));
    }
}

/// The state, or the error if there is none.
fn state(answer: &str) -> String {
    let answer: serde_json::Value = serde_json::from_str(answer).unwrap();
    let text = answer.get("state").or(answer.get("error")).unwrap();
    text.as_str().unwrap().into()
}

pub fn connected(channel: &Channel) {
    until("a connection", || match channel.link() {
        Link::Stopped(trouble) => panic!("{trouble}"),
        link => link == Link::Connected,
    });
}

pub fn lost(channel: &Channel) {
    let lost = Link::Waiting(Trouble::Unreachable);
    until("the loss of the connection", || channel.link() == lost);
}
