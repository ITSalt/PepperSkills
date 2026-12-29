use super::*;

/// Runs under a file size limit that the new file exceeds.
pub fn limited(scratch: &Scratch) {
    let store = scratch.open();
    let base = store.read().unwrap();
    let kind = match store.save(&base, &content("large", 1 << 20), &whole) {
        Err(Error::Io(error)) => format!("{:?}", error.kind()),
        other => format!("{other:?}"),
    };
    say(&format!("RESULT {kind}"));
}

/// A real error in the middle of a write, without a special volume.
#[test]
#[cfg(unix)]
fn a_failed_write_leaves_the_original() {
    let scratch = Scratch::with_old();
    // The unit is 512 or 1024 bytes. Both limits lie between the sizes.
    let output = Command::new("sh")
        .args(["-c", "trap '' XFSZ; ulimit -f 400; exec \"$0\" \"$@\""])
        .arg(std::env::current_exe().unwrap())
        .args(["--exact", "tests::child", "--ignored", "--nocapture"])
        .env("DURABLE_CHILD", "limited")
        .env("DURABLE_DIR", &scratch.0)
        .env("DURABLE_STEP", "0")
        .output()
        .unwrap();
    let output = String::from_utf8(output.stdout).unwrap();
    assert!(output.contains("RESULT FileTooLarge"), "{output}");
    assert_eq!(scratch.live(), "old");
    scratch.assert_clean();
}

/// Needs a small volume, which only an administrator can create on Linux and
/// Windows. The CI scripts prepare it.
#[test]
fn a_full_volume_leaves_the_original() {
    let Some(small) = std::env::var_os("DURABLE_SMALL_DIR").map(PathBuf::from) else {
        assert!(
            std::env::var_os("CI").is_none(),
            "CI must provide a small volume"
        );
        report("NOT RUN: full volume. Set DURABLE_SMALL_DIR to a volume under 64 MiB");
        return;
    };
    for case in ["file", "private directory"] {
        let normal = Scratch::with_old();
        let full = Scratch::under(&small);
        fs::write(full.target(), old()).unwrap();
        let (shared, private) = match case {
            "file" => (&full, &normal),
            _ => (&normal, &full),
        };
        let store = Store::open(&shared.target(), &private.private()).unwrap();
        let base = store.read().unwrap();
        let filler = full.0.join("filler");
        fill(&filler);
        let large = content("large", 4 << 20);
        let result = store.save(&base, &large, &whole);
        let Err(Error::Io(error)) = &result else {
            panic!("{case}: {result:?}");
        };
        assert_eq!(error.kind(), ErrorKind::StorageFull, "{case}");
        assert_eq!(shared.live(), "old", "{case}");
        shared.assert_clean();
        private.assert_clean();
        fs::remove_file(&filler).unwrap();
        store.save(&base, &large, &whole).unwrap();
        report(&format!(
            "full volume with the {case}: original kept, no temporary files"
        ));
    }
}

/// Use up all space.
fn fill(path: &Path) {
    let mut file = File::create(path).unwrap();
    for size in [1 << 20, 1 << 16, 1 << 12, 1] {
        let block = vec![0x5a; size];
        let mut written = 0_u64;
        while file.write_all(&block).is_ok() {
            written += size as u64;
            assert!(written < 64 << 20, "the volume is not small");
        }
    }
    let _ = file.sync_all();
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
    let arguments = if denied {
        ["/deny", "*S-1-1-0:(WD)"]
    } else {
        ["/remove:d", "*S-1-1-0"]
    };
    let output = Command::new("icacls")
        .arg(directory)
        .args(arguments)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
}

/// The flushes cannot be observed from outside, only requested. This fails
/// when a request is dropped or moves behind the step that relies on it.
#[test]
fn every_flush_is_requested_in_its_place() {
    let published = |label: &str, draft: &str, name: &str| {
        [
            format!("{label}-created"),
            format!("{label}-partial"),
            format!("{label}-written"),
            format!("flush file {draft}"),
            format!("{label}-synced"),
            format!("{label}-renamed"),
            format!("flush entry {name}"),
            format!("{label}-durable"),
        ]
    };
    let rest: Vec<String> = [
        &published("marker", "save-*.tmp", "save-*")[..],
        &published("stage", ".pv-*.tmp", ".pv-*.new")[..],
        &[
            "compared",
            "exchanged",
            "flush entry vault.kdbx",
            "exchange-synced",
            "confirmed",
            "settle-draft-removed",
            "settle-kept",
            "settle-slots-removed",
            "flush removal shared",
            "settle-finished",
            "flush removal private",
        ]
        .map(String::from)[..],
    ]
    .concat();
    let scratch = Scratch::with_old();
    let store = scratch.open();
    let base = store.read().unwrap();
    let first = traced(|| drop(store.save(&base, &new(), &whole).unwrap()));
    assert_eq!(
        first,
        [&published("copy", "*.kdbx.tmp", "*.kdbx")[..], &rest[..]].concat()
    );
    // A copy that exists already is flushed again: an interrupted attempt
    // may have left it unflushed.
    fs::write(scratch.target(), old()).unwrap();
    let again = traced(|| drop(store.save(&base, &new(), &whole).unwrap()));
    let copy = ["flush file *.kdbx", "flush entry *.kdbx"].map(String::from);
    assert_eq!(again, [&copy[..], &rest[..]].concat());
    // The requests reach the file system: a missing name is an error.
    let missing = scratch.shared().join("absent").join("file");
    assert!(os::sync_entry(&missing).is_err());
    #[cfg(unix)]
    assert!(os::sync_removal(missing.parent().unwrap()).is_err());
}

#[test]
fn a_refused_directory_leaves_the_original() {
    let scratch = Scratch::with_old();
    let store = scratch.open();
    let base = store.read().unwrap();
    for directory in [scratch.private(), scratch.shared()] {
        deny(&directory, true);
        let result = store.save(&base, &new(), &whole);
        deny(&directory, false);
        let Err(Error::Io(error)) = &result else {
            panic!("{result:?}");
        };
        assert_eq!(error.kind(), ErrorKind::PermissionDenied);
        assert_eq!(scratch.live(), "old");
        scratch.assert_clean();
    }
    store.save(&base, &new(), &whole).unwrap();
}

/// Access rights of a file as one comparable text.
#[cfg(unix)]
fn rights(path: &Path) -> String {
    // On macOS -e adds one line per access list entry.
    let options = if cfg!(target_os = "macos") {
        "-lne"
    } else {
        "-ln"
    };
    let output = Command::new("ls").arg(options).arg(path).output().unwrap();
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    let mode = text.split_whitespace().next().unwrap();
    format!(
        "{} +{}",
        mode.trim_end_matches(['@', '+', '.']),
        text.lines().count() - 1
    )
}

#[cfg(windows)]
fn rights(path: &Path) -> String {
    let path = path.to_str().unwrap().trim_start_matches(r"\\?\");
    let output = Command::new("icacls").arg(path).output().unwrap();
    assert!(output.status.success());
    let text = String::from_utf8_lossy(&output.stdout).replace(path, "");
    text.lines()
        .map(str::trim)
        .filter(|line| line.contains(":("))
        .collect::<Vec<_>>()
        .join("; ")
}

#[test]
fn temporary_files_are_closed_to_others() {
    let scratch = Scratch::with_old();
    #[cfg(target_os = "macos")]
    {
        // An inherited entry that the mode alone would not remove.
        let output = Command::new("chmod")
            .args(["+a", "everyone allow read,file_inherit"])
            .arg(scratch.shared())
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let probe = scratch.shared().join("probe");
        fs::write(&probe, "synthetic").unwrap();
        assert!(rights(&probe).ends_with("+1"));
    }
    let before = rights(&scratch.target());
    let store = scratch.open();
    let (shared, private) = (scratch.shared(), scratch.private());
    let (sender, receiver) = std::sync::mpsc::channel();
    hook(move |step| {
        let (directory, end) = match step {
            // Before the first byte is written.
            "stage-created" => (&shared, ".tmp"),
            "copy-created" => (&private, ".tmp"),
            "stage-durable" => (&shared, ".new"),
            "copy-durable" => (&private, ".kdbx"),
            _ => return,
        };
        for entry in fs::read_dir(directory).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_str().unwrap();
            if name.ends_with(end) && name != "vault.kdbx" {
                sender.send(rights(&path)).unwrap();
            }
        }
    });
    store.save(&store.read().unwrap(), &new(), &whole).unwrap();
    HOOK.take();
    let seen: Vec<_> = receiver.try_iter().collect();
    assert_eq!(seen.len(), 4);
    for rights in &seen {
        #[cfg(unix)]
        assert_eq!(rights, "-rw------- +0");
        // One entry, for the owner, not inherited.
        #[cfg(windows)]
        assert!(
            rights.ends_with(":(F)") && !rights.contains(';'),
            "{rights}"
        );
    }
    let after = rights(&scratch.target());
    #[cfg(unix)]
    assert_eq!(after, "-rw------- +0");
    report(&format!(
        "rights: temporary {}, file before {before}, after {after}",
        seen[0]
    ));
}

/// ReplaceFile merges the rights of both files. A file that its owner closed
/// must not open up to those whom only the directory admits.
#[test]
#[cfg(windows)]
fn a_closed_file_stays_closed() {
    let scratch = Scratch::with_old();
    let icacls = |path: &Path, arguments: &[&str]| {
        let output = Command::new("icacls").arg(path).args(arguments).output();
        assert!(output.unwrap().status.success());
    };
    icacls(&scratch.shared(), &["/grant", "*S-1-1-0:(OI)(CI)(R)"]);
    let probe = scratch.shared().join("probe");
    fs::write(&probe, "synthetic").unwrap();
    assert!(rights(&probe).contains("Everyone:(I)"));
    // Keep only the entries of the user and the system.
    icacls(&scratch.target(), &["/inheritance:d"]);
    icacls(&scratch.target(), &["/remove", "*S-1-1-0"]);
    let before = rights(&scratch.target());
    assert!(!before.contains("Everyone"));
    let store = scratch.open();
    store.save(&store.read().unwrap(), &new(), &whole).unwrap();
    let after = rights(&scratch.target());
    report(&format!("closed file: before {before}, after {after}"));
    assert!(!after.contains("Everyone"), "{after}");
}

#[test]
fn only_regular_local_files_are_read() {
    let scratch = Scratch::new();
    fs::create_dir(scratch.target()).unwrap();
    let store = scratch.open();
    assert!(matches!(store.read(), Err(Error::NotRegular)));
    fs::remove_dir(scratch.target()).unwrap();
    let missing = store.read();
    assert!(matches!(missing, Err(Error::Io(error)) if error.kind() == ErrorKind::NotFound));
    #[cfg(unix)]
    {
        let real = scratch.shared().join("real");
        fs::write(&real, old()).unwrap();
        std::os::unix::fs::symlink(&real, scratch.target()).unwrap();
        assert!(matches!(store.read(), Err(Error::NotRegular)));
        fs::remove_file(scratch.target()).unwrap();
    }
    File::create(scratch.target())
        .unwrap()
        .set_len(crate::LIMIT + 1)
        .unwrap();
    assert!(matches!(store.read(), Err(Error::TooLarge)));
}

/// Hosted runners have no synchronization client. This checks the reaction
/// to the marks, not a real eviction.
#[test]
#[cfg(any(windows, target_os = "macos"))]
fn an_evicted_file_is_reported_without_reading() {
    let scratch = Scratch::with_old();
    let store = scratch.open();
    let base = store.read().unwrap();
    assert!(!os::NoDownload::active());
    let guard = os::NoDownload::new().unwrap();
    assert!(os::NoDownload::active());
    drop(guard);
    assert!(!os::NoDownload::active());
    let mark = |evicted: bool| {
        #[cfg(windows)]
        {
            let flag = if evicted { "+O" } else { "-O" };
            let status = Command::new("attrib")
                .arg(flag)
                .arg(scratch.target())
                .status();
            assert!(status.unwrap().success());
        }
        #[cfg(target_os = "macos")]
        {
            let stub = scratch.shared().join(".vault.kdbx.icloud");
            let (from, to) = (scratch.target(), stub);
            if evicted {
                fs::rename(from, to).unwrap();
            } else {
                fs::rename(to, from).unwrap();
            }
        }
    };
    mark(true);
    assert!(matches!(store.read(), Err(Error::Evicted)));
    let result = store.save(&base, &new(), &whole);
    assert!(matches!(result, Err(Error::Evicted)), "{result:?}");
    scratch.assert_clean();
    mark(false);
    assert_eq!(scratch.live(), "old");
    store.save(&base, &new(), &whole).unwrap();
}
