//! `run.profile`: start one pinned program once, with the values of the owner.
//!
//! Only [`Outcome`] leaves this module. What the program prints is thrown away.
use sha2::{Digest, Sha256};
use std::fmt;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

/// The contract allows a check no more time than this.
const LONGEST: Duration = Duration::from_secs(60);

/// How the program gets one value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Delivery {
    /// In the environment variable of this name.
    Variable(String),
    /// As its standard input, for one value at most.
    Input,
}

/// What the owner registered. Nothing in it comes from the agent.
#[derive(Clone, Debug)]
pub struct Profile {
    /// A program of its own, not a script: an interpreter would not be pinned with it.
    pub program: PathBuf,
    /// SHA-256 of the program, see [`digest`].
    pub digest: [u8; 32],
    /// Every account can see these.
    pub arguments: Vec<String>,
    /// One for each value, in the same order.
    pub deliveries: Vec<Delivery>,
    pub limit: Duration,
}

/// How the one run ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Passed,
    Failed,
    TimedOut,
}

/// Why nothing was started.
#[derive(Debug)]
pub enum Refused {
    /// The program is not the pinned one.
    Changed,
    /// Somebody besides the owner and the administrators could replace it.
    Unprotected(PathBuf),
    /// The profile does not fit the values, or asks for what the contract does not allow.
    Profile(&'static str),
    System(io::Error),
}

impl fmt::Display for Refused {
    fn fmt(&self, to: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Changed => write!(to, "the program is not the pinned one"),
            Self::Unprotected(path) => write!(to, "others may change {}", path.display()),
            Self::Profile(reason) => write!(to, "{reason}"),
            Self::System(error) => write!(to, "{error}"),
        }
    }
}

impl From<io::Error> for Refused {
    fn from(error: io::Error) -> Self {
        Self::System(error)
    }
}

/// The digest to pin when the owner registers a program.
pub fn digest(program: &Path) -> Result<[u8; 32], Refused> {
    protected(program)?;
    let mut file = File::open(program)?;
    let mut start = [0; 2];
    file.read_exact(&mut start)?;
    if start == *b"#!" {
        return Err(Refused::Profile(
            "a script has no digest of its interpreter",
        ));
    }
    let mut hash = Sha256::new_with_prefix(start);
    io::copy(&mut file, &mut hash)?;
    Ok(hash.finalize().into())
}

/// Start the program once. The values are used up whatever happens.
///
/// This blocks for up to the limit of the profile.
pub fn run(profile: &Profile, values: Vec<Vec<u8>>) -> Result<Outcome, Refused> {
    run_as(profile, values, confined)
}

fn run_as(
    profile: &Profile,
    values: Vec<Vec<u8>>,
    command: fn(&Profile) -> Result<Command, Refused>,
) -> Result<Outcome, Refused> {
    if values.len() != profile.deliveries.len() {
        return Err(Refused::Profile(
            "another number of values than the profile has",
        ));
    }
    if profile.limit.is_zero() || profile.limit > LONGEST {
        return Err(Refused::Profile("a time limit beyond 60 seconds"));
    }
    let mut command = command(profile)?;
    command
        .args(&profile.arguments)
        .env_clear()
        .current_dir("/");
    let mut input = None;
    for (delivery, value) in profile.deliveries.iter().zip(values) {
        match delivery {
            Delivery::Variable(name) => {
                if !usable(name) || command.get_envs().any(|(known, _)| known == name.as_str()) {
                    return Err(Refused::Profile("a variable name that is not allowed"));
                }
                if value.contains(&0) {
                    return Err(Refused::Profile("a value that no variable can hold"));
                }
                command.env(name, std::ffi::OsString::from_vec(value));
            }
            Delivery::Input if input.is_some() => {
                return Err(Refused::Profile("two values for one input"));
            }
            Delivery::Input => input = Some(value),
        }
    }
    command
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    detach(&mut command);
    // Last, so that as little as possible happens between the look and the start. Only the
    // owner and the administrators can change the program in between.
    if digest(&profile.program)? != profile.digest {
        return Err(Refused::Changed);
    }
    let mut child = command.spawn()?;
    drop(command);
    if let (Some(value), Some(mut pipe)) = (input, child.stdin.take()) {
        // A program that does not read would hold up the time limit. It ends the pipe when it
        // ends itself.
        thread::spawn(move || pipe.write_all(&value));
    }
    Ok(match wait(&mut child, Instant::now() + profile.limit)? {
        Some(status) if status.success() => Outcome::Passed,
        Some(_) => Outcome::Failed,
        None => Outcome::TimedOut,
    })
}

/// The program gets no terminal of the owner, and nothing that the application has open.
pub(crate) fn detach(command: &mut Command) {
    // SAFETY: only calls that are safe between fork and exec.
    unsafe {
        command.pre_exec(|| {
            libc::setsid();
            for number in 3..65536 {
                libc::fcntl(number, libc::F_SETFD, libc::FD_CLOEXEC);
            }
            Ok(())
        });
    }
}

/// The end of the program, or none if it had to be killed at this time.
pub(crate) fn wait(child: &mut Child, end: Instant) -> io::Result<Option<ExitStatus>> {
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        if Instant::now() >= end {
            child.kill()?;
            child.wait()?;
            return Ok(None);
        }
        thread::sleep(Duration::from_millis(20));
    }
}

/// Under Seatbelt: no network, no other program, no file besides the program and what the
/// system gives every process. The profile has no secret, so it may be an argument.
#[cfg(target_os = "macos")]
fn confined(profile: &Profile) -> Result<Command, Refused> {
    let path = profile
        .program
        .to_str()
        .filter(|path| !path.contains(['"', '\\']));
    let path = path.ok_or(Refused::Profile(
        "a program path that the system cannot name",
    ))?;
    let mut command = Command::new("/usr/bin/sandbox-exec");
    command.arg("-p").arg(format!(
        "(version 1)(deny default)(import \"system.sb\")(deny network*)\
         (allow process-exec (literal \"{path}\"))\
         (allow file-read* file-map-executable (literal \"{path}\"))"
    ));
    command.arg(path);
    Ok(command)
}

#[cfg(not(target_os = "macos"))]
fn confined(_: &Profile) -> Result<Command, Refused> {
    Err(Refused::System(io::ErrorKind::Unsupported.into()))
}

/// Names that a program reads as its own settings. A loader reads none of these.
fn usable(name: &str) -> bool {
    let known = |c: char| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_';
    name.starts_with(|c: char| c.is_ascii_uppercase())
        && name.chars().all(known)
        && !name.starts_with("DYLD_")
        && !name.starts_with("LD_")
}

/// The program and every directory above it belong to the owner or to root, and nobody else
/// may write there.
fn protected(program: &Path) -> Result<(), Refused> {
    if program.canonicalize()? != program {
        return Err(Refused::Profile("a program path with a link in it"));
    }
    if !program.metadata()?.is_file() {
        return Err(Refused::Profile("the program is not a file"));
    }
    let owner = rustix::process::geteuid().as_raw();
    for path in program.ancestors() {
        let info = path.symlink_metadata()?;
        // The groups wheel and admin: administrators.
        let group = info.mode() & 0o020 != 0 && ![0, 80].contains(&info.gid());
        if ![0, owner].contains(&info.uid()) || info.mode() & 0o002 != 0 || group {
            return Err(Refused::Unprotected(path.into()));
        }
    }
    Ok(())
}

use std::os::unix::ffi::OsStringExt;

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// These tests watch the launcher. What macOS refuses is tried in ci/walk.
    fn bare(profile: &Profile) -> Result<Command, Refused> {
        Ok(Command::new(&profile.program))
    }

    fn shell(script: &str, deliveries: Vec<Delivery>) -> Profile {
        let program = Path::new("/bin/sh").canonicalize().unwrap();
        Profile {
            digest: digest(&program).unwrap(),
            program,
            arguments: vec!["-c".into(), script.into()],
            deliveries,
            limit: Duration::from_secs(10),
        }
    }

    fn variable(name: &str) -> Vec<Delivery> {
        vec![Delivery::Variable(name.into())]
    }

    fn scratch(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("pv-launcher-{}-{name}", std::process::id()));
        let _ = fs::remove_file(&path);
        path
    }

    #[test]
    fn values_arrive_and_the_outcome_is_all_that_returns() {
        let by_name = shell("test \"$TOKEN\" = synthetic", variable("TOKEN"));
        let by_input = shell("test \"$(cat)\" = synthetic", vec![Delivery::Input]);
        for profile in [by_name, by_input] {
            for (value, outcome) in [("synthetic", Outcome::Passed), ("other", Outcome::Failed)] {
                let values = vec![value.into()];
                assert_eq!(run_as(&profile, values, bare).unwrap(), outcome);
            }
        }
    }

    #[test]
    fn starts_once_with_nothing_else_in_the_environment() {
        let seen = scratch("environment");
        // A shell sets a few names itself, so it is asked for one that this test has.
        assert!(std::env::var_os("PATH").is_some() && std::env::var_os("HOME").is_some());
        let script = format!(
            "echo \"$TOKEN:$HOME:$CARGO_MANIFEST_DIR\" >> {}",
            seen.display()
        );
        let profile = shell(&script, variable("TOKEN"));
        assert_eq!(
            run_as(&profile, vec!["a".into()], bare).unwrap(),
            Outcome::Passed
        );
        assert_eq!(fs::read_to_string(&seen).unwrap(), "a::\n");
        fs::remove_file(seen).unwrap();
    }

    #[test]
    fn descriptors_of_the_application_stay_with_it() {
        let file = File::open("/dev/null").unwrap();
        let number = rustix::io::fcntl_dupfd_cloexec(&file, 200).unwrap();
        rustix::io::fcntl_setfd(&number, rustix::io::FdFlags::empty()).unwrap();
        let script = format!(
            "! test -e /dev/fd/{}",
            std::os::fd::AsRawFd::as_raw_fd(&number)
        );
        assert_eq!(
            run_as(&shell(&script, vec![]), vec![], bare).unwrap(),
            Outcome::Passed
        );
    }

    #[test]
    fn time_limit_ends_the_program_even_if_it_does_not_read() {
        let mut profile = shell("exec sleep 30", vec![Delivery::Input]);
        profile.limit = Duration::from_millis(200);
        let start = Instant::now();
        let outcome = run_as(&profile, vec![vec![b'a'; 1 << 20]], bare).unwrap();
        assert_eq!(outcome, Outcome::TimedOut);
        assert!(start.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn another_program_is_not_started() {
        let seen = scratch("changed");
        let mut profile = shell(&format!("touch {}", seen.display()), vec![]);
        profile.digest[0] ^= 1;
        assert!(matches!(
            run_as(&profile, vec![], bare),
            Err(Refused::Changed)
        ));
        assert!(!seen.exists());
    }

    #[test]
    fn a_program_that_others_may_replace_and_a_script_are_refused() {
        // The temporary directory may belong to everybody, the file does in any case.
        let path = scratch("open").parent().unwrap().canonicalize().unwrap();
        let path = path.join(format!("pv-launcher-open-{}", std::process::id()));
        fs::write(&path, "#!/bin/sh\n").unwrap();
        fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o777)).unwrap();
        assert!(matches!(digest(&path), Err(Refused::Unprotected(_))));
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn profiles_beyond_the_contract_are_refused() {
        let one = || vec![b"a".to_vec()];
        for name in [
            "DYLD_INSERT_LIBRARIES",
            "LD_PRELOAD",
            "path",
            "",
            "A=B",
            "_A",
        ] {
            let answer = run_as(&shell("true", variable(name)), one(), bare);
            assert!(matches!(answer, Err(Refused::Profile(_))), "{name}");
        }
        let twice = shell("true", vec![Delivery::Input, Delivery::Input]);
        assert!(run_as(&twice, vec![vec![], vec![]], bare).is_err());
        assert!(run_as(&shell("true", vec![]), one(), bare).is_err());
        let mut long = shell("true", vec![]);
        long.limit = Duration::from_secs(61);
        assert!(run_as(&long, vec![], bare).is_err());
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn nothing_runs_without_the_profile_of_the_system() {
        assert!(run(&shell("true", vec![]), vec![]).is_err());
    }
}
