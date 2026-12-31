use super::*;
use crate::{Kdbx, Standin};
use pepper_vault_codec::Codec;
use std::sync::atomic::AtomicUsize;

mod choosing;
mod importing;
mod safety;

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
    fn pick(&self, _what: Pick, _language: Language) -> Option<PathBuf> {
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

    /// Like the page, says which event it knows of.
    fn call(&mut self, mut request: Value) -> Value {
        if request.get("locks").is_none() {
            request["locks"] = json!(self.desk.locks.load(Ordering::SeqCst));
        }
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

    /// The versions that can be taken whole: the two that are compared, or those
    /// of the list.
    #[track_caller]
    fn versions(&mut self) -> Vec<Value> {
        let answer = self.ok(json!({ "op": "versions" }));
        if let Some(rows) = answer["rows"].as_array().filter(|rows| !rows.is_empty()) {
            return rows.clone();
        }
        let sides = answer["choice"]["sides"].as_array().unwrap().iter();
        let row = |(at, side): (usize, &Value)| {
            let accepted = side["kind"] == "accepted" || side["kind"] == "both";
            json!({ "id": side["id"], "on_disk": at == 0, "accepted": accepted })
        };
        sides.enumerate().map(row).collect()
    }

    /// Another program changes the only entry.
    fn foreign(&self, value: &str) {
        self.foreign_field("Notes", value, false);
    }

    fn foreign_field(&self, name: &str, value: &str, protected: bool) {
        self.foreign_edits(|outline| {
            vec![Edit::SetField {
                entry: outline.entries[0].id,
                name: name.into(),
                value: value.to_owned().into(),
                protected,
            }]
        });
    }

    fn foreign_edits(&self, edits: impl Fn(&Outline) -> Vec<Edit>) {
        let codec = E::default();
        let opened = self.on_disk();
        let edits = edits(&codec.outline(&opened).unwrap());
        let new = codec.edit(&opened, &edits, 1).unwrap();
        fs::write(self.file(), codec.encode(&new, &key()).unwrap()).unwrap();
    }

    /// What the file holds, read apart from the application.
    fn on_disk(&self) -> E::Snapshot {
        let file = fs::read(self.file()).unwrap();
        E::default().open(&file, &key()).unwrap()
    }

    /// This program sees the file for the first time.
    fn first_look(&mut self) {
        self.ok(json!({ "op": "lock" }));
        fs::remove_dir_all(self.folder.join("data/state")).unwrap();
        assert_eq!(unlock(self)["session"], "open");
    }

    #[track_caller]
    fn add_group(&mut self, parent: &Value, name: &str) -> Value {
        self.ok(json!({ "op": "add_group", "parent": parent, "name": name }))["created"].take()
    }

    /// The groups as the page gets them: the name and the name of the parent.
    fn groups(&mut self) -> Vec<(String, String)> {
        let groups = self.ok(json!({ "op": "state" }))["groups"].take();
        let groups = groups.as_array().unwrap();
        let name = |id: &Value| {
            let group = groups.iter().find(|group| group["id"] == *id);
            group.map_or("", |group| group["name"].as_str().unwrap())
        };
        let pair = |group: &Value| (name(&group["id"]).into(), name(&group["parent"]).into());
        groups.iter().map(pair).collect()
    }

    fn root_and_bin(&mut self) -> (Value, Value) {
        let mut state = self.ok(json!({ "op": "state" }));
        let mut groups = state["groups"].as_array().unwrap().iter();
        let bin = groups.find(|group| group["bin"] == true).unwrap()["id"].clone();
        (state["root"].take(), bin)
    }
}

fn key() -> Key {
    Key {
        passphrase: PHRASE.to_owned().into(),
        key_file: None,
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
    let versions = trial.versions();
    let theirs = versions.iter().find(|row| row["on_disk"] == true).unwrap();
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
    trial.first_look();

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

/// WP-APP-22, F-1. In a real file, and in the one of the stand-in.
#[test]
fn a_setting_that_was_in_the_open_is_a_secret_once_it_is_entered_here() {
    entered_as_a_secret(Trial::<Kdbx>::created());
    entered_as_a_secret(Trial::<Standin>::created());
}

fn entered_as_a_secret<E: Engine + Default>(mut trial: Trial<E>) {
    let id = trial.add("Settings");
    trial.foreign_field("TOKEN", "in-the-open", false);
    trial.foreign_field("OTHER", "in-the-open", false);
    trial.first_look();
    let field = |trial: &mut Trial<E>, name: &str| {
        let entry = trial.ok(json!({ "op": "entry", "id": id }));
        let mut fields = entry["fields"].as_array().unwrap().iter();
        fields.find(|field| field["name"] == name).unwrap().clone()
    };
    assert_eq!(field(&mut trial, "TOKEN")["value"], "in-the-open");
    trial.ok(json!({ "op": "set_setting", "id": id, "name": "TOKEN", "value": MARKER }));
    let shown = field(&mut trial, "TOKEN");
    assert_eq!(
        (&shown["secret"], &shown["value"]),
        (&json!(true), &Value::Null)
    );
    assert!(trial.answers.iter().all(|answer| !answer.contains(MARKER)));
    // The others stay as they are.
    assert_eq!(field(&mut trial, "OTHER")["value"], "in-the-open");
    let reveal = json!({ "op": "reveal", "id": id, "field": "TOKEN" });
    assert_eq!(trial.ok(reveal), MARKER);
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
        let versions = trial.versions();
        assert_eq!(versions.len(), 2);
        let theirs = versions.iter().find(|row| row["on_disk"] == true).unwrap();
        let ours = versions.iter().find(|row| row["accepted"] == true).unwrap();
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
    let versions = trial.versions();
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
    trial.versions();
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

fn unlock<E: Engine + Default>(trial: &mut Trial<E>) -> Value {
    trial.ok(json!({ "op": "unlock", "phrase": PHRASE }))
}

fn copies(trial: &Trial<impl Engine>) -> Vec<Vec<u8>> {
    let mut found = Vec::new();
    for state in fs::read_dir(trial.folder.join("data/state")).unwrap() {
        let Ok(names) = fs::read_dir(state.unwrap().path().join("copies")) else {
            continue;
        };
        found.extend(names.map(|name| fs::read(name.unwrap().path()).unwrap()));
    }
    found
}

/// Sleep, the locked screen and another user come in here.
#[test]
fn an_event_of_the_system_locks_and_clears_like_the_button() {
    for button in [true, false] {
        let mut trial = Trial::<Standin>::created();
        let id = trial.add("Mail");
        trial.ok(json!({ "op": "copy", "id": id, "field": "Password" }));
        match button {
            true => assert_eq!(trial.ok(json!({ "op": "lock" }))["clipboard"], false),
            false => assert!(trial.desk.lock_now()),
        }
        assert_eq!(trial.desk.host.get().unwrap(), None);
        assert_eq!(trial.session(), "locked");
        trial.refused(json!({ "op": "entry", "id": id }), "not_open");
        // It does not lock what is opened later.
        unlock(&mut trial);
        assert!(trial.change(&id, "second value").get("ok").is_some());
        assert_eq!(trial.session(), "open");

        // Something of the owner stays, and so does a choice of version.
        trial.desk.host.set("something of the owner").unwrap();
        trial.foreign("from another program");
        trial.change(&id, "own value");
        assert_eq!(trial.session(), "blocked");
        assert!(trial.desk.lock_now());
        assert_eq!(trial.session(), "locked");
        assert!(trial.desk.host.get().unwrap().is_some());
    }
    let trial = Trial::<Standin>::new();
    assert!(trial.desk.lock_now(), "nothing is open, and nothing breaks");
}

/// On a real file. The request stops where it needs the session, until the
/// event has come.
#[test]
fn an_event_during_a_request_waits_for_its_end_and_locks_then() {
    let mut trial = Trial::<Kdbx>::created();
    let id = trial.add("Mail");
    let during = |trial: &mut Trial<Kdbx>, mut request: Value| {
        request["locks"] = trial.ok(json!({ "op": "state" }))["locks"].take();
        let (desk, now) = (&trial.desk, trial.now);
        let answer = std::thread::scope(|scope| {
            let session = desk.inner();
            let work = scope.spawn(|| desk.call(request, now));
            while !desk.working() {
                std::thread::yield_now();
            }
            assert!(!desk.lock_now(), "it must not wait for the request");
            drop(session);
            work.join().unwrap()
        });
        assert_eq!(trial.session(), "locked");
        answer
    };
    let change = |value: &str| {
        let fields = json!([{ "name": "Password", "value": value }]);
        json!({ "op": "change", "id": id, "fields": fields })
    };
    let reveal = json!({ "op": "reveal", "id": id, "field": "Password" });
    assert_eq!(during(&mut trial, change("second value"))["ok"], id);
    unlock(&mut trial);
    assert_eq!(trial.ok(reveal.clone()), "second value");
    // An answer that says how things are says that it is locked.
    let other = trial.add("Shop");
    let answer = during(&mut trial, json!({ "op": "remove", "id": other }));
    assert_eq!(answer["ok"]["session"], "locked");
    unlock(&mut trial);
    assert_eq!(trial.titles(None, ""), ["Mail"]);

    // A refusal is told as one, and the other version is not written over.
    trial.foreign("from another program");
    let theirs = fs::read(trial.file()).unwrap();
    let answer = during(&mut trial, change("third value"));
    let failure = &answer["failure"];
    assert_eq!(
        (&failure["code"], &failure["saved"]),
        (&json!("changed_elsewhere"), &json!("no"))
    );
    assert_eq!(fs::read(trial.file()).unwrap(), theirs);

    // Opening does not leave it open.
    let open = json!({ "op": "unlock", "phrase": PHRASE });
    assert_eq!(during(&mut trial, open)["failure"]["code"], "interrupted");
}

fn earlier_versions<E: Engine + Default>() {
    let mut trial = Trial::<E>::created();
    let start = trial.now;
    let id = trial.add("Mail");
    trial.now = start.after(60);
    assert!(trial.change(&id, "second value").get("ok").is_some());
    trial.now = start.after(120);
    trial.add("Shop");

    let history = json!({ "op": "history" });
    let rows = trial.ok(history.clone());
    let dates: Vec<_> = rows
        .as_array()
        .unwrap()
        .iter()
        .map(|r| &r["saved"])
        .collect();
    let at = |seconds| json!(start.after(seconds).unix());
    assert_eq!(dates, [&at(120), &at(60), &at(0), &at(0)]);
    assert_eq!(rows[0]["current"], true);
    assert_eq!(rows[2]["current"], false);

    // The first save, and what going back to it would do.
    let version = rows[2]["id"].clone();
    let found = trial.ok(json!({ "op": "compare", "version": version }));
    assert_eq!(
        found,
        json!({ "opens": true, "added": 0, "removed": 1, "changed": 1, "groups": false })
    );
    let state = trial.ok(json!({ "op": "restore", "version": version }));
    assert_eq!(state["session"], "open");
    trial.ok(json!({ "op": "lock" }));
    unlock(&mut trial);
    let reveal = json!({ "op": "reveal", "id": id, "field": "Password" });
    assert_eq!(trial.ok(reveal.clone()), MARKER);
    assert_eq!(trial.titles(None, ""), ["Mail"]);

    // The replaced version is in the list, and there is a way back to it.
    let after = trial.ok(history);
    assert_eq!(after.as_array().unwrap().len(), 4);
    assert_eq!(
        (&after[0]["id"], &after[0]["current"]),
        (&version, &json!(true))
    );
    assert_eq!(after[1]["id"], rows[0]["id"]);
    trial.ok(json!({ "op": "restore", "version": after[1]["id"] }));
    assert_eq!(trial.ok(reveal), "second value");
    assert_eq!(trial.titles(None, ""), ["Mail", "Shop"]);
    // And the next save goes on from there.
    assert!(trial.change(&id, "third value").get("ok").is_some());
}

#[test]
fn the_owner_goes_back_to_an_earlier_version() {
    earlier_versions::<Standin>();
}

#[test]
fn the_owner_goes_back_to_an_earlier_version_of_a_real_file() {
    earlier_versions::<Kdbx>();
}

#[test]
fn a_version_is_not_restored_over_a_change_by_another_program() {
    let mut trial = Trial::<Standin>::created();
    trial.add("Mail");
    let rows = trial.ok(json!({ "op": "history" }));
    let restore = json!({ "op": "restore", "version": rows[1]["id"] });
    trial.refused(
        json!({ "op": "restore", "version": "0".repeat(64) }),
        "version_gone",
    );
    assert_eq!(trial.session(), "open");
    trial.foreign("from another program");
    let theirs = fs::read(trial.file()).unwrap();
    trial.refused(restore, "changed_elsewhere");
    assert_eq!(trial.session(), "blocked");
    assert_eq!(fs::read(trial.file()).unwrap(), theirs);
    // The list finds such a change as well.
    let versions = trial.versions();
    trial.ok(json!({ "op": "decide", "version": versions[1]["id"] }));
    trial.foreign("once more");
    trial.refused(json!({ "op": "history" }), "changed_elsewhere");
    assert_eq!(trial.session(), "blocked");
}

#[test]
fn versions_without_a_date_are_listed_all_the_same() {
    let mut trial = Trial::<Standin>::created();
    trial.add("Mail");
    for state in fs::read_dir(trial.folder.join("data/state")).unwrap() {
        let path = state.unwrap().path();
        if path.extension().is_some_and(|ending| ending == "dates") {
            // An interrupted line and nothing else.
            fs::write(path, "0123").unwrap();
        }
    }
    trial.add("Shop");
    let rows = trial.ok(json!({ "op": "history" }));
    assert_eq!(rows.as_array().unwrap().len(), 3);
    assert_eq!(rows[0]["saved"], trial.now.unix());
    assert_eq!(rows[2]["saved"], Value::Null);
}

fn broken_file<E: Engine + Default>() {
    let damages: [fn(Vec<u8>) -> Vec<u8>; 3] = [
        |file| file[..file.len() / 2].to_vec(),
        |_| b"something else".to_vec(),
        |_| Vec::new(),
    ];
    let mut trial = Trial::<E>::created();
    trial.add("Mail");
    let good = fs::read(trial.file()).unwrap();
    for damage in damages.map(Some).into_iter().chain([None]) {
        trial.ok(json!({ "op": "lock" }));
        let broken = damage.map(|damage| damage(good.clone()));
        match &broken {
            Some(bytes) => fs::write(trial.file(), bytes).unwrap(),
            None => fs::remove_file(trial.file()).unwrap(),
        }
        assert_eq!(unlock(&mut trial)["session"], "blocked");
        let versions = trial.versions();
        let on_disk = versions.iter().find(|row| row["on_disk"] == true);
        assert_eq!(on_disk.is_some(), broken.is_some());
        assert!(on_disk.is_none_or(|row| row["opens"] == false));
        let ours = versions.iter().find(|row| row["accepted"] == true).unwrap();
        assert_eq!(
            (&ours["opens"], &ours["saved"]),
            (&json!(true), &json!(trial.now.unix()))
        );
        // Until the owner has chosen, the file stays as it is.
        assert_eq!(fs::read(trial.file()).ok(), broken);
        trial.ok(json!({ "op": "decide", "version": ours["id"] }));
        assert_eq!(trial.titles(None, ""), ["Mail"]);
        assert_eq!(fs::read(trial.file()).unwrap(), good);
        if let Some(broken) = broken {
            assert!(copies(&trial).contains(&broken), "the damaged file is gone");
        }
    }
}

#[test]
fn a_damaged_or_missing_file_comes_back_and_the_damaged_one_is_kept() {
    broken_file::<Standin>();
}

#[test]
fn a_damaged_or_missing_real_file_comes_back_and_the_damaged_one_is_kept() {
    broken_file::<Kdbx>();
}

/// The latest copy is gone as well: the one before it is offered.
#[test]
fn without_the_copy_of_the_last_version_the_one_before_it_is_offered() {
    for (missing, registry) in [(true, true), (false, true), (true, false)] {
        let mut trial = Trial::<Standin>::created();
        trial.add("Mail");
        trial.now = trial.now.after(60);
        trial.add("Shop");
        let rows = trial.ok(json!({ "op": "history" }));
        trial.ok(json!({ "op": "lock" }));
        let states = fs::read_dir(trial.folder.join("data/state")).unwrap();
        let mut states = states.map(|state| state.unwrap().path());
        let state = states.find(|path| path.is_dir()).unwrap();
        let last = format!("{}.kdbx", rows[0]["id"].as_str().unwrap());
        fs::remove_file(state.join("copies").join(last)).unwrap();
        if !registry {
            fs::remove_file(state.join("registry.sqlite")).unwrap();
        }
        match missing {
            true => fs::remove_file(trial.file()).unwrap(),
            false => fs::write(trial.file(), "damaged").unwrap(),
        }
        trial.ok(json!({ "op": "unlock", "phrase": "another phrase" }));
        trial.refused(json!({ "op": "versions" }), "wrong_phrase");
        unlock(&mut trial);
        let versions = trial.versions();
        let mut good = versions.iter();
        let good = good.find(|row| row["opens"] == true).unwrap();
        assert_eq!(good["id"], rows[1]["id"]);
        trial.ok(json!({ "op": "decide", "version": good["id"] }));
        assert_eq!(trial.titles(None, ""), ["Mail"]);
    }
}

/// F-1. The page has sent the request and the event comes before it is taken:
/// whatever would open a database then is refused.
#[test]
fn a_request_from_before_an_event_opens_nothing() {
    let mut trial = Trial::<Kdbx>::created();
    trial.add("Mail");
    let sent = |trial: &mut Trial<Kdbx>, mut request: Value| {
        request["locks"] = trial.ok(json!({ "op": "state" }))["locks"].take();
        assert!(trial.desk.lock_now());
        trial.refused(request, "interrupted");
        assert!(!trial.desk.tick(trial.now), "nothing is left to lock");
    };
    trial.ok(json!({ "op": "lock" }));
    let open = json!({ "op": "unlock", "phrase": PHRASE });
    sent(&mut trial, open.clone());
    assert_eq!(trial.session(), "locked");
    // The owner enters the phrase again.
    assert_eq!(unlock(&mut trial)["session"], "open");

    trial.foreign("from another program");
    let theirs = fs::read(trial.file()).unwrap();
    trial.ok(json!({ "op": "lock" }));
    assert_eq!(unlock(&mut trial)["session"], "blocked");
    let versions = trial.versions();
    let choice = json!({ "op": "decide", "version": versions[1]["id"] });
    sent(&mut trial, choice);
    assert_eq!(trial.session(), "locked");
    assert_eq!(fs::read(trial.file()).unwrap(), theirs);

    trial.ok(json!({ "op": "back" }));
    trial.pick(true, "other.kdbx");
    sent(&mut trial, json!({ "op": "create", "phrase": PHRASE }));
    assert_eq!(trial.session(), "new");
    assert!(!trial.folder.join("base/other.kdbx").exists());
}

fn groups_are_made_and_renamed<E: Engine + Default>() {
    let mut trial = Trial::<E>::created();
    let (root, bin) = trial.root_and_bin();
    let cards = trial.add_group(&root, "Cards");
    let name = " <b>Карты</b> & \"co\" ";
    let inner = trial.add_group(&cards, "Inner");
    let rename =
        |group: &Value, name: &str| json!({ "op": "rename_group", "group": group, "name": name });
    trial.ok(rename(&cards, name));

    // Neither the root nor the bin, no empty name, nothing in the bin.
    trial.refused(rename(&root, "x"), "invalid_edit");
    trial.refused(rename(&bin, "x"), "invalid_edit");
    trial.refused(rename(&inner, ""), "invalid_edit");
    trial.refused(rename(&json!("ab".repeat(16)), "x"), "not_found");
    let add = |parent: &Value| json!({ "op": "add_group", "parent": parent, "name": "x" });
    trial.refused(add(&bin), "invalid_edit");
    trial.refused(add(&json!("ab".repeat(16))), "not_found");

    trial.ok(json!({ "op": "lock" }));
    unlock(&mut trial);
    let groups = trial.groups();
    assert_eq!(groups.len(), 4);
    assert!(groups.contains(&(name.into(), "demo".into())), "{groups:?}");
    assert!(
        groups.contains(&("Inner".into(), name.into())),
        "{groups:?}"
    );

    // A version from before differs in its groups alone.
    let rows = trial.ok(json!({ "op": "history" }));
    for version in [&rows[1], &rows[2], &rows[3]] {
        let compare = json!({ "op": "compare", "version": version["id"] });
        let found = trial.ok(compare);
        let same = json!({ "opens": true, "added": 0, "removed": 0, "changed": 0, "groups": true });
        assert_eq!(found, same);
    }
}

#[test]
fn groups_are_made_and_renamed_and_stay() {
    groups_are_made_and_renamed::<Standin>();
}

#[test]
fn groups_are_made_and_renamed_and_stay_in_a_real_file() {
    groups_are_made_and_renamed::<Kdbx>();
}

/// Fields, attachments and earlier versions: a comparison of the whole files
/// finds the new place of the entry and nothing else.
#[test]
fn a_moved_entry_of_a_real_file_keeps_everything() {
    let mut trial = Trial::<Kdbx>::created();
    let id = trial.add("Mail");
    assert!(trial.change(&id, "second value").get("ok").is_some());
    trial.foreign_edits(|outline| {
        vec![Edit::SetAttachment {
            entry: outline.entries[0].id,
            name: "note.txt".into(),
            content: MARKER.to_owned().into(),
        }]
    });
    trial.first_look();
    let (root, bin) = trial.root_and_bin();
    let cards = trial.add_group(&root, "Cards");
    let entry = uuid(&id).ok().unwrap();
    let only_moved = |before: &_, after: &_| {
        let found = Kdbx.compare(before, after).unwrap();
        assert!(!found.is_empty());
        for difference in found {
            let place = &difference.place;
            let moved = matches!(place, Changed::Entry { entry: at, .. } if *at == entry);
            // The time of the move and the former group.
            assert!(moved || *place == Changed::Metadata(entry), "{place:?}");
        }
    };
    let before = trial.on_disk();
    let to = |group: &Value| json!({ "op": "move", "id": id, "group": group });
    trial.ok(to(&cards));
    only_moved(&before, &trial.on_disk());
    trial.ok(json!({ "op": "lock" }));
    unlock(&mut trial);
    assert_eq!(trial.titles(cards.as_str(), ""), ["Mail"]);
    assert!(trial.titles(root.as_str(), "").is_empty());
    let shown = trial.ok(json!({ "op": "entry", "id": id }));
    assert_eq!((&shown["group"], &shown["former"]), (&cards, &Value::Null));
    assert_eq!(shown["attachments"], json!(["note.txt"]));

    // Moving is no way around the question about the bin.
    trial.refused(to(&bin), "invalid_edit");
    trial.refused(to(&json!("ab".repeat(16))), "not_found");
    // There and back again.
    trial.ok(json!({ "op": "remove", "id": id }));
    let shown = trial.ok(json!({ "op": "entry", "id": id }));
    assert_eq!((&shown["in_bin"], &shown["former"]), (&json!(true), &cards));
    trial.ok(to(&shown["former"]));
    only_moved(&before, &trial.on_disk());
    assert_eq!(trial.titles(cards.as_str(), ""), ["Mail"]);
    let reveal = json!({ "op": "reveal", "id": id, "field": "Password" });
    assert_eq!(trial.ok(reveal), "second value");
}

/// Another program moved it inside the bin, so its group is not known.
#[test]
fn an_entry_without_a_former_group_returns_to_the_chosen_one() {
    let mut trial = Trial::<Kdbx>::created();
    let id = trial.add("Mail");
    trial.ok(json!({ "op": "remove", "id": id }));
    let inner = Uuid([0xab; 16]);
    trial.foreign_edits(|outline| {
        let bin = outline.groups.iter().find(|group| group.bin).unwrap().id;
        let entry = outline.entries[0].id;
        let name = "Inner".to_owned().into();
        vec![
            Edit::AddGroup {
                group: inner,
                parent: bin,
                name,
            },
            Edit::MoveEntry {
                entry,
                group: inner,
            },
        ]
    });
    trial.first_look();
    let (root, _) = trial.root_and_bin();
    let cards = trial.add_group(&root, "Cards");
    let shown = trial.ok(json!({ "op": "entry", "id": id }));
    assert_eq!(
        (&shown["in_bin"], &shown["former"]),
        (&json!(true), &Value::Null)
    );
    let to = |group: &str| json!({ "op": "move", "id": id, "group": group });
    // A group in the bin is in the bin.
    trial.refused(to(&hex(inner)), "invalid_edit");
    trial.ok(to(cards.as_str().unwrap()));
    trial.ok(json!({ "op": "lock" }));
    unlock(&mut trial);
    assert_eq!(trial.titles(cards.as_str(), ""), ["Mail"]);
}

#[test]
fn only_an_entry_in_the_bin_is_deleted_for_good() {
    let mut trial = Trial::<Kdbx>::created();
    let id = trial.add("Mail");
    trial.add("Shop");
    let purge = json!({ "op": "purge", "id": id });
    assert_eq!(trial.refused(purge.clone(), "invalid_edit")["saved"], "no");
    assert_eq!(trial.titles(None, ""), ["Mail", "Shop"]);
    trial.ok(json!({ "op": "remove", "id": id }));
    let (_, bin) = trial.root_and_bin();
    assert_eq!(trial.titles(bin.as_str(), ""), ["Mail"]);
    trial.ok(purge.clone());
    trial.ok(json!({ "op": "lock" }));
    unlock(&mut trial);
    assert!(trial.titles(bin.as_str(), "").is_empty());
    assert_eq!(trial.titles(None, ""), ["Shop"]);
    trial.refused(purge, "not_found");

    // As the question says: an earlier version still has it.
    let rows = trial.ok(json!({ "op": "history" }));
    trial.ok(json!({ "op": "restore", "version": rows[1]["id"] }));
    assert_eq!(trial.titles(bin.as_str(), ""), ["Mail"]);
}

/// Each new request, on a database with an entry in a group and one in the bin.
fn new_requests(trial: &mut Trial<Standin>) -> [Value; 5] {
    let (root, _) = trial.root_and_bin();
    let cards = trial.add_group(&root, "Cards");
    let (kept, gone) = (trial.add("Mail"), trial.add("Shop"));
    trial.ok(json!({ "op": "remove", "id": gone }));
    [
        json!({ "op": "add_group", "parent": cards, "name": "Inner" }),
        json!({ "op": "rename_group", "group": cards, "name": "Banks" }),
        json!({ "op": "move", "id": kept, "group": cards }),
        json!({ "op": "move", "id": gone, "group": cards }),
        json!({ "op": "purge", "id": gone }),
    ]
}

#[test]
fn a_new_request_writes_over_no_other_program_and_says_that_it_is_not_saved() {
    for number in 0..5 {
        let mut trial = Trial::<Standin>::created();
        let request = new_requests(&mut trial)[number].take();
        trial.foreign("from another program");
        let theirs = fs::read(trial.file()).unwrap();
        let failure = trial.refused(request, "changed_elsewhere");
        assert_eq!(failure["saved"], "no");
        assert_eq!(trial.session(), "blocked");
        assert_eq!(fs::read(trial.file()).unwrap(), theirs);
    }
}

#[test]
fn an_event_during_a_new_request_locks_after_it_is_saved() {
    for number in 0..5 {
        let mut trial = Trial::<Standin>::created();
        let request = new_requests(&mut trial)[number].take();
        let before = fs::read(trial.file()).unwrap();
        let (desk, now) = (&trial.desk, trial.now);
        let answer = std::thread::scope(|scope| {
            let session = desk.inner();
            let work = scope.spawn(|| desk.call(request, now));
            while !desk.working() {
                std::thread::yield_now();
            }
            assert!(!desk.lock_now(), "it must not wait for the request");
            drop(session);
            work.join().unwrap()
        });
        // The answer names no group of the database that is locked by now.
        assert_eq!(answer["ok"]["session"], "locked");
        assert!(answer["ok"].get("groups").is_none() && answer["ok"].get("created").is_none());
        assert_eq!(trial.session(), "locked");
        assert_ne!(fs::read(trial.file()).unwrap(), before);
    }
}
