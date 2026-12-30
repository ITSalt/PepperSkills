//! Who can open what the store makes, what it reads, and real refusals.
use super::*;

/// Access of a file or directory as one comparable text.
#[cfg(unix)]
fn rights(path: &Path) -> String {
    // On macOS -e adds one line per access list entry.
    let options = if cfg!(target_os = "macos") {
        "-ldne"
    } else {
        "-ldn"
    };
    let output = Command::new("ls").arg(options).arg(path).output().unwrap();
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    let mode = text.split_whitespace().next().unwrap();
    let mode = mode.trim_end_matches(['@', '+', '.']);
    format!("{} +{}", &mode[1..], text.lines().count() - 1)
}

#[cfg(unix)]
fn assert_closed(path: &Path) {
    let expected = if path.is_dir() {
        "rwx------ +0"
    } else {
        "rw------- +0"
    };
    assert_eq!(rights(path), expected, "{}", path.display());
}

#[cfg(windows)]
fn rights(path: &Path) -> String {
    let path = path.to_str().unwrap().trim_start_matches(r"\\?\");
    let output = Command::new("icacls").arg(path).output().unwrap();
    assert!(output.status.success());
    let text = String::from_utf8_lossy(&output.stdout).replace(path, "");
    let lines = text.lines().map(str::trim);
    Vec::from_iter(lines.filter(|line| line.contains(":("))).join("; ")
}

/// One entry, for the owner.
#[cfg(windows)]
fn assert_closed(path: &Path) {
    let rights = rights(path);
    let owner = rights.starts_with("OWNER RIGHTS:(") && rights.ends_with("(F)");
    assert!(
        owner && !rights.contains(';'),
        "{}: {rights}",
        path.display()
    );
}

/// The directory of the file admits everybody. What the store makes does
/// not, from the first byte on.
#[test]
fn everything_that_is_made_is_closed_to_others() {
    let scratch = Scratch::new();
    #[cfg(not(target_os = "linux"))]
    let shared = scratch.root.join("shared");
    #[cfg(target_os = "macos")]
    for directory in [&scratch.root, &shared] {
        let mut chmod = Command::new("chmod");
        chmod.args(["+a", "everyone allow read,file_inherit,directory_inherit"]);
        assert!(chmod.arg(directory).status().unwrap().success());
    }
    #[cfg(windows)]
    for directory in [&scratch.root, &shared] {
        let mut icacls = Command::new("icacls");
        icacls
            .arg(directory)
            .args(["/grant", "*S-1-1-0:(OI)(CI)(R)"]);
        assert!(icacls.output().unwrap().status.success());
    }
    let (sender, receiver) = std::sync::mpsc::channel();
    let mut seen = BTreeSet::new();
    let file = scratch.file();
    let hook = move |request: &Request| {
        // The lock of the database itself is asked for under its name.
        let writes = ["write", "sqlite-write", "lock"].contains(&request.name)
            && request.path.file_name() != file.file_name();
        // Once for each kind of file: the look is slow on Windows.
        if writes && seen.insert(request.to_string()) {
            sender
                .send((request.to_string(), rights(&request.path)))
                .unwrap();
            // A panic must not cross SQLite. The rights are checked below.
        }
        Reply::Go
    };
    hooked(hook, || {
        scratch.set_up().unwrap();
        scratch.save("two").unwrap();
        scratch.deliver(&foreign());
        let (vault, compared) = attempt("compare", &scratch);
        compared.unwrap();
        drop(vault);
        scratch
            .decide(&put(&second(), holding(&foreign())))
            .unwrap();
    });
    let seen: Vec<_> = receiver.try_iter().collect();
    for expected in [
        "write .pv-*.tmp",
        "write *.kdbx.tmp",
        "write save-*.tmp",
        "sqlite-write registry.sqlite",
        "sqlite-write registry.sqlite-journal",
        "lock lock",
    ] {
        assert!(seen.iter().any(|(name, _)| name == expected), "{expected}");
    }
    for (name, rights) in &seen {
        #[cfg(unix)]
        assert_eq!(rights, "rw------- +0", "{name}");
        #[cfg(windows)]
        assert!(
            rights.starts_with("OWNER RIGHTS:(") && !rights.contains(';'),
            "{name}: {rights}"
        );
    }
    let state = scratch.state();
    for directory in ["", "store", "copies", "waiting"] {
        assert_closed(&state.join(directory));
    }
    for (path, _) in files_below(&state) {
        assert_closed(&path);
    }
    report(&format!("rights: {} for {}", rights(&state), seen.len()));
}

/// A directory that was there before and admits others: refused where the
/// mode says so, closed on Windows.
#[test]
fn an_open_state_directory_is_not_used_as_it_is() {
    let scratch = Scratch::new();
    fs::create_dir(scratch.state()).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let open = fs::Permissions::from_mode(0o755);
        fs::set_permissions(scratch.state(), open).unwrap();
        let result = scratch.set_up();
        assert!(
            matches!(&result, Err(Error::File(FileError::Io(error)))
                if error.kind() == ErrorKind::PermissionDenied),
            "{result:?}"
        );
        assert_eq!(fs::read_dir(scratch.state()).unwrap().count(), 0);
    }
    #[cfg(windows)]
    {
        scratch.set_up().unwrap();
        assert_closed(&scratch.state());
    }
}

/// Runs under a file size limit that the new version exceeds.
#[cfg(unix)]
pub fn limited(scratch: &Scratch) {
    let edits: Vec<_> = (100..180)
        .map(|number| standin::add(pepper_vault_codec::Uuid([number; 16]), standin::ROOT))
        .collect();
    let mut vault = scratch.open();
    let base = vault.read(&key()).unwrap().accepted;
    let kind = match vault.save(&key(), &base, &edits, NOW).err() {
        Some(Error::File(FileError::Io(error))) => format!("{:?}", error.kind()),
        other => format!("{other:?}"),
    };
    say(&format!("RESULT {kind}"));
}

/// A real error in the middle of a write, without a special volume.
#[test]
#[cfg(unix)]
fn a_failed_write_leaves_the_original() {
    let scratch = Scratch::adopted();
    // The unit is 512 or 1024 bytes. Both limits lie between the sizes.
    let output = Command::new("sh")
        .args(["-c", "trap '' XFSZ; ulimit -f 12; exec \"$0\" \"$@\""])
        .arg(std::env::current_exe().unwrap())
        .args(["--exact", "tests::child", "--ignored", "--nocapture"])
        .env("STORE_CHILD", "limited")
        .env("STORE_DIR", &scratch.root)
        .env("STORE_STEP", "0")
        .output()
        .unwrap();
    let output = String::from_utf8(output.stdout).unwrap();
    assert!(output.contains("RESULT FileTooLarge"), "{output}");
    assert_eq!(scratch.live(), Some(first()));
    scratch.assert_ready("a file size limit");
}

#[cfg(unix)]
fn deny(directory: &Path, denied: bool) {
    use std::os::unix::fs::PermissionsExt;
    let mode = if denied { 0o500 } else { 0o700 };
    fs::set_permissions(directory, fs::Permissions::from_mode(mode)).unwrap();
}

#[cfg(windows)]
fn deny(directory: &Path, denied: bool) {
    // Creating files, for everyone.
    let arguments = match denied {
        true => ["/deny", "*S-1-1-0:(WD)"],
        false => ["/remove:d", "*S-1-1-0"],
    };
    let mut icacls = Command::new("icacls");
    let output = icacls.arg(directory).args(arguments).output().unwrap();
    assert!(output.status.success(), "{output:?}");
}

/// Real rights instead of an invented refusal. The vault is open before, as
/// opening it on Windows would close the state directory anew.
#[test]
fn a_directory_without_rights_leaves_the_original() {
    let scratch = Scratch::adopted();
    let mut vault = scratch.open();
    let base = accepted(1, &first());
    for directory in ["shared", "state/copies", "state/store", "state"] {
        let denied = scratch.root.join(directory);
        let edits = [set(ENTRY, "two".into())];
        deny(&denied, true);
        let result = vault.save(&key(), &base, &edits, NOW);
        deny(&denied, false);
        let failed = result.err();
        assert!(
            failed.is_some() || directory == "state/copies",
            "{directory}"
        );
        // Before the exchange the file is as it was. After it the version is
        // written and not accepted, and the owner can go back.
        if vault.status().blocks.is_empty() {
            assert_eq!(scratch.live(), Some(first()), "{directory}");
        } else {
            assert!(
                matches!(failed, Some(Error::Unaccepted { .. })),
                "{failed:?}"
            );
            let back = put(&first(), holding(&second()));
            vault.decide(&key(), &back).unwrap();
        }
        assert_eq!(vault.status().accepted, Some(base), "{directory}");
        vault.status();
        scratch.assert_clean(directory);
    }
    drop(vault);
    scratch.assert_ready("rights are back");
}

#[test]
fn only_regular_files_within_the_limit_are_read() {
    let scratch = Scratch::adopted();
    let unreadable = |scratch: &Scratch| {
        let mut vault = scratch.open();
        let status = vault.status();
        assert_eq!(status.file, None);
        let [Block::FileUnreadable(reason)] = &status.blocks[..] else {
            panic!("{:?}", status.blocks);
        };
        assert!(matches!(
            vault.decide(&key(), &put(&first(), Disk::Missing)).err(),
            Some(Error::Blocked(_))
        ));
        reason.clone()
    };
    fs::remove_file(scratch.file()).unwrap();
    fs::create_dir(scratch.file()).unwrap();
    assert_eq!(unreadable(&scratch), "not a regular file");
    fs::remove_dir(scratch.file()).unwrap();
    #[cfg(unix)]
    {
        let real = scratch.file().with_file_name("real");
        fs::write(&real, first()).unwrap();
        std::os::unix::fs::symlink(&real, scratch.file()).unwrap();
        assert_eq!(unreadable(&scratch), "not a regular file");
        fs::remove_file(scratch.file()).unwrap();
    }
    let large = fs::File::create(scratch.file()).unwrap();
    large.set_len(LIMIT + 1).unwrap();
    drop(large);
    assert_eq!(unreadable(&scratch), "larger than the limit");
}

/// Hosted runners have no synchronization client. This checks the reaction
/// to the marks, not a real eviction.
#[test]
#[cfg(any(windows, target_os = "macos"))]
fn an_evicted_file_blocks_without_being_read() {
    let scratch = Scratch::adopted();
    let mark = |evicted: bool| {
        #[cfg(windows)]
        {
            let flag = if evicted { "+O" } else { "-O" };
            let mut attrib = Command::new("attrib");
            assert!(
                attrib
                    .arg(flag)
                    .arg(scratch.file())
                    .status()
                    .unwrap()
                    .success()
            );
        }
        #[cfg(target_os = "macos")]
        {
            let stub = scratch.file().with_file_name(".vault.kdbx.icloud");
            let (from, to) = (scratch.file(), stub);
            if evicted {
                fs::rename(from, to).unwrap();
            } else {
                fs::rename(to, from).unwrap();
            }
        }
    };
    mark(true);
    let reason = "the content is not on this device".to_owned();
    assert_eq!(scratch.blocks(), [Block::FileUnreadable(reason)]);
    mark(false);
    scratch.assert_ready("downloaded again");
}

/// The flushes and the changes of names in a save, in order. This fails when
/// a request is dropped or moves behind the step that relies on it. The rest
/// runs with flushes that reach the disk.
#[test]
fn every_flush_is_requested_in_its_place() {
    let published = |draft: &str, name: &str| {
        [
            format!("flush-file {draft}"),
            format!("rename-new {name}"),
            format!("flush-entry {name}"),
        ]
    };
    let kept = ["flush-file *.kdbx", "flush-entry *.kdbx"].map(String::from);
    let committed = [
        "sqlite-flush registry.sqlite-journal",
        "sqlite-flush registry.sqlite",
        "sqlite-delete registry.sqlite-journal",
    ];
    let expected = [
        // The base has its copy already.
        &kept[..],
        &published("save-*.tmp", "save-*"),
        &[
            "flush-file .pv-*.tmp",
            "rename-new .pv-*.new",
            "flush-entry .pv-*.new",
            "exchange vault.kdbx",
            "flush-entry vault.kdbx",
            // Everything is read and kept. Now the displaced file goes.
            "rename rest-*",
            "flush-entry rest-*",
            "rename-new .pv-*-*.old",
            // Its copy is good and may not have been flushed.
            "flush-file *.kdbx",
            "flush-entry *.kdbx",
            "flush-removal shared",
            "flush-removal store",
        ]
        .map(String::from),
        &published("*.kdbx.tmp", "*.kdbx"),
        // The replaced revision, then the new one.
        &committed.map(String::from),
        &committed.map(String::from),
    ]
    .concat();
    let mut found: Vec<_> = requests("save")
        .iter()
        .filter(|request| {
            [
                "flush",
                "rename",
                "exchange",
                "sqlite-flush",
                "sqlite-delete",
            ]
            .iter()
            .any(|name| request.name.starts_with(name))
        })
        .map(Request::to_string)
        .collect();
    // SQLite may flush the journal twice, for its header.
    found.dedup();
    assert_eq!(found, expected);
    system::flushing(|| {
        for mode in ["set up", "save", "undo theirs", "restore"] {
            let scratch = prepared(mode);
            attempt(mode, &scratch)
                .1
                .unwrap_or_else(|e| panic!("{mode}: {e}"));
            scratch.settle(mode);
        }
    });
}
