use super::*;
use crate::{Kdbx, Standin};
use std::sync::atomic::AtomicUsize;

const PHRASE: &str = "invented phrase 7319";
const MARKER: &str = "synthetic-marker-7319-Ж";

/// The dialog and the clipboard of a test.
#[derive(Default)]
struct Fake {
    picked: Mutex<Option<PathBuf>>,
    clipboard: Mutex<Option<String>>,
}

impl Clipboard for Fake {
    fn set(&self, text: &str) -> std::result::Result<(), String> {
        *self.clipboard.lock().unwrap() = Some(text.into());
        Ok(())
    }

    fn get(&self) -> std::result::Result<Option<String>, String> {
        Ok(self.clipboard.lock().unwrap().clone())
    }

    fn clear(&self) -> std::result::Result<(), String> {
        *self.clipboard.lock().unwrap() = None;
        Ok(())
    }
}

impl Host for Fake {
    fn pick(&self, _new: bool, _language: Language) -> Option<PathBuf> {
        self.picked.lock().unwrap().clone()
    }
}

struct Trial<E: Engine = Standin> {
    folder: PathBuf,
    desk: Desk<E, Fake>,
    now: Moment,
    answers: Vec<String>,
}

impl<E: Engine> Drop for Trial<E> {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.folder);
    }
}

impl<E: Engine + Default> Trial<E> {
    fn new() -> Self {
        static NUMBER: AtomicUsize = AtomicUsize::new(0);
        let number = NUMBER.fetch_add(1, Ordering::Relaxed);
        let folder = format!("pepper-vault-desk-{}-{number}", std::process::id());
        let folder = std::env::temp_dir().join(folder);
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(folder.join("base")).unwrap();
        let now = Moment::new(Duration::ZERO, Duration::from_secs(1_800_000_000));
        let desk = Desk::new(E::default(), Fake::default(), folder.join("data"), now).unwrap();
        Self {
            folder,
            desk,
            now,
            answers: Vec::new(),
        }
    }

    fn file(&self) -> PathBuf {
        self.folder.join("base/demo.kdbx")
    }

    fn call(&mut self, request: Value) -> Value {
        let answer = self.desk.call(request, self.now);
        self.answers.push(answer.to_string());
        answer
    }

    #[track_caller]
    fn ok(&mut self, request: Value) -> Value {
        let mut answer = self.call(request);
        assert!(answer.get("failure").is_none(), "{answer}");
        answer["ok"].take()
    }

    #[track_caller]
    fn refused(&mut self, request: Value, code: &str) -> Value {
        let mut answer = self.call(request);
        assert_eq!(answer["failure"]["code"], code, "{answer}");
        answer["failure"].take()
    }

    fn pick(&mut self, new: bool, file: &str) -> Value {
        let file = self.folder.join("base").join(file);
        *self.desk.host.picked.lock().unwrap() = Some(file);
        self.call(json!({ "op": "pick", "new": new }))
    }

    fn created() -> Self {
        Self::named("demo")
    }

    fn named(name: &str) -> Self {
        let mut trial = Self::new();
        assert_eq!(trial.pick(true, name)["ok"]["session"], "new");
        let state = trial.ok(json!({ "op": "create", "phrase": PHRASE }));
        assert_eq!(state["session"], "open");
        trial
    }

    #[track_caller]
    fn add(&mut self, title: &str) -> String {
        let group = self.ok(json!({ "op": "state" }))["root"].take();
        let entry = self.ok(json!({
            "op": "add", "group": group, "title": title, "username": "demo-user",
            "password": MARKER, "url": "https://example.com", "notes": "first\nsecond",
        }));
        entry.as_str().unwrap().to_owned()
    }

    fn change(&mut self, id: &str, value: &str) -> Value {
        let fields = json!([{ "name": "Password", "value": value }]);
        self.call(json!({ "op": "change", "id": id, "fields": fields }))
    }

    fn titles(&mut self, group: Option<&str>, query: &str) -> Vec<String> {
        let found = self.ok(json!({ "op": "list", "group": group, "query": query }));
        let rows = found["rows"].as_array().unwrap();
        let titles = rows.iter().map(|row| row["title"].as_str().unwrap().into());
        titles.collect()
    }

    fn session(&mut self) -> String {
        let state = self.ok(json!({ "op": "state" }));
        state["session"].as_str().unwrap().into()
    }

    /// Another program changes the only entry.
    fn foreign(&self, value: &str) {
        self.foreign_field("Notes", value, false);
    }

    fn foreign_field(&self, name: &str, value: &str, protected: bool) {
        let key = Key {
            passphrase: PHRASE.to_owned().into(),
            key_file: None,
        };
        let codec = E::default();
        let opened = codec.open(&fs::read(self.file()).unwrap(), &key).unwrap();
        let entry = codec.outline(&opened).unwrap().entries[0].id;
        let edit = Edit::SetField {
            entry,
            name: name.into(),
            value: value.to_owned().into(),
            protected,
        };
        let new = codec.edit(&opened, &[edit], 1).unwrap();
        fs::write(self.file(), codec.encode(&new, &key).unwrap()).unwrap();
    }
}

#[test]
fn a_database_is_made_filled_changed_and_opened_again() {
    let mut trial = Trial::<Standin>::created();
    let id = trial.add("Mail");
    let mark = |trial: &mut Trial| {
        trial.ok(json!({ "op": "entry", "id": id }))["fields"][2]["mark"].take()
    };
    let first = mark(&mut trial);
    assert!(first.is_string());
    assert_eq!(mark(&mut trial), first);
    assert!(trial.change(&id, "second value").get("ok").is_some());
    assert_ne!(mark(&mut trial), first);
    trial.add("Shop");
    trial.ok(json!({ "op": "lock" }));
    assert_eq!(trial.session(), "locked");
    trial.refused(
        json!({ "op": "list", "group": null, "query": "" }),
        "not_open",
    );
    trial.refused(
        json!({ "op": "unlock", "phrase": "another phrase" }),
        "wrong_phrase",
    );
    trial.ok(json!({ "op": "unlock", "phrase": PHRASE }));

    let reveal = json!({ "op": "reveal", "id": id, "field": "Password" });
    assert_eq!(trial.ok(reveal), "second value");
    assert_eq!(trial.titles(None, ""), ["Mail", "Shop"]);
    assert_eq!(trial.titles(None, "EXAMPLE shop"), ["Shop"]);
    let entry = trial.ok(json!({ "op": "entry", "id": id }));
    let notes = &entry["fields"][4];
    assert_eq!(
        (&notes["name"], &notes["value"]),
        (&json!("Notes"), &json!("first\nsecond"))
    );
    assert_eq!(entry["fields"][2]["value"], Value::Null);

    trial.ok(json!({ "op": "remove", "id": id }));
    assert_eq!(trial.titles(None, ""), ["Shop"]);
    assert_eq!(trial.titles(Some(&"07".repeat(16)), ""), ["Mail"]);
    trial.refused(json!({ "op": "remove", "id": id }), "invalid_edit");

    // Another start of the application knows the file.
    trial.desk.close();
    let data = trial.folder.join("data");
    trial.desk = Desk::new(Standin, Fake::default(), data, trial.now).unwrap();
    assert_eq!(
        trial.ok(json!({ "op": "state" }))["recent"],
        json!(["demo"])
    );
    trial.ok(json!({ "op": "recent", "index": 0 }));
    trial.ok(json!({ "op": "unlock", "phrase": PHRASE }));
    assert_eq!(trial.titles(None, ""), ["Shop"]);
}

/// The path of the owner on a real file, on every system of the build.
#[test]
fn a_real_database_keeps_everything_and_shows_nothing_in_its_file() {
    let mut trial = Trial::<Kdbx>::created();
    let id = trial.add("synthetic-title-7319");
    assert!(
        trial
            .change(&id, "first-line\nsecond-line")
            .get("ok")
            .is_some()
    );
    let file = fs::read(trial.file()).unwrap();
    assert!(file.starts_with(&[0x03, 0xd9, 0xa2, 0x9a, 0x67, 0xfb, 0x4b, 0xb5]));
    let texts = [
        MARKER,
        PHRASE,
        "synthetic-title",
        "demo-user",
        "example.com",
        "first-line",
    ];
    // The kept versions too.
    let mut files = vec![trial.folder.clone()];
    let mut read = 0;
    while let Some(path) = files.pop() {
        if path.is_dir() {
            files.extend(fs::read_dir(path).unwrap().map(|one| one.unwrap().path()));
            continue;
        }
        // Windows lets nobody read the file of the lock.
        let Ok(bytes) = fs::read(&path) else { continue };
        read += usize::from(bytes.starts_with(&file[..8]));
        for text in texts {
            let open = bytes
                .windows(text.len())
                .any(|part| part == text.as_bytes());
            assert!(!open, "{text} in {}", path.display());
        }
    }
    assert!(read >= 3, "the database and its earlier versions: {read}");

    trial.ok(json!({ "op": "lock" }));
    let wrong = json!({ "op": "unlock", "phrase": "another phrase" });
    assert_eq!(trial.refused(wrong, "wrong_phrase")["saved"], "no");
    trial.ok(json!({ "op": "unlock", "phrase": PHRASE }));
    let reveal = json!({ "op": "reveal", "id": id, "field": "Password" });
    assert_eq!(trial.ok(reveal), "first-line\nsecond-line");
    let entry = trial.ok(json!({ "op": "entry", "id": id }));
    assert_eq!(entry["fields"][4]["value"], "first\nsecond");
    assert_eq!(entry["modified"], trial.now.unix());

    // An open value is text in XML, which holds no control characters.
    let fields = json!([{ "name": "Notes", "value": "a\u{1}b" }]);
    let change = json!({ "op": "change", "id": id, "fields": fields });
    assert_eq!(trial.refused(change, "invalid_edit")["saved"], "no");
    let entry = trial.ok(json!({ "op": "entry", "id": id }));
    assert_eq!(entry["fields"][4]["value"], "first\nsecond");

    trial.foreign("from another program");
    let answer = trial.change(&id, "own value");
    assert_eq!(answer["failure"]["code"], "changed_elsewhere");
    let versions = trial.ok(json!({ "op": "versions" }));
    let mut versions = versions.as_array().unwrap().iter();
    let theirs = versions.find(|row| row["on_disk"] == true).unwrap();
    assert_eq!(theirs["changed"], 1);
    trial.ok(json!({ "op": "decide", "version": theirs["id"] }));
    let entry = trial.ok(json!({ "op": "entry", "id": id }));
    assert_eq!(entry["fields"][4]["value"], "from another program");

    trial.ok(json!({ "op": "remove", "id": id }));
    assert!(trial.titles(None, "").is_empty());
    let state = trial.ok(json!({ "op": "state" }));
    let mut groups = state["groups"].as_array().unwrap().iter();
    let bin = groups.find(|group| group["bin"] == true).unwrap();
    let bin = bin["id"].as_str().unwrap();
    assert_eq!(trial.titles(Some(bin), ""), ["synthetic-title-7319"]);
}

/// F-7. In a real file that another program wrote.
#[test]
fn a_password_without_the_flag_is_a_secret_and_keeps_its_field_as_it_is() {
    let mut trial = Trial::<Kdbx>::created();
    let id = trial.add("Mail");
    trial.foreign_field("Password", MARKER, false);
    trial.foreign_field("UserName", "private-user", true);
    // This program sees the file for the first time.
    trial.ok(json!({ "op": "lock" }));
    fs::remove_dir_all(trial.folder.join("data/state")).unwrap();
    trial.ok(json!({ "op": "unlock", "phrase": PHRASE }));

    let find = |entry: &Value, name: &str| {
        let mut fields = entry["fields"].as_array().unwrap().iter();
        fields.find(|field| field["name"] == name).unwrap().clone()
    };
    let entry = trial.ok(json!({ "op": "entry", "id": id }));
    for name in ["Password", "UserName"] {
        let field = find(&entry, name);
        assert_eq!(
            (&field["secret"], &field["value"]),
            (&json!(true), &Value::Null)
        );
        assert!(field["mark"].is_string());
    }
    // The list withholds a secret as well, and the search still finds it.
    let list = trial.ok(json!({ "op": "list", "group": null, "query": "private-user" }));
    let row = &list["rows"][0];
    assert_eq!(
        (&row["title"], &row["username"]),
        (&json!("Mail"), &Value::Null)
    );
    for answer in &trial.answers {
        assert!(
            !answer.contains(MARKER) && !answer.contains("private-user"),
            "{answer}"
        );
    }

    let reveal = json!({ "op": "reveal", "id": id, "field": "Password" });
    assert_eq!(trial.ok(reveal), MARKER);
    trial.ok(json!({ "op": "copy", "id": id, "field": "Password" }));
    assert_eq!(trial.desk.host.get().unwrap().as_deref(), Some(MARKER));
    trial.ok(json!({ "op": "lock" }));
    trial.desk.tick(trial.now.after(CLIPBOARD_SECONDS));
    assert_eq!(trial.desk.host.get().unwrap(), None);

    trial.ok(json!({ "op": "unlock", "phrase": PHRASE }));
    assert!(trial.change(&id, "second value").get("ok").is_some());
    let mut inner = trial.desk.inner();
    let entry = opened(&mut inner).ok().unwrap().entry(&id).ok().unwrap();
    let password = entry.fields.iter().find(|field| field.name == "Password");
    assert!(!password.unwrap().protected);
}

#[test]
fn without_a_recycle_bin_nothing_is_deleted() {
    let mut trial = Trial::<Standin>::named("no-bin");
    let id = trial.add("Mail");
    trial.refused(json!({ "op": "remove", "id": id }), "no_recycle_bin");
    assert_eq!(trial.titles(None, ""), ["Mail"]);
}

#[test]
fn a_new_database_never_takes_the_place_of_a_file() {
    let mut trial = Trial::<Standin>::new();
    fs::write(trial.file(), "someone's file").unwrap();
    assert_eq!(trial.pick(true, "demo.kdbx")["failure"]["code"], "exists");
    for name in ["demo 2.kdbx", "de"] {
        assert_eq!(trial.pick(true, name)["failure"]["code"], "similar_name");
    }
    assert_eq!(fs::read(trial.file()).unwrap(), b"someone's file");
    // It appears after the place was chosen.
    fs::remove_file(trial.file()).unwrap();
    trial.pick(true, "demo.kdbx");
    trial.refused(json!({ "op": "create", "phrase": "short" }), "short_phrase");
    fs::write(trial.file(), "someone's file").unwrap();
    trial.refused(json!({ "op": "create", "phrase": PHRASE }), "exists");
    assert_eq!(fs::read(trial.file()).unwrap(), b"someone's file");
}

#[test]
fn a_change_by_another_program_is_not_written_over() {
    for take_theirs in [true, false] {
        let mut trial = Trial::<Standin>::created();
        let id = trial.add("Mail");
        trial.foreign("from another program");
        let theirs = fs::read(trial.file()).unwrap();
        let answer = trial.change(&id, "own value");
        assert_eq!(answer["failure"]["code"], "changed_elsewhere");
        assert_eq!(answer["failure"]["saved"], "no");
        assert_eq!(fs::read(trial.file()).unwrap(), theirs);
        assert_eq!(trial.session(), "blocked");

        // The same after a new start, and nothing is shown before the choice.
        trial.ok(json!({ "op": "lock" }));
        trial.ok(json!({ "op": "unlock", "phrase": PHRASE }));
        assert_eq!(trial.session(), "blocked");
        trial.refused(json!({ "op": "entry", "id": id }), "changed_elsewhere");
        let versions = trial.ok(json!({ "op": "versions" }));
        let versions = versions.as_array().unwrap().clone();
        assert_eq!(versions.len(), 2);
        let theirs = versions.iter().find(|row| row["on_disk"] == true).unwrap();
        let ours = versions.iter().find(|row| row["accepted"] == true).unwrap();
        assert_eq!(
            (&theirs["changed"], &theirs["added"]),
            (&json!(1), &json!(0))
        );
        let version = if take_theirs { theirs } else { ours };
        let state = trial.ok(json!({ "op": "decide", "version": version["id"] }));
        assert_eq!(state["session"], "open");
        let entry = trial.ok(json!({ "op": "entry", "id": id }));
        let expected = match take_theirs {
            true => "from another program",
            false => "first\nsecond",
        };
        assert_eq!(entry["fields"][4]["value"], expected);
        assert!(trial.change(&id, "own value").get("ok").is_some());
    }
}

#[test]
fn a_file_that_is_gone_comes_back_from_the_copy() {
    let mut trial = Trial::<Standin>::created();
    trial.add("Mail");
    trial.ok(json!({ "op": "lock" }));
    fs::remove_file(trial.file()).unwrap();
    trial.ok(json!({ "op": "unlock", "phrase": "another phrase" }));
    trial.refused(json!({ "op": "versions" }), "wrong_phrase");
    trial.ok(json!({ "op": "unlock", "phrase": PHRASE }));
    let versions = trial.ok(json!({ "op": "versions" }));
    trial.ok(json!({ "op": "decide", "version": versions[0]["id"] }));
    assert_eq!(trial.titles(None, ""), ["Mail"]);
}

#[test]
fn a_copied_value_leaves_the_clipboard_if_it_is_still_there() {
    let mut trial = Trial::<Standin>::created();
    let id = trial.add("Mail");
    let copy = json!({ "op": "copy", "id": id, "field": "Password" });
    let held = |trial: &Trial| trial.desk.host.get().unwrap();
    trial.ok(copy.clone());
    assert_eq!(held(&trial).as_deref(), Some(MARKER));
    trial.desk.tick(trial.now.after(CLIPBOARD_SECONDS - 1));
    assert_eq!(held(&trial).as_deref(), Some(MARKER));
    // Locking does not stop the clock.
    trial.ok(json!({ "op": "lock" }));
    trial.desk.tick(trial.now.after(CLIPBOARD_SECONDS));
    assert_eq!(held(&trial), None);

    trial.ok(json!({ "op": "unlock", "phrase": PHRASE }));
    trial.ok(copy.clone());
    trial.desk.host.set("something of the owner").unwrap();
    trial.desk.tick(trial.now.after(CLIPBOARD_SECONDS));
    assert_eq!(held(&trial).as_deref(), Some("something of the owner"));

    // What the page shows or edits goes the same way.
    trial.ok(json!({ "op": "copy_shown", "text": "a part" }));
    assert_eq!(held(&trial).as_deref(), Some("a part"));
    trial.desk.tick(trial.now.after(CLIPBOARD_SECONDS));
    assert_eq!(held(&trial), None);

    trial.ok(copy);
    trial.desk.close();
    assert_eq!(held(&trial), None);
}

#[test]
fn five_idle_minutes_lock() {
    let mut trial = Trial::<Standin>::created();
    let id = trial.add("Mail");
    let start = trial.now;
    trial.now = start.after(IDLE_SECONDS - 1);
    assert!(!trial.desk.tick(trial.now));
    trial.ok(json!({ "op": "touch" }));
    // Asking for the state is not activity.
    trial.now = start.after(2 * IDLE_SECONDS - 2);
    assert_eq!(trial.session(), "open");
    trial.now = start.after(2 * IDLE_SECONDS - 1);
    assert!(trial.desk.tick(trial.now));
    assert_eq!(trial.session(), "locked");

    // After a sleep only the clock on the wall has moved, and the request
    // comes before the next tick.
    trial.ok(json!({ "op": "unlock", "phrase": PHRASE }));
    trial.now.wall += Duration::from_secs(IDLE_SECONDS + 60);
    trial.refused(
        json!({ "op": "reveal", "id": id, "field": "Password" }),
        "not_open",
    );
}

#[test]
fn a_second_long_request_is_refused_while_one_works() {
    let mut trial = Trial::<Standin>::created();
    let id = trial.add("Mail");
    let work = trial.desk.work().ok().unwrap();
    // The window asks this before it closes.
    assert!(trial.desk.working());
    let ask = |request| trial.desk.call(request, trial.now);
    assert_eq!(ask(json!({ "op": "state" }))["ok"]["session"], "working");
    for request in [
        json!({ "op": "remove", "id": id }),
        json!({ "op": "lock" }),
        json!({ "op": "pick", "new": true }),
    ] {
        assert_eq!(ask(request)["failure"]["code"], "busy");
    }
    assert!(!trial.desk.tick(trial.now.after(IDLE_SECONDS)));
    drop(work);
    assert!(trial.change(&id, "x").get("ok").is_some());
}

#[test]
fn values_and_the_phrase_stay_out_of_answers_failures_and_settings() {
    let mut trial = Trial::<Standin>::created();
    let id = trial.add("Mail");
    trial.ok(json!({ "op": "list", "group": null, "query": "" }));
    trial.ok(json!({ "op": "entry", "id": id }));
    trial.ok(json!({ "op": "copy", "id": id, "field": "Password" }));
    trial.ok(json!({ "op": "copy_shown", "text": MARKER }));
    // Requests that fail in every place where they can carry a value.
    trial.refused(json!({ "op": MARKER }), "internal");
    trial.refused(
        json!({ "op": "unlock", "phrase": { "a": MARKER } }),
        "internal",
    );
    trial.refused(json!({ "op": "unlock", "phrase": MARKER }), "not_open");
    trial.refused(
        json!({ "op": "reveal", "id": id, "field": MARKER }),
        "not_found",
    );
    let fields = json!([{ "name": "Other", "value": MARKER }]);
    trial.refused(
        json!({ "op": "change", "id": id, "fields": fields }),
        "invalid_edit",
    );
    trial.foreign("from another program");
    trial.change(&id, MARKER);
    trial.ok(json!({ "op": "versions" }));
    trial.ok(json!({ "op": "lock" }));
    trial.ok(json!({ "op": "unlock", "phrase": MARKER }));
    trial.refused(json!({ "op": "versions" }), "wrong_phrase");
    let settings = fs::read_to_string(trial.folder.join("data/settings.json")).unwrap();
    trial.answers.push(settings);
    for answer in &trial.answers {
        assert!(!answer.contains("synthetic-marker"), "{answer}");
        assert!(!answer.contains(PHRASE), "{answer}");
    }
}
