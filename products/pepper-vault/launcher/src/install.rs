//! Make the account of the agent and remove it. The only part that needs an administrator.
use crate::{During, Result, session};
use pepper_vault_launcher::{ACCOUNT, BASE, Installation, LABEL};
use std::fs::{self, DirBuilder, Permissions};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt, chown};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::Duration;

/// Paths of the directory service, not of the disk.
const USERS: &str = "/Users";
const GROUPS: &str = "/Groups";

const INSTALL_CLAUDE: &str = "set -e
script=$(mktemp)
curl --proto =https -fsSL -o \"$script\" https://claude.ai/install.sh
bash \"$script\"
rm \"$script\"
claude --version";

pub fn install(client: &str) -> Result<u8> {
    if !cfg!(target_os = "macos") {
        return Err("only macOS has the environment of the agent so far".into());
    }
    if rustix::process::getuid().is_root() {
        return Err("start this without sudo. It asks for the password itself".into());
    }
    let client = Path::new(client).canonicalize().during(client)?;
    let home = PathBuf::from(std::env::var_os("HOME").ok_or("HOME is not set")?);
    if home.metadata().during("the home directory")?.mode() & 0o007 != 0 {
        return Err(
            "Other accounts of this Mac can enter your home directory, and the agent \
                    would be one of them. Close it first: chmod o-rwx ~"
                .into(),
        );
    }
    println!(
        "This makes a separate account for the agent, so that it cannot reach your files.
It is done once and needs an administrator for these four things:
  - the account and the group {ACCOUNT}, hidden, without a password, not an administrator
  - the directory {BASE} with the programs, the home and the work of the agent
  - the system job {LABEL}, which starts a session under this account when you ask
  - the right for you to read the work of the agent
Claude Code is then installed in this account. To take everything back:
  {BASE}/bin/pepper-vault-launcher remove
macOS now asks for your password."
    );
    as_root(&["install", client.to_str().ok_or("the path is not text")?])?;
    claude()
}

/// The official installer, with the rights of the agent only.
pub fn claude() -> Result<u8> {
    let code = session::open(None, &["/bin/bash", "-c", INSTALL_CLAUDE])?;
    if code != 0 {
        return Err(
            "Claude Code was not installed. The account of the agent is ready. Try \
                    again: pepper-vault-launcher install-claude"
                .into(),
        );
    }
    println!("Ready. Open a session: {BASE}/bin/pepper-vault-launcher session PROJECT");
    Ok(0)
}

pub fn remove(with_work: bool) -> Result<u8> {
    let work = Path::new(BASE).join("work");
    let mut entries = fs::read_dir(&work).during("the work of the agent")?;
    if !with_work && entries.next().is_some() {
        return Err(format!(
            "{} has copies of projects, and removal deletes them. Fetch what you need into a \
             branch of your own and look at it there, then add --with-work",
            work.display()
        ));
    }
    println!(
        "This ends the processes of the agent and removes its account, its files, {BASE} and \
         the system job. It needs an administrator."
    );
    as_root(&["remove"])?;
    println!("Removed.");
    Ok(0)
}

fn as_root(words: &[&str]) -> Result<()> {
    let own = std::env::current_exe().during("this program")?;
    let status = Command::new("/usr/bin/sudo")
        .arg(own)
        .arg("as-root")
        .args(words)
        .status();
    match status.during("sudo")?.success() {
        true => Ok(()),
        false => Err("the part that needs an administrator did not finish".into()),
    }
}

/// Run a program of the system and return what it printed.
fn system(program: &str, words: &[&str]) -> Result<String> {
    let answer = Command::new(program).args(words).output().during(program)?;
    if answer.status.success() {
        return Ok(String::from_utf8_lossy(&answer.stdout).into());
    }
    let reason = String::from_utf8_lossy(&answer.stderr);
    Err(format!("{program} {}: {}", words.join(" "), reason.trim()))
}

fn directory(words: &[&str]) -> Result<String> {
    system("/usr/bin/dscl", &[&["."], words].concat())
}

/// The names and numbers of all local users or groups.
fn numbers(kind: &str, key: &str) -> Result<Vec<(String, u32)>> {
    let text = directory(&["-list", kind, key])?;
    let line = |line: &str| {
        let (name, number) = line.rsplit_once(char::is_whitespace)?;
        Some((name.trim().into(), number.parse().ok()?))
    };
    Ok(text.lines().filter_map(line).collect())
}

/// The identifier of a record of the agent. None if there is no such record.
fn record(kind: &str, key: &str) -> Result<Option<String>> {
    if !numbers(kind, key)?.iter().any(|(name, _)| name == ACCOUNT) {
        return Ok(None);
    }
    let text = directory(&["-read", &format!("{kind}/{ACCOUNT}"), "GeneratedUID"])?;
    Ok(Some(text.trim_start_matches("GeneratedUID:").trim().into()))
}

fn job() -> PathBuf {
    Path::new("/Library/LaunchDaemons").join(format!("{LABEL}.plist"))
}

/// Where an account can leave files outside its home, and where macOS keeps some for it: the
/// temporary directories, the state of the certificate services.
fn common() -> [PathBuf; 3] {
    let shared = Path::new("/Users").join("Shared");
    ["/private".into(), "/Library/Caches".into(), shared]
}

/// The files of an account in the common places. Some places are closed even to root.
fn files(number: u32, action: &str) -> Result<String> {
    let mut find = Command::new("/usr/bin/find");
    find.arg("-x")
        .args(common())
        .args(["-uid", &number.to_string(), action]);
    let answer = find.output().during("find")?;
    Ok(String::from_utf8_lossy(&answer.stdout).into())
}

fn root() -> Result<()> {
    match rustix::process::getuid().is_root() && cfg!(target_os = "macos") {
        true => Ok(()),
        false => Err("this part needs an administrator of macOS".into()),
    }
}

pub fn install_as_root(client: &str) -> Result<u8> {
    root()?;
    let owner = std::env::var("SUDO_UID")
        .ok()
        .and_then(|text| text.parse().ok());
    let owner: u32 = owner
        .filter(|owner| *owner != 0)
        .ok_or("sudo does not say who you are")?;
    let (users, groups) = (
        numbers(USERS, "UniqueID")?,
        numbers(GROUPS, "PrimaryGroupID")?,
    );
    let known = users.iter().chain(&groups).any(|(name, _)| name == ACCOUNT);
    if known || job().exists() || Path::new(BASE).symlink_metadata().is_ok() {
        return Err(format!(
            "{ACCOUNT} or {BASE} exists already. Remove it first"
        ));
    }
    let mut free = None;
    for number in 700..800 {
        let used = users
            .iter()
            .chain(&groups)
            .any(|(_, other)| *other == number);
        if !used && files(number, "-print")?.is_empty() {
            free = Some(number);
            break;
        }
    }
    let identifier = || Ok::<_, String>(system("/usr/bin/uuidgen", &[])?.trim().to_string());
    let installation = Installation {
        owner,
        agent: free.ok_or("no free account number between 700 and 799")?,
        user_id: identifier()?,
        group_id: identifier()?,
    };
    // The record comes first, so that removal can undo every later step.
    make("", 0, 0, 0o755)?;
    write(
        &Installation::record(),
        installation.text().as_bytes(),
        0o644,
    )?;
    if let Err(reason) = build(&installation, client) {
        let undone = remove_as_root().map_or_else(|error| error, |_| "Everything is undone".into());
        return Err(format!("{reason}\n{undone}"));
    }
    Ok(0)
}

fn build(installation: &Installation, client: &str) -> Result<()> {
    let agent = installation.agent.to_string();
    let home = format!("{BASE}/home");
    let group = [
        ("GeneratedUID", installation.group_id.as_str()),
        ("PrimaryGroupID", &agent),
        ("Password", "*"),
    ];
    let user = [
        ("GeneratedUID", installation.user_id.as_str()),
        ("Password", "*"),
        ("UniqueID", &agent),
        ("PrimaryGroupID", &agent),
        ("NFSHomeDirectory", &home),
        ("RealName", "Pepper Vault agent"),
        ("IsHidden", "1"),
        ("UserShell", "/bin/zsh"),
    ];
    for (key, value) in group {
        directory(&["-create", &format!("{GROUPS}/{ACCOUNT}"), key, value])?;
    }
    for (key, value) in user {
        directory(&["-create", &format!("{USERS}/{ACCOUNT}"), key, value])?;
    }
    // The directory service answers with a delay.
    let mut groups = Err(String::new());
    for _ in 0..50 {
        groups = system("/usr/bin/id", &["-Gn", ACCOUNT]);
        if groups.is_ok() {
            break;
        }
        thread::sleep(Duration::from_millis(200));
    }
    for group in groups?.split_whitespace() {
        // The first opens the homes of the people, the others are administrators.
        if ["staff", "admin", "wheel", "_developer"].contains(&group) {
            return Err(format!("macOS put the agent into the group {group}"));
        }
    }

    make("bin", 0, 0, 0o755)?;
    let own = std::env::current_exe().during("this program")?;
    for (from, name) in [
        (own.as_path(), "pepper-vault-launcher"),
        (Path::new(client), "pepper-vault"),
    ] {
        // Only the content: a mark of the download would keep launchd from starting it.
        let program = fs::read(from).during(name)?;
        write(&Path::new(BASE).join("bin").join(name), &program, 0o755)?;
    }
    make("home", installation.agent, installation.agent, 0o700)?;
    make("home/tmp", installation.agent, installation.agent, 0o700)?;
    make("work", installation.agent, installation.agent, 0o700)?;
    make("channel", installation.owner, installation.agent, 0o710)?;
    let owner = system("/usr/bin/id", &["-un", &installation.owner.to_string()])?;
    let right = format!(
        "user:{} allow read,execute,readattr,readextattr,readsecurity,file_inherit,\
         directory_inherit",
        owner.trim()
    );
    system("/bin/chmod", &["+a", &right, &format!("{BASE}/work")])?;

    write(&job(), definition(installation).as_bytes(), 0o644)?;
    system(
        "/bin/launchctl",
        &["bootstrap", "system", &job().to_string_lossy()],
    )?;
    Ok(())
}

/// launchd listens for the owner alone. For each connection it starts one process under the
/// account of the agent, in an audit session of its own, as it does for SSH.
fn definition(installation: &Installation) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>Label</key><string>{LABEL}</string>
	<key>UserName</key><string>{ACCOUNT}</string>
	<key>GroupName</key><string>{ACCOUNT}</string>
	<key>SessionCreate</key><true/>
	<key>ProcessType</key><string>Interactive</string>
	<key>ProgramArguments</key>
	<array><string>{BASE}/bin/pepper-vault-launcher</string><string>inside</string></array>
	<key>inetdCompatibility</key><dict><key>Wait</key><false/></dict>
	<key>Sockets</key>
	<dict><key>Listeners</key>
		<dict>
			<key>SockPathName</key><string>{BASE}/start.sock</string>
			<key>SockPathMode</key><integer>{mode}</integer>
			<key>SockPathOwner</key><integer>{owner}</integer>
		</dict>
	</dict>
</dict>
</plist>
"#,
        mode = 0o600,
        owner = installation.owner
    )
}

/// Make one directory of the installation. It must not exist.
fn make(name: &str, owner: u32, group: u32, mode: u32) -> Result<()> {
    let path = Path::new(BASE).join(name);
    let what = path.to_string_lossy();
    DirBuilder::new().mode(0o700).create(&path).during(&what)?;
    chown(&path, Some(owner), Some(group)).during(&what)?;
    fs::set_permissions(&path, Permissions::from_mode(mode)).during(&what)
}

fn write(path: &Path, content: &[u8], mode: u32) -> Result<()> {
    let what = path.to_string_lossy();
    let mut options = fs::OpenOptions::new();
    let mut file = options
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .during(&what)?;
    file.write_all(content).during(&what)?;
    file.set_permissions(Permissions::from_mode(mode))
        .during(&what)
}

/// Remove what the record names and nothing else.
pub fn remove_as_root() -> Result<u8> {
    root()?;
    let installation = Installation::load().during("no installation to remove")?;
    let agent = installation.agent;
    let user = record(USERS, "UniqueID")?;
    let group = record(GROUPS, "PrimaryGroupID")?;
    let strange = |found: &Option<String>, own: &String| found.as_ref().is_some_and(|id| id != own);
    if strange(&user, &installation.user_id) || strange(&group, &installation.group_id) {
        return Err(format!(
            "{ACCOUNT} is not the account that this installation made. Nothing was removed"
        ));
    }

    if job().exists() {
        let name = format!("system/{LABEL}");
        // It may not be loaded. What counts is that launchd does not have it afterwards.
        let _ = system("/bin/launchctl", &["bootout", &name]);
        let mut loaded = true;
        for _ in 0..50 {
            loaded = system("/bin/launchctl", &["print", &name]).is_ok();
            if !loaded {
                break;
            }
            thread::sleep(Duration::from_millis(200));
        }
        if loaded {
            return Err(format!("launchd still has {LABEL}. Try again"));
        }
        fs::remove_file(job()).during("the system job")?;
    }
    let mut left = String::new();
    if user.is_some() {
        // The table of cron belongs to root. There may be none.
        let _ = system("/usr/bin/crontab", &["-u", ACCOUNT, "-r"]);
        let table = Path::new("/usr/lib/cron/tabs").join(ACCOUNT);
        if table.symlink_metadata().is_ok() {
            return Err(format!("{} does not go away. Try again", table.display()));
        }
        end_processes(agent)?;
        files(agent, "-delete")?;
        left = files(agent, "-print")?;
        directory(&["-delete", &format!("{USERS}/{ACCOUNT}")])?;
    }
    if group.is_some() {
        directory(&["-delete", &format!("{GROUPS}/{ACCOUNT}")])?;
    }
    fs::remove_dir_all(BASE).during(BASE)?;
    if !left.is_empty() {
        return Err(format!(
            "Removed, but macOS does not let go of these files:\n{left}"
        ));
    }
    Ok(0)
}

fn end_processes(agent: u32) -> Result<()> {
    let number = agent.to_string();
    // What macOS itself runs for the account.
    let _ = system("/bin/launchctl", &["bootout", &format!("user/{agent}")]);
    let mut quiet = 0;
    for _ in 0..100 {
        // Ends with an error if there was nothing to end, by either number of a process.
        let real = system("/usr/bin/pkill", &["-KILL", "-U", &number]).is_ok();
        let effective = system("/usr/bin/pkill", &["-KILL", "-u", &number]).is_ok();
        quiet = if real || effective { 0 } else { quiet + 1 };
        if quiet == 3 {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(100));
    }
    Err("processes of the agent do not end".into())
}
