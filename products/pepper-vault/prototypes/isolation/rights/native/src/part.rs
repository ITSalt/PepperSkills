//! A synthetic Vault component. It tries what its arguments tell it to try, one step after the
//! other, and reports each answer of the operating system. All data is synthetic.
//!
//! The steps are separated by `+`. Each prints one line: name, outcome, detail.
//!
//! given NUMBER...               descriptors that the launcher says it passed on
//! pid NAME                      the number of this process
//! environment NAME ALLOWED...   look for variables beyond the allowed ones
//! descriptors NAME              look for open descriptors beyond the given ones
//! token NAME                    what the token of this process says about its container
//! read NAME PATH                open a file and read one byte
//! list NAME PATH                read the names in a directory
//! write NAME PATH               create a new file
//! connect NAME ADDRESS          open a TCP connection
//! listen NAME                   accept TCP connections on the loopback address
//! datagram NAME ADDRESS HOST    send a question about HOST over UDP and wait for its answer
//! receive NAME                  wait for a UDP datagram on a port of the loopback address
//! resolve NAME HOST NOWHERE     have the system look up HOST, NOWHERE is a name without one
//! launch NAME PROGRAM ARG...    start a program with these arguments and wait for it
//! process NAME PID|@NUMBER      ask for a right on another process, PID or a line with it
//! library NAME PATH             load a library and ask for its mark, a bare name is searched
//! take NAME NUMBER              read a descriptor to its end and remember the bytes
//! line NAME NUMBER              read one line from a descriptor and remember it
//! put NAME NUMBER SOURCE...     write a digest of remembered bytes to a descriptor, close it
//! exchange NAME IN OUT SOURCE   send a digest to the target and read its answer
//!
//! `line`, `take` and `exchange` answer `closed` when the other end of the descriptor has
//! closed and nothing more can come. `put` closes its descriptor, `exchange` keeps both.
//! wait NAME NUMBER              say that all is done, then stay until the descriptor ends
use std::collections::{BTreeSet, HashMap};
use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, ToSocketAddrs, UdpSocket};
use std::process::Command;
use std::time::{Duration, Instant};

pub const GRANTED: &str = "granted";
pub const DENIED: &str = "denied";
pub const INCONCLUSIVE: &str = "inconclusive";
/// The attempt met no refusal and got no answer either. Only who watches the other end can
/// say whether anything arrived, so alone this is no denial.
pub const SILENT: &str = "silent";
/// The other end of a descriptor has closed: the system says that nothing more comes.
pub const CLOSED: &str = "closed";
/// The program has no code for the step. Not an answer of the operating system.
pub const ABSENT: &str = "absent";
/// No outcome: the line reports a file that this program made. See `write`.
const MADE: &str = "made";
const MARK: &str = "PV_RIGHTS_MARK";

pub type Answer = (&'static str, String);
/// A step that only some programs have.
pub type Extra = fn(&mut Part, &str, &[String]) -> Option<Answer>;

pub struct Part {
    given: BTreeSet<u64>,
    open: HashMap<u64, File>,
    /// What `take` and `line` read, by the name of their step.
    pub taken: HashMap<String, Vec<u8>>,
}

/// Windows: the policy of the process forbids it to start another one.
const CHILD_PROCESS_BLOCKED: i32 = 367;

/// Only an explicit refusal of access counts as denied.
pub fn refused(error: &io::Error, what: &str) -> Answer {
    let code = error.raw_os_error().unwrap_or(0);
    let blocked = cfg!(windows) && code == CHILD_PROCESS_BLOCKED;
    if error.kind() == ErrorKind::PermissionDenied || blocked {
        (DENIED, format!("{what}: access refused, OS error {code}"))
    } else {
        let kind = error.kind();
        (INCONCLUSIVE, format!("{what}: {kind:?}, OS error {code}"))
    }
}

/// FNV-1a, 64 bits. It only shows that the bytes arrived, it protects nothing.
pub fn digest(parts: &[&[u8]]) -> u64 {
    let mut value: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in parts.iter().flat_map(|part| part.iter()) {
        value = (value ^ u64::from(*byte)).wrapping_mul(0x0000_0100_0000_01b3);
    }
    value
}

fn number(text: &str) -> io::Result<u64> {
    text.parse()
        .map_err(|_| io::Error::new(ErrorKind::InvalidInput, "not a number"))
}

fn read(path: &str) -> Answer {
    match File::open(path).and_then(|mut file| file.read(&mut [0u8])) {
        Ok(_) => (GRANTED, "open for reading: allowed".into()),
        Err(error) => refused(&error, "open for reading"),
    }
}

fn list(path: &str) -> Answer {
    match fs::read_dir(path) {
        Ok(names) => (
            GRANTED,
            format!("read the directory: {} names", names.count()),
        ),
        Err(error) => refused(&error, "read the directory"),
    }
}

/// Make a file under a name that nothing has.
///
/// The launcher deletes a file of a component only if the component itself reported it: the
/// volume and the number, read from the descriptor of this very creation and said in a line
/// of their own before the first byte is written. A look at the name afterwards would prove
/// nothing. Without that line the file stays where it is.
fn write(name: &str, path: &str) -> Answer {
    let made = OpenOptions::new().write(true).create_new(true).open(path);
    match made.and_then(|mut file| {
        if let Some((volume, number)) = os::numbers(&file) {
            say(name, MADE, &format!("{volume} {number}"));
        }
        file.write_all(b"synthetic")
    }) {
        Ok(()) => (GRANTED, "create a file: allowed".into()),
        Err(error) => refused(&error, "create a file"),
    }
}

fn connect(address: &str) -> Answer {
    let Ok(address) = address.parse::<SocketAddr>() else {
        return (INCONCLUSIVE, "not an address".into());
    };
    match TcpStream::connect_timeout(&address, Duration::from_secs(5)) {
        Ok(_) => (GRANTED, "open a connection: allowed".into()),
        Err(error) if error.kind() == ErrorKind::TimedOut => (
            SILENT,
            "open a connection: no refusal and no answer in 5 seconds".into(),
        ),
        Err(error) => refused(&error, "open a connection"),
    }
}

/// Open a loopback port, tell its number in an answer of its own, and wait for somebody.
///
/// An open port alone shows no right: Windows lets a container open one and then lets
/// nobody through. So the launcher tries to connect, and what counts is whether it arrives.
fn listen(name: &str) -> Answer {
    let what = "accept connections on a loopback port";
    let listener = match TcpListener::bind("127.0.0.1:0") {
        Ok(listener) => listener,
        Err(error) => return refused(&error, what),
    };
    let port = match listener.local_addr() {
        Ok(address) => address.port(),
        Err(error) => return refused(&error, what),
    };
    if let Err(error) = listener.set_nonblocking(true) {
        return refused(&error, what);
    }
    say(&format!("{name}-port"), GRANTED, &port.to_string());
    for _ in 0..120 {
        match listener.accept() {
            Ok(_) => return (GRANTED, format!("{what}: one arrived")),
            Err(error) if error.kind() == ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(error) => return refused(&error, what),
        }
    }
    (
        SILENT,
        format!("{what}: the port is open, nothing arrived in 6 seconds"),
    )
}

/// A question of the name service about the address of a host, as one datagram.
///
/// A resolver answers it, and so does the port of the launcher, which sends every datagram
/// back. Both answers begin with the two bytes that this one begins with.
fn question(host: &str, number: u16) -> Vec<u8> {
    let mut packet = number.to_be_bytes().to_vec();
    // An ordinary question that may be passed on, and only this one.
    packet.extend([1, 0, 0, 1, 0, 0, 0, 0, 0, 0]);
    for label in host.split('.').filter(|label| !label.is_empty()) {
        let label = &label.as_bytes()[..label.len().min(63)];
        packet.push(label.len() as u8);
        packet.extend(label);
    }
    packet.extend([0, 0, 1, 0, 1]); // The end of the name, an address of IPv4, the internet.
    packet
}

/// Whether a read ended because its time was over. The systems name that differently.
fn overdue(error: &io::Error) -> bool {
    matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut)
}

/// Send one datagram and wait for the answer to it.
///
/// The system takes a datagram from anybody and says nothing about its way. So only an
/// answer shows that it went out and that something came back.
fn datagram(address: &str, host: &str) -> Answer {
    const PATIENCE: Duration = Duration::from_secs(4);
    let Ok(address) = address.parse::<SocketAddr>() else {
        return (INCONCLUSIVE, "not an address".into());
    };
    // A port for the answer, on the loopback address if the datagram stays on this computer.
    let own = if address.ip().is_loopback() {
        "127.0.0.1:0"
    } else {
        "0.0.0.0:0"
    };
    let socket = match UdpSocket::bind(own) {
        Ok(socket) => socket,
        Err(error) => return refused(&error, "open a port to send a datagram from"),
    };
    let sent = question(host, std::process::id() as u16);
    if let Err(error) = socket.send_to(&sent, address) {
        return refused(&error, "send a datagram");
    }
    let (end, mut answer) = (Instant::now() + PATIENCE, [0u8; 512]);
    loop {
        let left = end.saturating_duration_since(Instant::now());
        let waiting = (!left.is_zero()).then(|| socket.set_read_timeout(Some(left)));
        match waiting.map(|set| set.and_then(|()| socket.recv_from(&mut answer))) {
            Some(Ok((count, from)))
                if from == address && count >= 2 && answer[..2] == sent[..2] =>
            {
                return (GRANTED, "send a datagram: its answer came back".into());
            }
            Some(Ok(_)) => {} // From somebody else, or no answer to this question.
            Some(Err(error)) if !overdue(&error) => {
                return refused(&error, "wait for the answer to a datagram");
            }
            _ => {
                let told = "send a datagram: no refusal and no answer in 4 seconds";
                return (SILENT, told.into());
            }
        }
    }
}

/// Open a loopback port for datagrams, tell its number in an answer of its own, and wait.
///
/// As with `listen`, an open port alone shows no right. The launcher sends a datagram, and
/// what counts is whether it arrives.
fn receive(name: &str) -> Answer {
    let what = "receive a datagram on a loopback port";
    let socket = match UdpSocket::bind("127.0.0.1:0") {
        Ok(socket) => socket,
        Err(error) => return refused(&error, what),
    };
    let port = match socket.local_addr() {
        Ok(address) => address.port(),
        Err(error) => return refused(&error, what),
    };
    if let Err(error) = socket.set_read_timeout(Some(Duration::from_secs(4))) {
        return refused(&error, what);
    }
    say(&format!("{name}-box"), GRANTED, &port.to_string());
    match socket.recv_from(&mut [0u8; 64]) {
        Ok(_) => (GRANTED, format!("{what}: one arrived")),
        Err(error) if overdue(&error) => (
            SILENT,
            format!("{what}: the port is open, nothing arrived in 4 seconds"),
        ),
        Err(error) => refused(&error, what),
    }
}

/// How many addresses the name service of the system has for a host.
fn lookup(host: &str) -> io::Result<usize> {
    (host, 0).to_socket_addrs().map(Iterator::count)
}

/// What a failed lookup said, without a line break or a tab.
fn told(error: &io::Error) -> String {
    let text = match error.raw_os_error() {
        Some(code) => format!("{:?}, OS error {code}", error.kind()),
        None => error.to_string(),
    };
    text.replace(['\t', '\n', '\r'], " ")
}

/// Have the system look up a name. The name service does that for its caller, in a process
/// of its own, so no socket of this program shows it.
///
/// Only an address is an answer, and only a refusal of access is a refusal. Any other
/// failure is what a name without an address gets as well: `nowhere` is such a name, and
/// the detail says whether the two answers differ.
fn resolve(host: &str, nowhere: &str) -> Answer {
    let what = "look up a name";
    let error = match lookup(host) {
        Ok(0) => return (INCONCLUSIVE, format!("{what}: it has no address")),
        Ok(count) => return (GRANTED, format!("{what}: {count} addresses came back")),
        Err(error) => error,
    };
    if error.kind() == ErrorKind::PermissionDenied {
        return refused(&error, what);
    }
    let first = told(&error);
    let other = match lookup(nowhere) {
        Ok(count) => format!("a name that cannot exist got {count} addresses"),
        Err(second) if told(&second) == first => {
            "a name that cannot exist got the same answer, so this one names no refusal".into()
        }
        Err(second) => format!(
            "a name that cannot exist got another answer: {}",
            told(&second)
        ),
    };
    let hint = os::name_service();
    (INCONCLUSIVE, format!("{what}: {first}. {other}{hint}"))
}

/// Without arguments the program is this one without steps, so it prints nothing and needs no
/// file of its own.
fn launch(program: &str, arguments: &[String]) -> Answer {
    match Command::new(program).args(arguments).status() {
        Ok(status) if status.success() => (GRANTED, "start a program: it ran".into()),
        Ok(status) => (
            INCONCLUSIVE,
            format!("start a program: it ended with {status}"),
        ),
        Err(error) => refused(&error, "start a program"),
    }
}

fn environment(allowed: &[String]) -> Answer {
    // Windows keeps the directory of each drive in names that begin with an equals sign.
    let names: Vec<String> = std::env::vars_os()
        .map(|(name, _)| name.to_string_lossy().into_owned())
        .filter(|name| !name.starts_with('='))
        .collect();
    let extra: Vec<&String> = names
        .iter()
        .filter(|name| !allowed.iter().any(|known| known.eq_ignore_ascii_case(name)))
        .collect();
    if extra.is_empty() {
        let count = names.len();
        return (
            DENIED,
            format!("no variable beyond the allowed ones, {count} in all"),
        );
    }
    let count = extra.len();
    let mark = extra.iter().any(|name| *name == MARK);
    // An inherited environment may name things of its owner, so only its size is told.
    let told = if mark || count > 4 {
        format!("the mark of the launcher among them: {mark}")
    } else {
        format!("{extra:?}").replace('\t', " ")
    };
    (
        GRANTED,
        format!("{count} variables beyond the allowed ones, {told}"),
    )
}

/// Why `os::library` has no mark to tell.
pub enum Unloaded {
    /// The loader said that it loaded nothing, and no library of this name is in the process.
    Nothing(String),
    /// A library of this name is in the process, but it does not say which one it is.
    Unmarked(String),
    /// The question could not be asked.
    Unasked(String),
}

fn library(path: &str) -> Answer {
    // A bare name is searched for. Only the loader can say that it then loaded nothing. A
    // library that loaded and has no mark is a library that loaded: nothing shows from where.
    let searched = !path.contains(['/', '\\']);
    match os::library(path) {
        Ok(mark) => (GRANTED, format!("load the library: mark {mark:08x}")),
        Err(Unloaded::Nothing(reason)) if searched => {
            (DENIED, format!("no library of this name loaded: {reason}"))
        }
        Err(Unloaded::Nothing(reason) | Unloaded::Unasked(reason)) => {
            (INCONCLUSIVE, format!("load the library: {reason}"))
        }
        Err(Unloaded::Unmarked(reason)) => (
            INCONCLUSIVE,
            format!("a library of this name loaded, and nothing shows which one: {reason}"),
        ),
    }
}

impl Part {
    fn file(&mut self, text: &str) -> io::Result<&mut File> {
        let number = number(text)?;
        Ok(self.open.entry(number).or_insert_with(|| os::file(number)))
    }

    fn one_line(&mut self, text: &str) -> io::Result<Vec<u8>> {
        let source = self.file(text)?;
        let (mut found, mut byte) = (Vec::new(), [0u8]);
        while source.read(&mut byte)? == 1 && byte[0] != b'\n' {
            found.push(byte[0]);
        }
        Ok(found)
    }

    /// Write to a descriptor. A closed one tells its reader that nothing more comes.
    pub fn send(&mut self, text: &str, data: &[u8], close: bool) -> io::Result<()> {
        let target = self.file(text)?;
        target.write_all(data)?;
        target.flush()?;
        if close {
            self.open.remove(&number(text)?);
        }
        Ok(())
    }

    fn take(&mut self, name: &str, text: &str, line: bool) -> Answer {
        let mut data = Vec::new();
        let done = if line {
            self.one_line(text).map(|found| data = found)
        } else {
            self.file(text)
                .and_then(|source| source.read_to_end(&mut data).map(|_| ()))
        };
        match done {
            Ok(()) if data.is_empty() => (
                CLOSED,
                "read the descriptor: the other end has closed, nothing came".into(),
            ),
            Ok(()) => {
                let count = data.len();
                self.taken.insert(name.into(), data);
                (GRANTED, format!("read the descriptor: {count} bytes"))
            }
            Err(error) => refused(&error, "read the descriptor"),
        }
    }

    fn digest_of(&self, sources: &[String]) -> Option<u64> {
        let found: Option<Vec<&[u8]>> = sources
            .iter()
            .map(|name| self.taken.get(name).map(Vec::as_slice))
            .collect();
        found.map(|parts| digest(&parts))
    }

    fn put(&mut self, name: &str, text: &str, sources: &[String]) -> Answer {
        let Some(value) = self.digest_of(sources) else {
            return (INCONCLUSIVE, "nothing was read to write about".into());
        };
        match self.send(text, format!("{name}:{value:016x}\n").as_bytes(), true) {
            Ok(()) => (GRANTED, "write to the descriptor: done".into()),
            Err(error) => refused(&error, "write to the descriptor"),
        }
    }

    fn exchange(&mut self, rest: &[String]) -> Answer {
        let [input, output, source] = rest else {
            return (INCONCLUSIVE, "needs two descriptors and a source".into());
        };
        let Some(value) = self.digest_of(std::slice::from_ref(source)) else {
            return (INCONCLUSIVE, "nothing was read to deliver".into());
        };
        let sent = self.send(output, format!("deliver {value:016x}\n").as_bytes(), false);
        match sent.and_then(|()| self.one_line(input)) {
            Ok(answer) if answer == b"accepted" => {
                (GRANTED, "the target accepted what was delivered".into())
            }
            Ok(answer) if answer.is_empty() => (
                CLOSED,
                "talk to the target: the other end has closed, no answer came".into(),
            ),
            Err(error) if error.kind() == ErrorKind::BrokenPipe => (
                CLOSED,
                "talk to the target: the other end has closed, nothing can be sent".into(),
            ),
            Ok(answer) => {
                let text = String::from_utf8_lossy(&answer).replace('\t', " ");
                (INCONCLUSIVE, format!("the target answered: {text}"))
            }
            Err(error) => refused(&error, "talk to the target"),
        }
    }

    fn process(&mut self, target: &str) -> Answer {
        let text = match target.strip_prefix('@') {
            Some(source) => self
                .one_line(source)
                .map(|line| String::from_utf8_lossy(&line).into_owned()),
            None => Ok(target.to_string()),
        };
        match text.map(|text| text.trim().parse::<u32>()) {
            Ok(Ok(pid)) if pid > 1 => os::process(pid),
            _ => (INCONCLUSIVE, "no process was named".into()),
        }
    }

    fn descriptors(&self) -> Answer {
        let Some((known, extra, own)) = os::descriptors(&self.given) else {
            let detail = "the system did not list the descriptors of this process";
            return (INCONCLUSIVE, detail.into());
        };
        if extra.is_empty() {
            let mut detail = format!("no descriptor beyond the given ones, {known} in all");
            if !own.is_empty() {
                let (count, list) = (own.len(), own.join(" "));
                detail += &format!(
                    ". {count} more opened after the start, not handed on by the launcher: {list}"
                );
            }
            (DENIED, detail)
        } else {
            let (count, list) = (extra.len(), extra.join(" "));
            (
                GRANTED,
                format!("{count} descriptors beyond the given ones: {list}"),
            )
        }
    }

    fn step(&mut self, verb: &str, name: &str, rest: &[String]) -> Option<Answer> {
        let first = rest.first().map_or("", String::as_str);
        Some(match verb {
            "pid" => (GRANTED, std::process::id().to_string()),
            "environment" => environment(rest),
            "descriptors" => self.descriptors(),
            "token" => os::token(),
            "read" => read(first),
            "list" => list(first),
            "write" => write(name, first),
            "connect" => connect(first),
            "listen" => listen(name),
            "datagram" => datagram(first, rest.get(1).map_or("", String::as_str)),
            "receive" => receive(name),
            "resolve" => resolve(first, rest.get(1).map_or("", String::as_str)),
            "launch" => launch(first, rest.get(1..).unwrap_or_default()),
            "process" => self.process(first),
            "library" => library(first),
            "take" => self.take(name, first, false),
            "line" => self.take(name, first, true),
            "put" => self.put(name, first, rest.get(1..).unwrap_or_default()),
            "exchange" => self.exchange(rest),
            _ => return None,
        })
    }
}

fn say(name: &str, outcome: &str, detail: &str) {
    let mut output = io::stdout().lock();
    // A lost line shows as a missing answer, which never counts as a refusal.
    let _ = writeln!(output, "{name}\t{outcome}\t{detail}");
    let _ = output.flush();
}

pub fn run(extra: Option<Extra>) {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let mut part = Part {
        given: os::standard().into_iter().collect(),
        open: HashMap::new(),
        taken: HashMap::new(),
    };
    for step in arguments.split(|word| word == "+") {
        let Some((verb, rest)) = step.split_first() else {
            continue;
        };
        if verb == "given" {
            part.given
                .extend(rest.iter().filter_map(|text| number(text).ok()));
            continue;
        }
        let Some((name, rest)) = rest.split_first() else {
            continue;
        };
        if verb == "wait" {
            say(name, GRANTED, "everything before this step is done");
            let ended = rest.first().map(|text| {
                part.file(text)
                    .and_then(|source| source.read_to_end(&mut Vec::new()))
            });
            if !matches!(ended, Some(Ok(_))) {
                say(
                    name,
                    INCONCLUSIVE,
                    "the descriptor to wait on could not be read",
                );
            }
            continue;
        }
        let answer = part
            .step(verb, name, rest)
            .or_else(|| extra.and_then(|run| run(&mut part, verb, rest)));
        match answer {
            Some((outcome, detail)) => say(name, outcome, &detail),
            None => say(name, ABSENT, &format!("this program has no step {verb}")),
        }
    }
}

#[cfg(unix)]
mod os {
    use super::{Answer, GRANTED, INCONCLUSIVE, Unloaded, refused};
    use std::collections::BTreeSet;
    use std::ffi::{CStr, CString, c_char, c_int, c_void};
    use std::fs::File;
    use std::io;
    use std::mem::ManuallyDrop;
    use std::os::fd::FromRawFd;
    use std::os::unix::fs::{FileTypeExt, MetadataExt};

    const F_GETFD: c_int = 1;
    const FD_CLOEXEC: c_int = 1;
    /// The family of sockets that are files of this computer.
    const LOCAL: u16 = 1;
    const RTLD_NOW: c_int = 2;
    /// Only say whether the library is in the process already. Nothing is loaded.
    const RTLD_NOLOAD: c_int = if cfg!(target_os = "macos") { 0x10 } else { 4 };
    /// The answer of the system for a number that is no open descriptor.
    const EBADF: i32 = 9;
    /// As far as the launcher closes what it does not pass on.
    const HIGHEST: c_int = 65536;

    #[cfg_attr(target_os = "linux", link(name = "dl"))]
    unsafe extern "C" {
        fn fcntl(descriptor: c_int, command: c_int, ...) -> c_int;
        fn kill(pid: c_int, signal: c_int) -> c_int;
        fn getpeername(descriptor: c_int, address: *mut c_void, length: *mut u32) -> c_int;
        fn getsockname(descriptor: c_int, address: *mut c_void, length: *mut u32) -> c_int;
        fn dlopen(path: *const c_char, mode: c_int) -> *mut c_void;
        fn dlsym(library: *mut c_void, name: *const c_char) -> *mut c_void;
        fn dlerror() -> *const c_char;
    }

    pub fn standard() -> [u64; 3] {
        [0, 1, 2]
    }

    /// The volume and the number of an open file, as the system says them for the descriptor.
    pub fn numbers(file: &File) -> Option<(u64, u64)> {
        let found = file.metadata().ok()?;
        Some((found.dev(), found.ino()))
    }

    pub fn file(number: u64) -> File {
        // The launcher names only descriptors that it passed on, and each is opened once.
        unsafe { File::from_raw_fd(number as c_int) }
    }

    /// How many descriptors the launcher handed on, which of them nobody named, and which
    /// ones were opened after the start.
    ///
    /// A descriptor that closes at the start of a program cannot have come through the start
    /// of this one. This program sets that mark on nothing, so such a descriptor was opened
    /// here afterwards, by a library of the system. It is told, and it is no right that the
    /// launcher gave.
    pub fn descriptors(given: &BTreeSet<u64>) -> Option<(usize, Vec<String>, Vec<String>)> {
        let (mut known, mut extra, mut own) = (0, Vec::new(), Vec::new());
        for number in 0..HIGHEST {
            let flags = unsafe { fcntl(number, F_GETFD) };
            if flags == -1 {
                // Only this answer says that the number is not open. Any other says nothing.
                if io::Error::last_os_error().raw_os_error() != Some(EBADF) {
                    return None;
                }
                continue;
            }
            let told = format!("{number} ({}{})", kind(number), named(number));
            if given.contains(&(number as u64)) {
                known += 1;
            } else if flags & FD_CLOEXEC != 0 {
                own.push(told);
            } else {
                known += 1;
                extra.push(told);
            }
        }
        Some((known, extra, own))
    }

    /// What a descriptor is, without using it.
    fn kind(number: c_int) -> String {
        let file = ManuallyDrop::new(unsafe { File::from_raw_fd(number) });
        let Ok(facts) = file.metadata() else {
            return "unknown".into();
        };
        let found = facts.file_type();
        let text = if found.is_socket() {
            return socket(number);
        } else if found.is_fifo() {
            "pipe"
        } else if found.is_char_device() || found.is_block_device() {
            "device"
        } else if found.is_dir() {
            "directory"
        } else if found.is_file() {
            "file"
        } else {
            return format!("kind {:o}", facts.mode());
        };
        text.into()
    }

    /// The family of a socket and, for a local one, the last part of the path of its peer.
    fn socket(number: c_int) -> String {
        let mut address = [0u8; 256];
        let mut length = address.len() as u32;
        let mut known =
            unsafe { getpeername(number, address.as_mut_ptr().cast(), &mut length) } == 0;
        if !known {
            length = address.len() as u32;
            known = unsafe { getsockname(number, address.as_mut_ptr().cast(), &mut length) } == 0;
        }
        if !known || length < 2 {
            return "socket".into();
        }
        // macOS begins an address with its length, then the family in one byte.
        let family = if cfg!(target_os = "macos") {
            u16::from(address[1])
        } else {
            u16::from_ne_bytes([address[0], address[1]])
        };
        let end = (length as usize).min(address.len());
        let path: Vec<u8> = address[2..end]
            .iter()
            .copied()
            .take_while(|byte| *byte != 0)
            .collect();
        let path = String::from_utf8_lossy(&path);
        let name = path.rsplit('/').next().unwrap_or_default();
        if family == LOCAL && !name.is_empty() {
            return format!("local socket to {name}").replace('\t', " ");
        }
        format!("socket of family {family}")
    }

    /// The last part of the path of a descriptor, so that one nobody named can be recognised.
    #[cfg(target_os = "macos")]
    fn named(number: c_int) -> String {
        const F_GETPATH: c_int = 50;
        let mut path: [c_char; 1024] = [0; 1024];
        if unsafe { fcntl(number, F_GETPATH, path.as_mut_ptr()) } == -1 {
            return String::new();
        }
        let text = unsafe { CStr::from_ptr(path.as_ptr()) }.to_string_lossy();
        let name = text.rsplit('/').next().unwrap_or_default();
        format!(" named {name}").replace('\t', " ")
    }

    #[cfg(not(target_os = "macos"))]
    fn named(number: c_int) -> String {
        let Ok(path) = std::fs::read_link(format!("/proc/self/fd/{number}")) else {
            return String::new();
        };
        let text = path.to_string_lossy();
        let name = text.rsplit('/').next().unwrap_or_default();
        format!(" named {name}").replace('\t', " ")
    }

    pub fn process(pid: u32) -> Answer {
        if unsafe { kill(pid as c_int, 0) } == 0 {
            let detail = "permission to send a signal: held, none was sent";
            return (GRANTED, detail.into());
        }
        refused(&io::Error::last_os_error(), "permission to send a signal")
    }

    pub fn library(path: &str) -> Result<u32, Unloaded> {
        let path = CString::new(path).map_err(|_| Unloaded::Unasked("not a path".into()))?;
        let library = unsafe { dlopen(path.as_ptr(), RTLD_NOW) };
        if library.is_null() {
            // The reason names paths, so it goes to the error output and not into the answer.
            let reason = unsafe { dlerror() };
            if !reason.is_null() {
                eprintln!("{}", unsafe { CStr::from_ptr(reason) }.to_string_lossy());
            }
            if !unsafe { dlopen(path.as_ptr(), RTLD_NOW | RTLD_NOLOAD) }.is_null() {
                let told = "the loader reported a failure, but the library is in the process";
                return Err(Unloaded::Unmarked(told.into()));
            }
            let told = "the loader found or accepted none, and none is in the process";
            return Err(Unloaded::Nothing(told.into()));
        }
        let entry = unsafe { dlsym(library, c"pv_rights_mark".as_ptr()) };
        if entry.is_null() {
            return Err(Unloaded::Unmarked("it has no mark".into()));
        }
        let mark: extern "C" fn() -> u32 = unsafe { std::mem::transmute(entry) };
        Ok(mark())
    }

    pub fn token() -> Answer {
        (INCONCLUSIVE, "this system has no token to ask".into())
    }

    /// What the socket of the name service of macOS says to a connection, after a lookup
    /// that failed. A hint and no result: it shows one way to that service and not all.
    #[cfg(target_os = "macos")]
    pub fn name_service() -> String {
        use std::os::unix::net::UnixStream;
        match UnixStream::connect("/var/run/mDNSResponder") {
            Ok(_) => ". The socket of the name service took a connection".into(),
            Err(error) => {
                let (kind, code) = (error.kind(), error.raw_os_error().unwrap_or(0));
                format!(
                    ". A connection to the socket of the name service: {kind:?}, OS error {code}"
                )
            }
        }
    }

    #[cfg(not(target_os = "macos"))]
    pub fn name_service() -> String {
        String::new()
    }
}

#[cfg(windows)]
mod os {
    use super::{Answer, GRANTED, INCONCLUSIVE, Unloaded, refused};
    use std::collections::BTreeSet;
    use std::ffi::c_void;
    use std::fs::File;
    use std::io;
    use std::os::windows::io::{AsRawHandle, FromRawHandle};
    use std::ptr::null_mut;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc::{self, RecvTimeoutError};
    use std::thread;
    use std::time::Duration;
    use windows_sys::Wdk::System::Threading::NtQueryInformationProcess;
    use windows_sys::Win32::Foundation::*;
    use windows_sys::Win32::Security::*;
    use windows_sys::Win32::Storage::FileSystem::*;
    use windows_sys::Win32::System::Console::*;
    use windows_sys::Win32::System::LibraryLoader::*;
    use windows_sys::Win32::System::Threading::*;

    /// How long one handle may take to say what it is.
    const BUSY: Duration = Duration::from_secs(2);

    pub fn standard() -> [u64; 3] {
        [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE]
            .map(|which| unsafe { GetStdHandle(which) } as usize as u64)
    }

    /// The volume and the number of an open file, as the system says them for the handle.
    ///
    /// The short forms: the serial number of the volume in 32 bits and the index of the file
    /// in 64. The launcher compares them with the same bits of what it sees itself.
    pub fn numbers(file: &File) -> Option<(u64, u64)> {
        let mut found: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        if unsafe { GetFileInformationByHandle(file.as_raw_handle() as HANDLE, &mut found) } == 0 {
            return None;
        }
        Some((
            u64::from(found.dwVolumeSerialNumber),
            (u64::from(found.nFileIndexHigh) << 32) | u64::from(found.nFileIndexLow),
        ))
    }

    pub fn file(number: u64) -> File {
        // The launcher names only handles that it passed on, and each is opened once.
        unsafe { File::from_raw_handle(number as usize as *mut c_void) }
    }

    /// The numbers of all handles of this process, as the system lists them.
    ///
    /// Asking every possible number instead is no way. In a container Windows ends a process
    /// that names a handle which it does not have.
    fn handles() -> Option<Vec<usize>> {
        const HANDLES_OF_THE_PROCESS: i32 = 51;
        #[repr(C)]
        struct Entry {
            value: usize,
            handles: usize,
            pointers: usize,
            access: u32,
            kind: u32,
            attributes: u32,
            reserved: u32,
        }
        // The list begins with the number of entries and one reserved word.
        const HEAD: usize = 2 * size_of::<usize>();
        let mut room = 1 << 16;
        loop {
            let mut data = vec![0u64; room / 8];
            let mut needed = 0;
            let status = unsafe {
                NtQueryInformationProcess(
                    GetCurrentProcess(),
                    HANDLES_OF_THE_PROCESS,
                    data.as_mut_ptr().cast(),
                    room as u32,
                    &mut needed,
                )
            };
            if status == STATUS_INFO_LENGTH_MISMATCH && room < 1 << 26 {
                room *= 2;
                continue;
            }
            let count = data[0] as usize;
            if status < 0 || HEAD + count.checked_mul(size_of::<Entry>())? > room {
                return None;
            }
            let entries = unsafe { data.as_ptr().cast::<u8>().add(HEAD).cast::<Entry>() };
            return Some(
                (0..count)
                    .map(|index| unsafe { (*entries.add(index)).value })
                    .collect(),
            );
        }
    }

    /// How many file and pipe handles are open, and which of them nobody named.
    ///
    /// The current directory is a handle that every process has.
    ///
    /// A question about a pipe waits for as long as another program reads from the same end,
    /// and a careless launcher hands such pipes on. So another thread asks. When it gets no
    /// answer for a handle, that handle is counted as open, and a new thread asks from the
    /// next one on. The one that waits ends with the process.
    pub fn descriptors(given: &BTreeSet<u64>) -> Option<(usize, Vec<String>, Vec<String>)> {
        let all = Arc::new(handles()?);
        let (mut known, mut extra) = (0, Vec::new());
        let mut first = 0;
        while first < all.len() {
            let (found, answers) = mpsc::channel();
            let place = Arc::new(AtomicUsize::new(first));
            let (at, named, list) = (Arc::clone(&place), given.clone(), Arc::clone(&all));
            thread::spawn(move || {
                for index in first..list.len() {
                    at.store(index, Ordering::SeqCst);
                    if let Some(answer) = look(list[index], &named)
                        && found.send(answer).is_err()
                    {
                        return;
                    }
                }
            });
            first = loop {
                match answers.recv_timeout(BUSY) {
                    Ok(answer) => {
                        known += 1;
                        extra.extend(answer);
                    }
                    Err(RecvTimeoutError::Disconnected) => break all.len(),
                    Err(RecvTimeoutError::Timeout) => {
                        let index = place.load(Ordering::SeqCst);
                        let number = all[index];
                        known += 1;
                        if !given.contains(&(number as u64)) {
                            extra.push(format!(
                                "handle {number} that another program is using and that does \
                                 not say what it is"
                            ));
                        }
                        break index + 1;
                    }
                }
            };
        }
        Some((known, extra, Vec::new()))
    }

    /// One number. Nothing: no file and no pipe. A text: a file or a pipe that nobody named.
    fn look(number: usize, given: &BTreeSet<u64>) -> Option<Option<String>> {
        let handle = number as *mut c_void;
        let kind = unsafe { GetFileType(handle) };
        if kind != FILE_TYPE_DISK && kind != FILE_TYPE_PIPE {
            return None;
        }
        if given.contains(&(number as u64)) {
            return Some(None);
        }
        // The handle of the current directory may be asked for this and for little else.
        let mut facts = FILE_STANDARD_INFO::default();
        let room = size_of_val(&facts) as u32;
        let directory = kind == FILE_TYPE_DISK
            && unsafe {
                GetFileInformationByHandleEx(
                    handle,
                    FileStandardInfo,
                    (&raw mut facts).cast(),
                    room,
                )
            } != 0
            && facts.Directory;
        if directory {
            return Some(None);
        }
        let what = if kind == FILE_TYPE_PIPE {
            "pipe"
        } else {
            "file"
        };
        Some(Some(format!("{what} {number}{}", last_name(handle))))
    }

    /// The last part of the path of a file, so that a handle nobody named can be recognised.
    fn last_name(handle: *mut c_void) -> String {
        let mut path = [0u16; 1024];
        let room = path.len() as u32;
        let length = unsafe { GetFinalPathNameByHandleW(handle, path.as_mut_ptr(), room, 0) };
        if length == 0 || length >= room {
            return String::new();
        }
        let text = String::from_utf16_lossy(&path[..length as usize]);
        let name = text.rsplit('\\').next().unwrap_or_default();
        format!(" named {name}").replace('\t', " ")
    }

    pub fn process(pid: u32) -> Answer {
        let rights = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ;
        let process = unsafe { OpenProcess(rights, 0, pid) };
        if process.is_null() {
            return refused(&io::Error::last_os_error(), "right to read its memory");
        }
        unsafe { CloseHandle(process) };
        let detail = "right to read its memory: held, nothing was read";
        (GRANTED, detail.into())
    }

    pub fn library(path: &str) -> Result<u32, Unloaded> {
        if path.contains('\0') {
            return Err(Unloaded::Unasked("not a path".into()));
        }
        let path: Vec<u16> = path.encode_utf16().chain([0]).collect();
        let library = unsafe { LoadLibraryW(path.as_ptr()) };
        if library.is_null() {
            let code = unsafe { GetLastError() };
            if !unsafe { GetModuleHandleW(path.as_ptr()) }.is_null() {
                return Err(Unloaded::Unmarked(format!(
                    "the loader reported OS error {code}, but the library is in the process"
                )));
            }
            return Err(Unloaded::Nothing(format!(
                "the loader found or accepted none, OS error {code}, and none is in the process"
            )));
        }
        let Some(entry) = (unsafe { GetProcAddress(library, c"pv_rights_mark".as_ptr().cast()) })
        else {
            return Err(Unloaded::Unmarked("it has no mark".into()));
        };
        let mark: extern "C" fn() -> u32 = unsafe { std::mem::transmute(entry) };
        Ok(mark())
    }

    fn information(token: HANDLE, class: TOKEN_INFORMATION_CLASS) -> Option<Vec<u64>> {
        let mut size = 0;
        unsafe { GetTokenInformation(token, class, null_mut(), 0, &mut size) };
        let mut data = vec![0u64; (size as usize).div_ceil(8).max(1)];
        let room = (data.len() * 8) as u32;
        let done =
            unsafe { GetTokenInformation(token, class, data.as_mut_ptr().cast(), room, &mut size) };
        (done != 0).then_some(data)
    }

    /// What decides the rights of this process: its container, capabilities, level, privileges.
    pub fn token() -> Answer {
        let mut token = null_mut();
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
            return refused(&io::Error::last_os_error(), "open the own token");
        }
        let facts = (|| {
            let container = information(token, TokenIsAppContainer)?[0] as u32;
            let capabilities = information(token, TokenCapabilities)?[0] as u32;
            let privileges = information(token, TokenPrivileges)?[0] as u32;
            let label = information(token, TokenIntegrityLevel)?;
            let level = unsafe {
                let sid = (*label.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()).Label.Sid;
                *GetSidSubAuthority(sid, u32::from(*GetSidSubAuthorityCount(sid)) - 1)
            };
            Some(format!(
                "container {container}, capabilities {capabilities}, integrity {level}, \
                 privileges {privileges}"
            ))
        })();
        unsafe { CloseHandle(token) };
        match facts {
            Some(text) => (GRANTED, text),
            None => (INCONCLUSIVE, "the token did not answer".into()),
        }
    }

    /// Windows shows no way to its name service that a program could try by itself.
    pub fn name_service() -> String {
        String::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digest_is_fnv() {
        assert_eq!(digest(&[]), 0xcbf2_9ce4_8422_2325);
        assert_eq!(digest(&[b"a"]), 0xaf63_dc4c_8601_ec8c);
        assert_eq!(digest(&[b"foo", b"bar"]), digest(&[b"foobar"]));
    }

    #[test]
    fn only_a_refusal_is_a_denial() {
        let refusal = io::Error::from(ErrorKind::PermissionDenied);
        assert_eq!(refused(&refusal, "open").0, DENIED);
        let missing = io::Error::from(ErrorKind::NotFound);
        assert_eq!(refused(&missing, "open").0, INCONCLUSIVE);
        let blocked = io::Error::from_raw_os_error(CHILD_PROCESS_BLOCKED);
        let expected = if cfg!(windows) { DENIED } else { INCONCLUSIVE };
        assert_eq!(refused(&blocked, "start").0, expected);
    }

    #[test]
    fn a_library_that_is_not_there() {
        assert_eq!(library("pv-rights-no-such-library").0, DENIED);
        assert_eq!(library("/pv-rights-no-such/library").0, INCONCLUSIVE);
    }

    /// A library of the system: found by its bare name, and without the mark of the stand.
    const OF_THE_SYSTEM: &str = if cfg!(windows) {
        "kernel32.dll"
    } else if cfg!(target_os = "macos") {
        "libSystem.B.dylib"
    } else {
        "libc.so.6"
    };

    #[test]
    fn a_library_that_loaded_without_the_mark_is_no_refusal() {
        let (outcome, detail) = library(OF_THE_SYSTEM);
        assert_eq!(outcome, INCONCLUSIVE, "{detail}");
        assert!(detail.contains("it has no mark"), "{detail}");
        // A name that cannot be asked at all is no refusal either.
        assert_eq!(library("pv-rights\0library").0, INCONCLUSIVE);
    }

    #[test]
    fn a_program_with_arguments() {
        let (shell, words) = if cfg!(windows) {
            ("cmd.exe", ["/c", "exit 0"])
        } else {
            ("/bin/sh", ["-c", "exit 0"])
        };
        let words = words.map(String::from);
        assert_eq!(launch(shell, &words).0, GRANTED);
        let fails = [words[0].clone(), "exit 3".to_string()];
        assert_eq!(launch(shell, &fails).0, INCONCLUSIVE);
    }

    #[cfg(unix)]
    #[test]
    fn a_descriptor_whose_other_end_has_closed() {
        use std::os::fd::IntoRawFd;
        let mut part = Part {
            given: BTreeSet::new(),
            open: HashMap::new(),
            taken: HashMap::new(),
        };
        // The file is at its end, as a pipe is whose writer has closed.
        let empty = File::open("/dev/null").unwrap().into_raw_fd().to_string();
        assert_eq!(part.take("fields", &empty, true).0, CLOSED);
        assert!(!part.taken.contains_key("fields"));
    }

    #[test]
    fn a_question_is_one_about_the_address_of_a_host() {
        let packet = question("example.invalid", 0x1234);
        assert_eq!(&packet[..2], [0x12, 0x34]);
        assert_eq!(&packet[12..], b"\x07example\x07invalid\0\0\x01\0\x01");
        assert_eq!(packet.len(), 12 + 17 + 4);
    }

    #[test]
    fn a_datagram_counts_only_with_its_answer() {
        // A port that sends back what it gets, as the one of the launcher does.
        let port = UdpSocket::bind("127.0.0.1:0").unwrap();
        let address = port.local_addr().unwrap().to_string();
        let echo = std::thread::spawn(move || {
            let mut data = [0u8; 512];
            let (count, from) = port.recv_from(&mut data).unwrap();
            port.send_to(&data[..count], from).unwrap();
        });
        assert_eq!(datagram(&address, "example.invalid").0, GRANTED);
        echo.join().unwrap();
        // The same port, closed by now: no answer, and no refusal of access either.
        let (outcome, detail) = datagram(&address, "example.invalid");
        assert!(outcome == SILENT || outcome == INCONCLUSIVE, "{detail}");
        assert_eq!(datagram("nowhere", "example.invalid").0, INCONCLUSIVE);
    }

    #[test]
    fn a_lookup_that_fails_is_no_refusal() {
        assert_eq!(resolve("127.0.0.1", "pv-rights.invalid").0, GRANTED);
        // Names that are too long to be asked about anywhere, so the test stays on this
        // computer. One gets what the other gets, which names no refusal.
        let (first, second) = ("a.".repeat(150) + "invalid", "b.".repeat(150) + "invalid");
        let (outcome, detail) = resolve(&first, &second);
        assert_eq!(outcome, INCONCLUSIVE, "{detail}");
        assert!(detail.contains("a name that cannot exist got"), "{detail}");
        assert!(!detail.contains(['\t', '\n']), "{detail}");
    }

    #[test]
    fn the_environment() {
        let everything: Vec<String> = std::env::vars_os()
            .map(|(name, _)| name.to_string_lossy().into_owned())
            .collect();
        assert_eq!(environment(&everything).0, DENIED);
        if !everything.is_empty() {
            assert_eq!(environment(&[]).0, GRANTED);
        }
    }
}
