use super::*;
use crate::registry::{Accepted, Blocked, Registry, setting};
use rusqlite::Connection;

fn path(scratch: &Scratch) -> PathBuf {
    scratch.0.join("registry")
}

/// The fingerprint that belongs to a revision in these tests.
fn mark(revision: i64) -> Digest {
    digest(&revision.to_le_bytes())
}

fn filled() -> (Scratch, Vec<(String, Option<Accepted>)>) {
    let scratch = Scratch::new();
    let mut registry = Registry::create(&path(&scratch)).unwrap();
    for store in ["synthetic-one", "synthetic-two"] {
        for revision in 0..3 {
            let next = registry.accept(store, revision, mark(revision + 1));
            assert_eq!(next, Ok(revision + 1));
        }
    }
    let rows = contents(&registry).unwrap();
    assert_eq!(rows.len(), 2);
    (scratch, rows)
}

fn contents(registry: &Registry) -> Result<Vec<(String, Option<Accepted>)>, Blocked> {
    registry
        .stores()?
        .into_iter()
        .map(|store| Ok((store.clone(), registry.accepted(&store)?)))
        .collect()
}

#[test]
fn durability_settings_are_in_effect() {
    let expected = [
        ("journal_mode", "delete"),
        ("synchronous", "3"),
        ("fullfsync", "1"),
        ("checkpoint_fullfsync", "1"),
        ("cell_size_check", "1"),
        ("trusted_schema", "0"),
    ]
    .map(|(name, value)| (name, value.to_owned()));
    let (scratch, _) = filled();
    let registry = Registry::open(&path(&scratch)).unwrap();
    assert_eq!(registry.settings(), expected);
    // SQLite does not store them, so every connection has to set them.
    let plain = Connection::open(path(&scratch)).unwrap();
    assert_eq!(setting(&plain, "synchronous").unwrap(), "2");
    assert_eq!(setting(&plain, "fullfsync").unwrap(), "0");
    report(&format!(
        "SQLite {}: {:?}",
        rusqlite::version(),
        registry.settings()
    ));
}

#[test]
fn a_revision_is_accepted_once() {
    let (scratch, rows) = filled();
    let mut registry = Registry::open(&path(&scratch)).unwrap();
    for expected in [0, 2, 4] {
        let result = registry.accept("synthetic-one", expected, mark(9));
        assert_eq!(result, Err(Blocked::Stale));
    }
    assert_eq!(registry.accepted("unknown"), Ok(None));
    assert_eq!(contents(&registry).unwrap(), rows);
}

#[test]
fn a_missing_registry_is_not_recreated() {
    let (scratch, rows) = filled();
    let missing = scratch.0.join("absent");
    assert_eq!(Registry::open(&missing).unwrap_err(), Blocked::Missing);
    assert!(!missing.exists());
    // Setup never overwrites an existing registry.
    assert!(Registry::create(&path(&scratch)).is_err());
    let registry = Registry::open(&path(&scratch)).unwrap();
    assert_eq!(contents(&registry).unwrap(), rows);
}

#[test]
fn an_unknown_schema_blocks_without_changes() {
    for version in [0, 2, -1] {
        let (scratch, _) = filled();
        let connection = Connection::open(path(&scratch)).unwrap();
        connection
            .pragma_update(None, "user_version", version)
            .unwrap();
        connection.close().unwrap();
        let before = fs::read(path(&scratch)).unwrap();
        let result = Registry::open(&path(&scratch));
        assert_eq!(result.unwrap_err(), Blocked::UnknownSchema(version));
        assert_eq!(fs::read(path(&scratch)).unwrap(), before);
    }
    // The right version with another structure.
    let (scratch, _) = filled();
    let connection = Connection::open(path(&scratch)).unwrap();
    connection
        .execute_batch("CREATE TABLE extra (x TEXT)")
        .unwrap();
    connection.close().unwrap();
    let result = Registry::open(&path(&scratch));
    assert_eq!(result.unwrap_err(), Blocked::Damaged);
}

/// Change every byte in turn. The registry must refuse the file or return
/// the original rows.
#[test]
fn damage_blocks_or_changes_nothing() {
    let (scratch, rows) = filled();
    let original = fs::read(path(&scratch)).unwrap();
    let blocked = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for lane in 0..4 {
            let (original, rows, blocked) = (&original, &rows, &blocked);
            scope.spawn(move || {
                let scratch = Scratch::new();
                let mut bytes = original.clone();
                for index in (lane..bytes.len()).step_by(4) {
                    bytes[index] ^= 0xff;
                    fs::write(path(&scratch), &bytes).unwrap();
                    bytes[index] = original[index];
                    match Registry::open(&path(&scratch)).and_then(|r| contents(&r)) {
                        Ok(found) => assert_eq!(&found, rows, "byte {index}"),
                        Err(_) => {
                            blocked.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                }
            });
        }
    });
    let blocked = blocked.into_inner();
    assert!(blocked > 0);
    for length in [0, 1, 100, 4096, original.len() - 1] {
        fs::write(path(&scratch), &original[..length]).unwrap();
        let result = Registry::open(&path(&scratch));
        assert_eq!(result.unwrap_err(), Blocked::Damaged, "length {length}");
    }
    fs::write(path(&scratch), content("not a registry", 10_000)).unwrap();
    let result = Registry::open(&path(&scratch));
    assert_eq!(result.unwrap_err(), Blocked::Damaged);
    report(&format!(
        "registry: {blocked} of {} changed bytes blocked it, the others changed no row",
        original.len()
    ));
}

pub fn accept_loop(scratch: &Scratch) {
    let mut registry = Registry::open(&path(scratch)).unwrap();
    let mut revision = 0;
    say("READY");
    loop {
        revision = registry
            .accept("synthetic", revision, mark(revision + 1))
            .unwrap();
        say(&format!("DONE {revision}"));
    }
}

#[test]
fn a_confirmed_revision_survives_a_kill() {
    let totals = Mutex::new((0, 0));
    in_lanes(40, |round| {
        let scratch = Scratch::new();
        Registry::create(&path(&scratch)).unwrap();
        let mut running = Running::new("accept-loop", &scratch, 0);
        running.wait("READY");
        // Spread the kills over several commits, whatever the disk speed.
        let start = Instant::now();
        let first = running.wait("DONE");
        pause(round, 4 * start.elapsed());
        let last: i64 = running
            .kill()
            .iter()
            .filter_map(|line| line.strip_prefix("DONE "))
            .next_back()
            .unwrap_or(&first)
            .parse()
            .unwrap();
        let journal = scratch.0.join("registry-journal").exists();
        let registry = Registry::open(&path(&scratch)).unwrap();
        let accepted = registry.accepted("synthetic").unwrap().unwrap();
        // The kill can hit between the commit and its confirmation.
        assert!([last, last + 1].contains(&accepted.revision));
        assert_eq!(accepted.digest, mark(accepted.revision));
        let mut totals = totals.lock().unwrap();
        totals.0 += last;
        totals.1 += usize::from(journal);
    });
    let (confirmed, journals) = totals.into_inner().unwrap();
    report(&format!(
        "registry, 40 kills: {confirmed} confirmed revisions, none lost, \
         {journals} kills left a journal behind"
    ));
}

pub fn accept_once(scratch: &Scratch) {
    let mut registry = Registry::create(&path(scratch)).unwrap();
    registry.accept("synthetic", 0, mark(1)).unwrap();
}

#[test]
fn a_kill_at_any_step_leaves_the_registry_usable() {
    // Creation is not confirmed yet at the first two steps.
    for (step, expected) in [
        ("registry-drafted", Err(Blocked::Missing)),
        ("registry-renamed", Ok(None)),
        ("registry-written", Ok(None)),
        ("registry-committed", Ok(Some(1))),
    ] {
        let scratch = Scratch::new();
        let index = (1..)
            .find(|index| {
                let probe = Scratch::new();
                let mut running = Running::new("accept-cut", &probe, *index);
                let found = running.wait("AT") == step;
                running.kill();
                found
            })
            .unwrap();
        let mut running = Running::new("accept-cut", &scratch, index);
        assert_eq!(running.wait("AT"), step);
        running.kill();
        let found = Registry::open(&path(&scratch))
            .and_then(|registry| registry.accepted("synthetic"))
            .map(|row| row.map(|row| row.revision));
        assert_eq!(found, expected, "{step}");
        if found.is_err() {
            Registry::create(&path(&scratch)).unwrap();
        }
    }
}

#[test]
fn a_second_process_waits_or_is_refused() {
    let (scratch, _) = filled();
    let holder = Connection::open(path(&scratch)).unwrap();
    holder.execute_batch("BEGIN EXCLUSIVE").unwrap();
    let result = Registry::open(&path(&scratch));
    assert!(matches!(result, Err(Blocked::Unavailable(_))));
    holder.execute_batch("ROLLBACK").unwrap();
    Registry::open(&path(&scratch)).unwrap();
}
