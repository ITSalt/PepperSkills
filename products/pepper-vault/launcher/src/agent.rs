//! The part that runs under the account of the agent, one process for each connection.
//!
//! launchd starts it in an audit session of its own when the owner connects, so nothing here
//! ever has the rights, the environment or the terminal of the owner.
use crate::wire::{self, Request};
use crate::{During, Result};
use pepper_vault_launcher::{ACCOUNT, BASE, Installation, TASK};
use rustix::io::{FdFlags, fcntl_dupfd_cloexec, fcntl_setfd};
use rustix::net::{SendAncillaryBuffer, SendAncillaryMessage, SendFlags, sendmsg};
use rustix::process::{Pid, Signal};
use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
use std::fs::{self, File};
use std::io::{self, IoSlice, Read, Write};
use std::mem::MaybeUninit;
use std::os::fd::AsFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::net::UnixStream;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::Duration;

pub fn run() -> Result<u8> {
    // launchd hands the connection over as the three standard descriptors.
    let control = fcntl_dupfd_cloexec(rustix::stdio::stdin(), 3).during("the connection")?;
    let mut control = UnixStream::from(control);
    let nothing = File::options()
        .read(true)
        .write(true)
        .open("/dev/null")
        .during("/dev/null")?;
    rustix::stdio::dup2_stdin(&nothing).during("standard input")?;
    rustix::stdio::dup2_stdout(&nothing).during("standard output")?;
    rustix::stdio::dup2_stderr(&nothing).during("standard error")?;
    if let Err(reason) = serve(&mut control) {
        let _ = control.write_all(&[wire::FAILED]);
        let _ = control.write_all(reason.as_bytes());
        return Ok(1);
    }
    Ok(0)
}

fn serve(control: &mut UnixStream) -> Result<()> {
    let installation = Installation::load().during("the installation")?;
    let me = Me::new(&installation)?;
    // Whatever an earlier session could have left, before anything of this one exists.
    me.end_everything()?;
    let request = Request::read(control).during("the request")?;
    if request.command.is_empty() {
        return control.write_all(&[wire::QUIET]).during("the answer");
    }
    let home = Path::new(BASE).join("home");
    let mut directory = home.clone();
    if !request.project.is_empty() {
        if !wire::usable(&request.project) {
            return Err("a project name that is not usable".into());
        }
        directory = Path::new(BASE).join("work").join(&request.project);
        if request.bundle > 0 {
            copy(control, &request, &home, &directory)?;
        }
    }

    let terminal = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY).during("a terminal")?;
    fcntl_setfd(&terminal, FdFlags::CLOEXEC).during("a terminal")?;
    grantpt(&terminal).during("a terminal")?;
    unlockpt(&terminal).during("a terminal")?;
    let name = ptsname(&terminal, Vec::new()).during("a terminal")?;
    let inner = File::options()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NOCTTY)
        .open(std::ffi::OsStr::from_bytes(name.to_bytes()))
        .during("a terminal")?;

    let descriptors = [terminal.as_fd()];
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut extra = SendAncillaryBuffer::new(&mut space);
    extra.push(SendAncillaryMessage::ScmRights(&descriptors));
    let letter = [IoSlice::new(&[wire::TERMINAL])];
    sendmsg(&*control, &letter, &mut extra, SendFlags::empty()).during("the terminal")?;
    drop(terminal);
    // The owner sets the size of the terminal, notes the session and says so with one byte.
    control.read_exact(&mut [0]).during("the start")?;

    let mut command = environment(&request.command[0], &home);
    command.args(&request.command[1..]).current_dir(&directory);
    if wire::usable(&request.term) {
        command.env("TERM", &request.term);
    }
    // Not secrets: a request names both, and the application knows them from the owner.
    command.env("PEPPER_VAULT_ATTEMPT", &request.attempt);
    command.env("PEPPER_VAULT_TASK", TASK);
    let copy = || inner.try_clone().during("a terminal");
    command.stdin(copy()?).stdout(copy()?).stderr(copy()?);
    drop(inner);
    // SAFETY: only calls that are safe between fork and exec.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() < 0 || libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = command.spawn().during(&request.command[0])?;
    drop(command);

    // The owner has nothing more to say. The end of the connection is the end of the session.
    let mut watched = control.try_clone().during("the connection")?;
    thread::spawn(move || {
        while watched.read(&mut [0]).is_ok_and(|count| count > 0) {}
        // Again and again: this process has to stay until the command is gone.
        while me.end_everything().is_err() {}
    });
    let status = child.wait().during("the command")?;
    me.end_everything()?;
    let code = status
        .code()
        .unwrap_or_else(|| 128 + status.signal().unwrap_or(0));
    control
        .write_all(&[wire::ENDED, code as u8])
        .during("the answer")
}

/// Everything that a program of the agent finds in its environment.
fn environment(program: &str, home: &Path) -> Command {
    let mut command = Command::new(program);
    command.env_clear();
    let own = home.join(".local/bin");
    command.env("HOME", home);
    command.env("TMPDIR", home.join("tmp"));
    command.envs([
        ("USER", ACCOUNT),
        ("LOGNAME", ACCOUNT),
        ("SHELL", "/bin/zsh"),
    ]);
    command.envs([("LANG", "en_US.UTF-8"), ("TERM", "xterm-256color")]);
    command.env(
        "PATH",
        format!(
            "{BASE}/bin:{}:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin",
            own.display()
        ),
    );
    // Where to ask. It opens nothing by itself.
    command.env("PEPPER_VAULT_SOCKET", Installation::socket());
    command
}

/// Make the copy of the project from what the owner sent. It has the commits of one branch
/// and the tags, no settings and no address of a server.
fn copy(from: &mut impl Read, request: &Request, home: &Path, to: &Path) -> Result<()> {
    let bundle = home.join(".copy.bundle");
    // On the same volume, so that the finished copy appears at once.
    let draft: PathBuf = to.with_file_name(format!(".new-{}", request.project));
    let _ = fs::remove_dir_all(&draft);
    let mut file = File::create(&bundle).during("the copy")?;
    let count = io::copy(&mut from.take(request.bundle), &mut file).during("the copy")?;
    if count != request.bundle {
        return Err("the copy of the project arrived in part".into());
    }
    let git = |words: &[&std::ffi::OsStr]| -> Result<()> {
        let answer = environment("git", home)
            .args(words)
            .output()
            .during("git")?;
        if answer.status.success() {
            return Ok(());
        }
        Err(format!("git: {}", String::from_utf8_lossy(&answer.stderr)))
    };
    git(&[
        "clone".as_ref(),
        "-q".as_ref(),
        bundle.as_ref(),
        draft.as_ref(),
    ])?;
    let place = ["-C".as_ref(), draft.as_ref()];
    git(&[
        &place[..],
        &["remote".as_ref(), "remove".as_ref(), "origin".as_ref()],
    ]
    .concat())?;
    fs::remove_file(&bundle).during("the copy")?;
    fs::rename(&draft, to).during("the copy")
}

/// Proof that this process runs under the account of the agent and no other.
#[derive(Clone, Copy)]
struct Me(u32);

impl Me {
    fn new(installation: &Installation) -> Result<Self> {
        let own = rustix::process::getuid().as_raw();
        let same = own == rustix::process::geteuid().as_raw();
        if !cfg!(target_os = "macos") || !same || own != installation.agent {
            return Err("this part runs under the account of the agent only".into());
        }
        Ok(Self(own))
    }

    /// End every process of this account besides this one.
    ///
    /// launchd starts the helpers of macOS for the account again when it likes. They are
    /// killed as well, but one that is back is no reason to go on.
    fn end_everything(self) -> Result<()> {
        let mut quiet = 0;
        for _ in 0..400 {
            let others = processes(self.0).during("the processes of the agent")?;
            for pid in &others {
                // Without the rights of root this reaches nobody else's process.
                let _ = rustix::process::kill_process(*pid, Signal::KILL);
            }
            // Twice: a process may have started another one during the first look.
            let own = others.iter().any(|pid| !helper(*pid));
            quiet = if own { 0 } else { quiet + 1 };
            if quiet == 2 {
                return Ok(());
            }
            thread::sleep(Duration::from_millis(25));
        }
        Err("processes of the agent do not end".into())
    }
}

/// The processes of an account by either of their numbers, without this one.
#[cfg(target_os = "macos")]
fn processes(account: u32) -> io::Result<Vec<Pid>> {
    // From sys/proc_info.h: the effective and the real account.
    const KINDS: [u32; 2] = [4, 5];
    let mut found = Vec::new();
    for kind in KINDS {
        let mut pids = vec![0i32; 1 << 16];
        let size = size_of_val(&pids[..]) as i32;
        // SAFETY: the pointer and the size describe the same writable numbers.
        let used = unsafe { libc::proc_listpids(kind, account, pids.as_mut_ptr().cast(), size) };
        if used < 0 {
            return Err(io::Error::last_os_error());
        }
        pids.truncate(used as usize / size_of::<i32>());
        found.extend(pids.into_iter().filter_map(Pid::from_raw));
    }
    found.retain(|pid| *pid != rustix::process::getpid());
    Ok(found)
}

/// Whether the program is one that only macOS itself can put there and starts on its own.
#[cfg(target_os = "macos")]
fn helper(pid: Pid) -> bool {
    let mut path = [0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: the pointer and the size describe the same writable bytes.
    let used = unsafe {
        libc::proc_pidpath(
            pid.as_raw_nonzero().get(),
            path.as_mut_ptr().cast(),
            path.len() as u32,
        )
    };
    let path = &path[..usize::try_from(used).unwrap_or(0)];
    [&b"/System/"[..], b"/usr/libexec/", b"/usr/sbin/"]
        .iter()
        .any(|place| path.starts_with(place))
}

#[cfg(not(target_os = "macos"))]
fn helper(_: Pid) -> bool {
    false
}

#[cfg(not(target_os = "macos"))]
fn processes(_: u32) -> io::Result<Vec<Pid>> {
    Err(io::ErrorKind::Unsupported.into())
}
