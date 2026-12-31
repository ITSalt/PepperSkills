//! Agents on a server, over the real SSH client and the real sshd.
#![cfg(unix)]
mod support;

use pepper_vault_access::*;
use std::fs;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use support::remote::*;
use support::*;

/// Every file below, in one text.
fn contents(directory: &std::path::Path) -> String {
    let mut all = String::new();
    for entry in fs::read_dir(directory).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            all += &contents(&path);
        } else if path.is_file() {
            all += &String::from_utf8_lossy(&fs::read(&path).unwrap());
        }
    }
    all
}

#[test]
fn a_request_from_a_server_runs_once_and_only_its_result_goes_back() {
    let (world, remote) = (World::new(), Remote::new());
    let foreign = profile("vault://hidden-project/stage/hidden-name");
    world.controller.save_profile(&foreign).unwrap();
    let socket = remote.path("agent");
    let mut agent = Command::new("ssh-agent");
    let agent = agent.arg("-D").arg("-a").arg(&socket).stdout(Stdio::null());
    let mut agent = agent.spawn().unwrap();
    until("the agent of SSH", || socket.exists());

    remote.install();
    // Between sshd and the command, everything is written down as it passes.
    let bin = remote.path("home/.local/bin");
    let real = remote.path("real");
    fs::rename(bin.join("pepper-vault"), &real).unwrap();
    let file = |name: &str| remote.path(name).to_str().unwrap().to_owned();
    let (real, to, from) = (file("real"), file("home/to"), file("home/from"));
    let (errors, environment) = (file("home/errors"), file("home/environment"));
    remote.script(&format!(
        "[ \"$1\" = relay ] || exec {real} \"$@\"\nenv > {environment}\necho Welcome\n\
         tee -a {to} | {real} relay 2> {errors} | tee -a {from}"
    ));

    // What the settings of the owner alone would let through.
    let plain = |command: &str| {
        let settings = file("ssh.conf");
        run("ssh", &["-F", &settings, "server", command])
    };
    assert!(plain("env").contains("SSH_AUTH_SOCK="));
    assert!(remote.path("forwarded").exists());
    fs::remove_file(remote.path("forwarded")).unwrap();

    let channel = remote.connect(&world);
    let mut seen = remote.agent("capabilities", "{}");
    assert!(seen.contains("bound"), "{seen}");
    assert_eq!(remote.ask(1), "pending");
    let waiting = world.controller.waiting().unwrap();
    assert_eq!(waiting.len(), 1);
    let asked = &waiting[0].asked;
    let Source::Server { name, .. } = &asked.source else {
        panic!("{asked:?}");
    };
    assert_eq!(
        (name, &asked.account),
        (&remote.host.name, &remote.host.account)
    );
    assert_eq!(
        (&*asked.task, &*asked.attempt),
        ("WP-CLAIMED", OTHER_ATTEMPT)
    );
    assert!(!asked.source.verified());
    assert!(world.controller.running().unwrap().is_empty());

    world.around.open_gate(false);
    let grant = world.controller.approve(&id(1)).unwrap();
    let controller = world.controller.clone();
    let action = std::thread::spawn(move || controller.run(grant));
    until("the action", || world.around.runs() == 1);
    assert_eq!(remote.status(1), "executing");
    assert_eq!(
        &world.controller.running().unwrap()[..],
        std::slice::from_ref(asked)
    );
    world.around.open_gate(true);
    assert_eq!(action.join().unwrap(), Ok(State::Succeeded));
    assert_eq!(remote.status(1), "succeeded");
    assert_eq!(remote.ask(1), "succeeded");
    assert_eq!(world.around.runs(), 1);
    let journal = world.controller.journal(&Filter::default(), 1).unwrap();
    assert_eq!(journal[0].source.as_ref(), Some(&asked.source));

    // The name of a foreign profile is as unknown as one that does not exist.
    for (project, name) in [("hidden-project", "hidden-name"), ("no-project", "nothing")] {
        let request = format!(
            r#"{{"version":"1","task_id":"T","attempt_id":"{OTHER_ATTEMPT}","request_id":"{}",
            "project":"{project}","environment":"stage","operation":"run.profile",
            "profile":"{name}"}}"#,
            id(2)
        );
        let answer = remote.agent("request", &request);
        assert_eq!(answer, r#"{"error":"NOT_FOUND","version":"1"}"#);
        seen += &answer;
    }
    drop(channel);

    let received = world.around.received.lock().unwrap().clone();
    assert_eq!(received, [MARKER.as_bytes()]);
    // The search finds what did pass, in both directions.
    let (to, from) = (fs::read(&to).unwrap(), fs::read(&from).unwrap());
    let (to, from) = (String::from_utf8_lossy(&to), String::from_utf8_lossy(&from));
    assert!(to.contains(&id(1)) && to.contains("succeeded"));
    assert!(from.contains("smoke") && from.contains("hidden-project"));
    let server = contents(&remote.path("home"));
    assert!(server.contains(&*to) && server.contains("HOME="));
    for text in [&*server, &seen, &fs::read_to_string(file("log")).unwrap()] {
        for secret in [MARKER, "DEMO_PASSWORD", "/opt/example", "Password"] {
            assert!(!text.contains(secret), "{secret} has left the computer");
        }
    }
    // The agent itself has said these, so only the way to the server counts.
    assert!(!to.contains("hidden") && !to.contains("smoke") && !seen.contains("hidden"));
    agent.kill().unwrap();
    agent.wait().unwrap();
    let environment = fs::read_to_string(environment).unwrap();
    assert!(!environment.contains("SSH_AUTH_SOCK"));
    assert!(!remote.path("forwarded").exists());
}

#[test]
fn a_connection_lost_before_the_action_ends_the_request() {
    let (world, remote) = (World::new(), Remote::new());
    remote.install();
    let channel = remote.connect(&world);
    assert_eq!(remote.ask(1), "pending");
    assert_eq!(remote.ask(2), "pending");
    let grant = world.controller.approve(&id(2)).unwrap();
    remote.up(false);
    remote.signal("-KILL");
    lost(&channel);

    // Nobody waits for an application that is not there.
    let start = Instant::now();
    until("the end of the relay", || remote.status(1) == "UNAVAILABLE");
    assert!(start.elapsed() < Duration::from_secs(2));
    let start = Instant::now();
    assert_eq!(remote.status(1), "UNAVAILABLE");
    assert!(start.elapsed() < Duration::from_secs(1));

    assert!(world.controller.waiting().unwrap().is_empty());
    assert!(world.controller.approve(&id(1)).is_err());
    assert_eq!(world.controller.run(grant), Ok(State::Revoked));
    remote.up(true);
    connected(&channel);
    for number in [1, 2] {
        assert_eq!(remote.status(number), "revoked");
        assert_eq!(remote.ask(number), "revoked");
    }
    assert_eq!(world.around.runs(), 0);
    assert_eq!(remote.ask(3), "pending");
}

#[test]
fn an_action_that_has_begun_survives_the_connection() {
    let (world, remote) = (World::new(), Remote::new());
    remote.install();
    let channel = remote.connect(&world);
    assert_eq!(remote.ask(1), "pending");
    world.around.open_gate(false);
    let grant = world.controller.approve(&id(1)).unwrap();
    let controller = world.controller.clone();
    let action = std::thread::spawn(move || controller.run(grant));
    until("the action", || world.around.runs() == 1);
    remote.up(false);
    remote.signal("-KILL");
    lost(&channel);
    assert_eq!(world.controller.running().unwrap().len(), 1);
    world.around.open_gate(true);
    assert_eq!(action.join().unwrap(), Ok(State::Succeeded));
    remote.up(true);
    connected(&channel);
    assert_eq!(remote.status(1), "succeeded");
    assert_eq!(remote.ask(1), "succeeded");
    assert_eq!(world.around.runs(), 1);

    // Another server does not learn of it.
    let mut other = remote.host.clone();
    other.name = "Another server".into();
    drop(channel);
    let channel = Channel::start(other, world.controller.clone());
    connected(&channel);
    assert_eq!(remote.status(1), "NOT_FOUND");
    drop(channel);
    until("the end of the relay", || remote.status(1) == "UNAVAILABLE");
}

/// As when a computer falls asleep: nothing is closed, and nothing comes.
#[test]
fn a_connection_that_falls_silent_ends_on_both_sides() {
    let (world, remote) = (World::new(), Remote::new());
    remote.install();
    let channel = remote.connect(&world);
    assert_eq!(remote.ask(1), "pending");
    remote.up(false);
    remote.signal("-STOP");
    lost(&channel);
    assert!(world.controller.waiting().unwrap().is_empty());
    let start = Instant::now();
    assert_eq!(remote.status(1), "UNAVAILABLE");
    assert!(start.elapsed() < Duration::from_secs(1));
    remote.signal("-KILL");
}

#[test]
fn a_connection_that_needs_the_owner_stops_and_says_why() {
    let world = World::new();
    let stops = |spoil: &dyn Fn(&mut Remote), expected: Trouble| {
        let mut remote = Remote::new();
        remote.script(&format!("echo > {}", remote.path("started").display()));
        spoil(&mut remote);
        let known = fs::read(remote.path("known")).ok();
        let channel = Channel::start(remote.host.clone(), world.controller.clone());
        until("the reason", || matches!(channel.link(), Link::Stopped(_)));
        assert_eq!(channel.link(), Link::Stopped(expected));
        assert!(!remote.path("started").exists(), "{expected}");
        assert_eq!(fs::read(remote.path("known")).ok(), known);
        remote
    };
    let forget = |remote: &mut Remote| fs::remove_file(remote.path("known")).unwrap();
    let remote = stops(&forget, Trouble::HostKeyUnknown);
    let refused = install(&remote.host, b"", Fingerprint([0; 32]));
    assert_eq!(refused, Err(Trouble::HostKeyUnknown));
    let remote = stops(&|remote| remote.know("other"), Trouble::HostKeyChanged);
    let refused = install(&remote.host, b"", Fingerprint([0; 32]));
    assert_eq!(refused, Err(Trouble::HostKeyChanged));

    let lock = |remote: &mut Remote| fs::write(remote.path("authorized"), "").unwrap();
    stops(&lock, Trouble::Refused);
    let remove = |remote: &mut Remote| fs::remove_dir_all(remote.path("home/.local")).unwrap();
    stops(&remove, Trouble::NotInstalled);
    let other = |remote: &mut Remote| remote.script("echo pepper-vault relay 2; cat");
    stops(&other, Trouble::OtherVersion);
    let option = |remote: &mut Remote| remote.host.address = "-oProxyCommand=true".into();
    stops(&option, Trouble::Invalid);
}

#[test]
fn a_command_to_install_again_is_not_started_twice() {
    let (world, remote) = (World::new(), Remote::new());
    let real = remote.path("real");
    copy(std::path::Path::new(COMMAND), &real);
    let starts = remote.path("starts");
    let count = || fs::read_to_string(&starts).map_or(0, |text| text.lines().count());
    let start = |then: &str| {
        let _ = fs::remove_file(&starts);
        remote.script(&format!("echo >> {}\n{then}", starts.display()));
        Channel::start(remote.host.clone(), world.controller.clone())
    };
    // An earlier command answers `relay` as this one answers a word it does not know.
    let earlier = format!("exec {} no-such-word", real.display());
    for other in [&*earlier, "echo pepper-vault relay 2; cat"] {
        let channel = start(other);
        until("the reason", || matches!(channel.link(), Link::Stopped(_)));
        assert_eq!(channel.link(), Link::Stopped(Trouble::OtherVersion));
        // The first pause would be over.
        std::thread::sleep(Duration::from_millis(1500));
        assert_eq!(count(), 1, "{other}");
    }
    // What can pass is tried again: a failure, and a connection lost in the hello.
    for other in ["exit 4", "printf \"pepper-vault relay \"; kill -9 $PPID"] {
        let channel = start(other);
        until("another attempt", || count() > 1);
        assert!(!matches!(channel.link(), Link::Stopped(_)), "{other}");
    }
    remote.install();
    remote.connect(&world);
}

/// Runs the test of this name again in a process of its own, where `ssh` is this
/// script. Returns the directory of the script there, and `None` here.
fn with_client(test: &str, script: &str) -> Option<std::path::PathBuf> {
    const PLACE: &str = "PEPPER_VAULT_TEST_CLIENT";
    if let Some(place) = std::env::var_os(PLACE) {
        return Some(place.into());
    }
    let directory = Directory::new();
    let real = run("sh", &["-c", "command -v ssh"]);
    let text = format!("#!/bin/sh\nreal={real}\n{script}\nexec $real \"$@\"\n");
    let file = directory.0.join("script");
    fs::write(&file, text).unwrap();
    copy(&file, &directory.0.join("ssh"));
    let path = std::env::var("PATH").unwrap();
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture"])
        .env("PATH", format!("{}:{path}", directory.0.display()))
        .env(PLACE, &directory.0)
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&output.stdout);
    let passed = output.status.success() && said.contains("1 passed");
    assert!(passed, "{said}{}", String::from_utf8_lossy(&output.stderr));
    None
}

#[test]
fn settings_that_would_break_the_connection_or_give_a_ticket_away_do_not_count() {
    // Writes down what SSH makes of each command line and of the settings.
    let script = r#"[ "$1" = -G ] || $real -G "$@" > "${0%/*}/effective" 2> /dev/null"#;
    let test = "settings_that_would_break_the_connection_or_give_a_ticket_away_do_not_count";
    let Some(place) = with_client(test, script) else {
        return;
    };
    let (world, mut remote) = (World::new(), Remote::new());
    let settings = remote.set(
        "GSSAPIAuthentication yes\nGSSAPIDelegateCredentials yes\nStdinNull yes\n\
         ForkAfterAuthentication yes\nSessionType none",
    );
    let names = [
        ("gssapidelegatecredentials", "yes", "no"),
        ("stdinnull", "yes", "no"),
        ("forkafterauthentication", "yes", "no"),
        ("sessiontype", "none", "default"),
    ];
    let has = |all: &str, name: &str, value: &str| {
        let line = format!("{name} {value}");
        assert!(all.lines().any(|one| one == line), "{line}: {all}");
    };
    let alone = run("ssh", &["-G", "-F", settings.to_str().unwrap(), "server"]);
    let effective = || fs::read_to_string(place.join("effective")).unwrap();
    remote.install();
    let installing = effective();
    fs::remove_file(place.join("effective")).unwrap();
    let _channel = remote.connect(&world);
    for (name, owner, ours) in names {
        has(&alone, name, owner);
        has(&installing, name, ours);
        has(&effective(), name, ours);
    }
    assert_eq!(remote.ask(1), "pending");
}

#[test]
fn an_older_client_still_connects() {
    // OpenSSH before 8.7 says this. It does the same with the settings of the owner.
    let script = r#"for one do case $one in StdinNull=*|ForkAfterAuthentication=*|SessionType=*)
        echo "command-line: line 0: Bad configuration option: ${one%=*}" >&2; exit 255
        esac; done"#;
    if with_client("an_older_client_still_connects", script).is_none() {
        return;
    }
    let (world, mut remote) = (World::new(), Remote::new());
    // Usual for settings that are shared with a Mac.
    remote.set("IgnoreUnknown InventedSetting\nInventedSetting yes");
    remote.install();
    let _channel = remote.connect(&world);
    assert_eq!(remote.ask(1), "pending");
}

#[test]
fn what_is_no_file_is_not_replaced() {
    let remote = Remote::new();
    let file = std::path::Path::new(COMMAND);
    let bytes = fs::read(file).unwrap();
    let bin = remote.path("home/.local/bin");
    let place = bin.join("pepper-vault");
    let text = place.to_str().unwrap();
    let count = |directory: &std::path::Path| fs::read_dir(directory).unwrap().count();
    fs::create_dir_all(&place).unwrap();
    let refused = || {
        let result = install(&remote.host, &bytes, fingerprint(file));
        assert_eq!(result, Err(Trouble::Command));
        assert_eq!(count(&bin), 1);
    };
    refused();
    assert_eq!(count(&place), 0);
    fs::remove_dir(&place).unwrap();
    for target in [remote.path("nothing"), remote.path("home")] {
        std::os::unix::fs::symlink(&target, &place).unwrap();
        refused();
        assert_eq!(fs::read_link(&place).unwrap(), target);
        fs::remove_file(&place).unwrap();
    }
    assert_eq!(count(&remote.path("home")), 1);
    run("mkfifo", &[text]);
    refused();
    fs::remove_file(&place).unwrap();

    // A directory that appears only after the first look, when the file is tried.
    let late = remote.path("late");
    fs::write(&late, "#!/bin/sh\nmkdir .local/bin/pepper-vault\n").unwrap();
    let result = install(&remote.host, &fs::read(&late).unwrap(), fingerprint(&late));
    assert_eq!(result, Err(Trouble::Command));
    assert_eq!((count(&bin), count(&place)), (1, 0));
    fs::remove_dir(&place).unwrap();

    remote.install();
    assert!(fs::read(&place).unwrap() == bytes);
    assert_eq!(count(&bin), 1);
}

#[test]
fn only_the_expected_file_is_installed() {
    let remote = Remote::new();
    remote.script("exit 7");
    let installed = remote.path("home/.local/bin/pepper-vault");
    let before = fs::read(&installed).unwrap();
    let file = std::path::Path::new(COMMAND);
    let bytes = fs::read(file).unwrap();
    let right = fingerprint(file);
    let half = install(&remote.host, &bytes[..bytes.len() / 2], right);
    assert_eq!(half, Err(Trouble::Damaged));
    let text = remote.path("text");
    fs::write(&text, "not a program").unwrap();
    let other = install(&remote.host, b"not a program", fingerprint(&text));
    assert_eq!(other, Err(Trouble::Unsuitable));
    assert_eq!(fs::read(&installed).unwrap(), before);

    install(&remote.host, &bytes, right).unwrap();
    assert!(fs::read(&installed).unwrap() == bytes);
    let mode = fs::metadata(&installed).unwrap();
    let mode = std::os::unix::fs::PermissionsExt::mode(&mode.permissions());
    assert_eq!(mode & 0o777, 0o700);
    // Nothing else is left behind.
    let all = fs::read_dir(installed.parent().unwrap()).unwrap();
    assert_eq!(all.count(), 1);
}

#[test]
fn the_receiver_comes_next_to_the_command_and_its_path_is_told() {
    let remote = Remote::new();
    remote.install();
    // What it is without a word, as the receiver does it.
    let file = remote.path("receiver");
    fs::write(&file, "#!/bin/sh\necho usage >&2\nexit 1\n").unwrap();
    let bytes = fs::read(&file).unwrap();
    let path = put_receiver(&remote.host, &bytes, fingerprint(&file)).unwrap();
    let expected = remote.path("home/.local/bin/pepper-vault-receiver");
    assert_eq!(
        std::path::Path::new(&path),
        fs::canonicalize(&expected).unwrap()
    );
    assert_eq!(fs::read(&path).unwrap(), bytes);
    let mode = fs::metadata(&path).unwrap();
    let mode = std::os::unix::fs::PermissionsExt::mode(&mode.permissions());
    assert_eq!(mode & 0o777, 0o700);

    for (text, expected) in [
        ("not a program", Trouble::Unsuitable),
        ("#!/bin/sh\nexit 0\n", Trouble::Unsuitable),
    ] {
        fs::write(&file, text).unwrap();
        let result = put_receiver(&remote.host, text.as_bytes(), fingerprint(&file));
        assert_eq!(result, Err(expected));
    }
    let other = put_receiver(&remote.host, b"half", fingerprint(&file));
    assert_eq!(other, Err(Trouble::Damaged));
    assert_eq!(fs::read(&path).unwrap(), bytes);
}

#[test]
fn the_settings_of_the_owner_tell_where_a_server_is() {
    let mut remote = Remote::new();
    let (name, port) = whereabouts(&remote.host).unwrap();
    assert_eq!(name, "127.0.0.1");
    assert!(port > 1024);
    remote.host.port = Some(2222);
    assert_eq!(whereabouts(&remote.host), Ok((name, 2222)));
    for more in ["ProxyJump other", "ProxyCommand nc %h %p"] {
        remote.set(more);
        assert_eq!(whereabouts(&remote.host), Err(Trouble::Indirect));
    }
    remote.set("ProxyCommand none");
    assert!(whereabouts(&remote.host).is_ok());
}

/// The file that the owner's application brings along.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
fn the_file_for_a_server_is_static_and_works_there() {
    let (world, remote) = (World::new(), Remote::new());
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/static.sh");
    let output = Command::new("bash")
        .arg(script)
        .arg(&remote.directory.0)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let file = remote.path("pepper-vault-linux-x86_64");
    let bytes = fs::read(&file).unwrap();
    assert!(!asks_for_a_loader(&bytes));
    assert!(asks_for_a_loader(&fs::read(COMMAND).unwrap()));
    let written = fs::read_to_string(remote.path("pepper-vault-linux-x86_64.sha256")).unwrap();
    let right = fingerprint(&file);
    assert_eq!(written.split(' ').next(), Some(&*String::from(right)));

    install(&remote.host, &bytes, right).unwrap();
    let _channel = remote.connect(&world);
    assert_eq!(remote.ask(1), "pending");
}

/// A program that is not static names the loader of its libraries: PT_INTERP.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn asks_for_a_loader(file: &[u8]) -> bool {
    let number = |at: usize, size: usize| {
        let bytes = file[at..at + size].iter().rev();
        bytes.fold(0, |number, byte| number << 8 | usize::from(*byte))
    };
    assert_eq!(&file[..5], b"\x7fELF\x02");
    let (start, size, count) = (number(32, 8), number(54, 2), number(56, 2));
    (0..count).any(|index| number(start + index * size, 4) == 3)
}
