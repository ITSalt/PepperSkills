//! The relay as a process of its own: who gets to its socket, and when it ends.
#![cfg(unix)]
mod support;

use std::fs::{self, Permissions};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};
use support::remote::{COMMAND, copy, feed};

const ANSWER: &str = r#"{"mode":"disabled","operations":[],"version":"1"}"#;
const NOBODY: &str = r#"{"error":"UNAVAILABLE","version":"1"}"#;

/// A home that every account can enter, with a copy of the command.
struct Home(PathBuf);

impl Home {
    fn new(name: &str) -> Self {
        // Other accounts do not get into the temporary directory of macOS.
        let path = PathBuf::from(format!("/tmp/pvr-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir(&path).unwrap();
        copy(Path::new(COMMAND), &path.join("command"));
        mode(&path, 0o755);
        Self(path)
    }

    fn relay(&self) -> Relay {
        let mut child = Command::new(self.0.join("command"))
            .arg("relay")
            .env_clear()
            .env("HOME", &self.0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut from = BufReader::new(child.stdout.take().unwrap());
        let mut hello = String::new();
        from.read_line(&mut hello).unwrap();
        assert_eq!(hello, "pepper-vault relay 1\n");
        Relay {
            to: child.stdin.take(),
            from,
            child,
        }
    }

    /// An agent calls. `account` goes in front of its command line.
    fn call(&self, account: &[&str]) -> String {
        let command = self.0.join("command");
        let home = format!("HOME={}", self.0.display());
        let line = ["env", &home, command.to_str().unwrap()];
        let mut line = account.iter().chain(&line);
        let mut call = Command::new(line.next().unwrap());
        call.args(line).args(["capabilities", "--json"]);
        call.current_dir("/").env_remove("PEPPER_VAULT_SOCKET");
        let output = feed(&mut call, "{}");
        assert!(output.stderr.is_empty(), "{output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    fn socket(&self) -> PathBuf {
        self.0.join(".pepper-vault/socket")
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn mode(path: &Path, mode: u32) {
    fs::set_permissions(path, Permissions::from_mode(mode)).unwrap();
}

struct Relay {
    child: Child,
    to: Option<ChildStdin>,
    from: BufReader<ChildStdout>,
}

impl Relay {
    /// Answer the next call, as the application would.
    fn answer(&mut self) {
        let mut head = [0; 8];
        self.from.read_exact(&mut head).unwrap();
        let length = u32::from_be_bytes(head[4..].try_into().unwrap());
        let mut call = vec![0; length as usize];
        self.from.read_exact(&mut call).unwrap();
        assert_eq!(call, b"capabilities\n{}");
        let length = (ANSWER.len() as u32).to_be_bytes();
        let frame = [&head[..4], &length, ANSWER.as_bytes()].concat();
        self.to.as_mut().unwrap().write_all(&frame).unwrap();
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The way to another account, on a machine that has one to offer. CI does.
const OTHER: [&str; 4] = ["sudo", "-n", "-u", "nobody"];

fn has_another_account() -> bool {
    let mut command = Command::new(OTHER[0]);
    let output = command.args(&OTHER[1..]).arg("true").output();
    let found = output.is_ok_and(|output| output.status.success());
    assert!(
        found || std::env::var_os("CI").is_none(),
        "no other account"
    );
    found
}

#[test]
fn another_account_does_not_get_to_the_socket() {
    let home = Home::new("account");
    // A directory that was open to others is closed.
    fs::create_dir(home.0.join(".pepper-vault")).unwrap();
    mode(&home.0.join(".pepper-vault"), 0o777);
    let mut relay = home.relay();
    let (directory, socket) = (home.0.join(".pepper-vault"), home.socket());
    let bits = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!((bits(&directory), bits(&socket)), (0o700, 0o600));

    if !has_another_account() {
        eprintln!("NOT CHECKED: another account, since sudo asks for a password here");
        return;
    }
    let mut answered = |account: &[&str]| {
        std::thread::scope(|scope| {
            let call = scope.spawn(|| home.call(account));
            relay.answer();
            call.join().unwrap()
        })
    };
    assert_eq!(answered(&[]), ANSWER);
    assert_eq!(home.call(&OTHER), NOBODY);
    // Each of the two is enough, and without both the other account gets in.
    mode(&directory, 0o755);
    assert_eq!(home.call(&OTHER), NOBODY);
    mode(&socket, 0o666);
    assert_eq!(answered(&OTHER), ANSWER);
    mode(&directory, 0o700);
    assert_eq!(home.call(&OTHER), NOBODY);
}

#[test]
fn an_earlier_socket_is_not_in_the_way() {
    let home = Home::new("earlier");
    assert_eq!(home.call(&[]), NOBODY);
    // One that was killed, and one that does not know yet that it is alone.
    drop(home.relay());
    assert!(home.socket().exists());
    assert_eq!(home.call(&[]), NOBODY);
    let _earlier = home.relay();
    let mut relay = home.relay();
    std::thread::scope(|scope| {
        let call = scope.spawn(|| home.call(&[]));
        relay.answer();
        assert_eq!(call.join().unwrap(), ANSWER);
    });

    // It ends with its connection, and so does a call that waits.
    std::thread::scope(|scope| {
        let call = scope.spawn(|| home.call(&[]));
        relay.from.read_exact(&mut [0; 8]).unwrap();
        relay.to = None;
        assert_eq!(call.join().unwrap(), NOBODY);
    });
    assert!(relay.child.wait().unwrap().success());
}

#[test]
fn a_relay_that_hears_nothing_ends() {
    let home = Home::new("silence");
    let mut relay = home.relay();
    // A sign of life after four seconds counts.
    std::thread::sleep(Duration::from_secs(4));
    relay.to.as_mut().unwrap().write_all(&[0; 8]).unwrap();
    let start = Instant::now();
    assert!(relay.child.wait().unwrap().success());
    let silence = start.elapsed().as_secs();
    assert!((9..15).contains(&silence), "{silence}");
    assert_eq!(home.call(&[]), NOBODY);
}
