//! The backups and the change of the phrase. `PHRASE` is the former one.
use super::*;

const NEXT: &str = "invented new phrase 4482";

fn with(phrase: &str) -> Key {
    phrased(phrase.to_owned().into())
}

impl<E: Engine + Default> Trial<E> {
    fn unlock_with(&mut self, phrase: &str) -> Value {
        self.ok(json!({ "op": "unlock", "phrase": phrase }))
    }

    /// The folder for the next dialog, or the file.
    fn picks(&self, path: &Path) {
        *self.desk.host.picked.lock().unwrap() = Some(path.to_owned());
    }

    fn copies(&mut self) -> PathBuf {
        let folder = self.folder.join("copies");
        fs::create_dir_all(&folder).unwrap();
        self.picks(&folder);
        let state = self.ok(json!({ "op": "backup_pick" }));
        assert_eq!(state["backup"]["folder"], json!(folder.to_string_lossy()));
        folder
    }

    #[track_caller]
    fn back_up(&mut self) -> PathBuf {
        let state = self.ok(json!({ "op": "back_up" }));
        assert_eq!(state["made"]["unrecorded"], false);
        assert_eq!(state["backup"]["due"], Value::Null);
        assert_eq!(state["backup"]["current"], true);
        let folder = PathBuf::from(state["backup"]["folder"].as_str().unwrap());
        folder.join(state["made"]["name"].as_str().unwrap())
    }

    fn check(&mut self, file: &Path, phrase: &str) -> Value {
        self.picks(file);
        let name = self.ok(json!({ "op": "check_pick" }));
        assert_eq!(name, *file.file_name().unwrap().to_str().unwrap());
        self.ok(json!({ "op": "check_backup", "phrase": phrase }))
    }

    fn change_phrase(&mut self, former: &str, phrase: &str) -> Value {
        self.call(json!({ "op": "change_phrase", "former": former, "phrase": phrase }))
    }

    fn due(&mut self) -> Value {
        self.ok(json!({ "op": "state" }))["backup"]["due"].take()
    }

    /// Titles, notes and passwords as the window shows them.
    fn records(&mut self) -> Vec<[String; 3]> {
        let found = self.ok(json!({ "op": "list", "group": null, "query": "" }));
        let mut records = Vec::new();
        for row in found["rows"].as_array().unwrap() {
            let fields = ["Title", "Notes", "Password"].map(|field| {
                let value = self.ok(json!({ "op": "reveal", "id": row["id"], "field": field }));
                value.as_str().unwrap().to_owned()
            });
            records.push(fields);
        }
        records
    }

    /// The phone goes on from this version, under this phrase.
    fn phone(&self, version: &[u8], phrase: &str, field: &str, value: &str) -> Vec<u8> {
        let codec = E::default();
        let opened = codec.open(version, &with(phrase)).unwrap();
        let edit = Edit::SetField {
            entry: codec.outline(&opened).unwrap().entries[0].id,
            name: field.into(),
            value: value.to_owned().into(),
            protected: field == "Password",
        };
        let new = codec.edit(&opened, &[edit], 1_800_000_100).unwrap();
        codec.encode(&new, &with(phrase)).unwrap()
    }
}

/// Every file below the folder, with its name.
fn everything(folder: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let (mut found, mut waiting) = (Vec::new(), vec![folder.to_owned()]);
    while let Some(path) = waiting.pop() {
        if path.is_dir() {
            let entries = fs::read_dir(path).unwrap();
            waiting.extend(entries.map(|entry| entry.unwrap().path()));
            continue;
        }
        // Windows lets nobody read the file of the lock.
        let bytes = fs::read(&path).unwrap_or_default();
        found.push((path, bytes));
    }
    found
}

/// AC-1, AC-2, AC-5. On a real file, from the first backup to the one under the
/// new phrase.
#[test]
fn a_backup_opens_elsewhere_and_a_new_phrase_asks_for_another_one() {
    let mut trial = Trial::<Kdbx>::created();
    trial.add("Mail");
    assert_eq!(trial.due(), "none");
    trial.refused(json!({ "op": "back_up" }), "backup_folder");
    trial.copies();
    let first = trial.back_up();
    let found = trial.check(&first, PHRASE);
    assert_eq!(
        (&found["opens"], &found["same"]),
        (&json!(true), &json!(true))
    );
    let records = trial.records();

    // Another computer: nothing is there but the copy.
    let mut other = Trial::<Kdbx>::new();
    fs::copy(&first, other.file()).unwrap();
    other.pick(false, "demo.kdbx");
    assert_eq!(other.unlock_with(PHRASE)["session"], "open");
    assert_eq!(other.records(), records);

    // The database goes on: the copy is behind, and still a good one.
    trial.now = trial.now.after(60);
    trial.add("Shop");
    let found = trial.check(&first, PHRASE);
    assert_eq!(
        (&found["same"], &found["added"], &found["removed"]),
        (&json!(false), &json!(0), &json!(1))
    );
    let state = trial.ok(json!({ "op": "state" }));
    assert_eq!(state["backup"]["current"], false);
    assert_eq!(state["backup"]["due"], Value::Null);

    // The wrong phrase, too short a one and the same one change nothing.
    let before = fs::read(trial.file()).unwrap();
    for (former, phrase, code) in [
        ("another phrase", NEXT, "former_phrase"),
        (PHRASE, "short", "short_phrase"),
        (PHRASE, PHRASE, "same_phrase"),
    ] {
        let answer = trial.change_phrase(former, phrase);
        assert_eq!(answer["failure"]["code"], code, "{answer}");
        assert_eq!(answer["failure"]["saved"], "no");
    }
    assert_eq!(fs::read(trial.file()).unwrap(), before);

    let records = trial.records();
    let changed = trial.change_phrase(PHRASE, NEXT);
    assert_eq!(changed["ok"]["session"], "open", "{changed}");
    assert_eq!(changed["ok"]["backup"]["due"], "phrase");
    assert_eq!(changed["ok"]["returned"], false);
    let found = trial.check(&first, NEXT);
    assert_eq!(
        (&found["opens"], &found["phrase"]),
        (&json!(false), &json!(true))
    );
    assert_eq!(trial.check(&first, PHRASE)["opens"], true);
    let second = trial.back_up();
    assert_eq!(trial.check(&second, NEXT)["same"], true);
    // The session goes on with the new phrase.
    assert_eq!(trial.records(), records);
    trial.add("Work");
    trial.ok(json!({ "op": "lock" }));
    trial.refused(json!({ "op": "unlock", "phrase": PHRASE }), "wrong_phrase");
    assert_eq!(trial.unlock_with(NEXT)["session"], "open");
    assert_eq!(trial.records().len(), 3);

    // A damaged copy is not taken for one with another phrase.
    let mut bytes = fs::read(&second).unwrap();
    let middle = bytes.len() - 100;
    bytes[middle] ^= 1;
    fs::write(&second, bytes).unwrap();
    let found = trial.check(&second, NEXT);
    assert_eq!(
        (&found["damaged"], &found["phrase"]),
        (&json!(true), &json!(false))
    );

    trial.desk.close();
    let texts = trial.answers.join("\n");
    for phrase in [PHRASE, NEXT] {
        assert!(!texts.contains(phrase), "in an answer");
        for (path, bytes) in everything(&trial.folder) {
            let mut windows = bytes.windows(phrase.len());
            let found = windows.any(|part| part == phrase.as_bytes());
            assert!(!found, "{}", path.display());
        }
    }
}

#[test]
fn a_copy_grows_old_and_the_folder_is_remembered() {
    let mut trial = Trial::<Standin>::created();
    trial.add("Mail");
    // Next to the database it would look like a copy of a synchronization.
    trial.picks(&trial.folder.join("base"));
    trial.ok(json!({ "op": "backup_pick" }));
    trial.refused(json!({ "op": "back_up" }), "backup_place");
    let folder = trial.copies();
    trial.back_up();
    let lock_and_open = |trial: &mut Trial, days: u64| {
        trial.ok(json!({ "op": "lock" }));
        trial.now = trial.now.after(days * 24 * 60 * 60);
        trial.unlock_with(PHRASE)["backup"].take()
    };
    let backup = lock_and_open(&mut trial, 6);
    assert_eq!(backup["due"], Value::Null);
    assert_eq!(backup["saved"], 1_800_000_000);
    assert_eq!(lock_and_open(&mut trial, 2)["due"], "old");
    // Another start of the program knows the folder.
    trial.desk.close();
    let data = trial.folder.join("data");
    trial.desk = Desk::new(Standin, Fake::default(), data, trial.now).unwrap();
    trial.ok(json!({ "op": "recent", "index": 0 }));
    let state = trial.unlock_with(PHRASE);
    assert_eq!(state["backup"]["folder"], json!(folder.to_string_lossy()));
    trial.back_up();
    // A cancelled dialog changes nothing, and a folder that is gone is named.
    *trial.desk.host.picked.lock().unwrap() = None;
    assert_eq!(trial.ok(json!({ "op": "backup_pick" })), Value::Null);
    assert_eq!(trial.ok(json!({ "op": "check_pick" })), Value::Null);
    fs::rename(&folder, trial.folder.join("unplugged")).unwrap();
    trial.refused(json!({ "op": "back_up" }), "backup_folder");
    assert_eq!(trial.session(), "open");
    trial.picks(&folder.join("gone.kdbx"));
    trial.ok(json!({ "op": "check_pick" }));
    trial.refused(
        json!({ "op": "check_backup", "phrase": PHRASE }),
        "backup_unreadable",
    );
}

/// A database whose phrase was changed, and the version that the phone still has.
fn parted<E: Engine + Default>() -> (Trial<E>, Vec<u8>) {
    let mut trial = Trial::<E>::created();
    trial.add("Mail");
    let phone = fs::read(trial.file()).unwrap();
    trial.now = trial.now.after(60);
    let changed = trial.change_phrase(PHRASE, NEXT);
    assert_eq!(changed["ok"]["session"], "open", "{changed}");
    (trial, phone)
}

/// AC-4. The phone has gone on under the former phrase. That is no damage: the
/// window asks for the phrase, shows the change, and says what taking it does.
#[test]
fn a_change_under_the_former_phrase_is_asked_for_and_kept() {
    let (mut trial, phone) = parted::<Kdbx>();
    let arrived = trial.phone(&phone, PHRASE, "Notes", "from the phone");
    trial.ok(json!({ "op": "lock" }));
    fs::write(trial.file(), &arrived).unwrap();
    assert_eq!(trial.unlock_with(NEXT)["session"], "blocked");
    let found = trial.ok(json!({ "op": "versions" }));
    assert_eq!(
        found["asks"],
        json!({ "kind": "file", "name": null, "waits": false })
    );
    // The database does not open without an answer to this one.
    trial.refused(json!({ "op": "phrase_later" }), "internal");
    assert!(
        found["rows"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["damaged"] == false)
    );
    // A third phrase opens nothing, and the question stays.
    trial.refused(
        json!({ "op": "other_phrase", "phrase": "another phrase" }),
        "wrong_phrase",
    );
    let found = trial.ok(json!({ "op": "other_phrase", "phrase": PHRASE }));
    let choice = &found["choice"];
    assert_eq!(choice["items"].as_array().unwrap().len(), 1, "{choice}");
    assert_eq!(choice["items"][0]["name"], "Notes");
    assert_eq!(
        (&choice["only"], &choice["phrases"]),
        (&json!(0), &json!(true))
    );

    let version = choice["sides"][0]["id"].clone();
    let state = trial.ok(json!({ "op": "decide", "version": version }));
    assert_eq!(
        (&state["session"], &state["returned"]),
        (&json!("open"), &json!(true))
    );
    assert_eq!(trial.records()[0][1], "from the phone");
    // The whole database is under the former phrase, and that is not forgotten.
    trial.ok(json!({ "op": "lock" }));
    trial.refused(json!({ "op": "unlock", "phrase": NEXT }), "wrong_phrase");
    let state = trial.unlock_with(PHRASE);
    assert_eq!(state["returned"], true);
    let state = trial.change_phrase(PHRASE, NEXT)["ok"].take();
    assert_eq!(state["returned"], false);
    trial.ok(json!({ "op": "lock" }));
    assert_eq!(trial.unlock_with(NEXT)["returned"], false);
    assert_eq!(trial.records()[0][1], "from the phone");
}

/// AC-4. Both have changed something: the new phrase stays, and so does the change
/// of the phone. The owner may also begin with the former phrase, or the change may
/// come as a copy of a synchronization.
fn together(begins: &str, as_copy: bool) {
    let (mut trial, phone) = parted::<Kdbx>();
    let id = trial.ok(json!({ "op": "list", "group": null, "query": "" }))["rows"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(trial.change(&id, "changed here").get("ok").is_some());
    let arrived = trial.phone(&phone, PHRASE, "Notes", "from the phone");
    trial.ok(json!({ "op": "lock" }));
    let copy = trial.folder.join("base/demo (1).kdbx");
    fs::write(if as_copy { copy.clone() } else { trial.file() }, &arrived).unwrap();
    assert_eq!(trial.unlock_with(begins)["session"], "blocked");
    let found = trial.ok(json!({ "op": "versions" }));
    let kind = match (as_copy, begins == PHRASE) {
        (true, _) => "copy",
        (_, true) => "accepted",
        _ => "file",
    };
    assert_eq!(found["asks"]["kind"], kind, "{found}");
    let other = if begins == NEXT { PHRASE } else { NEXT };
    let found = trial.ok(json!({ "op": "other_phrase", "phrase": other }));
    let choice = &found["choice"];
    let items = choice["items"].as_array().unwrap();
    assert_eq!(items.len(), 2, "{choice}");
    // The version of this computer is offered as the base: it keeps the phrase.
    let ours = if as_copy { 0 } else { 1 };
    assert_eq!(choice["foundation"], ours);
    let answers: Vec<_> = items
        .iter()
        .map(|item| {
            if item["name"] == "Notes" {
                1 - ours
            } else {
                ours
            }
        })
        .collect();
    let plan = trial.ok(json!({ "op": "choice_plan", "foundation": ours, "answers": answers }));
    if as_copy {
        fs::rename(&copy, trial.folder.join("moved.kdbx")).unwrap();
    }
    let write = json!({ "op": "choice_write", "plan": plan["plan"], "drops": [] });
    let state = trial.ok(write);
    assert_eq!(
        (&state["session"], &state["returned"]),
        (&json!("open"), &json!(false))
    );
    assert_eq!(
        trial.records(),
        [["Mail", "from the phone", "changed here"]]
    );
    trial.ok(json!({ "op": "lock" }));
    assert_eq!(trial.unlock_with(NEXT)["session"], "open");
    assert_eq!(
        trial.records(),
        [["Mail", "from the phone", "changed here"]]
    );
}

#[test]
fn changes_under_two_phrases_come_together() {
    together(NEXT, false);
}

#[test]
fn changes_come_together_also_if_the_owner_begins_with_the_former_phrase() {
    together(PHRASE, false);
}

#[test]
fn a_copy_under_the_former_phrase_is_compared_as_well() {
    together(NEXT, true);
}

/// AC-4. A synchronization has put the change of the phone next to the database. It
/// is not lost if the owner has no phrase for it now, wherever its file goes.
#[test]
fn a_copy_under_the_former_phrase_waits_for_its_phrase() {
    let (mut trial, phone) = parted::<Kdbx>();
    let arrived = trial.phone(&phone, PHRASE, "Notes", "from the phone");
    trial.ok(json!({ "op": "lock" }));
    let copy = trial.folder.join("base/demo (1).kdbx");
    fs::write(&copy, &arrived).unwrap();
    let asked = |name: Value| json!({ "kind": if name.is_null() { "other" } else { "copy" }, "name": name, "waits": true });

    // Moved away before any answer, as the window once advised.
    assert_eq!(trial.unlock_with(NEXT)["session"], "blocked");
    let found = trial.ok(json!({ "op": "versions" }));
    assert_eq!(found["asks"], asked(json!("demo (1).kdbx")));
    let moved = trial.folder.join("moved.kdbx");
    fs::rename(&copy, &moved).unwrap();
    let found = trial.ok(json!({ "op": "versions" }));
    assert_eq!(found["asks"], asked(Value::Null), "{found}");
    let kept = |trial: &Trial<Kdbx>| {
        let states = everything(&trial.folder.join("data/state"));
        states.iter().any(|(_, bytes)| *bytes == arrived)
    };
    assert!(kept(&trial));

    // Closed without an answer, and then put off: the question comes each time.
    trial.ok(json!({ "op": "lock" }));
    fs::rename(&moved, &copy).unwrap();
    assert_eq!(trial.unlock_with(NEXT)["session"], "blocked");
    trial.ok(json!({ "op": "versions" }));
    let found = trial.ok(json!({ "op": "phrase_later" }));
    // The copy itself still stands in the way of a change.
    assert_eq!(found["asks"], Value::Null, "{found}");
    assert_eq!(found["copies"], json!(["demo (1).kdbx"]));
    assert_eq!(found["problems"][0]["code"], "wrong_phrase");
    fs::rename(&copy, &moved).unwrap();
    assert_eq!(trial.ok(json!({ "op": "versions" }))["session"], "open");
    assert_eq!(trial.records()[0][1], "first\nsecond");
    trial.add("Shop");
    trial.ok(json!({ "op": "lock" }));
    assert!(kept(&trial));

    assert_eq!(trial.unlock_with(NEXT)["session"], "blocked");
    let found = trial.ok(json!({ "op": "versions" }));
    assert_eq!(found["asks"], asked(Value::Null));
    let opened = trial.ok(json!({ "op": "phrase_later" }));
    assert_eq!(opened["session"], "open", "{opened}");
    trial.ok(json!({ "op": "lock" }));

    // The phrase is there at last: the usual comparison, with the change in it.
    trial.unlock_with(NEXT);
    trial.ok(json!({ "op": "versions" }));
    let found = trial.ok(json!({ "op": "other_phrase", "phrase": PHRASE }));
    let choice = &found["choice"];
    let notes = |item: &Value| item["name"] == "Notes";
    assert!(
        choice["items"].as_array().unwrap().iter().any(notes),
        "{choice}"
    );
    let own = choice["sides"][0]["id"].clone();
    assert_eq!(
        trial.ok(json!({ "op": "decide", "version": own }))["session"],
        "open"
    );
    trial.ok(json!({ "op": "lock" }));
    assert_eq!(trial.unlock_with(NEXT)["session"], "open");
}

/// Without the former phrase there is a way on, and the version stays.
#[test]
fn a_forgotten_former_phrase_does_not_block_the_database() {
    let (mut trial, phone) = parted::<Standin>();
    let arrived = trial.phone(&phone, PHRASE, "Notes", "from the phone");
    trial.ok(json!({ "op": "lock" }));
    fs::write(trial.file(), &arrived).unwrap();
    trial.unlock_with(NEXT);
    let rows = trial.versions();
    let own = rows.iter().find(|row| row["accepted"] == true).unwrap();
    let state = trial.ok(json!({ "op": "decide", "version": own["id"] }));
    assert_eq!(
        (&state["session"], &state["returned"]),
        (&json!("open"), &json!(false))
    );
    let states = everything(&trial.folder.join("data/state"));
    assert!(states.iter().any(|(_, bytes)| *bytes == arrived));
    trial.ok(json!({ "op": "lock" }));
    assert_eq!(trial.unlock_with(NEXT)["session"], "open");
}

/// The owner finds the phrase of the file right and is not told again.
#[test]
fn another_phrase_can_be_right() {
    let (mut trial, phone) = parted::<Standin>();
    trial.ok(json!({ "op": "lock" }));
    fs::write(trial.file(), trial.phone(&phone, PHRASE, "Notes", "x")).unwrap();
    trial.unlock_with(PHRASE);
    let own = trial.versions()[0]["id"].clone();
    let state = trial.ok(json!({ "op": "decide", "version": own }));
    assert_eq!(state["returned"], true);
    assert_eq!(trial.ok(json!({ "op": "phrase_right" }))["returned"], false);
    trial.ok(json!({ "op": "lock" }));
    assert_eq!(trial.unlock_with(PHRASE)["returned"], false);
}

#[cfg(unix)]
mod disturbed {
    use super::*;
    use pepper_vault_codec::{Browse, Difference, FormerGroup, ReadOnly, Refusal};
    use std::cell::RefCell;

    thread_local! {
        /// What happens before the next check of a file.
        pub static BEFORE: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) };
    }

    /// The stand-in, with something that happens in the middle of a write.
    #[derive(Clone, Copy, Default)]
    pub struct Disturbed;

    impl Codec for Disturbed {
        type Snapshot = <Standin as Codec>::Snapshot;

        fn open(&self, file: &[u8], key: &Key) -> std::result::Result<Self::Snapshot, Refusal> {
            Standin.open(file, key)
        }
        fn read_only(&self, snapshot: &Self::Snapshot) -> Option<ReadOnly> {
            Standin.read_only(snapshot)
        }
        fn read(
            &self,
            snapshot: &Self::Snapshot,
            entry: Uuid,
            field: &str,
        ) -> std::result::Result<Secret, Refusal> {
            Standin.read(snapshot, entry, field)
        }
        fn edit(
            &self,
            snapshot: &Self::Snapshot,
            edits: &[Edit],
            now: i64,
        ) -> std::result::Result<Self::Snapshot, Refusal> {
            Standin.edit(snapshot, edits, now)
        }
        fn encode(
            &self,
            snapshot: &Self::Snapshot,
            key: &Key,
        ) -> std::result::Result<Vec<u8>, Refusal> {
            Standin.encode(snapshot, key)
        }
        fn check(
            &self,
            file: &[u8],
            key: &Key,
            expected: &Self::Snapshot,
        ) -> std::result::Result<(), Refusal> {
            if let Some(happens) = BEFORE.with(RefCell::take) {
                happens();
            }
            Standin.check(file, key, expected)
        }
        fn compare(
            &self,
            before: &Self::Snapshot,
            after: &Self::Snapshot,
        ) -> std::result::Result<Vec<Difference>, Refusal> {
            Standin.compare(before, after)
        }
    }

    impl Browse for Disturbed {
        fn outline(&self, snapshot: &Self::Snapshot) -> std::result::Result<Outline, Refusal> {
            Standin.outline(snapshot)
        }
        fn former_groups(
            &self,
            snapshot: &Self::Snapshot,
        ) -> std::result::Result<Vec<FormerGroup>, Refusal> {
            Standin.former_groups(snapshot)
        }
    }

    impl Engine for Disturbed {
        fn create(&self, key: &Key, name: &str, now: i64) -> std::result::Result<Vec<u8>, Refusal> {
            Standin.create(key, name, now)
        }
    }
}
#[cfg(unix)]
use disturbed::{BEFORE, Disturbed};

#[cfg(unix)]
fn allow(folder: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(folder, fs::Permissions::from_mode(mode)).unwrap();
}

/// AC-3. The file that a failure leaves is named and is no backup.
#[cfg(unix)]
#[test]
fn a_backup_that_fails_names_the_file_that_is_left() {
    let mut trial = Trial::<Disturbed>::created();
    trial.add("Mail");
    let folder = trial.copies();
    let shut = folder.clone();
    BEFORE.set(Some(Box::new(move || allow(&shut, 0o555))));
    let failure = trial.refused(json!({ "op": "back_up" }), "backup_left");
    allow(&folder, 0o755);
    let left = failure["left"].as_str().unwrap();
    assert!(folder.join(left).exists(), "{failure}");
    assert_eq!(failure["saved"], "no");
    assert_eq!(trial.due(), "none");
    assert_eq!(trial.session(), "open");
    // Nothing is left of one that could not begin.
    allow(&folder, 0o555);
    let failure = trial.refused(json!({ "op": "back_up" }), "backup_failed");
    allow(&folder, 0o755);
    assert_eq!(failure.get("left"), None);
    assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);
    trial.back_up();
}

/// AC-3. Every failure of the change says which phrase opens the file, and that
/// phrase does.
#[cfg(unix)]
#[test]
fn a_failed_change_says_which_phrase_opens_the_file() {
    // Before the exchange: nothing is written.
    let mut trial = Trial::<Disturbed>::created();
    trial.add("Mail");
    let base = trial.folder.join("base");
    allow(&base, 0o555);
    let answer = trial.change_phrase(PHRASE, NEXT);
    allow(&base, 0o755);
    assert_eq!(answer["failure"]["opens"], "former", "{answer}");
    assert_eq!(answer["failure"]["saved"], "no");
    assert_eq!(trial.session(), "open");
    trial.add("Shop");
    trial.ok(json!({ "op": "lock" }));
    trial.refused(json!({ "op": "unlock", "phrase": NEXT }), "wrong_phrase");
    trial.unlock_with(PHRASE);

    // After it: the file has the new phrase, and the store could not accept it.
    let states = everything(&trial.folder.join("data/state"));
    let copies = states.iter().find_map(|(path, _)| {
        let folder = path.parent().unwrap();
        folder.ends_with("copies").then(|| folder.to_owned())
    });
    let copies = copies.unwrap();
    allow(&copies, 0o555);
    let answer = trial.change_phrase(PHRASE, NEXT);
    allow(&copies, 0o700);
    assert_eq!(answer["failure"]["opens"], "new", "{answer}");
    assert_eq!(answer["failure"]["code"], "phrase_unfinished");
    assert!(
        Standin
            .open(&fs::read(trial.file()).unwrap(), &with(NEXT))
            .is_ok()
    );
    // Both phrases are known, so one answer finishes the change. It is no return.
    assert_eq!(trial.session(), "blocked");
    let found = trial.ok(json!({ "op": "versions" }));
    let choice = &found["choice"];
    assert_eq!(choice["same"], true, "{found}");
    let version = choice["sides"][0]["id"].clone();
    let state = trial.ok(json!({ "op": "decide", "version": version }));
    assert_eq!(
        (&state["session"], &state["returned"]),
        (&json!("open"), &json!(false))
    );
    trial.ok(json!({ "op": "lock" }));
    trial.refused(json!({ "op": "unlock", "phrase": PHRASE }), "wrong_phrase");
    trial.unlock_with(NEXT);
    assert_eq!(trial.records().len(), 2);
}

/// An event while a phrase is changed or a backup is made ends the session after it.
#[test]
fn a_lock_ends_every_dialog_and_forgets_the_chosen_file() {
    let mut trial = Trial::<Standin>::created();
    trial.add("Mail");
    trial.copies();
    let file = trial.back_up();
    trial.picks(&file);
    trial.ok(json!({ "op": "check_pick" }));
    trial.desk.lock_now();
    for op in ["back_up", "backup_pick", "check_pick", "phrase_right"] {
        trial.refused(json!({ "op": op }), "not_open");
    }
    trial.refused(
        json!({ "op": "check_backup", "phrase": PHRASE }),
        "not_open",
    );
    trial.refused(
        json!({ "op": "other_phrase", "phrase": PHRASE }),
        "not_open",
    );
    trial.unlock_with(PHRASE);
    trial.refused(
        json!({ "op": "check_backup", "phrase": PHRASE }),
        "internal",
    );
}
