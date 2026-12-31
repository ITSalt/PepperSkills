//! The change of the phrase and the backup with the codec for KDBX.
use pepper_vault_codec::kdbx::{Kdbx, Snapshot};
use pepper_vault_codec::{Browse, Codec, Edit, Key, Reason, Secret, Uuid};
use pepper_vault_store::*;
use std::fs;
use std::path::{Path, PathBuf};

const NOW: i64 = 1_798_761_600;
const FORMER: &str = "synthetic former phrase 5521";
const NEW: &str = "synthetic new phrase 8846";
const VALUE: &str = "synthetic value 3097";
const ENTRY: Uuid = Uuid([5; 16]);

fn key(phrase: &str) -> Key {
    Key {
        passphrase: Secret::from(phrase.to_owned()),
        key_file: None,
    }
}

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let mut number = [0; 8];
        getrandom::fill(&mut number).unwrap();
        let number = u64::from_le_bytes(number);
        let root = std::env::temp_dir().join(format!("pv-kdbx-{number:016x}"));
        for name in ["shared", "backups"] {
            fs::create_dir_all(root.join(name)).unwrap();
        }
        Self(root)
    }

    fn place(&self) -> Place {
        Place {
            file: self.0.join("shared/vault.kdbx"),
            state: self.0.join("state"),
        }
    }

    /// A database with one entry, accepted as revision 2.
    fn adopted(&self) -> (Vault<Kdbx>, Opened<Snapshot>) {
        let former = key(FORMER);
        let empty = Kdbx.create(&former, "demo", NOW).unwrap();
        fs::write(self.place().file, empty).unwrap();
        let (mut vault, opened) = Vault::set_up(self.place(), Kdbx, &former).unwrap();
        let secret = |text: &str| Secret::from(text.to_owned());
        let entry = Edit::AddEntry {
            entry: ENTRY,
            group: Kdbx.outline(&opened.snapshot).unwrap().groups[0].id,
            title: secret("demo"),
            username: secret(VALUE),
            password: secret(VALUE),
            url: secret(""),
            notes: secret(VALUE),
        };
        let saved = vault.save(&former, &opened.accepted, &[entry], NOW);
        (vault, saved.unwrap())
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn reason<S>(result: std::result::Result<S, Error>) -> Reason {
    match result.err() {
        Some(Error::Refused(failure)) => failure.refusal.reason,
        other => panic!("{other:?}"),
    }
}

fn files_below(directory: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in fs::read_dir(directory).unwrap() {
        let path = entry.unwrap().path();
        match path.is_dir() {
            true => found.extend(files_below(&path)),
            false => found.push(path),
        }
    }
    found
}

#[test]
fn only_the_new_phrase_opens_the_same_content() {
    let scratch = Scratch::new();
    let (mut vault, before) = scratch.adopted();
    let bytes = fs::read(scratch.place().file).unwrap();
    let wrong = vault.change_key(&key("wrong"), &key(NEW)).err().unwrap();
    let KeyError::Failed { opens: None, cause } = wrong else {
        panic!("{wrong:?}");
    };
    assert_eq!(reason::<()>(Err(*cause)), Reason::Authentication);
    let same = vault.change_key(&key(FORMER), &key(FORMER)).err().unwrap();
    assert!(matches!(same, KeyError::SamePhrase), "{same:?}");
    assert_eq!(fs::read(scratch.place().file).unwrap(), bytes);
    assert_eq!(vault.read(&key(FORMER)).unwrap().accepted, before.accepted);

    let changed = vault.change_key(&key(FORMER), &key(NEW)).unwrap();
    assert_eq!(changed.accepted.revision, before.accepted.revision + 1);
    assert_eq!(reason(vault.read(&key(FORMER))), Reason::Authentication);
    let after = vault.read(&key(NEW)).unwrap();
    assert_eq!(after.accepted, changed.accepted);
    let differences = Kdbx.compare(&before.snapshot, &after.snapshot);
    assert_eq!(differences, Ok(vec![]));
    let password = Kdbx.read(&after.snapshot, ENTRY, "Password").unwrap();
    assert_eq!(password.expose(), VALUE.as_bytes());

    // The next save goes on with the new phrase.
    let edit = Edit::SetField {
        entry: ENTRY,
        name: "Password".into(),
        value: Secret::from("another".to_owned()),
        protected: true,
    };
    vault
        .save(&key(NEW), &changed.accepted, &[edit], NOW)
        .unwrap();
}

/// A copy or an arrived version with the former phrase asks for another
/// phrase. A damaged one is called damaged.
#[test]
fn another_phrase_does_not_look_like_damage() {
    let scratch = Scratch::new();
    let (mut vault, before) = scratch.adopted();
    let file = scratch.place().file;
    let former = fs::read(&file).unwrap();
    let changed = vault.change_key(&key(FORMER), &key(NEW)).unwrap().accepted;
    let current = fs::read(&file).unwrap();

    let found = vault.verify(&key(NEW)).unwrap();
    assert_eq!(found.good, [changed.id]);
    assert_eq!((found.damaged, found.missing), (vec![], vec![]));
    let refused: Vec<_> = found.refused.iter().map(|(id, _)| *id).collect();
    assert_eq!(refused.len(), 2);
    assert!(refused.contains(&before.accepted.id));
    let another = |refusal: &pepper_vault_codec::Refusal| refusal.reason == Reason::Authentication;
    assert!(found.refused.iter().all(|(_, refusal)| another(refusal)));

    // The other device saved the former version once more.
    let snapshot = Kdbx.open(&former, &key(FORMER)).unwrap();
    let arrived = Kdbx.encode(&snapshot, &key(FORMER)).unwrap();
    let (new, old) = (key(NEW), key(FORMER));
    let mut look = |bytes: &[u8], key: &Key| {
        fs::write(&file, bytes).unwrap();
        let accepted = Side {
            choice: Choice::Accepted,
            key: &new,
        };
        let theirs = Side {
            choice: Choice::File,
            key,
        };
        vault.compare(accepted, theirs).unwrap()
    };
    let refusal = look(&arrived, &new).second.refusal.unwrap();
    assert_eq!(refusal.reason, Reason::Authentication);
    let opened = look(&arrived, &old);
    assert_eq!(opened.second.refusal, None);
    assert_eq!(opened.differences, Ok(vec![]));
    let mut flipped = current.clone();
    let middle = flipped.len() - 100;
    flipped[middle] ^= 1;
    for damaged in [&flipped[..], &current[..current.len() / 2]] {
        let refusal = look(damaged, &new).second.refusal.unwrap();
        assert_eq!(refusal.reason, Reason::Damaged);
    }
}

#[test]
fn a_backup_opens_without_any_state() {
    let scratch = Scratch::new();
    let (mut vault, saved) = scratch.adopted();
    let directory = scratch.0.join("backups");
    let done = vault.back_up(&key(FORMER), &directory, NOW).unwrap();
    assert_eq!(done.name, "vault 2027-01-01 00-00-00 UTC.kdbx");
    assert_eq!(vault.status().backup, Ok(Some(done.backup)));
    let file = directory.join(&done.name);

    // After a change of the phrase it still opens with the former one.
    vault.change_key(&key(FORMER), &key(NEW)).unwrap();
    assert!(vault.status().backup.unwrap().unwrap().phrase_changed);
    let mut check = |phrase| {
        let found = vault.check_backup(&key(NEW), &file, &key(phrase));
        found.unwrap()
    };
    let refusal = check(NEW).second.refusal.unwrap();
    assert_eq!(refusal.reason, Reason::Authentication);
    assert_eq!(check(FORMER).differences, Ok(vec![]));

    let elsewhere = Place {
        file,
        state: scratch.0.join("elsewhere"),
    };
    let (_, opened) = Vault::set_up(elsewhere, Kdbx, &key(FORMER)).unwrap();
    assert_eq!(opened.accepted.id, saved.accepted.id);
    let differences = Kdbx.compare(&saved.snapshot, &opened.snapshot);
    assert_eq!(differences, Ok(vec![]));
}

/// Neither the names and the content of the files nor what is printed.
#[test]
fn no_phrase_and_no_value_is_left_anywhere() {
    let scratch = Scratch::new();
    let (mut vault, _) = scratch.adopted();
    let directory = scratch.0.join("backups");
    let (former, new) = (key(FORMER), key(NEW));
    let mut text = String::new();
    let mut note = |shown: &dyn std::fmt::Debug| text += &format!("{shown:?}\n");
    let taken = vault.back_up(&former, &directory, NOW).unwrap();
    note(&taken);
    let error = vault.back_up(&former, &directory, NOW).unwrap_err();
    note(&(error.to_string(), &error));
    let error = vault.back_up(&new, &directory, NOW).unwrap_err();
    note(&(error.to_string(), &error));
    let error = vault.change_key(&new, &former).err().unwrap();
    note(&(error.to_string(), &error));
    vault.change_key(&former, &new).unwrap();
    let file = directory.join(&taken.name);
    note(&vault.check_backup(&new, &file, &new).unwrap());
    note(&vault.check_backup(&new, &file, &former).unwrap());
    note(&vault.verify(&new).unwrap());
    note(&vault.status());
    fs::write(scratch.place().file, b"foreign").unwrap();
    let error = vault.change_key(&new, &former).err().unwrap();
    note(&(error.to_string(), &error));
    drop(vault);

    let mut found = vec![("what is printed".to_owned(), text.into_bytes())];
    for path in files_below(&scratch.0) {
        let name = path.to_string_lossy().into_owned();
        found.push((name.clone(), name.into_bytes()));
        found.push((path.display().to_string(), fs::read(&path).unwrap()));
    }
    // The registry, the copies, the backup and more were looked at.
    assert!(found.len() > 10);
    for (place, bytes) in found {
        for secret in [FORMER, NEW, VALUE] {
            let mut windows = bytes.windows(secret.len());
            assert!(!windows.any(|part| part == secret.as_bytes()), "{place}");
        }
    }
}
