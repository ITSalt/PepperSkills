//! The side of the owner of a connection to a server. The SSH client of the system
//! makes it, with the keys and the settings of the owner. Nothing listens for it,
//! on neither side. Only calls and answers go through it.
use crate::controller::Controller;
use crate::profile::{Address, Fingerprint};
use crate::traits::{Caller, Source};
use crate::{frame, wire};
use std::fmt;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// These win over the settings of the owner. A host key has to be known, nobody
/// is there to answer a question, and nothing but the command goes through.
const OPTIONS: [&str; 16] = [
    "StrictHostKeyChecking=yes",
    "VerifyHostKeyDNS=no",
    "UpdateHostKeys=no",
    "BatchMode=yes",
    "ForwardAgent=no",
    "ForwardX11=no",
    "GSSAPIDelegateCredentials=no",
    "ClearAllForwardings=yes",
    "Tunnel=no",
    "PermitLocalCommand=no",
    "RemoteCommand=none",
    // A shared connection would keep the settings it was made with.
    "ControlPath=none",
    "ConnectTimeout=15",
    "ServerAliveInterval=5",
    "ServerAliveCountMax=3",
    // Its messages tell what is wrong.
    "LogLevel=ERROR",
];
/// These too, since OpenSSH 8.7. An older client stops at a name that it does not
/// know. `IgnoreUnknown` is no way out: it would replace that of the owner.
const NEWER: [&str; 3] = [
    "StdinNull=no",
    "ForkAfterAuthentication=no",
    "SessionType=default",
];
const RELAY: &str = r#"exec "$HOME/.local/bin/pepper-vault" relay"#;
/// The relay gives up after five of these.
const SIGN_OF_LIFE: Duration = Duration::from_secs(2);
/// The first and the longest pause before the next attempt to connect.
const PAUSES: [Duration; 2] = [Duration::from_secs(1), Duration::from_secs(30)];
/// How much a server can say before it says hello.
const PROLOGUE: u64 = 64 * 1024;

/// A server of the owner, and what its agents may ask for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Host {
    /// What the owner calls it. A server finds its earlier requests by this name
    /// and the account, so no two servers can share one.
    pub name: String,
    /// The address, or a name from the settings of SSH.
    pub address: String,
    pub port: Option<u16>,
    pub account: String,
    /// Any other address looks to the server as if it did not exist.
    pub actions: Vec<Address>,
    /// A file with settings in place of those of the owner.
    pub settings: Option<PathBuf>,
}

impl Host {
    fn check(&self) -> Result<(), Trouble> {
        let plain = |text: &str| {
            let known = |byte: u8| byte.is_ascii_alphanumeric() || b"._-:@".contains(&byte);
            !text.is_empty() && !text.starts_with('-') && text.bytes().all(known)
        };
        let fine = !self.name.is_empty() && plain(&self.address) && plain(&self.account);
        fine.then_some(()).ok_or(Trouble::Invalid)
    }

    fn ssh(&self, command: &str) -> Command {
        self.client(&[], command)
    }

    fn client(&self, first: &[&str], command: &str) -> Command {
        let mut ssh = Command::new("ssh");
        ssh.args(first);
        if let Some(settings) = &self.settings {
            ssh.arg("-F").arg(settings);
        }
        let newer = if knows_newer() { &NEWER[..] } else { &[] };
        for option in OPTIONS.iter().chain(newer) {
            ssh.args(["-o", option]);
        }
        if let Some(port) = self.port {
            ssh.args(["-p", &port.to_string()]);
        }
        ssh.args(["-T", "-l", &self.account, "--", &self.address, command])
            .stdin(Stdio::piped())
            .stderr(Stdio::piped());
        ssh
    }
}

/// Whether the SSH client takes the newer options. This connects to nothing.
fn knows_newer() -> bool {
    let mut ssh = Command::new("ssh");
    ssh.args(["-G", "-F", "/dev/null"]);
    for option in NEWER {
        ssh.args(["-o", option]);
    }
    let ssh = ssh.arg("localhost").stdin(Stdio::null());
    let status = ssh.stdout(Stdio::null()).stderr(Stdio::null()).status();
    // Without a client, the attempt to connect says so.
    status.map_or(true, |status| status.success())
}

/// Why there is no connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trouble {
    /// The name, the address or the account cannot be used.
    Invalid,
    /// This computer has no SSH client.
    NoClient,
    HostKeyUnknown,
    HostKeyChanged,
    /// The server does not let the owner in without a question.
    Refused,
    NotInstalled,
    /// The command on the server speaks another version or knows no relay yet.
    /// Install it again.
    OtherVersion,
    /// The command on the server has failed, or could not be installed: something
    /// that is not a regular file can be in its place.
    Command,
    /// The file for the server is not the expected one, or did not get there whole.
    Damaged,
    /// The file does not run on this server.
    Unsuitable,
    /// The settings of the owner lead to the server through another program or server.
    Indirect,
    Unreachable,
}

impl Trouble {
    /// Another attempt can help without anybody doing anything.
    fn passes(self) -> bool {
        matches!(self, Self::Unreachable | Self::Command)
    }
}

impl fmt::Display for Trouble {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Invalid => "the name, the address or the account of the server is not valid",
            Self::NoClient => "this computer has no SSH client",
            Self::HostKeyUnknown => "the host key of the server is not known",
            Self::HostKeyChanged => "the host key of the server has changed",
            Self::Refused => "the server refuses the login",
            Self::NotInstalled => "pepper-vault is not installed on the server",
            Self::OtherVersion => "pepper-vault on the server has another version",
            Self::Command => "the command on the server has failed",
            Self::Damaged => "the file for the server has another fingerprint",
            Self::Unsuitable => "the file does not run on this server",
            Self::Indirect => "the settings of SSH lead to the server through another one",
            Self::Unreachable => "the server cannot be reached",
        })
    }
}

impl std::error::Error for Trouble {}

/// How a connection stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Link {
    Connecting,
    Connected,
    /// It was lost or not made. The next attempt comes by itself.
    Waiting(Trouble),
    /// The owner has to do something first, then start a new `Channel`.
    Stopped(Trouble),
}

struct Now {
    link: Link,
    stop: bool,
    ssh: Option<Child>,
}

struct Shared {
    now: Mutex<Now>,
    stopped: Condvar,
}

/// Keeps a connection to one server until it is dropped.
pub struct Channel {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl Channel {
    pub fn start(host: Host, controller: Arc<Controller>) -> Self {
        let shared = Arc::new(Shared {
            now: Mutex::new(Now {
                link: Link::Connecting,
                stop: false,
                ssh: None,
            }),
            stopped: Condvar::new(),
        });
        let inside = shared.clone();
        let thread = thread::spawn(move || keep(&host, &controller, &inside));
        Self {
            shared,
            thread: Some(thread),
        }
    }

    pub fn link(&self) -> Link {
        self.shared.lock().link
    }
}

impl Drop for Channel {
    fn drop(&mut self) {
        let mut now = self.shared.lock();
        now.stop = true;
        if let Some(ssh) = &mut now.ssh {
            let _ = ssh.kill();
        }
        drop(now);
        self.shared.stopped.notify_all();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct Pipes {
    input: ChildStdin,
    output: ChildStdout,
    errors: Receiver<String>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Now> {
        self.now.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn set(&self, link: Link) {
        self.lock().link = link;
    }

    /// `None` after a stop.
    fn launch(&self, mut ssh: Command) -> Option<Result<Pipes, Trouble>> {
        let mut now = self.lock();
        if now.stop {
            return None;
        }
        now.link = Link::Connecting;
        let child = ssh.stdout(Stdio::piped()).spawn();
        let Ok(mut child) = child else {
            return Some(Err(Trouble::NoClient));
        };
        let pipes = (child.stdin.take(), child.stdout.take(), child.stderr.take());
        now.ssh = Some(child);
        let (Some(input), Some(output), Some(errors)) = pipes else {
            unreachable!("all three are pipes");
        };
        let errors = collect(errors);
        Some(Ok(Pipes {
            input,
            output,
            errors,
        }))
    }

    /// Its pipes are closed, so it is about to end.
    fn finish(&self) -> Option<ExitStatus> {
        let until = Instant::now() + Duration::from_secs(2);
        loop {
            let mut now = self.lock();
            let ssh = now.ssh.as_mut()?;
            let late = Instant::now() >= until;
            if late {
                let _ = ssh.kill();
            }
            let status = if late {
                ssh.wait().ok()
            } else {
                ssh.try_wait().ok().flatten()
            };
            if late || status.is_some() {
                now.ssh = None;
                return status;
            }
            drop(now);
            thread::sleep(Duration::from_millis(20));
        }
    }
}

/// The beginning of what SSH says. A program that SSH has started
/// can hold this pipe for longer than SSH lives, so nobody waits for its end.
fn collect(mut from: impl Read + Send + 'static) -> Receiver<String> {
    let (sender, text) = channel();
    thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = (&mut from).take(PROLOGUE).read_to_end(&mut bytes);
        let _ = sender.send(String::from_utf8_lossy(&bytes).into_owned());
        let _ = io::copy(&mut from, &mut io::sink());
    });
    text
}

/// SSH ends with 255 for reasons of its own, else with the code of the command.
fn trouble(status: Option<ExitStatus>, errors: &Receiver<String>) -> Trouble {
    match status.and_then(|status| status.code()) {
        // The command does not know what it was asked for: `Code::Invalid`.
        Some(2) => Trouble::OtherVersion,
        Some(126 | 127) => Trouble::NotInstalled,
        Some(255) | None => {
            let text = errors.recv_timeout(Duration::from_secs(1));
            let text = text.unwrap_or_default();
            let says = |part: &str| text.contains(part);
            if says("HOST IDENTIFICATION HAS CHANGED") || says("REVOKED HOST KEY") {
                Trouble::HostKeyChanged
            } else if says("Host key verification failed") {
                Trouble::HostKeyUnknown
            } else if says("Permission denied") || says("Too many authentication failures") {
                Trouble::Refused
            } else {
                Trouble::Unreachable
            }
        }
        Some(_) => Trouble::Command,
    }
}

fn keep(host: &Host, controller: &Controller, shared: &Shared) {
    if let Err(trouble) = host.check() {
        return shared.set(Link::Stopped(trouble));
    }
    let [first, longest] = PAUSES;
    let mut pause = first;
    while let Some(launched) = shared.launch(host.ssh(RELAY)) {
        let trouble = match launched {
            Err(trouble) => trouble,
            Ok(Pipes {
                input,
                output,
                errors,
            }) => {
                let mut output = BufReader::new(output);
                let greeted = greet(&mut output);
                if greeted == Some(true) {
                    pause = first;
                    serve(host, controller, shared, output, input);
                } else {
                    drop((input, output));
                }
                let status = shared.finish();
                match greeted {
                    Some(true) => Trouble::Unreachable,
                    Some(false) => Trouble::OtherVersion,
                    None => trouble(status, &errors),
                }
            }
        };
        let mut now = shared.lock();
        if !trouble.passes() {
            now.link = Link::Stopped(trouble);
            return;
        }
        now.link = Link::Waiting(trouble);
        let waited = shared
            .stopped
            .wait_timeout_while(now, pause, |now| !now.stop);
        drop(waited);
        pause = (2 * pause).min(longest);
    }
}

/// Whether the relay speaks this version. `None` if there is no relay, or if the
/// connection was lost before the line was whole.
fn greet(output: &mut impl BufRead) -> Option<bool> {
    let mut output = output.take(PROLOGUE);
    let mut line = Vec::new();
    loop {
        line.clear();
        if output.read_until(b'\n', &mut line).ok()? == 0 {
            return None;
        }
        if let Some(version) = line.strip_prefix(frame::HELLO.as_bytes()) {
            if !version.ends_with(b"\n") {
                return None;
            }
            return Some(version.trim_ascii_end() == frame::VERSION.as_bytes());
        }
    }
}

/// Ends the connection in the controller, whatever happens.
struct Connection<'a>(&'a Controller, i64);

impl Drop for Connection<'_> {
    fn drop(&mut self) {
        // After an error the requests stay in the list, but none can run.
        let _ = self.0.connection_ended(self.1);
    }
}

fn serve(
    host: &Host,
    controller: &Controller,
    shared: &Shared,
    mut output: impl Read,
    input: ChildStdin,
) {
    let connection = Connection(controller, controller.connection_began());
    let caller = Caller {
        source: Source::Server {
            name: host.name.clone(),
            connection: connection.1,
        },
        account: host.account.clone(),
        attempt: String::new(),
        task: String::new(),
        actions: host.actions.clone(),
    };
    shared.set(Link::Connected);
    let input = Mutex::new(input);
    let send = |number, body: &[u8]| {
        let mut input = input.lock().unwrap_or_else(PoisonError::into_inner);
        frame::write(&mut *input, number, body)
    };
    thread::scope(|scope| {
        let (end, ended) = channel::<()>();
        scope.spawn(move || {
            while ended.recv_timeout(SIGN_OF_LIFE) == Err(RecvTimeoutError::Timeout)
                && send(0, &[]).is_ok()
            {}
        });
        // One after the other: a server that floods slows only itself.
        while let Ok((number, call)) = frame::read(&mut output) {
            let answer = wire::call(&call).and_then(|call| controller.answer(&caller, &call));
            let answer = wire::encode(&answer).to_string();
            if send(number, answer.as_bytes()).is_err() {
                break;
            }
        }
        drop(end);
    });
}

/// Put the command on a server, for its account only and without other rights:
/// `file` is what `static.sh` has built, and `fingerprint` what the application
/// knows about it. The file on the server is replaced only by a whole one that
/// has this fingerprint and runs there. What is not a regular file is not replaced.
pub fn install(host: &Host, file: &[u8], fingerprint: Fingerprint) -> Result<(), Trouble> {
    let runs = "./$f mcp < /dev/null";
    put(host, file, fingerprint, "pepper-vault", runs).map(|_| ())
}

/// Put the receiver of settings next to the command, by the same rules. Returns its path
/// on the server. Nothing is set up by this: the owner starts it there as root.
pub fn put_receiver(host: &Host, file: &[u8], fingerprint: Fingerprint) -> Result<String, Trouble> {
    // Without a word it only says how it is used, and that is a failure.
    let runs = "{ ./$f > /dev/null 2>&1; [ $? = 1 ]; }";
    put(host, file, fingerprint, "pepper-vault-receiver", runs)
}

/// Where the settings of the owner lead for this server: its name or number and the port.
/// A client without these settings needs both. This connects to nothing.
pub fn whereabouts(host: &Host) -> Result<(String, u16), Trouble> {
    host.check()?;
    let output = host.client(&["-G"], "true").output();
    let output = output.map_err(|_| Trouble::NoClient)?;
    let text = String::from_utf8_lossy(&output.stdout);
    let says = |name: &str| {
        let mut lines = text.lines().filter_map(|line| line.split_once(' '));
        lines.find_map(|(one, value)| (one == name).then_some(value))
    };
    if [says("proxyjump"), says("proxycommand")]
        .into_iter()
        .flatten()
        .any(|way| way != "none")
    {
        return Err(Trouble::Indirect);
    }
    let port = says("port").and_then(|port| port.parse().ok());
    let name = says("hostname").map(String::from);
    name.zip(port).ok_or(Trouble::Invalid)
}

fn put(
    host: &Host,
    file: &[u8],
    fingerprint: Fingerprint,
    name: &str,
    runs: &str,
) -> Result<String, Trouble> {
    host.check()?;
    // In one line and without a quote or an exclamation mark, since any shell may
    // have to pass it on. A directory can appear after the first look, and `mv`
    // would put the file into it: only the last look at the path counts.
    let script = format!(
        "umask 077; cd \"$HOME\" && mkdir -p .local/bin || exit 1; \
         p=.local/bin/{name}; n=.{name}-$$; f=.local/bin/$n; \
         [ -L $p ] && exit 1; [ -e $p ] && {{ [ -f $p ] || exit 1; }}; \
         right() {{ s=$(sha256sum $1 2>/dev/null || shasum -a 256 $1) || exit 1; \
         [ \"${{s%% *}}\" = {} ]; }}; \
         trap \"rm -f $f $p/$n\" EXIT; cat > $f || exit 1; right $f || exit 3; \
         chmod 700 $f && {runs} || exit 4; \
         mv -f $f $p && right $p && pwd -P || exit 1",
        String::from(fingerprint)
    );
    let mut ssh = host.ssh(&format!("exec sh -c '{script}'"));
    let mut ssh = ssh
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|_| Trouble::NoClient)?;
    let home = ssh.stdout.take().map(collect).ok_or(Trouble::NoClient)?;
    let errors = ssh.stderr.take().map(collect).ok_or(Trouble::NoClient)?;
    if let Some(mut input) = ssh.stdin.take() {
        // If this fails, the status says more.
        let _ = input.write_all(file);
    }
    match ssh.wait().ok() {
        Some(status) if status.success() => {
            // The shell of the account may have printed something in front of it.
            let said = home.recv_timeout(Duration::from_secs(1));
            let said = said.unwrap_or_default();
            let home = said.trim_end_matches('\n').lines().next_back();
            let home = home.filter(|home| home.starts_with('/')).unwrap_or("~");
            Ok(format!("{}/.local/bin/{name}", home.trim_end_matches('/')))
        }
        Some(status) if status.code() == Some(3) => Err(Trouble::Damaged),
        Some(status) if status.code() == Some(4) => Err(Trouble::Unsuitable),
        status => Err(trouble(status, &errors)),
    }
}

#[cfg(test)]
mod tests {
    use super::greet;

    #[test]
    fn only_a_whole_line_tells_the_version() {
        let greeted = |text: &str| greet(&mut text.as_bytes());
        assert_eq!(greeted("Welcome\npepper-vault relay 3\n"), Some(true));
        assert_eq!(greeted("pepper-vault relay 2\n"), Some(false));
        // The connection was lost here. That passes.
        for text in [
            "",
            "Welcome\n",
            "pepper-vault relay ",
            "pepper-vault relay 3",
        ] {
            assert_eq!(greeted(text), None, "{text}");
        }
    }
}
