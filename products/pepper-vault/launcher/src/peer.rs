//! The channel of the agent and who is at its other end.
//!
//! Every answer comes from the kernel. Nothing that the other side sends takes part.
use crate::Installation;
use rustix::fs::{FlockOperation, flock};
use std::fmt;
use std::fs::{self, File, Permissions};
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};

/// The agent in its open session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Peer {
    pub process: Process,
    /// The attempt that the command of the owner began with this session, a UUID. The agent
    /// finds the same one in `PEPPER_VAULT_ATTEMPT`.
    pub attempt: String,
}

/// The process at the other end of a connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Process {
    pub account: u32,
    /// The audit session. The system gives each session of the agent a number of its own, and
    /// a process without the rights of root cannot take another one.
    pub session: i32,
}

/// Why somebody is not let in.
#[derive(Debug)]
pub enum Stranger {
    /// Not the account of the agent.
    Account(u32),
    /// The account of the agent, but not in the session that is open now.
    Session(i32),
    /// The system does not tell, for example because the process has ended.
    Unknown(io::Error),
}

impl fmt::Display for Stranger {
    fn fmt(&self, to: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Account(number) => write!(to, "account {number} is not the agent"),
            Self::Session(number) => write!(to, "session {number} is not the open one"),
            Self::Unknown(error) => write!(to, "the other end is not known: {error}"),
        }
    }
}

/// The account and the session of the process that used the other end last.
#[cfg(target_os = "macos")]
pub fn identify(stream: &UnixStream) -> io::Result<Process> {
    use std::os::fd::AsRawFd;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Token([u32; 8]);
    #[link(name = "bsm")]
    unsafe extern "C" {
        fn audit_token_to_euid(token: Token) -> libc::uid_t;
        fn audit_token_to_asid(token: Token) -> libc::pid_t;
    }

    let mut token = Token([0; 8]);
    let mut size = size_of::<Token>() as libc::socklen_t;
    // SAFETY: the pointer and the size describe the same writable value.
    let code = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_LOCAL,
            libc::LOCAL_PEERTOKEN,
            (&raw mut token).cast(),
            &mut size,
        )
    };
    if code != 0 {
        return Err(io::Error::last_os_error());
    }
    if size as usize != size_of::<Token>() {
        return Err(io::Error::other("an audit token of another size"));
    }
    // SAFETY: both only read the value that they are given.
    Ok(unsafe {
        Process {
            account: audit_token_to_euid(token),
            session: audit_token_to_asid(token),
        }
    })
}

/// Only macOS has the environment of the agent so far.
#[cfg(not(target_os = "macos"))]
pub fn identify(_: &UnixStream) -> io::Result<Process> {
    Err(io::ErrorKind::Unsupported.into())
}

/// The account that made the connection. It stays the same if another process uses it later.
#[cfg(target_os = "macos")]
fn connected(stream: &UnixStream) -> io::Result<u32> {
    use std::os::fd::AsRawFd;
    let (mut user, mut group) = (0, 0);
    // SAFETY: both pointers lead to writable numbers.
    match unsafe { libc::getpeereid(stream.as_raw_fd(), &mut user, &mut group) } {
        0 => Ok(user),
        _ => Err(io::Error::last_os_error()),
    }
}

#[cfg(not(target_os = "macos"))]
fn connected(_: &UnixStream) -> io::Result<u32> {
    Err(io::ErrorKind::Unsupported.into())
}

/// The number and the attempt of the open session. None if the command of the owner does not
/// hold one open.
pub fn open_session() -> io::Result<Option<(i32, String)>> {
    let file = File::open(Installation::session())?;
    match flock(&file, FlockOperation::NonBlockingLockShared) {
        Err(rustix::io::Errno::WOULDBLOCK) => {
            let text = io::read_to_string(file)?;
            let parts = text.split_once(' ');
            Ok(parts.and_then(|(number, attempt)| Some((number.parse().ok()?, attempt.into()))))
        }
        answer => Ok(answer.map(|()| None)?),
    }
}

/// The socket of the application. Only the account of the agent can reach it besides the owner,
/// and only the open session of the agent is let in.
pub struct Door {
    listener: UnixListener,
    agent: u32,
}

impl Door {
    pub fn open(installation: &Installation) -> io::Result<Self> {
        let path = Installation::socket();
        if UnixStream::connect(&path).is_ok() {
            return Err(io::ErrorKind::AddrInUse.into());
        }
        match fs::remove_file(&path) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        let listener = UnixListener::bind(&path)?;
        // On macOS a file gets the group of its directory, and that is the group of the agent.
        fs::set_permissions(&path, Permissions::from_mode(0o660))?;
        Ok(Self {
            listener,
            agent: installation.agent,
        })
    }

    /// Wait for the next connection. One that is refused must be dropped without an answer.
    pub fn accept(&self) -> io::Result<(UnixStream, Result<Peer, Stranger>)> {
        let (stream, _) = self.listener.accept()?;
        let peer = self.admit(&stream);
        Ok((stream, peer))
    }

    /// For a server that accepts connections itself. Ask again before each request.
    pub fn admit(&self, stream: &UnixStream) -> Result<Peer, Stranger> {
        let account = connected(stream).map_err(Stranger::Unknown)?;
        let process = identify(stream).map_err(Stranger::Unknown)?;
        for account in [account, process.account] {
            if account != self.agent {
                return Err(Stranger::Account(account));
            }
        }
        match open_session().map_err(Stranger::Unknown)? {
            Some((open, attempt)) if open == process.session => Ok(Peer { process, attempt }),
            _ => Err(Stranger::Session(process.session)),
        }
    }

    pub fn listener(&self) -> &UnixListener {
        &self.listener
    }
}

impl Drop for Door {
    fn drop(&mut self) {
        let _ = fs::remove_file(Installation::socket());
    }
}
