//! `api.call`: ask one pinned address once, with the key of the owner.
//!
//! Only [`Answer`] leaves this module. Headers and the body of the answer are thrown away.
use crate::executor::{detach, wait};
use std::fmt;
use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, ToSocketAddrs};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

/// The contract gives the name, the connection and the answer this time together.
const LONGEST: Duration = Duration::from_secs(10);

/// What the owner registered. Nothing in it comes from the agent, and the key is not in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    /// `https://HOST[:PORT][/PATH]`, without parameters.
    pub address: String,
    pub authorization: Authorization,
    /// The statuses that count as success. None named: every 2xx.
    pub accepted: Vec<u16>,
    /// The name may lead to an address that is private, local or reserved.
    pub private: bool,
}

/// How the server gets the key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Authorization {
    /// `Authorization: Bearer KEY`
    Bearer,
    /// The key alone in the header of this name.
    Header(String),
    /// The key is the password of this user.
    Basic(String),
}

/// How the one call ended, with the status if there was one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    Accepted(u16),
    /// Any other status, also if the connection broke during the rest of the answer. A redirect
    /// is one, and nobody follows it.
    Rejected(u16),
    /// The answer was not over in time, whatever its status. The server may have the key.
    TimedOut,
    /// The key has not left this computer: no such name, no connection, or a certificate that
    /// is not valid.
    NotSent,
    /// The connection broke later. The server may have the key.
    Broken,
}

/// Why nobody was asked: nothing was sent. The key is in none of these.
#[derive(Debug)]
pub enum Declined {
    NotHttps,
    Parameters,
    Address,
    Header,
    User,
    Statuses,
    Key,
    /// The name leads here, and the owner has not allowed that.
    Private(IpAddr),
    System(io::Error),
}

impl fmt::Display for Declined {
    fn fmt(&self, to: &mut fmt::Formatter<'_>) -> fmt::Result {
        to.write_str(match self {
            Self::NotHttps => "the address has to start with https://",
            Self::Parameters => "the address may not have parameters or a fragment",
            Self::Address => {
                "the address has to be https://HOST[:PORT]/PATH in plain Latin letters"
            }
            Self::Header => "the name of the header is not valid",
            Self::User => "the name of the user is not valid",
            Self::Statuses => "a status has to be 200 to 299 or 400 to 599",
            Self::Key => "the key is empty, or has a line break or a space around it",
            Self::Private(address) => return write!(to, "{address} is not a public address"),
            Self::System(error) => return write!(to, "{error}"),
        })
    }
}

impl From<io::Error> for Declined {
    fn from(error: io::Error) -> Self {
        Self::System(error)
    }
}

/// The parts of an address that is fit to be asked.
struct Target {
    host: String,
    port: u16,
    path: String,
}

/// These say how a message is sent or belong to the connection, and curl writes some of them
/// itself. A key in one of them would change the request.
fn reserved(name: &str) -> bool {
    const NAMES: [&str; 12] = [
        "accept",
        "connection",
        "content-length",
        "expect",
        "host",
        "http2-settings",
        "keep-alive",
        "te",
        "trailer",
        "transfer-encoding",
        "upgrade",
        "user-agent",
    ];
    let name = name.to_ascii_lowercase();
    NAMES.contains(&&*name) || name.starts_with("proxy-")
}

impl Request {
    /// Whether [`call`] would take this, for the moment when the owner registers it. Asks nobody.
    pub fn check(&self) -> Result<(), Declined> {
        self.target().map(drop)
    }

    fn target(&self) -> Result<Target, Declined> {
        let named = |name: &str| {
            !name.is_empty()
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
        };
        match &self.authorization {
            Authorization::Header(name) if !named(name) || reserved(name) => {
                return Err(Declined::Header);
            }
            Authorization::Basic(user) if user.contains(':') || user.contains(char::is_control) => {
                return Err(Declined::User);
            }
            _ => {}
        }
        let known = |status: &u16| matches!(status, 200..=299 | 400..=599);
        if !self.accepted.iter().all(known) {
            return Err(Declined::Statuses);
        }
        let rest = self.address.strip_prefix("https://");
        let rest = rest.ok_or(Declined::NotHttps)?;
        if rest.contains(['?', '#']) {
            return Err(Declined::Parameters);
        }
        let (place, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
        let (host, port) = match place.split_once(':') {
            Some((host, port)) => (host, port.parse().map_err(|_| Declined::Address)?),
            None => (place, 443),
        };
        // The system and curl read other ways to write a number differently.
        let last = host.rsplit('.').next().unwrap_or_default();
        let number = last.starts_with(|c: char| c.is_ascii_digit());
        let plain = |b: u8| b.is_ascii_alphanumeric() || b"-._~%!$&'()*+,;=:@/".contains(&b);
        if port == 0
            || !host.split('.').all(named)
            || number && host.parse::<Ipv4Addr>().is_err()
            || !path.bytes().all(plain)
        {
            return Err(Declined::Address);
        }
        Ok(Target {
            host: host.to_ascii_lowercase(),
            port,
            path: path.into(),
        })
    }

    fn accepts(&self, status: u16) -> bool {
        match self.accepted.is_empty() {
            true => (200..300).contains(&status),
            false => self.accepted.contains(&status),
        }
    }
}

/// Ask once. The key is used up whatever happens.
///
/// This blocks for up to 10 seconds and a little more.
pub fn call(request: &Request, key: Vec<u8>) -> Result<Answer, Declined> {
    call_with(request, key, look_up, None)
}

/// The same with the certificate of a test server. Never in the application.
#[cfg(feature = "trial")]
pub fn call_trusting(
    request: &Request,
    key: Vec<u8>,
    certificate: &Path,
) -> Result<Answer, Declined> {
    call_with(request, key, look_up, Some(certificate))
}

type LookUp = fn(&str, u16) -> io::Result<Vec<IpAddr>>;

fn look_up(host: &str, port: u16) -> io::Result<Vec<IpAddr>> {
    Ok((host, port).to_socket_addrs()?.map(|a| a.ip()).collect())
}

/// `trust`: the certificate of a test server.
fn call_with(
    request: &Request,
    key: Vec<u8>,
    look_up: LookUp,
    trust: Option<&Path>,
) -> Result<Answer, Declined> {
    let end = Instant::now() + LONGEST;
    let Target { host, port, path } = request.target()?;
    // curl would leave out a header with nothing but spaces in it.
    if key.is_empty() || key.iter().any(u8::is_ascii_control) || key.trim_ascii() != key {
        return Err(Declined::Key);
    }

    // The system may take longer than there is. It does not know the key.
    let (tell, told) = mpsc::channel();
    let name = host.clone();
    thread::spawn(move || tell.send(look_up(&name, port)));
    let addresses = match told.recv_timeout(LONGEST) {
        Ok(Ok(addresses)) if !addresses.is_empty() => addresses,
        Err(RecvTimeoutError::Timeout) => return Ok(Answer::TimedOut),
        _ => return Ok(Answer::NotSent),
    };
    if !request.private
        && let Some(address) = addresses.iter().find(|address| !public(**address))
    {
        return Err(Declined::Private(*address));
    }
    let addresses: Vec<_> = addresses
        .iter()
        .map(|address| match address {
            IpAddr::V4(address) => address.to_string(),
            IpAddr::V6(address) => format!("[{address}]"),
        })
        .collect();

    let left = end.saturating_duration_since(Instant::now());
    let mut settings = Settings::default();
    settings.set("url", format!("https://{host}:{port}{path}"));
    // curl asks nobody for the name again.
    settings.set("resolve", format!("{host}:{port}:{}", addresses.join(",")));
    settings.set("proto", "=https");
    settings.set("noproxy", "*");
    // Nothing that curl might repeat by itself.
    settings.set("http1.1", "");
    settings.set("globoff", "");
    settings.set("path-as-is", "");
    settings.set("max-time", format!("{:.3}", left.as_secs_f64().max(0.001)));
    settings.set("user-agent", "pepper-vault");
    settings.set("silent", "");
    settings.set("output", "/dev/null");
    settings.set("write-out", "%{http_code}");
    if let Some(trust) = trust {
        settings.set("cacert", trust.to_str().unwrap_or_default());
    }
    match &request.authorization {
        Authorization::Bearer => {
            settings.set("header", [b"Authorization: Bearer ", &key[..]].concat());
        }
        Authorization::Header(name) => {
            settings.set("header", [name.as_bytes(), b": ", &key].concat());
        }
        Authorization::Basic(user) => {
            settings.set("user", [user.as_bytes(), b":", &key].concat());
        }
    }

    // The program of the system, as for updates: it brings the protocols and the certificates.
    // `-q` leaves out the settings of the user. Everybody can see arguments, so the rest goes
    // through the pipe.
    let mut command = Command::new("/usr/bin/curl");
    command
        .args(["-q", "--config", "-"])
        .env_clear()
        .current_dir("/")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    detach(&mut command);
    let mut child = command.spawn()?;
    if let Some(mut pipe) = child.stdin.take() {
        // If curl has ended already, its status tells enough.
        let _ = pipe.write_all(&settings.0);
    }
    // curl keeps the time itself. This is for a curl that does not.
    let ended = match wait(&mut child, end + Duration::from_secs(1)) {
        Ok(Some(ended)) => ended,
        Ok(None) => return Ok(Answer::TimedOut),
        // From the start on nobody can say that nothing was sent.
        Err(_) => return Ok(Answer::Broken),
    };
    let mut status = String::new();
    if let Some(pipe) = child.stdout.take() {
        let _ = pipe.take(8).read_to_string(&mut status);
    }
    // An answer that only announces another one has a status below 200.
    let status = status.parse().ok().filter(|status| *status >= 200);
    Ok(match (ended.code(), status) {
        // Before any status: an answer that was not over in time proves nothing.
        (Some(28), _) => Answer::TimedOut,
        (Some(0), Some(status)) if request.accepts(status) => Answer::Accepted(status),
        (_, Some(status)) if !request.accepts(status) => Answer::Rejected(status),
        // No connection, no agreement on TLS, a certificate that is not valid, and no
        // certificates to compare it with. curl gives these up before it writes a request.
        (Some(7 | 35 | 51 | 60 | 77), None) => Answer::NotSent,
        _ => Answer::Broken,
    })
}

/// What curl reads from its standard input.
#[derive(Default)]
struct Settings(Vec<u8>);

impl Settings {
    /// An empty value is for an option that has none.
    fn set(&mut self, option: &str, value: impl AsRef<[u8]>) {
        self.0.extend(option.as_bytes());
        if !value.as_ref().is_empty() {
            self.0.extend(b" = \"");
            for byte in value.as_ref() {
                if b"\"\\".contains(byte) {
                    self.0.push(b'\\');
                }
                self.0.push(*byte);
            }
            self.0.push(b'"');
        }
        self.0.push(b'\n');
    }
}

/// An address of the public Internet. What is not known to be one is none.
fn public(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(address) => public_v4(address),
        IpAddr::V6(address) => match (address.to_ipv4_mapped(), address.segments()) {
            (Some(inner), _) => public_v4(inner),
            // NAT64: a network without IPv4 reaches it through these.
            (_, [0x64, 0xff9b, 0, 0, 0, 0, high, low]) => {
                public_v4((u32::from(high) << 16 | u32::from(low)).into())
            }
            (_, parts) => public_v6(parts),
        },
    }
}

fn public_v4(address: Ipv4Addr) -> bool {
    let special = address.is_private()
        || address.is_loopback()
        || address.is_link_local()
        || address.is_documentation()
        || matches!(
            address.octets(),
            [0 | 224..=255, ..] | [100, 64..=127, ..] | [192, 0, 0, _] | [198, 18 | 19, ..]
        );
    !special
}

/// 2000::/3 without protocol assignments, documentation and 6to4.
fn public_v6(parts: [u16; 8]) -> bool {
    match parts {
        [0x2001, second, ..] => second > 0x1ff && second != 0xdb8,
        [0x2002, ..] | [0x3fff, 0..=0xfff, ..] => false,
        [first, ..] => first & 0xe000 == 0x2000,
    }
}

#[cfg(test)]
mod tests;
