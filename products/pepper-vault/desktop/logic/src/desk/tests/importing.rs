//! The import of a file, from the dialog to the database that is opened anew.
use super::*;
use pepper_vault_codec::Browse;
use std::collections::{BTreeMap, BTreeSet};

/// Two environments, a repeated name, a block of several lines and a line that
/// cannot be read. The trial of a build uses the same file.
const MIXED: &str = include_str!("../../../../tests/import.txt");

impl<E: Engine + Default> Trial<E> {
    /// The owner chooses this file. It lies apart from the database.
    fn chosen(&mut self, name: &str, content: &[u8]) -> Value {
        let folder = self.folder.join("old");
        fs::create_dir_all(&folder).unwrap();
        let file = folder.join(name);
        fs::write(&file, content).unwrap();
        *self.desk.host.picked.lock().unwrap() = Some(file);
        self.call(json!({ "op": "import_pick" }))
    }

    #[track_caller]
    fn read(&mut self, name: &str, content: &str) -> Value {
        let look = self.chosen(name, content.as_bytes())["ok"].take();
        assert_eq!(look["table"], Value::Null, "{look}");
        self.ok(json!({ "op": "import_read", "kind": look["kind"], "letters": "utf8" }))
    }

    /// Take what the window offers, for every place that the question is about.
    #[track_caller]
    fn agree(&mut self, look: &Value) -> Value {
        let request = agreed(&look["table"]);
        self.ok(request)
    }

    /// Answer until nothing is left. Counts the answers.
    #[track_caller]
    fn settle(&mut self, mut look: Value) -> (usize, Value) {
        for count in 0..50 {
            if look["table"]["question"].is_null() {
                assert_eq!(look["table"]["counts"]["open"], 0);
                return (count, look);
            }
            look = self.agree(&look);
        }
        panic!("no end: {look}");
    }

    /// What the file holds in the group of this name, read apart from the
    /// application: by title, each field with its value and its flag.
    fn group_on_disk(&self, name: &str) -> BTreeMap<String, Vec<(String, String, bool)>> {
        let (codec, snapshot) = (E::default(), self.on_disk());
        let outline = codec.outline(&snapshot).unwrap();
        let mut groups = outline.groups.iter();
        let group = groups.find(|group| shown(&group.name) == name).unwrap();
        let entries = outline.entries.iter();
        let entries = entries.filter(|entry| entry.group == group.id);
        let of = |entry: &EntryInfo| {
            let fields = entry.fields.iter().map(|field| {
                let value = codec.read(&snapshot, entry.id, &field.name).unwrap();
                (field.name.clone(), shown(&value), field.protected)
            });
            (shown(&entry.title), fields.collect())
        };
        entries.map(of).collect()
    }
}

/// The answer with what is offered.
fn agreed(table: &Value) -> Value {
    let question = &table["question"];
    let count = question["items"].as_array().unwrap().len();
    let places = question["places"].as_array().unwrap().iter();
    json!({
        "op": "import_reply",
        "step": table["step"],
        "items": (0..count).collect::<Vec<_>>(),
        "readings": places.map(|place| &place["proposed"]).collect::<Vec<_>>(),
        "choice": question["choices"].get(0),
    })
}

fn titles(look: &Value) -> Vec<&str> {
    let drafts = look["table"]["drafts"].as_array().unwrap().iter();
    drafts
        .map(|draft| draft["title"].as_str().unwrap())
        .collect()
}

/// The fields that are not empty, without the title.
fn filled(fields: &[(String, String, bool)]) -> Vec<(&str, &str, bool)> {
    let fields = fields
        .iter()
        .filter(|(name, value, _)| name != "Title" && !value.is_empty());
    fields
        .map(|(name, value, flag)| (&**name, &**value, *flag))
        .collect()
}

fn files(folder: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut found = Vec::new();
    for entry in fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        match path.is_dir() {
            true => found.extend(files(&path)),
            // Windows lets nobody read the file of the lock.
            false => found.push((path.clone(), fs::read(&path).unwrap_or_default())),
        }
    }
    found.sort();
    found
}

/// A03 on a real file, on every system of the build.
#[test]
fn a_mixed_file_becomes_entries_of_a_real_database_or_changes_nothing() {
    let mut trial = Trial::<Kdbx>::created();
    trial.add("Mail");
    let before = files(&trial.folder);

    // Cancelled after the answers: every file is as it was.
    let look = trial.read("passwords.txt", MIXED);
    trial.settle(look);
    trial.ok(json!({ "op": "import_cancel" }));
    trial.refused(json!({ "op": "import_look" }), "internal");
    let source = trial.folder.join("old/passwords.txt");
    let mut after = files(&trial.folder);
    after.retain(|(path, _)| *path != source);
    assert!(before == after, "the database, its copies or a new file");

    let look = trial.read("passwords.txt", MIXED);
    assert_eq!(look["group"], "passwords");
    assert_eq!(look["table"]["counts"]["open"], 1);
    let (count, look) = trial.settle(look);
    assert_eq!(count, 3, "the line, the environments, the name");
    let expected = [
        "Example shop",
        "Example database (stage)",
        "Example server",
        "Example database (prod)",
    ];
    assert_eq!(titles(&look), expected);
    let counts = &look["table"]["counts"];
    let of = |name: &str| counts[name].as_u64().unwrap();
    let all = ["fields", "notes", "comments", "skipped", "blank", "open"];
    assert_eq!(all.iter().map(|name| of(name)).sum::<u64>(), 27);
    assert_eq!(counts["lines"], MIXED.lines().count());
    assert_eq!((of("fields"), of("notes"), of("comments")), (19, 2, 3));

    let state = trial.ok(json!({ "op": "import_save" }));
    assert_eq!(state["imported"]["entries"], 4);
    assert_eq!(state["importing"], false);
    assert_eq!(fs::read_to_string(&source).unwrap(), MIXED);
    for (path, bytes) in files(&trial.folder) {
        let open = bytes.windows(15).any(|part| part == b"invented-import");
        assert!(!open || path == source, "a value is in the open: {path:?}");
    }

    // AC-4: by the file alone, and by hand, not by the edits of the program.
    let found = trial.group_on_disk("passwords");
    assert_eq!(found.len(), 4);
    let of = |title: &str| filled(&found[title]);
    assert_eq!(
        of("Example shop"),
        [
            ("UserName", "shop-admin", false),
            ("Password", "invented-import-one", true),
            ("URL", "https://shop.example.com", false),
            ("Notes", "заметка: ask the invented owner first", true),
        ]
    );
    for (title, user, password) in [
        (
            "Example database (stage)",
            "stage_user",
            "invented import stage",
        ),
        (
            "Example database (prod)",
            "prod_user",
            "invented-import#prod",
        ),
    ] {
        let expected = [("DB_USER", user, true), ("DB_PASSWORD", password, true)];
        assert_eq!(of(title), expected);
    }
    let key = MIXED
        .lines()
        .skip(21)
        .take(5)
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(
        of("Example server"),
        [
            ("UserName", "root", false),
            ("Password", "invented-import-two", true),
            ("Notes", "invented words without a name", true),
            ("Password 2", "invented-import-three", true),
            ("ключ", &key, true),
        ]
    );
    // One save: the version before it is the one with the first entry only.
    let rows = trial.ok(json!({ "op": "history" }));
    assert_eq!(rows.as_array().unwrap().len(), 3);
    let compare = json!({ "op": "compare", "version": rows[1]["id"] });
    let found = trial.ok(compare);
    assert_eq!(
        (&found["removed"], &found["changed"]),
        (&json!(4), &json!(0))
    );

    // The same file again gets a group of its own.
    let look = trial.read("passwords.txt", MIXED);
    assert_eq!(look["group"], "passwords 2");
}

/// AC-2, in the ways in which people write such lists.
#[test]
fn ten_services_of_one_kind_take_few_answers() {
    let passwords = [
        "Qwerty1",
        "a:b=c",
        "Qwerty;1/2|3",
        "x,y",
        "correct horse battery",
        "#start",
        "P@ss1",
        "пароль1",
        "a - b",
        "'quoted'",
    ];
    let services = |line: fn(usize, &str) -> String| -> String {
        let lines = passwords.iter().enumerate();
        lines.map(|(at, password)| line(at, password)).collect()
    };
    for (most, name, text) in [
        (
            1,
            "blocks",
            services(|at, p| format!("Service {at}\nivan{at}\n{p}\n\n")),
        ),
        (
            1,
            "blocks with mail",
            services(|at, p| format!("Service {at}\nivan{at}@example.com\n{p}\n\n")),
        ),
        (
            1,
            "lines",
            services(|at, p| format!("Service {at}: ivan{at} / {p}\n")),
        ),
        (
            1,
            "lines without a name",
            services(|at, p| format!("Service {at} / ivan{at} / {p}\n")),
        ),
        (
            1,
            "lines apart",
            services(|at, p| format!("Service {at}: ivan{at} / {p}\n\n")),
        ),
        (
            3,
            "names above",
            services(|at, p| format!("Service {at}\nЛогин:\nivan{at}\nПароль:\n{p}\n\n")),
        ),
        (
            3,
            "headings",
            services(|at, p| format!("# Service {at}\nlogin: ivan{at}\ntoken: {p}\n\n")),
        ),
        (
            0,
            "names",
            services(|at, _| format!("Service {at}\nлогин: ivan{at}\nпароль: Qwerty{at}\n\n")),
        ),
        (
            2,
            "both",
            services(|at, p| format!("Service {at}\nivan{at}\n{p}\n\n"))
                + &services(|at, p| format!("Other {at}: ivan{at} / {p}\n")),
        ),
    ] {
        let mut trial = Trial::<Standin>::created();
        let look = trial.read("list.txt", &text);
        let (count, look) = trial.settle(look);
        assert!(count <= most, "{name}: {count} answers");
        let entries = titles(&look);
        assert_eq!(
            entries.len(),
            if name == "both" { 20 } else { 10 },
            "{name}"
        );
        assert_eq!(look["table"]["counts"]["partial"], json!([]), "{name}");
        trial.ok(json!({ "op": "import_save" }));
        let found = trial.group_on_disk("list");
        for (at, password) in passwords.iter().enumerate() {
            let fields = filled(&found[&format!("Service {at}")]);
            let login = fields
                .iter()
                .find(|(name, ..)| *name == "UserName")
                .unwrap();
            assert!(
                login.1.starts_with(&format!("ivan{at}")),
                "{name}: {fields:?}"
            );
            let secret = fields
                .iter()
                .find(|(name, ..)| ["Password", "token"].contains(name));
            let secret = secret.unwrap();
            let expected = match name {
                "names" => format!("Qwerty{at}"),
                // Quotes after a name are a question, and these go.
                "headings" => password.trim_matches('\'').to_owned(),
                _ => (*password).to_owned(),
            };
            assert_eq!((secret.1, secret.2), (&*expected, true), "{name}");
        }
    }
}

#[test]
fn an_answer_is_for_the_chosen_places_and_can_be_taken_back() {
    let mut trial = Trial::<Standin>::created();
    let text = "A\nivan\nQ1\n\nB\npetr\nQ2\n\nC\nwords\nwords\n";
    let first = trial.read("list.txt", text);
    let question = &first["table"]["question"];
    assert_eq!(question["items"].as_array().unwrap().len(), 3);
    assert_eq!(first["table"]["drafts"], json!([]));

    let mut reply = agreed(&first["table"]);
    reply["items"] = json!([0, 1]);
    let second = trial.ok(reply.clone());
    assert_eq!(titles(&second), ["A", "B"]);
    assert_eq!(second["table"]["counts"]["open"], 3);
    // The page has not seen the new question yet.
    trial.refused(reply, "import_answer");
    let note = json!({
        "op": "import_reply", "step": 1, "items": [0], "readings": ["note", "note", "skip"],
    });
    let third = trial.ok(note);
    assert_eq!(third["table"]["question"]["ask"], "untitled");
    assert_eq!(third["table"]["counts"]["skipped"], 1);

    assert_eq!(trial.ok(json!({ "op": "import_undo" })), second);
    assert_eq!(trial.ok(json!({ "op": "import_undo" })), first);
    assert_eq!(trial.ok(json!({ "op": "import_undo" })), first);
    // An answer that makes no sense changes nothing.
    for readings in [
        json!(["title", "title"]),
        json!(["own", "note", "note"]),
        json!([["title"], "note", "note"]),
    ] {
        let wrong = json!({ "op": "import_reply", "step": 0, "items": [0], "readings": readings });
        trial.refused(wrong, "import_answer");
    }
    assert_eq!(trial.ok(json!({ "op": "import_look" })), first);
    trial.refused(json!({ "op": "import_save" }), "import_answer");
}

/// RB-180 and RB-188: the owner sees a wrong title or environment in the table
/// and corrects it before the save.
#[test]
fn a_title_a_field_and_an_environment_are_corrected_in_the_table() {
    let mut trial = Trial::<Standin>::created();
    let text = "Qwerty1\nlogin: ivan\nurl: demo\n\nMail prod\nlogin: petr\n";
    let look = trial.read("list.txt", text);
    assert_eq!(titles(&look), ["Qwerty1", "Mail prod"]);
    assert_eq!(look["table"]["drafts"][1]["environments"], json!(["prod"]));
    let look = trial.ok(json!({
        "op": "import_correct", "step": 0, "draft": look["table"]["drafts"][0]["id"],
        "parts": [[1, "Title", "password"], [3, "URL", "note"]], "title": "Shop", "environment": "stage",
    }));
    let look = trial.ok(json!({
        "op": "import_correct", "step": 1, "draft": look["table"]["drafts"][1]["id"],
        "title": "Mail", "environment": "",
    }));
    assert_eq!(titles(&look), ["Shop (stage)", "Mail"]);
    trial.ok(json!({ "op": "import_save" }));
    let found = trial.group_on_disk("list");
    let expected = [
        ("UserName", "ivan", false),
        ("Password", "Qwerty1", true),
        ("Notes", "url: demo", true),
    ];
    assert_eq!(filled(&found["Shop (stage)"]), expected);

    // After a split the line goes to the part of its environment.
    let text = "Mail\n# stage\nA_KEY=1\n# prod\nA_KEY=2\n# local\nB_KEY=3\n";
    let look = trial.read("more.txt", text);
    let look = trial.agree(&look);
    assert_eq!(
        titles(&look),
        ["Mail (stage)", "Mail (prod)", "Mail (local)"]
    );
    let look = trial.ok(json!({
        "op": "import_correct", "step": 1, "draft": look["table"]["drafts"][2]["id"],
        "environment": "prod",
    }));
    assert_eq!(titles(&look), ["Mail (stage)", "Mail (prod)"]);
    assert_eq!(
        look["table"]["drafts"][1]["fields"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn a_dotenv_file_is_an_entry_with_the_name_of_the_file() {
    let mut trial = Trial::<Standin>::created();
    let text = "\
# a comment
API_KEY=one # two
B='d\\' # e
C=\"f\\tg\"
D=\"h\" i
E=\"j
F=k\"
G=$(echo 'l # m')
G=n
URL=postgres://ivan:Q1@example.com
words
EMPTY=
Z=\"open
";
    let mut look = trial.read("app.env.prod", text);
    assert_eq!(look["kind"], "dotenv");
    assert_eq!(titles(&look), ["app.env.prod"]);
    let mut asked = Vec::new();
    while !look["table"]["question"].is_null() {
        let question = &look["table"]["question"];
        asked.push(match &question["doubt"] {
            Value::Null => question["ask"].as_str().unwrap().to_owned(),
            doubt => doubt.as_str().unwrap().to_owned(),
        });
        look = trial.agree(&look);
    }
    let kinds = [
        "unclosed",
        "escapes",
        "quotes",
        "swallowed",
        "comment",
        "lines",
        "repeated",
    ];
    for kind in kinds {
        assert!(asked.iter().any(|one| one == kind), "{kind}: {asked:?}");
    }
    trial.ok(json!({ "op": "import_save" }));
    let found = trial.group_on_disk("app.env");
    let fields = &found["app.env.prod"];
    let value = |name: &str| {
        let field = fields.iter().find(|(own, ..)| own == name);
        field.map(|(_, value, flag)| (&**value, *flag))
    };
    assert_eq!(value("API_KEY"), Some(("one", true)));
    assert_eq!(value("C"), Some(("f\\tg", true)));
    assert_eq!(value("G"), Some(("$(echo 'l # m')", true)));
    assert_eq!(value("G 2"), Some(("n", true)));
    assert_eq!(value("EMPTY"), Some(("", true)));
    // The field for addresses is not hidden.
    assert_eq!(value("URL"), Some(("", false)));
    assert!(value("Notes").unwrap().0.contains("postgres://ivan:Q1@"));
}

/// The rest of the questions, with an answer other than the offered one.
#[test]
fn blocks_are_named_joined_or_left_as_they_are() {
    let text =
        "Mail\nlogin: a\n\npassword: b\n\nMail\nlogin: c\n\nlogin: d\npassword: e\npassword: f\n";
    let mut trial = Trial::<Standin>::created();
    let answer = |look: &Value, choice: &str, titles: Value| {
        let mut reply = agreed(&look["table"]);
        reply["choice"] = json!(choice);
        reply["titles"] = titles;
        reply
    };
    let look = trial.read("list.txt", text);
    assert_eq!(look["table"]["question"]["ask"], "repeated");
    let look = trial.ok(answer(&look, "last", Value::Array(Vec::new())));
    assert_eq!(look["table"]["counts"]["skipped"], 1);
    assert_eq!(look["table"]["question"]["ask"], "untitled");
    assert_eq!(
        look["table"]["question"]["choices"],
        json!(["named", "keep", "above"])
    );
    let above = trial.ok(answer(&look, "above", json!([])));
    assert_eq!(above["table"]["drafts"].as_array().unwrap().len(), 2);
    trial.ok(json!({ "op": "import_undo" }));
    let look = trial.ok(answer(&look, "named", json!(["Shop", ""])));
    assert_eq!(titles(&look), ["Mail", "Shop", "Mail", ""]);
    assert_eq!(look["table"]["question"]["ask"], "same");
    let joined = trial.ok(answer(&look, "join", json!([])));
    assert_eq!(titles(&joined), ["Mail", "Shop", ""]);
    assert_eq!(joined["table"]["question"]["ask"], "repeated", "two logins");
    trial.ok(json!({ "op": "import_undo" }));
    let look = trial.ok(answer(&look, "keep", json!([])));
    assert_eq!(look["table"]["question"], Value::Null);
}

#[test]
fn a_file_that_cannot_be_read_says_why() {
    let mut trial = Trial::<Standin>::created();
    let picked = |trial: &Trial, path: &str| {
        *trial.desk.host.picked.lock().unwrap() = Some(trial.folder.join(path));
    };
    for path in ["old/nothing.txt", "base"] {
        picked(&trial, path);
        trial.refused(json!({ "op": "import_pick" }), "import_unreadable");
    }
    let large = vec![b'a'; 1024 * 1024 + 1];
    let answer = trial.chosen("large.txt", &large);
    assert_eq!(answer["failure"]["code"], "import_too_large");
    *trial.desk.host.picked.lock().unwrap() = None;
    assert_eq!(trial.ok(json!({ "op": "import_pick" })), Value::Null);
    assert_eq!(trial.ok(json!({ "op": "state" }))["importing"], false);

    let read = |letters: &str| json!({ "op": "import_read", "kind": "txt", "letters": letters });
    // «Почта» and «логин: иван» in Windows-1251.
    let bytes = b"\xcf\xee\xf7\xf2\xe0\r\n\xeb\xee\xe3\xe8\xed: \xe8\xe2\xe0\xed\r\n";
    trial.chosen("old.txt", bytes);
    assert_eq!(
        trial.refused(read("utf8"), "import_encoding")["saved"],
        "no"
    );
    let look = trial.ok(read("windows1251"));
    assert_eq!(titles(&look), ["Почта"]);
    let wide: Vec<u8> = "\u{FEFF}Почта\nлогин: иван\n"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    trial.chosen("wide.txt", &wide);
    trial.refused(read("utf16be"), "import_encoding");
    let look = trial.ok(read("utf16le"));
    assert_eq!(titles(&look), ["Почта"]);

    // An empty file gives no entry, and nothing is saved.
    let file = fs::read(trial.file()).unwrap();
    trial.read("empty.txt", "\n\n");
    trial.refused(json!({ "op": "import_save" }), "import_answer");
    assert_eq!(fs::read(trial.file()).unwrap(), file);
}

/// AC-3. A codec that loses a value without noticing is caught by the look at
/// the database afterwards, and the former version comes back.
#[test]
fn an_import_that_is_not_in_the_database_as_it_was_shown_is_taken_back() {
    let mut trial = Trial::<Standin>::named("careless");
    let file = trial.folder.join("base/careless.kdbx");
    let before = fs::read(&file).unwrap();
    let look = trial.read("passwords.txt", MIXED);
    trial.settle(look);
    let failure = trial.refused(json!({ "op": "import_save" }), "import_mismatch");
    assert_eq!(failure["saved"], "no");
    assert_eq!(fs::read(&file).unwrap(), before);
    assert_eq!(trial.titles(None, ""), Vec::<String>::new());
    assert_eq!(trial.groups().len(), 2, "no group is left");
    // The answers are still there, and the database works.
    assert_eq!(
        trial.ok(json!({ "op": "import_look" }))["table"]["question"],
        Value::Null
    );
    trial.add("Mail");
}

/// AC-3. The import waits while the owner chooses a version.
#[test]
fn an_import_is_not_written_over_a_change_by_another_program() {
    let mut trial = Trial::<Standin>::created();
    trial.add("Mail");
    let look = trial.read("passwords.txt", MIXED);
    let (_, look) = trial.settle(look);
    trial.foreign("from another program");
    let theirs = fs::read(trial.file()).unwrap();
    let failure = trial.refused(json!({ "op": "import_save" }), "changed_elsewhere");
    assert_eq!(failure["saved"], "no");
    assert_eq!(fs::read(trial.file()).unwrap(), theirs);
    assert_eq!(trial.session(), "blocked");
    assert_eq!(trial.ok(json!({ "op": "state" }))["importing"], true);
    let versions = trial.ok(json!({ "op": "versions" }));
    let mut versions = versions.as_array().unwrap().iter();
    let theirs = versions.find(|row| row["on_disk"] == true).unwrap();
    let state = trial.ok(json!({ "op": "decide", "version": theirs["id"] }));
    assert_eq!(state["importing"], true);
    assert_eq!(trial.ok(json!({ "op": "import_look" })), look);
    trial.ok(json!({ "op": "import_save" }));
    assert_eq!(trial.titles(None, "").len(), 5);

    trial.ok(json!({ "op": "lock" }));
    let read_only = Trial::<Standin>::named("read-only");
    let answer = read_only
        .desk
        .call(json!({ "op": "import_pick" }), read_only.now);
    assert_eq!(answer["failure"]["code"], "read_only");
}

/// AC-5. The bytes and the drafts are a part of the session.
#[test]
fn every_way_to_lock_drops_the_import() {
    for way in ["button", "event", "idle", "close"] {
        let mut trial = Trial::<Standin>::created();
        let look = trial.read("passwords.txt", MIXED);
        trial.agree(&look);
        match way {
            "button" => drop(trial.ok(json!({ "op": "lock" }))),
            "event" => assert!(trial.desk.lock_now()),
            "idle" => assert!(trial.desk.tick(trial.now.after(IDLE_SECONDS))),
            _ => trial.desk.close(),
        }
        assert!(matches!(trial.desk.inner().session, Session::Chosen { .. }));
        for request in [
            json!({ "op": "import_look" }),
            json!({ "op": "import_undo" }),
            json!({ "op": "import_save" }),
            json!({ "op": "import_reveal", "lines": [3], "name": null }),
        ] {
            trial.refused(request, "not_open");
        }
        assert_eq!(unlock(&mut trial)["importing"], false, "{way}");
    }
}

/// The dialog is no reason to stay open: an owner can leave it and go away.
#[test]
fn the_database_locks_while_the_dialog_is_open() {
    // It can even be open again by then: the file was chosen for the session before.
    for way in ["idle", "event", "event and back"] {
        let mut trial = Trial::<Standin>::created();
        let file = trial.folder.join("old.txt");
        fs::write(&file, MIXED).unwrap();
        // The dialog is open for as long as this is held.
        let mut picked = trial.desk.host.picked.lock().unwrap();
        *picked = Some(file);
        let (desk, now) = (&trial.desk, trial.now);
        let answer = std::thread::scope(|scope| {
            let dialog = scope.spawn(|| desk.call(json!({ "op": "import_pick" }), now));
            while !desk.choosing.load(Ordering::SeqCst) || desk.working() {
                std::thread::yield_now();
            }
            let second = desk.call(json!({ "op": "import_pick" }), now);
            assert_eq!(second["failure"]["code"], "busy");
            // The dialog may begin with a short piece of work.
            while !match way {
                "idle" => desk.tick(now.after(IDLE_SECONDS)),
                _ => desk.lock_now(),
            } {}
            if way == "event and back" {
                let locks = &desk.call(json!({ "op": "state" }), now)["ok"]["locks"];
                let unlock = json!({ "op": "unlock", "phrase": PHRASE, "locks": locks });
                assert_eq!(desk.call(unlock, now)["ok"]["session"], "open");
            }
            drop(picked);
            dialog.join().unwrap()
        });
        assert_eq!(answer["failure"]["code"], "not_open");
        match way {
            "event and back" => {
                assert_eq!(trial.ok(json!({ "op": "state" }))["importing"], false);
            }
            _ => assert_eq!(trial.session(), "locked"),
        }
    }
}

/// What the page gets without Show: titles, names and numbers.
#[test]
fn values_of_the_file_stay_out_of_answers_until_they_are_shown() {
    let mut trial = Trial::<Standin>::created();
    let look = trial.read("passwords.txt", MIXED);
    trial.settle(look);
    trial.refused(
        json!({ "op": "import_reveal", "lines": [99], "name": null }),
        "not_found",
    );
    let state = trial.ok(json!({ "op": "import_save" }));
    assert!(state["created"].is_string());
    for answer in &trial.answers {
        for text in [
            "invented",
            "shop-admin",
            "stage_user",
            "shop.example.com",
            "aW52",
        ] {
            assert!(!answer.contains(text), "{text}: {answer}");
        }
    }
    trial.read("passwords.txt", MIXED);
    let mut reveal = |lines: Value, name: Value| {
        trial.ok(json!({ "op": "import_reveal", "lines": lines, "name": name }))
    };
    assert_eq!(
        reveal(json!([3]), json!("Password")),
        json!(["invented-import-one"])
    );
    assert_eq!(
        reveal(json!([10]), json!("DB_PASSWORD")),
        json!(["invented import stage"])
    );
    assert_eq!(
        reveal(json!([27, 8]), Value::Null),
        json!(["invented words without a name", "# stage"])
    );
}

/// Save what the window offers for a file into a real database. Gives the number
/// of answers and the entries of the group, read apart from the application.
type Entries = BTreeMap<String, Vec<(String, String, bool)>>;

fn accepted(name: &str, text: &str) -> (usize, Entries) {
    let mut trial = Trial::<Kdbx>::created();
    let look = trial.read(name, text);
    let group = look["group"].as_str().unwrap().to_owned();
    let (answers, _) = trial.settle(look);
    trial.ok(json!({ "op": "import_save" }));
    (answers, trial.group_on_disk(&group))
}

/// Each entry has exactly these fields, and only the title, the login and the
/// address are in the open.
#[track_caller]
fn entries_are(found: &Entries, expected: &[(&str, &[(&str, &str)])]) {
    assert_eq!(found.len(), expected.len(), "{:?}", found.keys());
    for (title, fields) in expected {
        let entry = filled(&found[*title]);
        let wanted: Vec<_> = fields
            .iter()
            .map(|(name, value)| (*name, *value, !["UserName", "URL"].contains(name)))
            .collect();
        assert_eq!(entry, wanted, "{title}");
    }
}

/// F-1 and F-2. A login line with a password in it, and an address with a login
/// in it, among services with names for every field.
#[test]
fn a_password_next_to_a_login_or_in_an_address_stays_hidden() {
    let text = "\
Почта
логин: ivan1
пароль: Qw-1

Shop
login: ivan2 password: Qw-2
https://shop.example.com
кодовое слово: invented word

Bank
логин: ivan3; пароль: Qw-3

Forum: login ivan4 password Qw-4

Storage
сайт: \"https://ivan5:Qw-5@example.org\"
пароль: \"Qw 5\"

Mirror
сайт: \"https://mirror.example.org\"
логин: \"ivan6 password: Qw-6\"

Wiki
https://ivan7:Qw-7@example.org
логин: ivan7

Server
сервер: 10.0.0.1 порт: 2222
login: root
пароль: Qw-8

Blog
login: ivan9
password: Qw-9
url: https://blog.example.com

Mail
почта: ivan10@example.com
пароль: Qw-10
";
    let (answers, found) = accepted("labels.txt", text);
    let expected: [(&str, &[_]); 10] = [
        ("Почта", &[("UserName", "ivan1"), ("Password", "Qw-1")]),
        (
            "Shop",
            &[
                ("UserName", "ivan2"),
                ("Password", "Qw-2"),
                ("URL", "https://shop.example.com"),
                ("кодовое слово", "invented word"),
            ],
        ),
        ("Bank", &[("UserName", "ivan3"), ("Password", "Qw-3")]),
        ("Forum", &[("UserName", "ivan4"), ("Password", "Qw-4")]),
        (
            "Storage",
            &[
                ("Password", "Qw 5"),
                ("URL (hidden)", "https://ivan5:Qw-5@example.org"),
            ],
        ),
        (
            "Mirror",
            &[
                ("URL", "https://mirror.example.org"),
                ("UserName (hidden)", "ivan6 password: Qw-6"),
            ],
        ),
        (
            "Wiki",
            &[
                ("UserName", "ivan7"),
                ("URL (hidden)", "https://ivan7:Qw-7@example.org"),
            ],
        ),
        (
            "Server",
            &[
                ("UserName", "root"),
                ("Password", "Qw-8"),
                ("сервер", "10.0.0.1"),
                ("порт", "2222"),
            ],
        ),
        (
            "Blog",
            &[
                ("UserName", "ivan9"),
                ("Password", "Qw-9"),
                ("URL", "https://blog.example.com"),
            ],
        ),
        (
            "Mail",
            &[("Password", "Qw-10"), ("почта", "ivan10@example.com")],
        ),
    ];
    entries_are(&found, &expected);
    println!("labels: {answers} answers");
    assert!(answers <= 7, "{answers}");
}

/// F-7. A value keeps every sign that can be its own. A comma or a semicolon
/// before the next name is left out, and the owner is told.
#[test]
fn a_line_with_names_is_divided_without_a_change_of_its_values() {
    let mut text = String::from("Before\nlogin: ivan\npassword: Qw-0\n\n");
    let mut expected = vec![("Before".to_owned(), "ivan", "Qw-0".to_owned())];
    let mut signs = Vec::new();
    for (at, sign) in [")", "!", ",", ";", "/", "."].into_iter().enumerate() {
        text += &format!("First {at}\npassword: Qw{at}{sign} login: ivan\n\n");
        text += &format!("Last {at}\nlogin: ivan password: Qw{at}{sign}\n\n");
        let told = [",", ";"].contains(&sign);
        signs.extend(told.then_some((format!("First {at}"), sign)));
        let kept = if told { "" } else { sign };
        expected.push((format!("First {at}"), "ivan", format!("Qw{at}{kept}")));
        expected.push((format!("Last {at}"), "ivan", format!("Qw{at}{sign}")));
    }
    for (title, line, password) in [
        ("Brackets", "password: Test(42) login: alice", "Test(42)"),
        (
            "Angles",
            "password: <Test(42)> login: <alice>",
            "<Test(42)>",
        ),
        ("Alone", "password: Qw) / login: alice", "Qw)"),
    ] {
        text += &format!("{title}\n{line}\n\n");
        let user = if title == "Angles" {
            "<alice>"
        } else {
            "alice"
        };
        expected.push((title.into(), user, password.into()));
    }
    signs.push(("Alone".into(), "/"));
    // Nobody can tell whether the sign at the end belongs to the password.
    let whole = [
        ("Wrapped", "login: alex (password: Demo42)"),
        ("Angled", "login: <alex> (password: <Demo42>)"),
        ("Unsigned", "login alex (password Demo42)"),
        ("Both", "(login: alex password: Demo42)"),
        ("Glued", "login: alex,password: Demo42"),
        ("Quoted", "login: alex \"password: Demo42\""),
        ("Only", "Bank (password: Demo42)"),
    ];
    for (title, line) in whole {
        text += &format!("{title}\n{line}\n\n");
    }
    let mut trial = Trial::<Kdbx>::created();
    let mut look = trial.read("signs.txt", &text);
    let mut told = Vec::new();
    while !look["table"]["question"].is_null() {
        let mut trying = agreed(&look["table"]);
        trying["op"] = json!("import_preview");
        for (_, place) in trial.ok(trying).as_object().unwrap() {
            for sign in place["left"].as_array().unwrap() {
                let title = place["title"].as_str().unwrap().to_owned();
                told.push((title, sign.as_str().unwrap().to_owned()));
            }
        }
        look = trial.agree(&look);
    }
    let signs: BTreeSet<_> = signs.into_iter().map(|(a, b)| (a, b.to_owned())).collect();
    assert_eq!(told.into_iter().collect::<BTreeSet<_>>(), signs);
    trial.ok(json!({ "op": "import_save" }));
    let found = trial.group_on_disk("signs");
    assert_eq!(found.len(), expected.len() + whole.len());
    for (title, user, password) in &expected {
        let fields = [("UserName", *user, false), ("Password", password, true)];
        assert_eq!(filled(&found[title]), fields, "{title}");
    }
    for (title, line) in whole {
        assert_eq!(filled(&found[title]), [("Notes", line, true)], "{title}");
    }
}

/// S-1 and S-2. A password with a sign in it is one password, and the name of a
/// host does not shift the login and the password.
#[test]
fn lines_without_names_keep_their_places() {
    let text = "\
Почта
ivan1
Qwerty1

Shop
www.ozon.ru
ivan2
Xk9;mP2qLr

Bank
ivan3@example.com
a,b/c|d

Forum
Qwerty4
ivan4@example.com

Market
market.example.com
ivan.petrov
Qwerty5

Phone
+7 900 123-45-67
Qwerty6

Router
login: admin
Xk9;mP7qLr

Wiki
https://wiki.example.com
ivan8
Qwerty8

Secret
https://ivan9:Qw-9@example.org
ivan9
Qwerty9

Old
P@ss;1 word
ivan10
";
    let (answers, found) = accepted("lines.txt", text);
    let expected: [(&str, &[_]); 10] = [
        ("Почта", &[("UserName", "ivan1"), ("Password", "Qwerty1")]),
        (
            "Shop",
            &[
                ("UserName", "ivan2"),
                ("Password", "Xk9;mP2qLr"),
                ("URL", "www.ozon.ru"),
            ],
        ),
        (
            "Bank",
            &[("UserName", "ivan3@example.com"), ("Password", "a,b/c|d")],
        ),
        (
            "Forum",
            &[("UserName", "ivan4@example.com"), ("Password", "Qwerty4")],
        ),
        (
            "Market",
            &[
                ("UserName", "ivan.petrov"),
                ("Password", "Qwerty5"),
                ("URL", "market.example.com"),
            ],
        ),
        (
            "Phone",
            &[("UserName", "+7 900 123-45-67"), ("Password", "Qwerty6")],
        ),
        (
            "Router",
            &[("UserName", "admin"), ("Password", "Xk9;mP7qLr")],
        ),
        (
            "Wiki",
            &[
                ("UserName", "ivan8"),
                ("Password", "Qwerty8"),
                ("URL", "https://wiki.example.com"),
            ],
        ),
        (
            "Secret",
            &[
                ("UserName", "ivan9"),
                ("Password", "Qwerty9"),
                ("URL (hidden)", "https://ivan9:Qw-9@example.org"),
            ],
        ),
        (
            "Old",
            &[("UserName", "ivan10"), ("Password", "P@ss;1 word")],
        ),
    ];
    entries_are(&found, &expected);
    println!("lines: {answers} answers");
    assert!(answers <= 7, "{answers}");
}

/// S-1, S-4 and S-5, with every service in one line.
#[test]
fn a_service_in_one_line_is_cut_only_where_it_is_certain() {
    let text = "\
Почта: ivan1 / Qwerty1
Shop: ivan2 / Qw;er/ty2
Bank: ivan3 / Qwerty3
Forum: ivan4@example.com Qwerty4
Router: Xk9;mP5qLr
Market: www.ozon.ru / ivan6 / Qwerty6
Wiki: Qw er7 / ivan7@example.com
Blog / ivan8 / Qwerty8
Phone 2: +7 900 123-45-67 / Qwerty9
Hosting: https://ivan10:Qw-10@example.org / Qwerty10
Gmail: ivan11@example.com/Qwerty11
";
    let (answers, found) = accepted("table.txt", text);
    let pair =
        |user: &'static str, password: &'static str| [("UserName", user), ("Password", password)];
    let expected: [(&str, &[_]); 11] = [
        ("Почта", &pair("ivan1", "Qwerty1")),
        ("Shop", &pair("ivan2", "Qw;er/ty2")),
        ("Bank", &pair("ivan3", "Qwerty3")),
        ("Forum", &pair("ivan4@example.com", "Qwerty4")),
        ("Router", &[("Password", "Xk9;mP5qLr")]),
        // Three values do not fit. The whole line waits in a hidden note.
        ("", &[("Notes", "Market: www.ozon.ru / ivan6 / Qwerty6")]),
        ("Wiki", &pair("ivan7@example.com", "Qw er7")),
        ("Blog", &pair("ivan8", "Qwerty8")),
        ("Phone 2", &pair("+7 900 123-45-67", "Qwerty9")),
        (
            "Hosting",
            &[
                ("Password", "Qwerty10"),
                ("URL (hidden)", "https://ivan10:Qw-10@example.org"),
            ],
        ),
        ("Gmail", &pair("ivan11@example.com", "Qwerty11")),
    ];
    entries_are(&found, &expected);
    println!("table: {answers} answers");
    assert!(answers <= 7, "{answers}");
}

/// A dotenv file with two environments. F-4 is here too.
#[test]
fn variables_of_two_environments_keep_their_names_and_values() {
    let text = "\
# stage
DB_USER=stage_user
DB_PASSWORD='Qw stage'
SITE=\"https://ivan:Qw-1@stage.example.org\"
export TOKEN=one
# prod
DB_USER=prod_user
DB_PASSWORD=Qw#prod
SITE=https://ivan:Qw-2@example.org
exporter=\"a\\tb\"
";
    let (answers, found) = accepted("app.env", text);
    let expected: [(&str, &[_]); 2] = [
        (
            "app.env (stage)",
            &[
                ("DB_USER", "stage_user"),
                ("DB_PASSWORD", "Qw stage"),
                ("SITE", "https://ivan:Qw-1@stage.example.org"),
                ("TOKEN", "one"),
            ],
        ),
        (
            "app.env (prod)",
            &[
                ("DB_USER", "prod_user"),
                ("DB_PASSWORD", "Qw#prod"),
                ("SITE", "https://ivan:Qw-2@example.org"),
                ("exporter", "a\\tb"),
            ],
        ),
    ];
    entries_are(&found, &expected);
    println!("variables: {answers} answers");
}

/// F-1 and point 5: such a line is a question of its own, and before the answer
/// the owner sees the login, but not the password.
#[test]
fn a_question_shows_what_becomes_of_each_place_and_hides_the_password() {
    let mut trial = Trial::<Standin>::created();
    let text = "Shop\nlogin: ivan password: Qw-1\nword: Qw-2\n\nBank\nlogin: petr password: Qw-3\n";
    let look = trial.read("list.txt", text);
    let look = trial.agree(&look);
    let question = &look["table"]["question"];
    assert_eq!(question["ask"], "labels");
    assert_eq!(
        question["items"].as_array().unwrap().len(),
        2,
        "without the other field"
    );
    let mut trying = agreed(&look["table"]);
    trying["op"] = json!("import_preview");
    trying["shown"] = json!([1]);
    let fields = |user: &str, password: Value| json!([{ "name": "UserName", "text": user }, { "name": "Password", "text": password }]);
    let expected = json!({
        "0": { "title": "Shop", "parts": fields("ivan", Value::Null), "left": [] },
        "1": { "title": "Bank", "parts": fields("petr", json!("Qw-3")), "left": [] },
    });
    assert_eq!(trial.ok(trying.clone()), expected);
    // Nothing is decided by looking, and another choice shows at once.
    assert_eq!(trial.ok(json!({ "op": "import_look" })), look);
    trying["readings"] = json!(["note"]);
    trying["shown"] = json!([]);
    let noted = trial.ok(trying.clone());
    assert_eq!(
        noted["0"]["parts"],
        json!([{ "name": "Notes", "text": null }])
    );
    trying["readings"] = json!([["login", "login"]]);
    trial.refused(trying, "import_answer");
    assert_eq!(trial.ok(json!({ "op": "import_look" })), look);
}

/// S-3, and F-2 for a correction.
#[test]
fn both_halves_of_a_line_can_be_corrected() {
    let mut trial = Trial::<Standin>::created();
    let text = "Shop: ivan / Qw1\nBank: petr / Qw2\nWiki: olga / Qw3\n\nSite\nlogin: a\nkey: https://ivan:Qw4@example.org\n";
    let look = trial.read("list.txt", text);
    let (_, look) = trial.settle(look);
    let draft = |title: &str| {
        let mut drafts = look["table"]["drafts"].as_array().unwrap().iter();
        drafts.find(|draft| draft["title"] == title).unwrap()["id"].clone()
    };
    let mut step = look["table"]["step"].as_u64().unwrap();
    let mut correct = |title: &str, parts: Value| {
        let request =
            json!({ "op": "import_correct", "step": step, "draft": draft(title), "parts": parts });
        let answer = trial.call(request);
        step += u64::from(answer.get("ok").is_some());
        answer
    };
    let swapped = json!([[1, "UserName", "password"], [1, "Password", "login"]]);
    assert!(correct("Shop", swapped).get("ok").is_some());
    let skipped = correct("Bank", json!([[2, "UserName", "skip"]]));
    assert_eq!(skipped["ok"]["table"]["counts"]["partial"], json!([2]));
    assert!(
        correct("Wiki", json!([[3, "UserName", "url"]]))
            .get("ok")
            .is_some()
    );
    let wrong = correct("Wiki", json!([[3, "URL", "password"]]));
    assert_eq!(wrong["failure"]["code"], "import_answer");
    assert!(
        correct("Site", json!([[7, "key", "url"]]))
            .get("ok")
            .is_some()
    );
    trial.ok(json!({ "op": "import_save" }));
    let found = trial.group_on_disk("list");
    assert_eq!(
        filled(&found["Shop"]),
        [("UserName", "Qw1", false), ("Password", "ivan", true)]
    );
    assert_eq!(filled(&found["Bank"]), [("Password", "Qw2", true)]);
    assert_eq!(
        filled(&found["Wiki"]),
        [("Password", "Qw3", true), ("URL", "olga", false)]
    );
    let hidden = ("URL (hidden)", "https://ivan:Qw4@example.org", true);
    assert_eq!(filled(&found["Site"]), [("UserName", "a", false), hidden]);
}

/// F-5: the table stays if the file cannot be read in another encoding.
#[test]
fn a_reading_that_fails_leaves_the_former_table() {
    let mut trial = Trial::<Standin>::created();
    let look = trial.read("list.txt", "Shop\nivan\nQw12\n");
    let look = trial.agree(&look);
    let read = json!({ "op": "import_read", "kind": "txt", "letters": "utf16le" });
    trial.refused(read, "import_encoding");
    assert_eq!(trial.ok(json!({ "op": "import_look" })), look);
}

/// A codec that cannot open the database for some time after a save, or during
/// whose work another program writes the file.
#[derive(Clone, Default)]
struct Flaky {
    /// How often opening fails after the next change.
    failures: std::sync::Arc<AtomicUsize>,
    /// How far the save has come: 1 after the change, 2 when it is written.
    stage: std::sync::Arc<AtomicUsize>,
    other: std::sync::Arc<Mutex<Option<Foreign>>>,
}

/// Where another program writes, and what.
type Foreign = (PathBuf, Vec<u8>);
type Checked<T> = std::result::Result<T, pepper_vault_codec::Refusal>;
type Database = <Standin as Codec>::Snapshot;

impl Codec for Flaky {
    type Snapshot = Database;

    fn open(&self, file: &[u8], key: &Key) -> Checked<Database> {
        let left = self.failures.load(Ordering::SeqCst);
        if self.stage.load(Ordering::SeqCst) == 2 && left > 0 {
            self.failures.store(left - 1, Ordering::SeqCst);
            let reason = pepper_vault_codec::Reason::Failed;
            return Err(pepper_vault_codec::Refusal::new(reason, "invented failure"));
        }
        Standin.open(file, key)
    }

    fn read_only(&self, snapshot: &Database) -> Option<pepper_vault_codec::ReadOnly> {
        Standin.read_only(snapshot)
    }

    fn read(&self, snapshot: &Database, entry: Uuid, field: &str) -> Checked<Secret> {
        Standin.read(snapshot, entry, field)
    }

    fn edit(&self, snapshot: &Database, edits: &[Edit], now: i64) -> Checked<Database> {
        self.stage.store(1, Ordering::SeqCst);
        Standin.edit(snapshot, edits, now)
    }

    fn encode(&self, snapshot: &Database, key: &Key) -> Checked<Vec<u8>> {
        Standin.encode(snapshot, key)
    }

    fn check(&self, file: &[u8], key: &Key, expected: &Database) -> Checked<()> {
        Standin.check(file, key, expected)
    }

    fn compare(&self, one: &Database, two: &Database) -> Checked<Vec<Difference>> {
        Standin.compare(one, two)
    }
}

impl Browse for Flaky {
    /// The application asks for this right after a save.
    fn outline(&self, snapshot: &Database) -> Checked<Outline> {
        if self.stage.load(Ordering::SeqCst) == 1 {
            self.stage.store(2, Ordering::SeqCst);
            if let Some((file, bytes)) = self.other.lock().unwrap().take() {
                fs::write(file, bytes).unwrap();
            }
        }
        Standin.outline(snapshot)
    }

    fn former_groups(&self, snapshot: &Database) -> Checked<Vec<pepper_vault_codec::FormerGroup>> {
        Standin.former_groups(snapshot)
    }
}

impl Engine for Flaky {
    fn create(&self, key: &Key, name: &str, now: i64) -> Checked<Vec<u8>> {
        Standin.create(key, name, now)
    }
}

fn ready(trial: &mut Trial<Flaky>) -> Vec<u8> {
    trial.add("Mail");
    let look = trial.read("passwords.txt", MIXED);
    trial.settle(look);
    trial.desk.engine.stage.store(0, Ordering::SeqCst);
    fs::read(trial.file()).unwrap()
}

/// F-3. The database was written and could not be read once: the former version
/// is back, the import can be saved again, and it is there once.
#[test]
fn an_import_that_cannot_be_checked_is_taken_back() {
    let mut trial = Trial::<Flaky>::created();
    let before = ready(&mut trial);
    trial.desk.engine.failures.store(1, Ordering::SeqCst);
    let failure = trial.refused(json!({ "op": "import_save" }), "import_mismatch");
    assert_eq!(failure["saved"], "no");
    assert_eq!(fs::read(trial.file()).unwrap(), before);
    assert_eq!(trial.titles(None, ""), ["Mail"]);
    assert_eq!(trial.ok(json!({ "op": "state" }))["importing"], true);
    trial.ok(json!({ "op": "import_save" }));
    assert_eq!(trial.titles(None, "").len(), 5);
    assert_eq!(trial.groups().len(), 3);
}

/// F-3 and S-6. The former version cannot be brought back either: the owner is
/// told that the import is there, and it is not offered again.
#[test]
fn an_import_that_stays_in_the_database_is_not_saved_twice() {
    let mut trial = Trial::<Flaky>::created();
    let before = ready(&mut trial);
    trial.desk.engine.failures.store(100, Ordering::SeqCst);
    let failure = trial.refused(json!({ "op": "import_save" }), "import_unchecked");
    assert_eq!(failure["saved"], "yes");
    assert_ne!(fs::read(trial.file()).unwrap(), before);
    assert_eq!(trial.ok(json!({ "op": "state" }))["importing"], false);
    trial.refused(json!({ "op": "import_save" }), "internal");
    trial.desk.engine.failures.store(0, Ordering::SeqCst);
    trial.ok(json!({ "op": "lock" }));
    unlock(&mut trial);
    assert_eq!(trial.titles(None, "").len(), 5);
    assert_eq!(trial.groups().len(), 3);
}

/// F-3 and S-6. Another program was faster than the check. Its version is not
/// written over, and the import goes on only if the chosen version lacks it.
#[test]
fn a_change_by_another_program_after_the_save_is_left_alone() {
    for ours in [true, false] {
        let mut trial = Trial::<Flaky>::created();
        ready(&mut trial);
        let own = fs::read(trial.file()).unwrap();
        trial.foreign("from another program");
        let theirs = fs::read(trial.file()).unwrap();
        fs::write(trial.file(), own).unwrap();
        *trial.desk.engine.other.lock().unwrap() = Some((trial.file(), theirs.clone()));
        let failure = trial.refused(json!({ "op": "import_save" }), "changed_elsewhere");
        assert_eq!(failure["saved"], "yes");
        assert_eq!(fs::read(trial.file()).unwrap(), theirs);
        let versions = trial.ok(json!({ "op": "versions" }));
        let mut versions = versions.as_array().unwrap().iter();
        let chosen = versions.find(|row| row["accepted"] == ours).unwrap();
        let state = trial.ok(json!({ "op": "decide", "version": chosen["id"] }));
        assert_eq!(state["importing"], !ours);
        if !ours {
            trial.ok(json!({ "op": "import_save" }));
        }
        assert_eq!(trial.titles(None, "").len(), 5, "{ours}");
        assert_eq!(trial.groups().len(), 3, "{ours}");
    }
}

/// SplitMix64, so that every run makes the same files.
fn random(state: &mut u64, below: usize) -> usize {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut mixed = *state;
    mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    ((mixed ^ (mixed >> 31)) % below as u64) as usize
}

/// Whatever the file is, what the window offers is accepted, comes to an end
/// and accounts for every line.
#[test]
fn what_is_offered_always_leads_to_a_saved_import() {
    let parts = [
        "",
        "",
        "  ",
        "Example",
        "Example prod",
        "# stage",
        "# prod",
        "#x",
        "-----",
        "login: a",
        "login: a b",
        "пароль: b",
        "пароль - \"b\"",
        "note: c",
        "важно: d",
        "Mail: a / b",
        "a / b",
        "a | b | c",
        "a b",
        "token:",
        "words and words",
        "https://example.com",
        "сайт: https://a:b@example.com",
        "A_KEY=e",
        "A_KEY='f' # g",
        "export B_KEY=\"h",
        "i\"",
        "C_KEY=\"j\\\"k\"",
        "PROD_KEY=l",
        "-----BEGIN A-----",
        "bQ==",
        "-----END A-----",
        "D_KEY=-----BEGIN A-----",
        "ключ:",
        "'",
        "Ж: \u{A0}ё",
        "Notes=x",
        "Title=y",
        "title: z",
        "F=\"a\"b",
        "a:\tb",
        "=",
        ": x",
        "Gmail:",
        "ivan@example.com",
        "login: a password: b",
        "login: \"a password: b\"",
        "сайт: \"https://a:b@example.com\"",
        "url: https://a:b@example.com",
        "https://a:b@example.com",
        "www.example.com",
        "Mail: a@b.com c",
        "Xk9;mP2",
        "Shop login a password b",
        "Mail: a.ru / b / c",
    ];
    let mut state = 7319;
    let mut trial = Trial::<Standin>::created();
    for round in 0..600 {
        let count = 1 + random(&mut state, 14);
        let lines = (0..count).map(|_| parts[random(&mut state, parts.len())]);
        let text = lines.collect::<Vec<_>>().join("\n");
        let name = if round % 3 == 0 { "a.env" } else { "a.txt" };
        let mut look = trial.read(name, &text);
        let mut steps = 0;
        while !look["table"]["question"].is_null() {
            steps += 1;
            assert!(steps < 40, "no end: {text:?}");
            let question = &look["table"]["question"];
            let mut reply = agreed(&look["table"]);
            // Now and then another choice than the first one.
            let choices = question["choices"].as_array().unwrap();
            if !choices.is_empty() && random(&mut state, 3) == 0 {
                reply["choice"] = choices[random(&mut state, choices.len())].clone();
            }
            let mut trying = reply.clone();
            trying["op"] = json!("import_preview");
            let shown = trial.call(trying);
            assert!(shown.get("ok").is_some(), "{shown}\n{question}\n{text:?}");
            let answer = trial.call(reply);
            assert!(answer.get("ok").is_some(), "{answer}\n{question}\n{text:?}");
            look = answer["ok"].clone();
        }
        let counts = &look["table"]["counts"];
        let all = ["fields", "notes", "comments", "skipped", "blank"];
        let sum: u64 = all.iter().map(|name| counts[name].as_u64().unwrap()).sum();
        assert_eq!(counts["lines"], sum, "{text:?}");
        let drafts = look["table"]["drafts"].as_array().unwrap().len();
        if drafts == 0 {
            continue;
        }
        // On the disk now and then, since that takes the longest. The same
        // changes in memory every time.
        if round % 40 == 0 {
            let state = trial.ok(json!({ "op": "import_save" }));
            assert_eq!(state["imported"]["entries"], drafts, "{text:?}");
            continue;
        }
        let mut inner = trial.desk.inner();
        let open = opened(&mut inner).unwrap();
        let groups = &open.outline.groups;
        let importing = open.importing.as_ref().unwrap();
        let (_, edits) = importing.edits(groups, open.outline.root).unwrap();
        // Whatever is accepted, no field in the open holds what it should not.
        for edit in &edits {
            if let Edit::AddEntry {
                title,
                username,
                url,
                ..
            } = edit
            {
                for value in [title, username, url].map(shown) {
                    assert!(!value.contains("a:b@"), "{value}: {text:?}");
                }
                assert!(!shown(username).contains("password"), "{text:?}");
            }
        }
        let new = Standin.edit(&open.snapshot, &edits, 1).unwrap();
        assert!(crate::importing::holds(&Standin, &new, &edits).unwrap());
        assert!(!crate::importing::holds(&Standin, &open.snapshot, &edits).unwrap());
    }
}
