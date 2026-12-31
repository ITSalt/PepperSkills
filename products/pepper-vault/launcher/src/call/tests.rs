use super::*;
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::Child;
use std::sync::atomic::{AtomicUsize, Ordering};

const MARK: &str = "synthetic-7f3a\"\\ '$HOME";
/// Set for a test that runs once more with other surroundings.
const AGAIN: &str = "PV_CALL_AGAIN";

/// `ci/server.py` with a certificate of its own for `localhost`.
struct Server {
    child: Child,
    directory: PathBuf,
    port: u16,
}

impl Server {
    fn start(name: &str) -> Self {
        let directory = format!("pv-call-{}-{name}", std::process::id());
        let directory = std::env::temp_dir().join(directory);
        let _ = fs::remove_dir_all(&directory);
        fs::create_dir(&directory).unwrap();
        let settings = "[req]\nprompt = no\ndistinguished_name = name\nx509_extensions = use\n\
            [name]\nCN = localhost\n[use]\nsubjectAltName = DNS:localhost\n\
            basicConstraints = critical, CA:TRUE\nextendedKeyUsage = serverAuth\n";
        fs::write(directory.join("settings"), settings).unwrap();
        let made = Command::new("openssl")
            .args("req -x509 -newkey rsa:2048 -nodes -days 2 -config settings".split(' '))
            .args(["-keyout", "key", "-out", "certificate"])
            .current_dir(&directory)
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
        let python = std::env::var("PYTHON").unwrap_or("python3".into());
        let mut child = Command::new(python)
            .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/ci/server.py"))
            .args(["certificate", "key", "log"])
            .current_dir(&directory)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut port = String::new();
        let mut said = BufReader::new(child.stdout.take().unwrap());
        said.read_line(&mut port).unwrap();
        Self {
            child,
            directory,
            port: port.trim().parse().unwrap(),
        }
    }

    fn request(&self, path: &str) -> Request {
        Request {
            address: format!("https://localhost:{}{path}", self.port),
            authorization: Authorization::Bearer,
            accepted: vec![],
            private: true,
        }
    }

    fn certificate(&self) -> PathBuf {
        self.directory.join("certificate")
    }

    fn ask(&self, request: &Request) -> Answer {
        call_with(request, MARK.into(), here, Some(&self.certificate())).unwrap()
    }

    /// Everything that has come to the server.
    fn log(&self) -> String {
        fs::read_to_string(self.directory.join("log")).unwrap_or_default()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = fs::remove_dir_all(&self.directory);
    }
}

fn here(_: &str, _: u16) -> io::Result<Vec<IpAddr>> {
    Ok(vec![Ipv4Addr::LOCALHOST.into()])
}

/// Run one test of this file again, with other surroundings.
fn again(test: &str) -> Command {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command.args(["--exact", &format!("call::tests::{test}")]);
    command
}

#[test]
fn the_key_arrives_once_and_the_status_decides() {
    let server = Server::start("status");
    let mut request = server.request("/200");
    let ways = [
        (
            Authorization::Bearer,
            format!("Authorization: Bearer {MARK}\r\n"),
        ),
        (
            Authorization::Header("X-Key".into()),
            format!("X-Key: {MARK}\r\n"),
        ),
        (
            Authorization::Basic("me".into()),
            // me:MARK in Base64
            "Authorization: Basic bWU6c3ludGhldGljLTdmM2EiXCAnJEhPTUU=\r\n".into(),
        ),
    ];
    for (authorization, line) in ways {
        let _ = fs::remove_file(server.directory.join("log"));
        request.authorization = authorization;
        assert_eq!(server.ask(&request), Answer::Accepted(200));
        let log = server.log();
        assert_eq!(log.matches("GET /200 HTTP/1.1\r\n").count(), 1, "{log}");
        assert_eq!(log.matches(&line).count(), 1, "{log}");
    }
    for (path, accepted, answer) in [
        ("/204", vec![], Answer::Accepted(204)),
        ("/401", vec![], Answer::Rejected(401)),
        ("/500", vec![], Answer::Rejected(500)),
        ("/404", vec![200, 404], Answer::Accepted(404)),
        ("/201", vec![200, 404], Answer::Rejected(201)),
    ] {
        let mut request = server.request(path);
        request.accepted = accepted;
        assert_eq!(server.ask(&request), answer, "{path}");
    }
}

/// After the key has gone out nobody says that it has not, and nobody asks again.
#[test]
fn a_connection_that_breaks_after_the_request_is_told_apart() {
    let server = Server::start("broken");
    for (path, answer) in [
        ("/broken", Answer::Broken),
        ("/early/103", Answer::Broken),
        ("/cut/200", Answer::Broken),
        ("/cut/401", Answer::Rejected(401)),
        ("/cut/500", Answer::Rejected(500)),
    ] {
        let _ = fs::remove_file(server.directory.join("log"));
        assert_eq!(server.ask(&server.request(path)), answer, "{path}");
        let log = server.log();
        assert_eq!(log.matches("CONNECTION\n").count(), 1, "{path}");
        assert_eq!(log.matches(MARK).count(), 1, "{path}");
    }
}

#[test]
fn without_a_name_or_a_connection_the_key_is_not_sent() {
    fn nobody(_: &str, _: u16) -> io::Result<Vec<IpAddr>> {
        Err(io::ErrorKind::NotFound.into())
    }
    fn nowhere(_: &str, _: u16) -> io::Result<Vec<IpAddr>> {
        Ok(vec![])
    }
    let request = |port| Request {
        address: format!("https://localhost:{port}/"),
        authorization: Authorization::Bearer,
        accepted: vec![],
        private: true,
    };
    for look_up in [nobody, nowhere] {
        let answer = call_with(&request(443), MARK.into(), look_up, None).unwrap();
        assert_eq!(answer, Answer::NotSent);
    }
    // Nobody listens there any more.
    let door = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = door.local_addr().unwrap().port();
    drop(door);
    let answer = call_with(&request(port), MARK.into(), here, None).unwrap();
    assert_eq!(answer, Answer::NotSent);
    // Somebody listens who does not speak TLS.
    let door = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = door.local_addr().unwrap().port();
    let other = thread::spawn(move || {
        let (mut stream, _) = door.accept().unwrap();
        let _ = stream.write_all(b"220 another protocol\r\n");
        let mut seen = Vec::new();
        let _ = stream.read_to_end(&mut seen);
        seen
    });
    let answer = call_with(&request(port), MARK.into(), here, None).unwrap();
    assert_eq!(answer, Answer::NotSent);
    let seen = other.join().unwrap();
    let mut parts = seen.windows(MARK.len());
    assert!(!parts.any(|part| part == MARK.as_bytes()));
}

#[test]
fn a_redirect_is_not_followed() {
    let server = Server::start("redirect");
    let answer = server.ask(&server.request("/redirect"));
    assert_eq!(answer, Answer::Rejected(302));
    assert_eq!(server.log().matches("GET ").count(), 1);
}

#[test]
fn a_certificate_that_is_not_valid_gets_no_key() {
    let server = Server::start("certificate");
    let request = server.request("/200");
    // Of nobody that the system knows.
    let answer = call_with(&request, MARK.into(), here, None).unwrap();
    assert_eq!(answer, Answer::NotSent);
    // Of another name.
    let mut other = request.clone();
    other.address = request.address.replace("localhost", "other.test");
    assert_eq!(server.ask(&other), Answer::NotSent);
    assert_eq!(server.log(), "CONNECTION\nCONNECTION\n");
}

#[test]
fn http_and_a_private_address_get_no_key() {
    let server = Server::start("private");
    let mut request = server.request("/200");
    request.private = false;
    let answer = call_with(&request, MARK.into(), here, Some(&server.certificate()));
    assert!(matches!(answer, Err(Declined::Private(_))));
    // One public address does not make up for it.
    fn both(_: &str, _: u16) -> io::Result<Vec<IpAddr>> {
        Ok(vec![[8, 8, 8, 8].into(), Ipv4Addr::LOCALHOST.into()])
    }
    let answer = call_with(&request, MARK.into(), both, Some(&server.certificate()));
    assert!(matches!(answer, Err(Declined::Private(_))));
    // The same with the names of the system.
    assert!(matches!(
        call(&request, MARK.into()),
        Err(Declined::Private(_))
    ));
    request.private = true;
    request.address = request.address.replace("https", "http");
    let answer = call_with(&request, MARK.into(), here, Some(&server.certificate()));
    assert!(matches!(answer, Err(Declined::NotHttps)));
    assert_eq!(server.log(), "");
}

#[test]
fn the_name_is_asked_once_and_the_request_goes_to_that_address() {
    static ASKED: AtomicUsize = AtomicUsize::new(0);
    // Nobody listens there. The server is where `localhost` leads the next time.
    fn elsewhere(_: &str, _: u16) -> io::Result<Vec<IpAddr>> {
        ASKED.fetch_add(1, Ordering::SeqCst);
        Ok(vec![std::net::Ipv6Addr::LOCALHOST.into()])
    }
    let server = Server::start("name");
    let request = server.request("/200");
    let trust = server.certificate();
    let answer = call_with(&request, MARK.into(), elsewhere, Some(&trust)).unwrap();
    assert_eq!(answer, Answer::NotSent);
    assert_eq!(ASKED.load(Ordering::SeqCst), 1);
    assert_eq!(server.log(), "");
    assert_eq!(server.ask(&request), Answer::Accepted(200));
}

#[test]
fn settings_of_the_user_and_the_environment_do_nothing() {
    if let Ok(known) = std::env::var(AGAIN) {
        let (port, certificate) = known.split_once(' ').unwrap();
        let request = Request {
            address: format!("https://localhost:{port}/200"),
            authorization: Authorization::Bearer,
            accepted: vec![],
            private: true,
        };
        let trust = Some(Path::new(certificate));
        let answer = call_with(&request, MARK.into(), here, trust).unwrap();
        assert_eq!(answer, Answer::Accepted(200));
        // SSL_CERT_FILE and `insecure` would let this through.
        let answer = call_with(&request, MARK.into(), here, None).unwrap();
        assert_eq!(answer, Answer::NotSent);
        return;
    }
    let server = Server::start("settings");
    let home = server.directory.join("home");
    fs::create_dir(&home).unwrap();
    let trace = home.join("trace");
    let settings = format!("insecure\ntrace-ascii = \"{}\"\n", trace.display());
    fs::write(home.join(".curlrc"), settings).unwrap();
    let certificate = server.certificate();
    let mut command = again("settings_of_the_user_and_the_environment_do_nothing");
    for name in ["HOME", "CURL_HOME", "XDG_CONFIG_HOME", "TMPDIR"] {
        command.env(name, &home);
    }
    // Nobody listens on port 1.
    for name in ["https_proxy", "HTTPS_PROXY", "all_proxy", "ALL_PROXY"] {
        command.env(name, "http://127.0.0.1:1");
    }
    let known = format!("{} {}", server.port, certificate.display());
    let done = command
        .env("SSL_CERT_FILE", &certificate)
        .env("SSLKEYLOGFILE", home.join("keys"))
        .env(AGAIN, known)
        .output()
        .unwrap();
    assert!(done.status.success(), "{done:?}");
    assert!(String::from_utf8_lossy(&done.stdout).contains("1 passed"));
    assert_eq!(server.log().matches("GET ").count(), 1);
    // Neither the key nor anything else was written.
    let files: Vec<_> = fs::read_dir(&home).unwrap().map(|f| f.unwrap()).collect();
    assert_eq!(files.len(), 1, "{files:?}");
}

#[test]
fn a_server_without_an_end_holds_up_nothing() {
    fn never(_: &str, _: u16) -> io::Result<Vec<IpAddr>> {
        thread::sleep(Duration::from_secs(30));
        here("", 0)
    }
    let server = Server::start("time");
    let trust = server.certificate();
    let timed = |path: &str, look_up: LookUp| {
        let start = Instant::now();
        let request = server.request(path);
        let answer = call_with(&request, MARK.into(), look_up, Some(&trust)).unwrap();
        assert_eq!(answer, Answer::TimedOut, "{path}");
        let took = start.elapsed();
        assert!((9..12).contains(&took.as_secs()), "{path}: {took:?}");
    };
    thread::scope(|scope| {
        scope.spawn(|| timed("/silent", here));
        scope.spawn(|| timed("/endless", here));
        // A status that is refused does not change it.
        scope.spawn(|| timed("/stall/401", here));
        scope.spawn(|| timed("/200", never));
    });
    // The server has sent far more than that.
    for who in [libc::RUSAGE_SELF, libc::RUSAGE_CHILDREN] {
        // SAFETY: plain numbers, filled in by the call.
        let used = unsafe {
            let mut usage: libc::rusage = std::mem::zeroed();
            assert_eq!(libc::getrusage(who, &mut usage), 0);
            usage.ru_maxrss
        };
        // Bytes there, kibibytes elsewhere.
        let unit = if cfg!(target_os = "macos") { 1 } else { 1024 };
        assert!(used * unit < 200 << 20, "{used}");
    }
}

#[test]
fn nobody_sees_the_key_on_this_computer() {
    let server = Server::start("sight");
    let request = server.request("/silent");
    let trust = server.certificate();
    // Made here, so that no command line but one of this test can have it.
    let key = format!("synthetic-{}-{}", std::process::id(), server.port);
    let list = || {
        let list = Command::new("ps")
            .args(["-axww", "-o", "ppid=,args="])
            .output();
        String::from_utf8_lossy(&list.unwrap().stdout).into_owned()
    };
    // Another run of these tests may be on this computer.
    let own = format!("{} /usr/bin/curl -q --config -", std::process::id());
    thread::scope(|scope| {
        let asks =
            scope.spawn(|| call_with(&request, key.clone().into(), here, Some(&trust)).unwrap());
        while !server.log().contains(&key) {
            assert!(!asks.is_finished());
            thread::sleep(Duration::from_millis(20));
        }
        let seen = list();
        assert!(seen.lines().any(|line| line.trim() == own), "{seen}");
        assert!(!seen.contains(&key));
        let said = format!("{request:?} {:?}", asks.join().unwrap());
        assert!(!said.contains(&key));
    });
}

#[test]
fn a_key_that_no_header_can_hold_is_refused_and_not_repeated() {
    let request = Request {
        address: "https://localhost/".into(),
        authorization: Authorization::Bearer,
        accepted: vec![],
        private: true,
    };
    for key in [
        "",
        " ",
        "synthetic\n",
        "synthetic\r\nX: y",
        "synthetic\0",
        " synthetic",
    ] {
        let refused = call(&request, key.into()).unwrap_err();
        assert!(matches!(refused, Declined::Key));
        assert!(!format!("{refused:?} {refused}").contains("synthetic"));
    }
}

#[test]
fn requests_beyond_the_contract_are_refused() {
    let fit = Request {
        address: "https://api.example.com/v1/health".into(),
        authorization: Authorization::Bearer,
        accepted: vec![],
        private: false,
    };
    fit.check().unwrap();
    for address in ["https://API.example.com", "https://8.8.8.8:8443/a%20b"] {
        let address = address.into();
        Request {
            address,
            ..fit.clone()
        }
        .check()
        .unwrap();
    }
    for address in [
        "https://",
        "https:///path",
        "https://user@example.com/",
        "https://user:password@example.com/",
        "https://example.com:0/",
        "https://example.com:99999/",
        "https://example.com./",
        "https://2130706433/",
        "https://0x7f.1/",
        "https://127.1/",
        "https://[::1]/",
        "https://пример.рф/",
        "https://example.com/a b",
        "https://example.com/\nheader",
        "https://example.com/{a,b}",
        "https://example.com\\@other.example/",
    ] {
        let request = Request {
            address: address.into(),
            ..fit.clone()
        };
        assert!(
            matches!(request.check(), Err(Declined::Address)),
            "{address}"
        );
    }
    for address in ["https://example.com/?a=b", "https://example.com/#a"] {
        let request = Request {
            address: address.into(),
            ..fit.clone()
        };
        assert!(matches!(request.check(), Err(Declined::Parameters)));
    }
    for name in [
        "",
        "X Key",
        "X:",
        "@file",
        "X\r\nY",
        "Host",
        "hOST",
        "Content-Length",
        "Transfer-Encoding",
        "Connection",
        "Proxy-Authorization",
        "User-Agent",
    ] {
        let authorization = Authorization::Header(name.into());
        let request = Request {
            authorization,
            ..fit.clone()
        };
        assert!(matches!(request.check(), Err(Declined::Header)), "{name}");
    }
    for name in ["a:b", "a\nb"] {
        let authorization = Authorization::Basic(name.into());
        let request = Request {
            authorization,
            ..fit.clone()
        };
        assert!(matches!(request.check(), Err(Declined::User)), "{name}");
    }
    for status in [0, 101, 302, 304, 600] {
        let request = Request {
            accepted: vec![200, status],
            ..fit.clone()
        };
        assert!(matches!(request.check(), Err(Declined::Statuses)));
    }
}

#[test]
fn only_addresses_of_the_internet_are_public() {
    for address in [
        "8.8.8.8",
        "100.128.0.1",
        "172.32.0.1",
        "2606:4700::1",
        "2001:4860::8",
        "::ffff:8.8.8.8",
        "64:ff9b::808:808",
    ] {
        assert!(public(address.parse().unwrap()), "{address}");
    }
    for address in [
        "0.0.0.0",
        "10.1.2.3",
        "100.64.0.1",
        "127.0.0.1",
        "169.254.169.254",
        "172.16.0.1",
        "192.0.0.1",
        "192.0.2.1",
        "192.168.1.1",
        "198.18.0.1",
        "224.0.0.1",
        "255.255.255.255",
        "::",
        "::1",
        "::7f00:1",
        "::ffff:127.0.0.1",
        "64:ff9b::a00:1",
        "64:ff9b:1::1",
        "fc00::1",
        "fd00::1",
        "fe80::1",
        "ff02::1",
        "2001::1",
        "2001:db8::1",
        "2002:7f00:1::",
        "3fff::1",
    ] {
        assert!(!public(address.parse().unwrap()), "{address}");
    }
}
