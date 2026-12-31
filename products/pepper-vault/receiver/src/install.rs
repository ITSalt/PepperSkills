//! What root does on the server: add a target, list the targets, remove one.
//! Everything of a target carries its name, and `add` begins only if nothing of
//! that name is there yet. So whatever has the name of a registered target is ours.
use crate::managed::{look, remains, service};
use crate::target::{Target, key, valid_account, valid_path};
use crate::{Error, Receiver};
use std::collections::BTreeSet;
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt, lchown};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

type Done<T = ()> = Result<T, String>;

pub(crate) const PROGRAM: &str = "/usr/local/bin/pepper-vault-receiver";
const TARGETS: &str = "/etc/pepper-vault-receiver";
const STATES: &str = "/var/lib/pepper-vault-receiver";
const UNITS: &str = "/etc/systemd/system";

/// Say what was being done when the system refused.
trait During<T> {
    fn during(self, what: impl std::fmt::Display) -> Done<T>;
}

impl<T, E: std::fmt::Display> During<T> for Result<T, E> {
    fn during(self, what: impl std::fmt::Display) -> Done<T> {
        self.map_err(|error| format!("{what}: {error}"))
    }
}

/// Where everything of one target is.
pub(crate) struct Place<'a>(&'a str);

impl<'a> Place<'a> {
    pub fn new(name: &'a str) -> Option<Self> {
        // An account may have 32 characters, and `pv-` takes three.
        (crate::frame::valid_alias(name) && name.len() <= 29).then_some(Self(name))
    }
    fn account(&self) -> String {
        format!("pv-{}", self.0)
    }
    fn description(&self) -> PathBuf {
        Path::new(TARGETS).join(format!("{}.json", self.0))
    }
    fn directory(&self) -> PathBuf {
        Path::new(STATES).join(self.0)
    }
    fn home(&self) -> PathBuf {
        self.directory().join("home")
    }
    fn journal(&self) -> PathBuf {
        self.directory().join("state/journal")
    }
    fn rule(&self) -> PathBuf {
        PathBuf::from(format!("/etc/sudoers.d/pepper-vault-receiver-{}", self.0))
    }
    /// Where a rule waits for its check. sudo skips names with a dot.
    fn new_rule(&self) -> PathBuf {
        self.rule().with_extension("new")
    }
    fn unit(&self, kind: &str) -> String {
        format!("pepper-vault-receiver-{}.{kind}", self.0)
    }
    fn unit_file(&self, kind: &str) -> PathBuf {
        Path::new(UNITS).join(self.unit(kind))
    }
    /// When the timer ran last, as systemd remembers it.
    fn stamp(&self) -> PathBuf {
        Path::new("/var/lib/systemd/timers").join(format!("stamp-{}", self.unit("timer")))
    }

    pub fn target(&self) -> crate::Result<Target> {
        let line = fs::read_to_string(self.description()).map_err(|_| Error::NotFound)?;
        let target = Target::parse(&line).ok_or(Error::Invalid)?;
        let own = target.target_id == self.0;
        own.then_some(target).ok_or(Error::Invalid)
    }
    /// Without a state yet.
    pub fn unopened(&self) -> crate::Result<(Target, Receiver)> {
        Ok((self.target()?, Receiver::new(self.journal())))
    }
    pub fn open(&self) -> crate::Result<(Target, Receiver)> {
        let (target, receiver) = self.unopened()?;
        // Both have to mean the same file.
        if receiver.open()?.1.aliases.get(self.0) != Some(&target.path) {
            return Err(Error::NotFound);
        }
        Ok((target, receiver))
    }
}

/// Whether the name is taken, also by a link to nowhere.
fn there(path: &Path) -> bool {
    !matches!(fs::symlink_metadata(path), Err(error) if error.kind() == io::ErrorKind::NotFound)
}

/// What one run of `add` has created. Nothing else is taken back if it fails:
/// between the question and the answer somebody may have come first.
#[derive(Default)]
struct Made(BTreeSet<PathBuf>);

impl Made {
    fn directory(&mut self, path: &Path, mode: u32) -> Done {
        let made = fs::DirBuilder::new().mode(mode).create(path);
        made.during(path.display())?;
        self.0.insert(path.into());
        // Whatever the umask of root is.
        let rights = fs::Permissions::from_mode(mode);
        fs::set_permissions(path, rights).during(path.display())
    }

    fn write(&mut self, path: &Path, mode: u32, text: &str) -> Done {
        let file = fs::File::options()
            .create_new(true)
            .write(true)
            .mode(mode)
            .open(path);
        let mut file = file.during(path.display())?;
        self.0.insert(path.into());
        file.write_all(text.as_bytes()).during(path.display())?;
        let rights = fs::Permissions::from_mode(mode);
        file.set_permissions(rights).during(path.display())
    }
}

/// Only `yes` counts. The end of the input is a no.
pub(crate) fn agreed() -> Done<bool> {
    print!("Type yes to go on: ");
    io::stdout().flush().during("the terminal")?;
    let mut answer = String::new();
    io::stdin().read_line(&mut answer).during("the terminal")?;
    Ok(answer.trim() == "yes")
}

/// Run a program of the system. Returns what it prints.
fn run(program: &str, arguments: &[&str]) -> Done<String> {
    let output = Command::new(program)
        .args(arguments)
        .env("PATH", "/usr/sbin:/usr/bin:/sbin:/bin")
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .output()
        .during(program)?;
    if !output.status.success() {
        let text = String::from_utf8_lossy(&output.stderr);
        return Err(format!("{program}: {} {}", output.status, text.trim()));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

struct Account {
    uid: u32,
    gid: u32,
    home: String,
}

/// `getent` and not the library: this program is static.
fn account(name: &str) -> Option<Account> {
    let line = run("getent", &["passwd", name]).ok()?;
    let fields: Vec<&str> = line.trim_end().split(':').collect();
    let [_, _, uid, gid, _, home, _] = fields[..] else {
        return None;
    };
    Some(Account {
        uid: uid.parse().ok()?,
        gid: gid.parse().ok()?,
        home: home.into(),
    })
}

/// The command that does `verb` as the account of the service.
fn as_service(target: &Target, verb: &str) -> Command {
    let mut command = Command::new("runuser");
    command.args(["-u", &target.service, "--", PROGRAM, "service"]);
    command.args([&target.target_id, verb]);
    command
}

fn root() -> Done {
    if !rustix::process::geteuid().is_root() {
        return Err("this needs root: use sudo".into());
    }
    Ok(())
}

fn targets() -> Done<Vec<Target>> {
    let entries = match fs::read_dir(TARGETS) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(vec![]),
        entries => entries.during(TARGETS)?,
    };
    let mut all = Vec::new();
    for entry in entries {
        let path = entry.during(TARGETS)?.path();
        if path.extension().is_some_and(|kind| kind == "json") {
            let line = fs::read_to_string(&path).during(path.display())?;
            let target = Target::parse(&line);
            all.push(target.ok_or(format!("{} is damaged", path.display()))?);
        }
    }
    all.sort_by(|a, b| a.target_id.cmp(&b.target_id));
    Ok(all)
}

pub struct Wanted<'a> {
    pub name: &'a str,
    pub user: &'a str,
    pub file: &'a str,
    pub key: &'a str,
}

pub fn add(wanted: &Wanted) -> Done {
    root()?;
    let place = Place::new(wanted.name)
        .ok_or("the name may have up to 29 characters, a-z, 0-9 and -, and starts with a letter")?;
    if !valid_account(wanted.user) {
        return Err(format!("{} is not the name of an account", wanted.user));
    }
    if !valid_path(wanted.file) {
        return Err("the file needs its full path, without . and ..".into());
    }
    let key = key(wanted.key).ok_or("the key has to be one line that begins with ssh-ed25519")?;
    let own = account(wanted.user).ok_or(format!("there is no account {}", wanted.user))?;
    if own.uid == 0 {
        return Err("the file needs an account of its own as the owner, not root".into());
    }
    if !Path::new("/run/systemd/system").is_dir() {
        return Err("this server does not run systemd".into());
    }
    if there(&place.description()) {
        return Err(format!(
            "{0} is there already: remove {0} first",
            wanted.name
        ));
    }
    if account(&place.account()).is_some() {
        return Err(format!("the account {} is there already", place.account()));
    }
    let targets = targets()?;
    nothing_foreign(&place, !targets.is_empty())?;
    // Two states must not share a directory: each would clean up after the other.
    let folder = Path::new(wanted.file).parent();
    if let Some(other) = targets
        .iter()
        .find(|other| Path::new(&other.path).parent() == folder)
    {
        return Err(format!(
            "the directory already belongs to {}. Each file needs a directory of its own",
            other.target_id
        ));
    }
    let names = look(wanted.file, wanted.user, own.uid)?;
    let remains = remains(wanted.file).during(wanted.file)?;
    if !remains.is_empty() {
        return Err(format!(
            "an earlier receiver has left files that can hold values. Delete them first:\n  {}",
            remains.join("\n  ")
        ));
    }
    let target = Target {
        target_id: wanted.name.into(),
        account: place.account(),
        service: wanted.user.into(),
        path: wanted.file.into(),
        host_key: host_key(&place.account())?,
    };
    println!(
        "{file} stays as it is and has these names:\n  {names}\n\n\
         From now on, whoever has the key can replace this file as a whole.\n\
         To allow this, the following is added:\n\
         \x20 {PROGRAM}\n\
         \x20 the account {account}, which this key can only use for deliveries\n\
         \x20 {rule}: it may start the receiver as {user}\n\
         \x20 {unit}: deletes the previous version after 24 hours\n\
         \x20 {description} and {directory}\n\
         The account {user} and the settings of sshd do not change.",
        file = target.path,
        names = crate::managed::list(&names),
        account = target.account,
        rule = place.rule().display(),
        user = target.service,
        unit = place.unit("timer"),
        description = place.description().display(),
        directory = place.directory().display(),
    );
    if !agreed()? {
        return Err("nothing was changed".into());
    }
    let mut made = Made::default();
    if let Err(error) = build(&place, &target, &own, &key, &names, &mut made) {
        println!("It did not work. Taking back what was added.");
        return Err(match clean(&place, Some(&target), Some(&made)) {
            Ok(()) => error,
            Err(more) => format!("{error}\n{more}"),
        });
    }
    println!("\nDone. This line is for Pepper Vault. It is not secret:\n");
    println!("{}", target.line());
    Ok(())
}

/// Refuse if anything that `add` would create is there and not from a receiver.
fn nothing_foreign(place: &Place, others: bool) -> Done {
    let mut taken: Vec<String> = [
        place.directory(),
        place.rule(),
        place.new_rule(),
        place.unit_file("service"),
        place.unit_file("timer"),
        place.stamp(),
        format!("{PROGRAM}.new").into(),
    ]
    .iter()
    .filter(|path| there(path))
    .map(|path| path.display().to_string())
    .collect();
    // systemd also has units in other places, and ours would hide them.
    for unit in [place.unit("service"), place.unit("timer")] {
        if !there(&Path::new(UNITS).join(&unit)) && run("systemctl", &["cat", &unit]).is_ok() {
            taken.push(format!("the unit {unit}"));
        }
    }
    if foreign_program(others) {
        taken.push(PROGRAM.into());
    }
    for path in [TARGETS, STATES] {
        let directory = fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir());
        if there(Path::new(path)) && !directory {
            taken.push(path.into());
        }
    }
    if taken.is_empty() {
        return Ok(());
    }
    Err(format!(
        "nothing was changed: this is there already, and not from a target of the receiver:\n  {}\n\
         Look what it is. Move it away, or choose another name",
        taken.join("\n  ")
    ))
}

/// The other targets use the program. Without any, it has to be this very one.
fn foreign_program(others: bool) -> bool {
    let program = Path::new(PROGRAM);
    let regular = || fs::symlink_metadata(program).is_ok_and(|meta| meta.is_file());
    let same = || {
        let own = std::env::current_exe().and_then(fs::read);
        own.is_ok_and(|own| fs::read(program).is_ok_and(|bytes| bytes == own))
    };
    there(program) && !(regular() && (others || same()))
}

fn build(
    place: &Place,
    target: &Target,
    service: &Account,
    key: &str,
    names: &BTreeSet<String>,
    made: &mut Made,
) -> Done {
    for path in [TARGETS, STATES].map(Path::new) {
        if !there(path) {
            made.directory(path, 0o755)?;
        }
    }
    // First of all, so that `remove` finds whatever comes after it.
    made.write(&place.description(), 0o644, &(target.line() + "\n"))?;
    program(made)?;

    let ssh = place.home().join(".ssh");
    for path in [&place.directory(), &place.home(), &ssh] {
        made.directory(path, 0o755)?;
    }
    // It belongs to root, so the account cannot change what its key may do.
    let line = format!("restrict,command=\"deliver {}\" {key}\n", place.0);
    made.write(&ssh.join("authorized_keys"), 0o644, &line)?;
    // The outer one is given away last: until then nobody else can put a link in
    // the place of the inner one.
    let (state, journal) = (place.directory().join("state"), place.journal());
    for path in [&state, &journal] {
        made.directory(path, 0o700)?;
    }
    for path in [&journal, &state] {
        lchown(path, Some(service.uid), Some(service.gid)).during(path.display())?;
        crate::journal::checkpoint("state-given");
    }
    let home = place.home().display().to_string();
    let mut create = vec!["--system", "--user-group", "--no-create-home"];
    create.extend(["--home-dir", &home, "--shell", PROGRAM]);
    // No password fits this one. A locked account could not use its key either.
    create.extend(["--password", "*", "--comment", "Pepper Vault delivery"]);
    create.push(&target.account);
    run("useradd", &create)?;
    register(target, names)?;
    allow(place, target, made)?;

    let unit = format!(
        "[Unit]\nDescription=Pepper Vault: delete the previous version of {name}\n\n\
         [Service]\nType=oneshot\nUser={user}\nNoNewPrivileges=yes\n\
         ExecStart={PROGRAM} maintain {name}\n",
        name = place.0,
        user = target.service
    );
    let timer = format!(
        "[Unit]\nDescription=Pepper Vault: delete the previous version of {}\n\n\
         [Timer]\nOnCalendar=hourly\nPersistent=yes\n\n[Install]\nWantedBy=timers.target\n",
        place.0
    );
    for (kind, text) in [("service", unit), ("timer", timer)] {
        made.write(&place.unit_file(kind), 0o644, &text)?;
    }
    run("systemctl", &["daemon-reload"])?;
    run("systemctl", &["enable", "--now", &place.unit("timer")])?;
    sshd(&target.account)?;
    trial(target)
}

/// Put this very program where sshd, sudo and systemd find it. It replaces an
/// earlier one as a whole, also while that is running.
fn program(made: &mut Made) -> Done {
    let own = std::env::current_exe().during("this program")?;
    if own == Path::new(PROGRAM) {
        return Ok(());
    }
    // The description of this target is there by now.
    if foreign_program(targets()?.len() > 1) {
        return Err(format!("{PROGRAM} has just come, and not from a receiver"));
    }
    let first = !there(Path::new(PROGRAM));
    let new = PathBuf::from(format!("{PROGRAM}.new"));
    made.write(&new, 0o755, "")?;
    fs::copy(&own, &new).during(new.display())?;
    fs::set_permissions(&new, fs::Permissions::from_mode(0o755)).during(new.display())?;
    fs::rename(&new, PROGRAM).during(PROGRAM)?;
    if first {
        made.0.insert(PROGRAM.into());
    }
    Ok(())
}

fn register(target: &Target, names: &BTreeSet<String>) -> Done {
    let names = serde_json::to_vec(names).during("the names")?;
    feed(as_service(target, "register"), &names).map(|_| ())
}

/// Give a command its input. Returns what it prints.
fn feed(mut command: Command, input: &[u8]) -> Done<String> {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .during("runuser")?;
    if let Some(mut pipe) = child.stdin.take() {
        // If this fails, the status says more.
        let _ = pipe.write_all(input);
    }
    let output = child.wait_with_output().during("runuser")?;
    if !output.status.success() {
        let text = String::from_utf8_lossy(&output.stderr);
        return Err(text.trim().to_owned());
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// The one rule: these four commands, word for word, as this one account. A
/// broken file would shut sudo down, so it is checked before it counts.
fn allow(place: &Place, target: &Target, made: &mut Made) -> Done {
    let new = place.new_rule();
    let commands = crate::transport::OPERATIONS
        .map(|operation| format!("{PROGRAM} worker {} {operation}", place.0))
        .join(", ");
    let mut result = Ok(());
    // Without the tags a server that logs the input of sudo would log values.
    // sudo-rs has no such log, and its check does not take the tags.
    for tags in ["NOLOG_INPUT: NOLOG_OUTPUT: ", ""] {
        let (account, user) = (&target.account, &target.service);
        let rule = format!("{account} ALL=({user}) NOPASSWD: {tags}{commands}\n");
        made.write(&new, 0o440, &rule)?;
        result = run("visudo", &["-c", "-f", &new.display().to_string()]).map(|_| ());
        if result.is_ok() {
            // Not a rename: that would replace a rule of somebody else.
            result = fs::hard_link(&new, place.rule()).during(place.rule().display());
            if result.is_ok() {
                made.0.insert(place.rule());
            }
        }
        fs::remove_file(&new).during(new.display())?;
        if there(&place.rule()) {
            break;
        }
    }
    result
}

/// The settings of sshd that count for this account, by name. None if sshd does
/// not tell.
fn settings(account: &str) -> Vec<(String, String)> {
    let connection = format!("user={account},host=localhost,addr=127.0.0.1");
    let text = run("sshd", &["-T", "-C", &connection]).unwrap_or_default();
    text.lines()
        .filter_map(|line| line.split_once(' '))
        .map(|(name, value)| (name.to_lowercase(), value.to_owned()))
        .collect()
}

fn host_key(account: &str) -> Done<String> {
    let mut files: Vec<String> = settings(account)
        .into_iter()
        .filter(|(name, _)| name == "hostkey")
        .map(|(_, file)| file)
        .collect();
    if files.is_empty() {
        files.push("/etc/ssh/ssh_host_ed25519_key".into());
    }
    let read = |file: &String| fs::read_to_string(format!("{file}.pub")).ok();
    let found = files.iter().filter_map(read).find_map(|text| key(&text));
    found.ok_or("sshd has no Ed25519 host key: ssh-keygen -A makes one".into())
}

/// Whether sshd lets the account in. Its settings belong to the owner.
fn sshd(account: &str) -> Done {
    for (name, value) in settings(account) {
        match &*name {
            "authorizedkeysfile"
                if !value
                    .split(' ')
                    .any(|file| file.trim_start_matches("%h/") == ".ssh/authorized_keys") =>
            {
                return Err(format!(
                    "sshd reads keys from {value} and not from .ssh/authorized_keys"
                ));
            }
            "pubkeyauthentication" if value == "no" => {
                return Err("sshd does not accept keys: PubkeyAuthentication is no".into());
            }
            "allowusers" | "allowgroups" if !value.split(' ').any(|own| own == account) => {
                println!(
                    "\nNOTE: sshd has {name} and may turn {account} away. \
                     Add {account} there and reload sshd."
                );
            }
            _ => (),
        }
    }
    Ok(())
}

/// Ask for a receipt that nobody has, in the way of every later call: through
/// the shell of the account, sudo and the worker. Only sshd is left out.
fn trial(target: &Target) -> Done {
    let mut front = Command::new("runuser");
    front
        .args(["-u", &target.account, "--", PROGRAM, "-c"])
        .arg(format!("deliver {}", target.target_id))
        .env_clear()
        .env("PATH", "/usr/sbin:/usr/bin:/sbin:/bin")
        .env(
            "SSH_ORIGINAL_COMMAND",
            format!("receipt {}", target.digest()),
        );
    let ticket = serde_json::json!({
        "target_id": target.target_id, "request_id": "", "generation": ""
    });
    let answer = feed(front, ticket.to_string().as_bytes()).during("the trial of a call")?;
    if answer != r#"{"error":"NotFound"}"# {
        return Err(format!("the trial of a call has failed: {}", answer.trim()));
    }
    Ok(())
}

pub fn list() -> Done {
    root()?;
    let targets = targets()?;
    if targets.is_empty() {
        println!("There are no targets.");
    }
    for target in targets {
        println!("{}", target.target_id);
        println!("  file:     {}", target.path);
        println!("  accounts: {} for {}", target.account, target.service);
        println!("  line:     {}", target.line());
        let shown = as_service(&target, "show").stdin(Stdio::null()).status();
        if !shown.is_ok_and(|status| status.success()) {
            println!("  state:    it cannot be read");
        }
    }
    Ok(())
}

/// `accept` and `restore` talk to the owner themselves.
pub fn owner(name: &str, verb: &str) -> Done<bool> {
    root()?;
    let target = Place::new(name).and_then(|place| place.target().ok());
    let target = target.ok_or(format!("there is no target {name}"))?;
    let status = as_service(&target, verb).status().during("runuser")?;
    Ok(status.success())
}

/// The other end of `as_service`.
pub fn inside(name: &str, verb: &str) -> Done {
    service(name, verb)
}

pub fn remove(name: &str) -> Done {
    root()?;
    let place = Place::new(name).ok_or(format!("there is no target {name}"))?;
    // The description is the first to come and the last to go. Without it,
    // nothing of this name is from the receiver.
    if !there(&place.description()) {
        return Err(format!("there is no target {name}"));
    }
    let target = place.target().ok();
    let file = match &target {
        Some(target) => &target.path,
        None => "the file",
    };
    println!(
        "Deliveries to {name} end. Its account {}, key, rule and timer are removed,\n\
         and so is the previous version. {file} stays as it is.",
        place.account()
    );
    if !agreed()? {
        return Err("nothing was removed".into());
    }
    clean(&place, target.as_ref(), None)?;
    println!("Removed.");
    Ok(())
}

/// Take away whatever there is of a target. The description goes last: as long
/// as something is left, `remove` can be repeated. After a failed `add` only what
/// it has `made` goes.
fn clean(place: &Place, target: Option<&Target>, made: Option<&Made>) -> Done {
    let ours = |path: &Path| made.is_none_or(|made| made.0.contains(path));
    let gone = |path: &Path| {
        if !ours(path) {
            return Ok(());
        }
        match fs::remove_file(path) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => {
                Err(format!("{}: {error}", path.display()))
            }
            _ => Ok(()),
        }
    };
    // First the ways in.
    gone(&place.home().join(".ssh/authorized_keys"))?;
    gone(&place.rule())?;
    gone(&place.new_rule())?;

    let (service, timer) = (place.unit_file("service"), place.unit_file("timer"));
    if ours(&timer) {
        if there(&timer) {
            run("systemctl", &["disable", "--now", &place.unit("timer")])?;
        }
        gone(&timer)?;
        // Only our timer can have left it: `add` has found none.
        let _ = fs::remove_file(place.stamp());
    }
    if ours(&service) {
        let _ = run("systemctl", &["stop", &place.unit("service")]);
        gone(&service)?;
        run("systemctl", &["daemon-reload"])?;
        let _ = run("systemctl", &["reset-failed", &place.unit("service")]);
    }

    let directory = place.directory();
    if ours(&directory)
        && let Some(target) = target
        && place.journal().join("journal").exists()
        && let Err(error) = feed(as_service(target, "forget"), b"")
    {
        println!(
            "NOTE: the previous version could not be deleted: {error}\n\
             Look for files named .pv-* next to {}: they can hold values.",
            target.path
        );
    }
    let name = place.account();
    // The home tells that it is the account from `add`.
    if ours(&directory) && account(&name).is_some_and(|own| Path::new(&own.home) == place.home()) {
        // systemd keeps something running for a while after the last call.
        let _ = run("loginctl", &["terminate-user", &name]);
        let mut result = Ok(String::new());
        for _ in 0..50 {
            result = run("userdel", &[&name]);
            if result.is_ok() {
                break;
            }
            let _ = run("pkill", &["-KILL", "-u", &name]);
            std::thread::sleep(Duration::from_millis(200));
        }
        result?;
    }
    if ours(&directory) && there(&directory) {
        fs::remove_dir_all(&directory).during(directory.display())?;
    }
    gone(&place.description())?;
    gone(Path::new(&format!("{PROGRAM}.new")))?;
    if targets()?.is_empty() {
        gone(Path::new(PROGRAM))?;
        for path in [TARGETS, STATES].map(Path::new) {
            if ours(path) && there(path) {
                fs::remove_dir(path).during(path.display())?;
            }
        }
    }
    Ok(())
}
