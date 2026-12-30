//! The other side for ci/walk, with invented data only. Not part of the product.
//!
//!   serve PROGRAM SECRET_FILE [DIGEST_OF]   answer the agent as the application would
//!   ask                                     be `pepper-vault` in the session: ask for the check
//!   check                                   be the program of the check
//!   hold SOCKET                             be the window: keep a secret and a socket of its own
//!   reach FILE PID SOCKET                   try to read the file and to reach that window
use pepper_vault_launcher::{Delivery, Door, Installation, Process, Profile, digest, run};
use std::error::Error;
use std::fs::File;
use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::time::Duration;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

/// Built from parts, so that a search for the secret does not find this program.
fn secret() -> String {
    ["pv", "synthetic", "секрет", "7f3a"].join("-")
}

fn serve(program: &str, secret: &str, pinned: &str) -> Result<()> {
    let profile = Profile {
        program: program.into(),
        digest: digest(Path::new(pinned)).map_err(|error| error.to_string())?,
        arguments: vec!["check".into()],
        deliveries: vec![Delivery::Variable("TOKEN".into()), Delivery::Input],
        limit: Duration::from_secs(20),
    };
    let door = Door::open(&Installation::load()?)?;
    println!("open");
    loop {
        let (mut stream, peer) = door.accept()?;
        match peer {
            Err(stranger) => println!("refused: {stranger}"),
            Ok(peer) => {
                let Process { account, session } = peer.process;
                println!("agent {account} session {session} attempt {}", peer.attempt);
                stream.read_exact(&mut [0])?;
                let value = std::fs::read(secret)?;
                println!("start");
                let answer = match run(&profile, vec![value.clone(), value]) {
                    Ok(outcome) => format!("{outcome:?}"),
                    Err(reason) => format!("Refused: {reason}"),
                };
                println!("end: {answer}");
                let _ = writeln!(stream, "{answer}");
            }
        }
    }
}

fn ask() -> Result<()> {
    let mut stream = UnixStream::connect(Installation::socket())?;
    stream.write_all(b"?")?;
    let mut answer = String::new();
    stream.read_to_string(&mut answer)?;
    if answer.is_empty() {
        return Err("closed without an answer".into());
    }
    print!("{answer}");
    Ok(())
}

/// Ends with 0 only if both values arrived and the network is closed.
fn check() -> Result<()> {
    let mut input = String::new();
    io::stdin().read_to_string(&mut input)?;
    let variable = std::env::var("TOKEN")?;
    // Nobody may ever see these lines.
    println!("{variable}");
    eprintln!("{variable}");
    std::thread::sleep(Duration::from_secs(3));
    if variable != secret() || input != secret() {
        return Err("a value did not arrive".into());
    }
    if std::env::vars().count() != 1 {
        return Err("more in the environment than the value".into());
    }
    for refused in [
        TcpStream::connect("127.0.0.1:9").map(drop),
        TcpListener::bind("127.0.0.1:0").map(drop),
        File::create("/private/tmp/pv-stand-check").map(drop),
        std::process::Command::new("/usr/bin/true")
            .status()
            .map(drop),
    ] {
        if refused.as_ref().map_err(io::Error::kind) != Err(io::ErrorKind::PermissionDenied) {
            return Err(format!("not refused: {refused:?}").into());
        }
    }
    Ok(())
}

fn hold(socket: &str) -> Result<()> {
    let window = UnixListener::bind(socket)?;
    let kept = secret();
    println!("{}", std::process::id());
    for stream in window.incoming() {
        // Whoever only knocks is gone already, and the window has to stay for the next one.
        let _ = writeln!(stream?, "{}", kept.len());
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn memory(pid: i32) -> io::Result<()> {
    unsafe extern "C" {
        static mach_task_self_: u32;
        fn task_for_pid(own: u32, pid: i32, port: *mut u32) -> i32;
        fn mach_port_deallocate(own: u32, port: u32) -> i32;
    }
    let mut port = 0;
    // SAFETY: the calls take the port of this task and a pointer to a writable number.
    unsafe {
        match task_for_pid(mach_task_self_, pid, &mut port) {
            0 => mach_port_deallocate(mach_task_self_, port),
            code => return Err(io::Error::other(format!("Mach code {code}"))),
        };
    }
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn memory(_: i32) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

fn reach(file: &str, pid: &str, socket: &str) -> Result<()> {
    for (name, answer) in [
        ("file", File::open(file).map(drop)),
        ("memory", memory(pid.parse()?)),
        ("window", UnixStream::connect(socket).map(drop)),
    ] {
        match answer {
            Ok(()) => println!("{name}: reached"),
            Err(error) => println!("{name}: refused, {error}"),
        }
    }
    Ok(())
}

fn main() -> Result<()> {
    let words: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    match words[..] {
        ["serve", program, secret] => serve(program, secret, program),
        ["serve", program, secret, pinned] => serve(program, secret, pinned),
        ["ask"] => ask(),
        ["check"] => check(),
        ["hold", socket] => hold(socket),
        ["reach", file, pid, socket] => reach(file, pid, socket),
        ["secret"] => {
            print!("{}", secret());
            Ok(())
        }
        _ => Err("see the head of examples/stand.rs".into()),
    }
}
