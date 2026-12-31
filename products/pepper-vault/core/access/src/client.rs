//! The side of the agent. It holds no rights: it only carries a call to the
//! application of the owner.
use crate::wire::{self, Answer, Code, Method};

/// Where the session finds the socket. The path is not a secret. Without it the
/// command takes the socket that `relay` opens on a server.
pub const SOCKET: &str = "PEPPER_VAULT_SOCKET";

/// The socket on a server, in a directory of its own.
#[cfg(unix)]
pub(crate) fn on_server() -> Option<std::path::PathBuf> {
    let home = std::env::var_os("HOME").filter(|home| !home.is_empty())?;
    Some(std::path::Path::new(&home).join(".pepper-vault/socket"))
}

/// Make one call. After `Unavailable` ask for the status: the request may have
/// arrived.
#[cfg(unix)]
pub fn call(method: Method, input: &[u8]) -> Result<Answer, Code> {
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream;

    wire::parse(method, input)?;
    let path = std::env::var_os(SOCKET).map(Into::into).or_else(on_server);
    let path = path.ok_or(Code::Unavailable)?;
    let exchange = || -> std::io::Result<Vec<u8>> {
        let mut stream = UnixStream::connect(path)?;
        let patience = Some(std::time::Duration::from_secs(10));
        stream.set_read_timeout(patience)?;
        stream.set_write_timeout(patience)?;
        let mut message = format!("{}\n", method.name()).into_bytes();
        message.extend(input);
        stream.write_all(&message)?;
        stream.shutdown(std::net::Shutdown::Write)?;
        let mut answer = Vec::new();
        stream.take(wire::LIMIT as u64).read_to_end(&mut answer)?;
        Ok(answer)
    };
    wire::decode(&exchange().map_err(|_| Code::Unavailable)?)
}

/// There is no confirmed boundary around an agent on this system yet.
#[cfg(not(unix))]
pub fn call(method: Method, input: &[u8]) -> Result<Answer, Code> {
    match wire::parse(method, input)? {
        wire::Call::Capabilities => Ok(Answer::Capabilities { enabled: false }),
        _ => Err(Code::Unsupported),
    }
}
