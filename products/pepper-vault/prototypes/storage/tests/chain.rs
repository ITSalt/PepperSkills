//! The save chain as the owner would run it: the built command, the real
//! guard and the pinned references. On every system. Outside Linux the Python
//! readers take their primitives from the probe, see compat/primitives.py.
//!
//! Invented data only. src/bin/pepper-vault-chain/tests.rs holds the blocks,
//! the conflicts and the kills with a stand-in guard.
use std::cell::RefCell;
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

const WRITABLE: [&str; 7] = [
    "v40",
    "v41",
    "keepassxc",
    "no-bin",
    "empty",
    "empty-values",
    "keyfile",
];
/// A value with letters outside ASCII and with line ends of both kinds.
const VALUE: &str = "marker-значение-値\r\nвторая строка\nthird";

/// The path that the build saw, unless the environment names another: the kit
/// of the device run is built in one folder and unpacked into a new one.
fn placed(name: &str, built: &str) -> PathBuf {
    std::env::var_os(name).map_or_else(|| built.into(), PathBuf::from)
}

fn manifest() -> PathBuf {
    placed("PV_STORAGE_DIR", env!("CARGO_MANIFEST_DIR"))
}

fn chain() -> PathBuf {
    placed("PV_CHAIN", env!("CARGO_BIN_EXE_pepper-vault-chain"))
}

fn probe() -> PathBuf {
    placed("PV_PROBE", env!("CARGO_BIN_EXE_pepper-vault-storage"))
}

fn python() -> std::ffi::OsString {
    std::env::var_os("PYTHON")
        .unwrap_or_else(|| if cfg!(windows) { "python" } else { "python3" }.into())
}

/// One database in a directory of its own, with its state next to it.
struct Vault {
    root: PathBuf,
    name: String,
    password: String,
    keyfile: bool,
    /// Everything the command printed, except the values that read returns.
    log: RefCell<Vec<u8>>,
}

impl Vault {
    fn new(case: &str) -> Self {
        let source = match case {
            "keepassxc" | "empty-values" => manifest().join("compat").join(format!("{case}.kdbx")),
            _ => manifest()
                .join("compat")
                .join("references")
                .join(format!("{case}.kdbx")),
        };
        Self::with(case, &fs::read(source).unwrap())
    }

    fn with(case: &str, bytes: &[u8]) -> Self {
        let mut id = [0; 8];
        getrandom::fill(&mut id).unwrap();
        let root =
            std::env::temp_dir().join(format!("pv-chain-{case}-{:016x}", u64::from_le_bytes(id)));
        for directory in ["work/sync", "temp", "logs", "input"] {
            fs::create_dir_all(root.join(directory)).unwrap();
        }
        let vault = Self {
            root,
            name: format!("{case}.kdbx"),
            password: format!("synthetic-marker-passphrase-{case}"),
            keyfile: case == "keyfile",
            log: RefCell::default(),
        };
        fs::write(vault.file(), bytes).unwrap();
        vault
    }

    fn file(&self) -> PathBuf {
        self.root.join("work").join("sync").join(&self.name)
    }

    fn state(&self) -> PathBuf {
        self.root.join("work").join("state")
    }

    /// Run the command. The password is the first line of its input.
    fn run_as(&self, password: &str, command: &str, arguments: &[&str], rest: &[u8]) -> Output {
        let mut run = Command::new(chain());
        run.arg(command)
            .arg("--state")
            .arg(self.state())
            .arg("--file")
            .arg(self.file());
        if self.keyfile {
            run.arg("--key-file").arg(
                manifest()
                    .join("compat")
                    .join("references")
                    .join("marker.keyx"),
            );
        }
        let temp = self.root.join("temp");
        let mut child = run
            .args(arguments)
            .env(
                "PEPPER_VAULT_GUARD",
                manifest().join("compat").join("guard.py"),
            )
            .env("KDBX_PROBE", probe())
            .env("TMPDIR", &temp)
            .env("TEMP", &temp)
            .env("TMP", &temp)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = child.stdin.take().unwrap();
        // A command that needs no input may be gone already.
        let _ = input.write_all(&[password.as_bytes(), b"\n", rest].concat());
        drop(input);
        let output = child.wait_with_output().unwrap();
        let mut log = self.log.borrow_mut();
        if command != "read" {
            log.extend(&output.stdout);
        }
        log.extend(&output.stderr);
        output
    }

    fn run(&self, command: &str, arguments: &[&str], rest: &[u8]) -> Output {
        self.run_as(&self.password, command, arguments, rest)
    }

    /// The lines of a command that must succeed.
    fn ok(&self, command: &str, arguments: &[&str], rest: &[u8]) -> Vec<String> {
        let output = self.run(command, arguments, rest);
        let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
        assert!(
            output.status.success(),
            "{command}: {}",
            text(&output.stderr)
        );
        assert_eq!(text(&output.stderr), "", "{command}");
        text(&output.stdout).lines().map(str::to_owned).collect()
    }

    /// The error lines of a command that must fail without output.
    fn refused(&self, command: &str, arguments: &[&str], rest: &[u8]) -> Vec<String> {
        let output = self.run(command, arguments, rest);
        assert_eq!(output.status.code(), Some(1), "{command}");
        assert_eq!(output.stdout, b"", "{command}");
        String::from_utf8(output.stderr)
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn read(&self, entry: &str, field: &str) -> String {
        let output = self.run("read", &["--entry", entry, "--field", field], b"");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    }

    fn status(&self) -> Vec<String> {
        let output = self.run("status", &[], b"");
        String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    /// Revision and fingerprint of a usable state.
    fn accepted(&self) -> (String, String) {
        let lines = self.status();
        assert_eq!(lines[0], "state ready", "{lines:?}");
        let word = |line: &str| line.split_once(' ').unwrap().1.to_owned();
        assert_eq!(word(&lines[2]), word(&lines[3]), "{lines:?}");
        (word(&lines[1]), word(&lines[2]))
    }

    /// The setup: revision 1 and no file but the database next to it.
    fn adopt(&self) -> String {
        let lines = self.ok("init", &[], b"");
        assert_eq!(lines[0], "revision 1");
        let (revision, accepted) = self.accepted();
        assert_eq!(revision, "1");
        accepted
    }

    fn listing(&self) -> Listing {
        Listing(self.ok("show", &[], b""))
    }

    fn assert_no_leftovers(&self) {
        let names: Vec<_> = fs::read_dir(self.file().parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(names, std::slice::from_ref(&self.name));
        assert_eq!(fs::read_dir(self.root.join("temp")).unwrap().count(), 0);
    }
}

impl Drop for Vault {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// What show prints: identities and names, never a value.
struct Listing(Vec<String>);

impl Listing {
    fn of(&self, kind: &str) -> Vec<Vec<&str>> {
        self.0
            .iter()
            .filter_map(|line| line.strip_prefix(kind)?.strip_prefix(' '))
            .map(|rest| rest.splitn(3, ' ').collect())
            .collect()
    }

    /// (identity, group) of every live entry.
    fn entries(&self) -> Vec<(String, String)> {
        self.of("entry")
            .iter()
            .map(|words| (words[0].to_owned(), words[1].to_owned()))
            .collect()
    }

    /// Names of fields or attachments of one entry, still quoted as JSON.
    fn names(&self, kind: &str, entry: &str) -> Vec<String> {
        self.of(kind)
            .iter()
            .filter(|words| words[0] == entry)
            .map(|words| words.last().unwrap().to_string())
            .collect()
    }

    fn protected(&self, entry: &str, field: &str) -> bool {
        self.0
            .contains(&format!("field {entry} protected {field:?}"))
    }
}

/// The lines must be the differences of one edit of this entry and nothing
/// else: the paths in `own`, one more old state in the history and the two
/// times that every edit sets. A time is missing when it did not change.
fn assert_place(lines: &[String], entry: &str, own: &[(&str, &str)]) {
    let label = format!("/Entry[{}]", entry.replace('~', "~0").replace('/', "~1"));
    let mut found = Vec::new();
    let mut history = 0;
    for line in lines {
        let words: Vec<_> = line.splitn(4, ' ').collect();
        assert_eq!(words[0], "difference", "{line}");
        let path = words[3].trim_matches('"');
        let (group, rest) = path
            .split_once(&label)
            .unwrap_or_else(|| panic!("outside the entry: {line}"));
        assert!(!group.contains("/Entry["), "{line}");
        match rest {
            "/Times/LastAccessTime/text" | "/Times/LastModificationTime/text" => {
                assert_eq!(words[1], "changed")
            }
            rest if rest.starts_with("/History/Entry[") && rest.ends_with(']') => {
                assert_eq!(words[1], "added", "{line}");
                history += 1;
            }
            rest => found.push((words[1], rest)),
        }
    }
    assert_eq!(history, 1, "{lines:?}");
    found.sort_unstable();
    let mut own = own.to_vec();
    own.sort_unstable();
    assert_eq!(found, own, "{lines:?}");
}

/// The paths of a comparison. Before them stand the whole fingerprints of
/// both versions and the versions that were kept to be shown.
fn paths(lines: &[String]) -> &[String] {
    assert!(
        lines[0].starts_with("first ") && lines[1].starts_with("second "),
        "{lines:?}"
    );
    let kept = lines[2..]
        .iter()
        .take_while(|line| line.starts_with("shown "))
        .count();
    &lines[2 + kept..]
}

fn word(line: &str) -> String {
    line.split_once(' ').unwrap().1.to_owned()
}

fn differences(lines: &[String]) -> &[String] {
    assert!(
        lines[0].starts_with("revision ") && lines[1].starts_with("accepted "),
        "{lines:?}"
    );
    &lines[2..]
}

#[test]
fn a_full_cycle_on_every_writable_reference_changes_only_the_edit() {
    for case in WRITABLE {
        let vault = Vault::new(case);
        let source = fs::read(vault.file()).unwrap();
        let first = vault.adopt();
        assert_eq!(fs::read(vault.file()).unwrap(), source, "{case}");

        // Open and show: nothing is written and no value appears.
        let listing = vault.listing();
        let (entry, _) = listing.entries()[0].clone();
        assert!(
            listing
                .names("field", &entry)
                .contains(&"\"Title\"".to_owned()),
            "{case}"
        );
        assert!(
            !listing.0.iter().any(|line| line.starts_with("read-only")),
            "{case}"
        );
        assert_eq!(fs::read(vault.file()).unwrap(), source, "{case}");

        // Change a field and save.
        let arguments = ["--entry", entry.as_str(), "--field", "Title"];
        let saved = vault.ok("set", &arguments, VALUE.as_bytes());
        assert_eq!(saved[0], "revision 2", "{case}");
        let own = [("changed", "/String[Title]/Value/text")];
        assert_place(differences(&saved), &entry, &own);

        // Verify: the value, the registry, the copies and the directory.
        assert_eq!(vault.read(&entry, "Title"), VALUE, "{case}");
        let (revision, second) = vault.accepted();
        assert_eq!(revision, "2");
        assert_eq!(
            vault.ok("verify", &[], b""),
            [format!("verified 2 {second}"), "copies 2".into()]
        );
        vault.assert_no_leftovers();

        // Compare the two versions. From the first save on, the file of
        // another program is rewritten by ours, and still only the edit shows.
        let compared = vault.ok("compare", &[&first[..12], "live"], b"");
        assert_eq!(
            compared[..2],
            [format!("first {first}"), format!("second {second}")]
        );
        assert_place(paths(&compared), &entry, &own);
        assert_eq!(
            vault.ok("compare", &["accepted", "live"], b""),
            [format!("first {second}"), format!("second {second}")]
        );

        // A second cycle on the file that the first one wrote.
        let attachment = vault.root.join("input").join("marker.bin");
        fs::write(&attachment, VALUE.repeat(40)).unwrap();
        let arguments = [
            "--entry",
            entry.as_str(),
            "--name",
            "marker cycle.bin",
            "--from",
        ];
        let saved = vault.ok(
            "attach",
            &[&arguments[..], &[attachment.to_str().unwrap()]].concat(),
            b"",
        );
        assert_eq!(saved[0], "revision 3", "{case}");
        let own = [("added", "/Binary[marker cycle.bin]")];
        assert_place(differences(&saved), &entry, &own);
        assert_place(
            paths(&vault.ok("compare", &[&second[..12], "live"], b"")),
            &entry,
            &own,
        );
        assert_eq!(vault.read(&entry, "Title"), VALUE, "{case}");
        assert_eq!(vault.ok("verify", &[], b"")[1], "copies 3", "{case}");
        vault.assert_no_leftovers();
    }
}

#[test]
fn every_kind_of_edit_through_the_command() {
    let vault = Vault::new("v41");
    vault.adopt();
    let before = vault.listing();
    let (entry, group) = before.entries()[0].clone();
    let at = ["--entry", entry.as_str()];
    let with = |more: &[&'static str]| [&at[..], more].concat();

    // A field: add it protected, change it, delete it.
    let saved = vault.ok(
        "set",
        &with(&["--field", "Marker", "--protect"]),
        VALUE.as_bytes(),
    );
    assert_place(
        differences(&saved),
        &entry,
        &[("added", "/String[Marker]"), ("changed", "/field-order")],
    );
    assert!(vault.listing().protected(&entry, "Marker"));
    assert_eq!(vault.read(&entry, "Marker"), VALUE);
    let saved = vault.ok(
        "set",
        &with(&["--field", "Marker", "--protect"]),
        b"marker-changed",
    );
    assert_place(
        differences(&saved),
        &entry,
        &[("changed", "/String[Marker]/Value/text")],
    );
    assert_eq!(vault.read(&entry, "Marker"), "marker-changed");
    let saved = vault.ok("remove-field", &with(&["--field", "Marker"]), b"");
    assert_place(
        differences(&saved),
        &entry,
        &[("removed", "/String[Marker]"), ("changed", "/field-order")],
    );
    assert_eq!(
        vault.listing().names("field", &entry),
        before.names("field", &entry)
    );
    assert_eq!(
        vault.refused("read", &with(&["--field", "Marker"]), b""),
        ["refused field"]
    );

    // An attachment: add it, change it, delete it.
    let content = vault.root.join("input").join("marker.bin");
    let path = content.to_str().unwrap().to_owned();
    let attach = [&at[..], &["--name", "marker.bin", "--from", path.as_str()]].concat();
    fs::write(&content, VALUE).unwrap();
    let saved = vault.ok("attach", &attach, b"");
    assert_place(
        differences(&saved),
        &entry,
        &[("added", "/Binary[marker.bin]")],
    );
    assert!(
        vault
            .listing()
            .names("attachment", &entry)
            .contains(&"\"marker.bin\"".to_owned())
    );
    fs::write(&content, b"marker-changed").unwrap();
    let saved = vault.ok("attach", &attach, b"");
    assert_place(
        differences(&saved),
        &entry,
        &[("changed", "/Binary[marker.bin]/Value/content/sha256")],
    );
    let saved = vault.ok("detach", &with(&["--name", "marker.bin"]), b"");
    assert_place(
        differences(&saved),
        &entry,
        &[("removed", "/Binary[marker.bin]")],
    );
    assert_eq!(
        vault.listing().names("attachment", &entry),
        before.names("attachment", &entry)
    );

    // An entry: add it, read it, delete it into the recycle bin and for good.
    let fields =
        "marker-заголовок\nmarker-user\r\nmarker-password\n\nmarker-notes\r\nвторая строка\n";
    let saved = vault.ok("add-entry", &["--group", group.as_str()], fields.as_bytes());
    let added = differences(&saved);
    assert!(
        added.len() == 1 && added[0].starts_with("difference added uuid "),
        "{added:?}"
    );
    let after = vault.listing();
    let new: Vec<_> = after
        .entries()
        .into_iter()
        .filter(|entry| !before.entries().contains(entry))
        .collect();
    assert_eq!(new.len(), 1);
    let (new, parent) = new[0].clone();
    assert_eq!(parent, group);
    assert!(after.protected(&new, "Password") && !after.protected(&new, "Title"));
    for (field, value) in [
        ("Title", "marker-заголовок"),
        ("UserName", "marker-user"),
        ("Password", "marker-password"),
        ("URL", ""),
        ("Notes", "marker-notes\r\nвторая строка\n"),
    ] {
        assert_eq!(vault.read(&new, field), value);
    }
    let bin = before.entries()[1].1.clone();
    assert_ne!(bin, group);
    vault.ok("remove-entry", &["--entry", new.as_str()], b"");
    assert!(vault.listing().entries().contains(&(new.clone(), bin)));
    vault.ok("remove-entry", &["--entry", new.as_str()], b"");
    assert_eq!(vault.listing().entries(), before.entries());
    assert_eq!(
        vault.refused("remove-entry", &["--entry", new.as_str()], b""),
        ["refused entry"]
    );

    let (revision, accepted) = vault.accepted();
    assert_eq!(revision, "10");
    assert_eq!(
        vault.ok("verify", &[], b""),
        [format!("verified 10 {accepted}"), "copies 10".into()]
    );
    vault.assert_no_leftovers();
}

#[test]
fn a_reference_that_cannot_be_saved_whole_is_shown_and_never_written() {
    for (case, reason) in [("rich", "xml-extension"), ("public", "public")] {
        let vault = Vault::new(case);
        let source = fs::read(vault.file()).unwrap();
        vault.adopt();
        let listing = vault.listing();
        assert!(listing.0.contains(&format!("read-only {reason}")), "{case}");
        let (entry, group) = listing.entries()[0].clone();
        assert_eq!(vault.read(&entry, "Title"), "marker-title", "{case}");
        let at = ["--entry", entry.as_str(), "--field", "Title"];
        assert_eq!(
            vault.refused("set", &at, b"marker"),
            [format!("refused {reason}")],
            "{case}"
        );
        assert_eq!(
            vault.refused("remove-entry", &at[..2], b""),
            [format!("refused {reason}")],
            "{case}"
        );
        assert_eq!(
            vault.refused("add-entry", &["--group", group.as_str()], b"marker"),
            [format!("refused {reason}")]
        );
        assert_eq!(fs::read(vault.file()).unwrap(), source, "{case}");
        assert_eq!(vault.accepted().0, "1", "{case}");
        assert_eq!(vault.ok("verify", &[], b"")[1], "copies 1", "{case}");
        vault.assert_no_leftovers();
    }
}

#[test]
fn a_wrong_password_sets_nothing_up_and_opens_nothing() {
    let vault = Vault::new("keyfile");
    let refused = |command: &str| {
        let output = vault.run_as("synthetic-marker-other", command, &[], b"");
        assert_eq!(output.status.code(), Some(1), "{command}");
        assert_eq!(output.stdout, b"", "{command}");
        String::from_utf8(output.stderr).unwrap()
    };
    assert_eq!(refused("init"), "refused authentication\n");
    assert!(!vault.state().exists());
    vault.adopt();
    for command in ["show", "verify"] {
        assert_eq!(refused(command), "refused authentication\n");
    }
    // The key file is the second half of the key.
    let without = Vault {
        root: vault.root.clone(),
        name: vault.name.clone(),
        password: vault.password.clone(),
        keyfile: false,
        log: RefCell::default(),
    };
    assert_eq!(
        without.refused("show", &[], b""),
        ["refused authentication"]
    );
    std::mem::forget(without);
    assert_eq!(vault.accepted().0, "1");
}

#[test]
fn an_entry_removed_there_and_changed_here_waits_for_the_owner() {
    // Two devices start from the same file.
    let source = fs::read(
        manifest()
            .join("compat")
            .join("references")
            .join("v41.kdbx"),
    )
    .unwrap();
    let (here, there) = (Vault::with("v41", &source), Vault::with("v41", &source));
    here.adopt();
    there.adopt();
    let (entry, group) = here.listing().entries()[0].clone();
    let at = ["--entry", entry.as_str()];
    there.ok("remove-entry", &at, b"");
    here.ok(
        "set",
        &[&at[..], &["--field", "UserName"]].concat(),
        b"marker-changed-here",
    );
    let (ours, theirs) = (
        fs::read(here.file()).unwrap(),
        fs::read(there.file()).unwrap(),
    );
    let accepted = here.accepted().1;

    // Their file arrives over ours, as a synchronization client delivers it.
    fs::write(here.file(), &theirs).unwrap();
    let blocked = ["blocked external-change".to_owned()];
    assert_eq!(here.status()[0], "state blocked");
    for (command, arguments) in [
        ("show", &[][..]),
        ("verify", &[][..]),
        ("remove-entry", &at[..]),
    ] {
        assert_eq!(here.refused(command, arguments, b""), blocked, "{command}");
    }
    assert_eq!(
        here.refused("read", &[&at[..], &["--field", "UserName"]].concat(), b""),
        blocked
    );
    // Nothing was merged and nothing was chosen: theirs lies in place, ours is kept.
    assert_eq!(fs::read(here.file()).unwrap(), theirs);
    assert_eq!(
        fs::read(here.state().join("store").join(format!("{accepted}.kdbx"))).unwrap(),
        ours
    );

    // The owner sees the entry gone from its group on one side and its field
    // changed on the other, by identity and field.
    let compared = here.ok("compare", &["accepted", "live"], b"");
    // The comparison names both versions and has kept the foreign one.
    let arrived = word(&compared[1]);
    assert_eq!(
        compared[..3],
        [
            format!("first {accepted}"),
            format!("second {arrived}"),
            format!("shown {arrived} readable")
        ]
    );
    assert_eq!(
        fs::read(here.state().join("shown").join(format!("{arrived}.kdbx"))).unwrap(),
        theirs
    );
    let compared = paths(&compared).to_vec();
    let label = format!(
        "/Group[{}]/Entry[{}]",
        group.replace('/', "~1"),
        entry.replace('/', "~1")
    );
    assert!(
        compared
            .iter()
            .any(|line| line.starts_with("difference removed uuid ")
                && line.ends_with(&format!("{label}\""))),
        "{compared:?}"
    );
    assert!(
        compared
            .iter()
            .any(|line| line.starts_with("difference added ")
                && line.contains("/Group[")
                && !line.contains(&label)),
        "{compared:?}"
    );

    // A decision under a wrong password is none.
    let back = [
        "--accept",
        accepted.as_str(),
        "--replacing",
        arrived.as_str(),
    ];
    let output = here.run_as("synthetic-marker-other", "reconcile", &back, b"");
    assert_eq!(
        String::from_utf8(output.stderr).unwrap(),
        "refused authentication\n"
    );
    assert_eq!(here.status()[0], "state blocked");

    // The owner keeps the change. The other version stays as a copy.
    assert_eq!(
        here.ok("reconcile", &back, b""),
        [
            "revision 2".to_owned(),
            format!("accepted {accepted}"),
            format!("copy {arrived}")
        ]
    );
    assert_eq!(fs::read(here.file()).unwrap(), ours);
    assert_eq!(here.read(&entry, "UserName"), "marker-changed-here");
    // The store holds what was put aside, and nothing waits any more.
    assert_eq!(here.ok("verify", &[], b"")[1], "copies 3");
    assert_eq!(
        fs::read(here.state().join("store").join(format!("{arrived}.kdbx"))).unwrap(),
        theirs
    );
    assert_eq!(fs::read_dir(here.state().join("shown")).unwrap().count(), 0);

    // The same file as a conflict copy next to ours: blocked, compared, untouched.
    let name = "v41 (conflicted copy).kdbx";
    let copy = here.file().with_file_name(name);
    fs::write(&copy, &theirs).unwrap();
    assert_eq!(
        here.refused("show", &[], b""),
        [format!("blocked conflict-copy {name:?}")]
    );
    assert_eq!(
        here.refused("reconcile", &["--accept", &accepted], b""),
        [format!("blocked conflict-copy {name:?}")]
    );
    let other = format!("@{}", copy.display());
    let again = here.ok("compare", &["live", &other], b"");
    assert_eq!(
        again[..2],
        [format!("first {accepted}"), format!("second {arrived}")]
    );
    assert_eq!(paths(&again), compared);
    assert_eq!(
        (fs::read(&copy).unwrap(), fs::read(here.file()).unwrap()),
        (theirs, ours)
    );
    fs::remove_file(copy).unwrap();
    assert_eq!(here.accepted(), ("2".to_owned(), accepted));
    here.assert_no_leftovers();
}

/// The decision that the review found: the owner compares one foreign
/// version, a second delivery replaces it, and the decision arrives.
#[test]
fn a_decision_is_for_the_version_that_was_compared_and_for_no_other() {
    let reference = |name: &str| {
        fs::read(
            manifest()
                .join("compat")
                .join("references")
                .join(format!("{name}.kdbx")),
        )
        .unwrap()
    };
    let (here, there) = (
        Vault::with("v41", &reference("v41")),
        Vault::with("v41", &reference("v41")),
    );
    let first = here.adopt();
    there.adopt();
    let (entry, _) = here.listing().entries()[0].clone();
    let title = ["--entry", entry.as_str(), "--field", "Title"];
    there.ok("set", &title, b"marker-changed-there");
    let theirs = fs::read(there.file()).unwrap();

    // The first delivery. The owner compares it: both versions are named by
    // their whole fingerprints and the foreign one is kept.
    fs::write(here.file(), &theirs).unwrap();
    let compared = here.ok("compare", &["accepted", "live"], b"");
    let seen = word(&compared[1]);
    assert_eq!(
        compared[..3],
        [
            format!("first {first}"),
            format!("second {seen}"),
            format!("shown {seen} readable")
        ]
    );
    assert!(!paths(&compared).is_empty());
    let waiting = |id: &str| here.state().join("shown").join(format!("{id}.kdbx"));
    assert_eq!(fs::read(waiting(&seen)).unwrap(), theirs);

    // The second delivery: another database under another password.
    let second = reference("v40");
    fs::write(here.file(), &second).unwrap();
    let unseen = word(&here.status()[3]);
    assert_ne!(unseen, seen);
    let untouched = || {
        let lines = here.status();
        assert_eq!(
            lines[..5],
            [
                "state blocked".to_owned(),
                "revision 1".to_owned(),
                format!("accepted {first}"),
                format!("file {unseen}"),
                "blocked external-change".to_owned(),
            ]
        );
        assert_eq!(fs::read(here.file()).unwrap(), second);
    };

    // A word is no decision: it would mean whatever the file holds now.
    for choice in ["live", "accepted", &seen[..16]] {
        let output = here.run("reconcile", &["--accept", choice], b"");
        assert_eq!(output.status.code(), Some(2), "{choice}");
        assert!(
            String::from_utf8_lossy(&output.stderr)
                .starts_with("failed usage: a decision names a whole fingerprint"),
            "{choice}"
        );
        untouched();
    }
    // The decision for the compared version does not count for this file.
    let refused = here.refused("reconcile", &["--accept", &seen], b"");
    assert_eq!(
        refused[..3],
        [
            "refused file-changed".to_owned(),
            format!("expected {seen}"),
            format!("file {unseen}")
        ]
    );
    assert!(refused[3].starts_with("nothing-accepted: "), "{refused:?}");
    assert!(
        refused[4].starts_with("next: run status and compare again"),
        "{refused:?}"
    );
    untouched();

    // Compared again: the guard cannot read the second delivery with this
    // password. It is kept as bytes and named so, and it cannot be accepted.
    let refused = here.refused("compare", &["accepted", "live"], b"");
    assert_eq!(
        refused,
        [
            "refused authentication".to_owned(),
            format!("first {first}"),
            format!("second {unseen}"),
            format!("shown {unseen} unreadable authentication")
        ]
    );
    assert_eq!(fs::read(waiting(&unseen)).unwrap(), second);
    assert_eq!(
        here.refused("reconcile", &["--accept", &unseen], b""),
        ["refused authentication"]
    );
    untouched();
    let lines = here.status();
    for line in [
        format!("shown {seen} readable"),
        format!("shown {unseen} unreadable authentication"),
    ] {
        assert!(lines.contains(&line), "{lines:?}");
    }

    // The compared version was kept, so the decision for it is still
    // possible. It names what it puts aside, and that is kept too.
    assert_eq!(
        here.ok(
            "reconcile",
            &["--accept", &seen, "--replacing", &unseen],
            b""
        ),
        [
            "revision 2".to_owned(),
            format!("accepted {seen}"),
            format!("copy {unseen}")
        ]
    );
    assert_eq!(fs::read(here.file()).unwrap(), theirs);
    assert_eq!(here.read(&entry, "Title"), "marker-changed-there");
    let kept = |id: &str| here.state().join("store").join(format!("{id}.kdbx"));
    assert_eq!(fs::read(kept(&unseen)).unwrap(), second);
    assert_eq!(fs::read(kept(&first)).unwrap(), reference("v41"));
    assert_eq!(fs::read_dir(here.state().join("shown")).unwrap().count(), 0);
    assert_eq!(here.ok("verify", &[], b"")[1], "copies 3");

    // A version that waits is dropped only when the owner names it.
    let third = reference("no-bin");
    fs::write(here.file(), &third).unwrap();
    let refused = here.refused("compare", &["accepted", "live"], b"");
    let dropped = word(&refused[2]);
    assert!(waiting(&dropped).exists());
    for wrong in [seen.as_str(), "live"] {
        assert!(!here.run("forget", &[wrong], b"").status.success());
        assert!(waiting(&dropped).exists() && kept(&seen).exists());
    }
    let output = here.run("forget", &[&dropped], b"");
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        format!("forgotten {dropped}\n")
    );
    assert!(!waiting(&dropped).exists());
    here.ok(
        "reconcile",
        &["--accept", &seen, "--replacing", &dropped],
        b"",
    );
    assert_eq!(here.accepted(), ("2".to_owned(), seen));
    here.assert_no_leftovers();
}

/// Run products/pepper-vault/scripts/markers.py over what a session left.
fn scan(vault: &Vault, marker: &str, control: bool) -> bool {
    let manifest_path = vault.root.join("input").join("captures.json");
    let quoted = |name: &str| format!("{:?}", vault.root.join(name).to_str().unwrap());
    let captures = format!(
        "{{\"workspace\": {}, \"temp\": {}, \"logs\": {}}}",
        quoted("work"),
        quoted("temp"),
        quoted("logs")
    );
    fs::write(&manifest_path, captures).unwrap();
    let mut run = Command::new(python());
    run.arg("-B")
        .arg(manifest().join("../../scripts/markers.py"))
        .arg(&manifest_path);
    if control {
        run.arg("--control");
    }
    let output = run.env("VAULT_TEST_MARKER", marker).output().unwrap();
    if !output.status.success() && !control {
        // Names of places and encodings only. The scanner prints no content.
        eprintln!("{}", String::from_utf8_lossy(&output.stdout));
    }
    output.status.success()
}

#[test]
fn no_value_and_no_password_outside_the_database() {
    const MARKER: &str = "pv-marker-значение-7f3a91";
    let vault = Vault::new("v41");
    vault.adopt();
    let (entry, group) = vault.listing().entries()[0].clone();
    let at = ["--entry", entry.as_str()];
    let content = vault.root.join("input").join("marker.bin");
    fs::write(&content, format!("{MARKER} in an attachment")).unwrap();

    // Put the marker wherever a value goes, then use every other command.
    vault.ok(
        "set",
        &[&at[..], &["--field", "Password", "--protect"]].concat(),
        MARKER.as_bytes(),
    );
    vault.ok(
        "set",
        &[&at[..], &["--field", "Notes"]].concat(),
        format!("first\n{MARKER}\nlast").as_bytes(),
    );
    vault.ok(
        "attach",
        &[
            &at[..],
            &["--name", "plain.bin", "--from", content.to_str().unwrap()],
        ]
        .concat(),
        b"",
    );
    let fields = format!("{MARKER}\n{MARKER}\n{MARKER}\n{MARKER}\n{MARKER}");
    vault.ok("add-entry", &["--group", group.as_str()], fields.as_bytes());
    assert_eq!(vault.read(&entry, "Password"), MARKER);
    vault.listing();
    vault.ok("verify", &[], b"");
    vault.ok("compare", &[&vault.status()[5][5..17], "live"], b"");
    // Refusals and blocks print too.
    vault.refused(
        "set",
        &[&at[..], &["--field", "Title"]].concat(),
        format!("{MARKER}\0").as_bytes(),
    );
    vault.run_as(MARKER, "show", &[], b"");
    fs::write(vault.file().with_file_name("v41 2.kdbx"), b"synthetic").unwrap();
    vault.refused(
        "set",
        &[&at[..], &["--field", "Title"]].concat(),
        MARKER.as_bytes(),
    );
    fs::remove_file(vault.file().with_file_name("v41 2.kdbx")).unwrap();
    fs::write(vault.file(), b"synthetic").unwrap();
    vault.refused(
        "set",
        &[&at[..], &["--field", "Title"]].concat(),
        MARKER.as_bytes(),
    );
    // Shown while it cannot be read, a decision that does not count, then
    // the accepted version put back.
    let blocked = vault.status();
    let (accepted, file) = (word(&blocked[2]), word(&blocked[3]));
    vault.refused("compare", &["accepted", "live"], b"");
    vault.refused("reconcile", &["--accept", &accepted], b"");
    vault.ok(
        "reconcile",
        &["--accept", &accepted, "--replacing", &file],
        b"",
    );
    assert_eq!(vault.accepted().0, "5");
    // A foreign database with the marker in it waits for a decision in the
    // state directory when the scan runs.
    let there = Vault::new("v41");
    there.adopt();
    there.ok(
        "set",
        &[&at[..], &["--field", "Notes"]].concat(),
        MARKER.as_bytes(),
    );
    let theirs = format!("@{}", there.file().display());
    let shown = vault.ok("compare", &["live", &theirs], b"");
    assert!(shown[2].starts_with("shown ") && shown[2].ends_with(" readable"));
    assert_eq!(
        fs::read_dir(vault.state().join("shown")).unwrap().count(),
        2
    );
    fs::write(
        vault.root.join("logs").join("commands.log"),
        &*vault.log.borrow(),
    )
    .unwrap();
    assert!(vault.log.borrow().len() > 2000);

    // The scanner must be able to find the marker in each place first.
    let samples = "import os, sys; sys.path.insert(0, sys.argv[1]); import markers; \
                   sys.stdout.buffer.write(b'\\n'.join(markers.controls(os.environ['VAULT_TEST_MARKER']).values()))";
    let controls = Command::new(python())
        .args(["-B", "-c", samples])
        .arg(manifest().join("../../scripts"))
        .env("VAULT_TEST_MARKER", MARKER)
        .output()
        .unwrap();
    assert!(controls.status.success() && !controls.stdout.is_empty());
    let planted =
        ["work/state/control", "temp/control", "logs/control"].map(|name| vault.root.join(name));
    for path in &planted {
        fs::write(path, &controls.stdout).unwrap();
    }
    assert!(
        scan(&vault, MARKER, true),
        "the scanner misses a planted marker"
    );
    assert!(!scan(&vault, MARKER, false));
    for path in &planted {
        fs::remove_file(path).unwrap();
    }

    // The state with the registry and the copies, the directory of the file,
    // the temporary directory and everything that was printed. Nothing was
    // left in the temporary directory, and the scanner takes an empty
    // directory for one that it could not check.
    assert_eq!(fs::read_dir(vault.root.join("temp")).unwrap().count(), 0);
    fs::write(
        vault.root.join("temp").join("nothing-else-here"),
        b"synthetic",
    )
    .unwrap();
    assert!(scan(&vault, MARKER, false), "a value outside the database");
    assert!(
        scan(&vault, &vault.password, false),
        "the password outside the database"
    );
    // One printed value is enough to fail.
    fs::write(
        vault.root.join("logs").join("leak.log"),
        format!("value {MARKER}\n"),
    )
    .unwrap();
    assert!(!scan(&vault, MARKER, false));
}

/// Healthy references that are too large or too costly to pin. They are
/// outside the profile that the guard writes, so the cycle ends at the
/// refusal. Generated on Linux, where compat/corpus.py has its libraries.
#[test]
#[cfg(target_os = "linux")]
fn a_reference_outside_the_profile_is_shown_and_never_written() {
    let cases = [
        ("M", "profile"),
        ("I", "profile"),
        ("P", "profile"),
        // Not compressed, and padded in the header to the largest size.
        ("file", "outer-extension"),
        // A save would add to what is already at the limit.
        ("inflated", "inflated-limit"),
    ];
    for (case, reason) in cases {
        let program = "import sys, corpus; sys.stdout.buffer.write(corpus.fixture(sys.argv[1])[0])";
        let generated = Command::new(python())
            .args(["-B", "-c", program, case])
            .env("KDBX_PROBE", probe())
            .current_dir(manifest().join("compat"))
            .output()
            .unwrap();
        assert!(generated.status.success(), "{case}");
        let vault = Vault::with(case, &generated.stdout);
        vault.adopt();
        let listing = vault.listing();
        assert!(listing.0.contains(&format!("read-only {reason}")), "{case}");
        let (entry, _) = listing.entries()[0].clone();
        assert_eq!(vault.read(&entry, "Title"), "marker-title", "{case}");
        let at = ["--entry", entry.as_str(), "--field", "Title"];
        assert_eq!(
            vault.refused("set", &at, b"marker"),
            [format!("refused {reason}")],
            "{case}"
        );
        assert_eq!(fs::read(vault.file()).unwrap(), generated.stdout, "{case}");
        assert_eq!(vault.ok("verify", &[], b"")[1], "copies 1", "{case}");
        vault.assert_no_leftovers();
    }
}
