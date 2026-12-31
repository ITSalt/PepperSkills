//! The registry of accepted revisions.
use super::*;
use crate::registry::{Error, Registry, SETTINGS, setting};
use rusqlite::Connection;

/// Three revisions.
fn filled() -> Scratch {
    let scratch = Scratch::adopted();
    scratch.save("two").unwrap();
    scratch.save("three").unwrap();
    scratch
}

#[test]
fn durability_settings_are_in_effect() {
    let scratch = Scratch::adopted();
    let connection = Connection::open(scratch.registry()).unwrap();
    // SQLite does not store them, so every connection has to set them.
    assert_eq!(setting(&connection, "synchronous").unwrap(), "2");
    drop(connection);
    let registry = Registry::open(&scratch.registry()).unwrap();
    for (name, value) in SETTINGS {
        assert_eq!(registry.setting(name).unwrap(), value, "{name}");
    }
    let expected = ["delete", "3", "1", "1", "1", "0"];
    assert_eq!(SETTINGS.map(|(_, value)| value), expected);
}

#[test]
fn a_revision_is_accepted_once() {
    let scratch = filled();
    let mut registry = Registry::open(&scratch.registry()).unwrap();
    let rows = registry.rows().unwrap();
    let current = registry.accepted().unwrap().unwrap();
    assert_eq!(current.revision, 3);
    for stale in [None, Some(accepted(2, &second()))] {
        let result = registry.accept(stale.as_ref(), id(&later()), false);
        assert_eq!(result, Err(Error::Stale));
    }
    assert_eq!(registry.rows().unwrap(), rows);
    assert!(Registry::create(&scratch.registry()).is_err());
    let registry = Registry::open(&scratch.registry()).unwrap();
    assert_eq!(registry.rows().unwrap(), rows);
    assert_eq!(registry.earlier(&current, &id(&first())), Ok(Some(1)));
    assert_eq!(registry.earlier(&current, &current.id), Ok(None));
}

#[test]
fn an_unknown_schema_blocks_without_changes() {
    for (change, expected) in [
        ("PRAGMA user_version = 3", Error::UnknownSchema(3)),
        ("PRAGMA user_version = 0", Error::UnknownSchema(0)),
        // The table of the backup is not there.
        ("PRAGMA user_version = 2", Error::Damaged),
        ("PRAGMA application_id = 1", Error::Damaged),
        ("CREATE TABLE extra (x TEXT)", Error::Damaged),
    ] {
        let scratch = Scratch::adopted();
        let connection = Connection::open(scratch.registry()).unwrap();
        connection.execute_batch(change).unwrap();
        connection.close().unwrap();
        let before = fs::read(scratch.registry()).unwrap();
        assert_eq!(scratch.blocks(), [Block::Registry(expected)], "{change}");
        assert_eq!(fs::read(scratch.registry()).unwrap(), before);
    }
}

/// Change every byte in turn. The registry must refuse the file or return
/// the original rows.
#[test]
fn damage_blocks_or_changes_nothing() {
    let scratch = filled();
    let mut registry = Registry::open(&scratch.registry()).unwrap();
    let backup = Backup {
        time: NOW,
        id: id(&second()),
        phrase_changed: false,
    };
    registry.backed_up(&backup).unwrap();
    assert_eq!(registry.backup(), Ok(Some(backup)));
    let rows = registry.rows().unwrap();
    drop(registry);
    let original = fs::read(scratch.registry()).unwrap();
    let blocked = AtomicUsize::new(0);
    let costs_the_backup = AtomicUsize::new(0);
    in_lanes(16, |lane| {
        let path = scratch.root.join(format!("registry-{lane}"));
        let mut bytes = original.clone();
        for index in (lane..bytes.len()).step_by(16) {
            bytes[index] ^= 0xff;
            fs::write(&path, &bytes).unwrap();
            bytes[index] = original[index];
            match Registry::open(&path)
                .and_then(|registry| Ok((registry.rows()?, registry.backup())))
            {
                Ok((found, record)) => {
                    assert_eq!(found, rows, "byte {index}");
                    // Never another one, nor none at all.
                    match record {
                        Ok(record) => assert_eq!(record, Some(backup), "byte {index}"),
                        Err(_) => {
                            costs_the_backup.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                }
                Err(_) => {
                    blocked.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
    });
    let blocked = blocked.into_inner();
    assert!(blocked > 0);
    let costs_the_backup = costs_the_backup.into_inner();
    assert!(costs_the_backup > 32);
    let path = scratch.root.join("registry-cut");
    for length in [0, 1, 100, 4096, original.len() - 1] {
        fs::write(&path, &original[..length]).unwrap();
        match Registry::open(&path).and_then(|registry| Ok((registry.rows()?, registry.backup()))) {
            Err(error) => assert_eq!(error, Error::Damaged, "length {length}"),
            // The last byte alone may lie in unused space.
            Ok((found, _)) => assert_eq!((found, length), (rows.clone(), original.len() - 1)),
        }
    }
    report(&format!(
        "registry: {blocked} of {} changed bytes blocked it, {costs_the_backup} more cost \
         only the record of the backup, the others changed no row",
        original.len()
    ));
}

/// Every row that is gone leaves a history that did not happen.
#[test]
fn a_missing_row_is_damage() {
    for row in ["vault", "vault@1", "vault@2"] {
        let scratch = filled();
        let connection = Connection::open(scratch.registry()).unwrap();
        let gone = connection.execute("DELETE FROM accepted WHERE store = ?1", [row]);
        assert_eq!(gone.unwrap(), 1);
        connection.close().unwrap();
        // The version of that row, which must not look like a foreign one.
        scratch.deliver(&first());
        assert_eq!(scratch.blocks(), [Block::Registry(Error::Damaged)], "{row}");
    }
    // An interrupted acceptance has recorded the replaced revision already.
    let scratch = filled();
    let mut registry = Registry::open(&scratch.registry()).unwrap();
    let current = registry.accepted().unwrap().unwrap();
    registry.remember(&current).unwrap();
    assert_eq!(registry.rows().unwrap().len(), 4);
    drop(registry);
    scratch.assert_ready("half accepted");
}

/// A killed process leaves a journal. If the registry is then removed, the
/// journal must not bring the old rows back into the new one.
#[test]
fn a_journal_that_was_left_over_does_not_reach_a_new_registry() {
    let scratch = filled();
    let steps = requests("save");
    // After the first page of the registry itself is written.
    let step = steps
        .iter()
        .position(|request| request.to_string() == "sqlite-write registry.sqlite")
        .unwrap();
    let left = Scratch::adopted();
    let mut running = Running::new("save", &left, step + 1);
    running.wait("AT sqlite-write");
    running.kill();
    let journal = left.registry().with_file_name("registry.sqlite-journal");
    assert!(fs::metadata(&journal).unwrap().len() > 0);
    // The journal of a longer history: its pages would replace ours.
    let target = scratch.registry().with_file_name("registry.sqlite-journal");
    fs::copy(&journal, &target).unwrap();
    fs::remove_file(scratch.registry()).unwrap();
    let live = scratch.live().unwrap();
    let anew = Decision {
        new_registry: true,
        ..take(&live)
    };
    assert_eq!(scratch.decide(&anew).unwrap(), accepted(1, &live));
    assert_eq!(scratch.accepted(), Some(accepted(1, &live)));
    scratch.assert_ready("a new registry");
}

#[test]
fn a_registry_that_another_process_holds_blocks() {
    let scratch = Scratch::adopted();
    let holder = Connection::open(scratch.registry()).unwrap();
    holder.execute_batch("BEGIN EXCLUSIVE").unwrap();
    let blocks = scratch.blocks();
    assert!(
        matches!(&blocks[..], [Block::Registry(Error::Unavailable(_))]),
        "{blocks:?}"
    );
    holder.execute_batch("ROLLBACK").unwrap();
    drop(holder);
    scratch.assert_ready("released");
}
