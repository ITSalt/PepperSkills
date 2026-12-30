//! The import of a file, from the dialog to the database that is opened anew.
use super::*;
use std::collections::BTreeMap;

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
            2,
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
        "parts": [[1, "password"], [3, "note"]], "title": "Shop", "environment": "stage",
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
        let new = Standin.edit(&open.snapshot, &edits, 1).unwrap();
        assert!(crate::importing::holds(&Standin, &new, &edits).unwrap());
        assert!(!crate::importing::holds(&Standin, &open.snapshot, &edits).unwrap());
    }
}
