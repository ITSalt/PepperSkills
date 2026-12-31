//! A server that is only a directory. The real SSH client connects to the real
//! sshd, which this process starts for each connection, as inetd would. The
//! system picks a port of the loopback interface. `HOME` on the server is the
//! directory `home`.
use super::*;
use std::fs;
use std::io::Write;
use std::net::{TcpListener, TcpStream};
use std::os::fd::OwnedFd;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::sync::atomic::AtomicU32;
use std::time::Instant;

pub const COMMAND: &str = env!("CARGO_BIN_EXE_pepper-vault");

/// The sshd of macOS gives each session an audit session, which takes root and a
/// connection over the network. Elsewhere sshd runs as this account.
const RIGHTS: &[&str] = match cfg!(target_os = "macos") {
    true => &["sudo", "-n"],
    false => &["env"],
};

pub struct Remote {
    pub directory: Directory,
    pub host: Host,
    door: Arc<Door>,
}

/// Where the connections come in.
#[derive(Default)]
struct Door {
    open: AtomicBool,
    closed: AtomicBool,
    port: u16,
    /// What was started for the last connection.
    last: AtomicU32,
}

impl Door {
    fn new(settings: PathBuf, log: PathBuf) -> Arc<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let door = Arc::new(Self {
            port: listener.local_addr().unwrap().port(),
            ..Self::default()
        });
        let inside = door.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                if inside.closed.load(Ordering::SeqCst) {
                    break;
                }
                if inside.open.load(Ordering::SeqCst) {
                    inside.serve(stream.unwrap(), &settings, &log);
                }
            }
        });
        door
    }

    fn serve(&self, stream: TcpStream, settings: &Path, log: &Path) {
        let input = OwnedFd::from(stream.try_clone().unwrap());
        let mut child = Command::new(RIGHTS[0])
            .args(&RIGHTS[1..])
            .args(["/usr/sbin/sshd", "-i", "-f"])
            .arg(settings)
            .arg("-E")
            .arg(log)
            .stdin(input)
            .stdout(OwnedFd::from(stream))
            .stderr(Stdio::null())
            // On GitHub the test shares its process group with the runner and its
            // agent. Whatever sudo and sshd do as root to their own group must not
            // reach these.
            .process_group(0)
            .spawn()
            .unwrap();
        self.last.store(child.id(), Ordering::SeqCst);
        std::thread::spawn(move || child.wait());
    }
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
        // Root must not become its owner.
        fs::write(path("log"), "").unwrap();
        let door = Door::new(path("sshd.conf").into(), path("log").into());
        // An owner whose settings are more careless than the channel may be.
        let settings = format!(
            "Host server\nHostName 127.0.0.1\nPort {}\nHostKeyAlias server\nIdentityFile {}\nIdentitiesOnly yes\n\
             IdentityAgent {}\nUserKnownHostsFile {}\nGlobalKnownHostsFile /dev/null\n\
             StrictHostKeyChecking no\nForwardAgent yes\nRemoteForward {} {}\n",
            door.port,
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
        let remote = Self {
            directory,
            host,
            door,
        };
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

    /// More settings of the owner for this server. They are in a file of their own:
    /// what is printed after a failure must not depend on them.
    pub fn set(&mut self, more: &str) -> PathBuf {
        let file = self.path("more.conf");
        let settings = fs::read_to_string(self.path("ssh.conf")).unwrap();
        fs::write(&file, format!("{settings}{more}\n")).unwrap();
        self.host.settings = Some(file.clone());
        file
    }

    /// Whether the server can be reached from now on.
    pub fn up(&self, up: bool) {
        self.door.open.store(up, Ordering::SeqCst);
    }

    /// To every sshd of the last connection, and not to what they have started.
    pub fn signal(&self, signal: &str) {
        let mut all = vec![self.door.last.load(Ordering::SeqCst).to_string()];
        let mut next = 0;
        while next < all.len() {
            let mut children = Command::new("pgrep");
            let children = children.args(["-P", &all[next], "sshd"]).output().unwrap();
            let children = String::from_utf8(children.stdout).unwrap();
            all.extend(children.lines().map(String::from));
            next += 1;
        }
        let mut arguments = [&RIGHTS[1..], &["kill", signal]].concat();
        arguments.extend(all.iter().map(String::as_str));
        run(RIGHTS[0], &arguments);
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

/// If a test has failed, print what both sides of SSH say.
impl Drop for Remote {
    fn drop(&mut self) {
        if std::thread::panicking() {
            let mut again = Command::new("ssh");
            again.arg("-vF").arg(self.path("ssh.conf"));
            let output = feed(again.args(["-oBatchMode=yes", "server", "true"]), "");
            eprintln!("ssh:\n{}", String::from_utf8_lossy(&output.stderr));
            let log = fs::read(self.path("log")).unwrap_or_default();
            eprintln!("sshd:\n{}", String::from_utf8_lossy(&log));
        }
        self.door.closed.store(true, Ordering::SeqCst);
        // It looks at that when somebody comes.
        let _ = TcpStream::connect(("127.0.0.1", self.door.port));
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
