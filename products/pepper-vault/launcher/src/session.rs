//! The part of a session that runs in the terminal of the owner.
use crate::wire::{self, Request};
use crate::{During, Result};
use pepper_vault_launcher::{BASE, Installation, identify};
use rustix::fs::{FlockOperation, flock};
use rustix::net::{RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, recvmsg};
use rustix::termios::{
    OptionalActions, Termios, isatty, tcgetattr, tcgetwinsize, tcsetattr, tcsetwinsize,
};
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, IoSliceMut, Read, Seek, Write};
use std::mem::MaybeUninit;
use std::os::fd::OwnedFd;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::Command;
use std::thread;
use std::time::Duration;

/// Open a session, wait for its end and return the exit code of the command.
pub fn open(project: Option<&Path>, command: &[&str]) -> Result<u8> {
    let installation = Installation::load().during("no environment of the agent is installed")?;
    if rustix::process::getuid().as_raw() != installation.owner {
        return Err("only the person who installed the environment can open a session".into());
    }
    let mut lock = lock()?;
    let attempt = Command::new("/usr/bin/uuidgen")
        .output()
        .during("uuidgen")?;
    let attempt = String::from_utf8_lossy(&attempt.stdout)
        .trim()
        .to_lowercase();
    if attempt.is_empty() {
        return Err("uuidgen gave no number for this session".into());
    }
    let mut request = Request {
        attempt,
        command: command.iter().map(|word| word.to_string()).collect(),
        term: std::env::var("TERM").unwrap_or_default(),
        ..Request::default()
    };
    let mut bundle = None;
    if let Some(project) = project {
        (request.project, bundle) = copy(project)?;
    }
    if let Some(file) = &bundle {
        request.bundle = file.metadata().during("the copy")?.len();
    }
    let code = talk(&installation, &mut lock, &request, bundle);
    // Also after an error, and even if the agent ended its own part of the session: a new
    // process of the job ends what is left and says so.
    let quiet = quiet();
    let _ = lock.set_len(0);
    let code = code?;
    quiet.map(|()| code)
}

/// One session at a time. The lock ends with this process, however it ends.
fn lock() -> Result<File> {
    let file = File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(Installation::session())
        .during("the session")?;
    // The application looks at the lock for a moment whenever the agent connects.
    for _ in 0..20 {
        if flock(&file, FlockOperation::NonBlockingLockExclusive).is_ok() {
            file.set_len(0).during("the session")?;
            return Ok(file);
        }
        thread::sleep(Duration::from_millis(50));
    }
    Err("a session is open already".into())
}

fn connect(request: &Request) -> Result<UnixStream> {
    let path = Path::new(BASE).join("start.sock");
    let mut control = UnixStream::connect(path).during("the job of the agent does not answer")?;
    request.write(&mut control).during("the job of the agent")?;
    Ok(control)
}

/// Make sure that nothing runs under the account of the agent.
fn quiet() -> Result<()> {
    let mut reason = String::new();
    for _ in 0..3 {
        let mut answer = Vec::new();
        connect(&Request::default())?
            .read_to_end(&mut answer)
            .during("the job of the agent")?;
        if answer == [wire::QUIET] {
            return Ok(());
        }
        reason = String::from_utf8_lossy(answer.get(1..).unwrap_or_default()).into();
    }
    Err(format!("THE SESSION MAY STILL RUN: {reason}"))
}

fn talk(
    installation: &Installation,
    lock: &mut File,
    request: &Request,
    bundle: Option<File>,
) -> Result<u8> {
    let mut control = connect(request)?;
    if let Some(mut bundle) = bundle {
        io::copy(&mut bundle, &mut control).during("the copy of the project")?;
    }
    let terminal = terminal(&mut control)?;
    // The kernel says which session answered. The application lets in only this one.
    let peer = identify(&control).during("the session")?;
    if peer.account != installation.agent {
        return Err("another account answered in place of the agent".into());
    }
    lock.rewind().during("the session")?;
    write!(lock, "{} {}", peer.session, request.attempt).during("the session")?;

    let screen = io::stdin();
    let size = || tcgetwinsize(io::stdin()).ok();
    if let Some(size) = size() {
        let _ = tcsetwinsize(&terminal, size);
    }
    let _raw = isatty(&screen).then(Raw::new).transpose()?;
    let terminal = File::from(terminal);
    let (mut input, resized) = (clone(&terminal)?, clone(&terminal)?);
    let output = thread::spawn(move || relay(&terminal, &mut io::stdout()));
    thread::spawn(move || relay(io::stdin(), &mut input));
    thread::spawn(move || {
        let mut last = size();
        while last.is_some() {
            thread::sleep(Duration::from_millis(300));
            let now = size();
            if let (Some(now), true) = (now, now != last) {
                let _ = tcsetwinsize(&resized, now);
            }
            last = now;
        }
    });
    control.write_all(b"\n").during("the session")?;

    let mut answer = Vec::new();
    control.read_to_end(&mut answer).during("the session")?;
    match answer[..] {
        [wire::ENDED, code] => {
            // Everything that held the other end of the terminal is gone, so this ends as
            // well. Without this answer something may hold it still.
            let _ = output.join();
            Ok(code)
        }
        [wire::FAILED, ref reason @ ..] => Err(String::from_utf8_lossy(reason).into()),
        _ => Err("the session ended without an answer".into()),
    }
}

fn clone(file: &File) -> Result<File> {
    file.try_clone().during("the terminal")
}

fn relay(mut from: impl Read, to: &mut impl Write) {
    let mut bytes = [0; 1 << 14];
    while let Ok(count @ 1..) = from.read(&mut bytes) {
        if to
            .write_all(&bytes[..count])
            .and_then(|()| to.flush())
            .is_err()
        {
            return;
        }
    }
}

/// The terminal of the session, or the reason why there is none.
fn terminal(control: &mut UnixStream) -> Result<OwnedFd> {
    let mut letter = [0];
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut extra = RecvAncillaryBuffer::new(&mut space);
    let mut place = [IoSliceMut::new(&mut letter)];
    recvmsg(&*control, &mut place, &mut extra, RecvFlags::empty()).during("the session")?;
    for message in extra.drain() {
        if let RecvAncillaryMessage::ScmRights(mut descriptors) = message
            && let Some(terminal) = descriptors.next()
        {
            return Ok(terminal);
        }
    }
    let mut reason = String::new();
    let _ = control.read_to_string(&mut reason);
    Err(format!("the session did not start: {reason}"))
}

/// Keys go to the session one by one, Control-C included, until this is dropped.
struct Raw(Termios);

impl Raw {
    fn new() -> Result<Self> {
        let before = tcgetattr(io::stdin()).during("the terminal")?;
        let mut raw = before.clone();
        raw.make_raw();
        tcsetattr(io::stdin(), OptionalActions::Now, &raw).during("the terminal")?;
        Ok(Self(before))
    }
}

impl Drop for Raw {
    fn drop(&mut self) {
        let _ = tcsetattr(io::stdin(), OptionalActions::Now, &self.0);
    }
}

/// The name of the copy to work in and, if the agent has none yet, a Git bundle to make it.
fn copy(project: &Path) -> Result<(String, Option<File>)> {
    let project = project.canonicalize().during("the project")?;
    let name = project.file_name().and_then(|name| name.to_str());
    let name = name.filter(|name| wire::usable(name)).ok_or(
        "the name of the project directory needs Latin letters, digits, dots, dashes and \
         underscores only",
    )?;
    let source = Installation::channel().join(format!("{name}.from"));
    let path = project
        .to_str()
        .ok_or("the path of the project is not text")?;
    let work = Path::new(BASE).join("work").join(name);
    if work.symlink_metadata().is_ok() {
        if fs::read_to_string(&source).unwrap_or_default() != path {
            return Err(format!("{} is a copy of another project", work.display()));
        }
        eprintln!("The agent continues in its copy {}", work.display());
        return Ok((name.into(), None));
    }
    let bundle = Installation::channel().join("bundle");
    let branch = pack(&project, &bundle)?;
    let file = File::open(&bundle).during("the copy")?;
    fs::remove_file(&bundle).during("the copy")?;
    fs::write(&source, path).during("the copy")?;
    eprintln!(
        "The agent gets a copy of the branch {branch} in {}. What is not committed stays here.",
        work.display()
    );
    Ok((name.into(), Some(file)))
}

/// Put the current branch of the repository into a file and return its name.
///
/// Git takes the repository around a directory if it has none of its own. The agent would get
/// more than the owner chose, so only the root of a repository will do.
fn pack(project: &Path, bundle: &Path) -> Result<String> {
    let git = |words: &[&OsStr]| {
        let answer = Command::new("git")
            // These would lead to another repository than the chosen one.
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .arg("-C")
            .arg(project)
            .args(words)
            .output();
        let answer = answer.during("git")?;
        if !answer.status.success() {
            return Err(format!("git: {}", String::from_utf8_lossy(&answer.stderr)));
        }
        let text = String::from_utf8_lossy(&answer.stdout);
        Ok(text.trim_end_matches('\n').to_string())
    };
    let root = git(&["rev-parse".as_ref(), "--show-toplevel".as_ref()])?;
    if Path::new(&root).canonicalize().during(&root)? != project {
        return Err(format!(
            "{} is a part of the repository {root}. The agent would get a copy of all of it. \
             If that is what you want, choose {root}",
            project.display()
        ));
    }
    // By its full name: a tag of the same name would bring its own history.
    let branch = git(&["symbolic-ref".as_ref(), "HEAD".as_ref()])?;
    git(&[
        "bundle".as_ref(),
        "create".as_ref(),
        "-q".as_ref(),
        bundle.as_ref(),
        "HEAD".as_ref(),
        branch.as_ref(),
    ])?;
    Ok(branch.trim_start_matches("refs/heads/").into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(place: &Path, words: &[&str]) -> String {
        let answer = Command::new("git")
            .args([
                "-c",
                "user.name=Owner",
                "-c",
                "user.email=owner@example.invalid",
            ])
            .args(words)
            .current_dir(place)
            .output()
            .unwrap();
        assert!(answer.status.success(), "{words:?}: {answer:?}");
        String::from_utf8(answer.stdout).unwrap()
    }

    /// A repository with two projects, on the branch `work`.
    fn repository(name: &str) -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!("pv-session-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("app")).unwrap();
        let root = root.canonicalize().unwrap();
        fs::write(root.join("app/main.txt"), "chosen").unwrap();
        fs::write(root.join("sibling.txt"), "not chosen").unwrap();
        git(&root, &["init", "-q", "-b", "work"]);
        git(&root, &["add", "."]);
        git(&root, &["commit", "-q", "-m", "first"]);
        root
    }

    #[test]
    fn a_part_of_a_repository_is_refused_and_its_root_is_named() {
        let root = repository("part");
        let bundle = root.join("bundle");
        let reason = pack(&root.join("app"), &bundle).unwrap_err();
        assert!(
            reason.contains(&format!("choose {}", root.display())),
            "{reason}"
        );
        assert!(!bundle.exists());
        assert_eq!(pack(&root, &bundle).unwrap(), "work");
        assert!(bundle.exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_copy_has_the_current_branch_and_no_other_history() {
        let root = repository("history");
        git(&root, &["switch", "-q", "--orphan", "other"]);
        git(&root, &["commit", "-q", "--allow-empty", "-m", "unrelated"]);
        for tag in ["v1", "work"] {
            git(&root, &["tag", tag]);
        }
        git(&root, &["switch", "-q", "work"]);
        let bundle = root.join("bundle");
        assert_eq!(pack(&root, &bundle).unwrap(), "work");
        let heads = git(&root, &["bundle", "list-heads", "bundle"]);
        let own = git(&root, &["rev-parse", "refs/heads/work"]);
        let own = own.trim();
        assert_eq!(heads, format!("{own} HEAD\n{own} refs/heads/work\n"));
        fs::remove_dir_all(root).unwrap();
    }
}
