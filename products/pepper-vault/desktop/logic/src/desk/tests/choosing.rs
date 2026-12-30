//! The choice between two versions, mostly on real KDBX files.
use super::*;
use pepper_vault_codec::{Browse, Difference, FormerGroup, ReadOnly, Refusal};
use std::sync::atomic::AtomicBool;

/// The content of a database by names, read apart from the application.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Entry {
    group: String,
    bin: bool,
    fields: Vec<(String, String, bool)>,
    attachments: Vec<String>,
}

fn read<E: Engine + Default>(file: &Path) -> Vec<Entry> {
    let codec = E::default();
    let opened = codec.open(&fs::read(file).unwrap(), &key()).unwrap();
    let outline = codec.outline(&opened).unwrap();
    let mut entries: Vec<_> = outline
        .entries
        .iter()
        .map(|entry| {
            let group = outline.groups.iter().find(|group| group.id == entry.group);
            let value = |field: &FieldInfo| {
                let value = codec.read(&opened, entry.id, &field.name).unwrap();
                (field.name.clone(), shown(&value), field.protected)
            };
            Entry {
                group: shown(&group.unwrap().name),
                bin: entry.in_bin,
                fields: entry.fields.iter().map(value).collect(),
                attachments: entry.attachments.clone(),
            }
        })
        .collect();
    entries.sort_by(|one, two| one.fields.cmp(&two.fields));
    entries
}

impl Entry {
    fn value(&self, name: &str) -> &str {
        let field = self.fields.iter().find(|field| field.0 == name);
        field.map_or("", |field| &field.1)
    }
}

#[track_caller]
fn named<'a>(entries: &'a [Entry], title: &str) -> &'a Entry {
    let mut entries = entries.iter();
    entries.find(|entry| entry.value("Title") == title).unwrap()
}

fn set(entry: Uuid, name: &str, value: &str) -> Edit {
    Edit::SetField {
        entry,
        name: name.into(),
        value: value.to_owned().into(),
        protected: name == "Password",
    }
}

fn attach(entry: Uuid, name: &str) -> Edit {
    Edit::SetAttachment {
        entry,
        name: name.into(),
        content: format!("{MARKER} in {name}").into(),
    }
}

fn new_entry(entry: Uuid, group: Uuid, title: &str) -> Edit {
    let text = |text: &str| Secret::from(text.to_owned());
    Edit::AddEntry {
        entry,
        group,
        title: text(title),
        username: text("new-user"),
        password: text("new-password"),
        url: text(""),
        notes: text(""),
    }
}

fn find(outline: &Outline, title: &str) -> Uuid {
    let mut entries = outline.entries.iter();
    entries
        .find(|entry| shown(&entry.title) == title)
        .unwrap()
        .id
}

impl<E: Engine + Default> Trial<E> {
    fn copy(&self) -> PathBuf {
        self.folder.join("base/demo (1).kdbx")
    }

    /// Another device has worked on this version, and its file comes to `to`.
    fn elsewhere(&self, from: &[u8], to: &Path, edits: impl Fn(&Outline) -> Vec<Edit>) {
        let codec = E::default();
        let opened = codec.open(from, &key()).unwrap();
        let edits = edits(&codec.outline(&opened).unwrap());
        let new = codec.edit(&opened, &edits, 1_800_000_100).unwrap();
        fs::write(to, codec.encode(&new, &key()).unwrap()).unwrap();
    }

    fn edit(&mut self, id: &str, name: &str, value: &str) -> Value {
        let fields = json!([{ "name": name, "value": value }]);
        self.call(json!({ "op": "change", "id": id, "fields": fields }))
    }

    #[track_caller]
    fn reopened(&mut self) -> Value {
        self.ok(json!({ "op": "lock" }));
        assert_eq!(unlock(self)["session"], "blocked");
        self.choice()
    }

    #[track_caller]
    fn choice(&mut self) -> Value {
        let mut answer = self.ok(json!({ "op": "versions" }));
        assert!(answer["choice"].is_object(), "{answer}");
        answer["choice"].take()
    }

    #[track_caller]
    fn plan(&mut self, foundation: usize, answers: &[Value]) -> Value {
        self.ok(json!({ "op": "choice_plan", "foundation": foundation, "answers": answers }))
    }

    fn write(&mut self, plan: &Value, drops: &[usize]) -> Value {
        self.call(json!({ "op": "choice_write", "plan": plan["plan"], "drops": drops }))
    }
}

fn offers(choice: &Value) -> Vec<Value> {
    let items = choice["items"].as_array().unwrap().iter();
    items.map(|item| item["offer"].clone()).collect()
}

/// Kind, title or name of the group, name of the field, offer.
fn items(choice: &Value) -> Vec<(String, String, String, Value)> {
    let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    let items = choice["items"].as_array().unwrap().iter();
    let mut items: Vec<_> = items
        .map(|item| {
            let names = item["names"].as_array();
            let name = names.and_then(|names| names.iter().find(|name| name.is_string()));
            let title = name.unwrap_or(&item["entry"]["title"]);
            (
                text(&item["kind"]),
                text(title),
                text(&item["name"]),
                item["offer"].clone(),
            )
        })
        .collect();
    items.sort_by_key(|item| (item.0.clone(), item.1.clone(), item.2.clone()));
    items
}

fn item(kind: &str, title: &str, name: &str, offer: Value) -> (String, String, String, Value) {
    (kind.into(), title.into(), name.into(), offer)
}

/// AC-1. The usual case with a phone.
#[test]
fn one_change_by_another_program_is_named_and_taken_with_one_answer() {
    let mut trial = Trial::<Kdbx>::created();
    let id = trial.add("Mail");
    trial.add("Shop");
    trial.edit(&id, "Notes", "own notes");
    let before = read::<Kdbx>(&trial.file());
    trial.foreign_edits(|outline| vec![set(find(outline, "Mail"), "Password", "from a phone")]);
    let theirs = fs::read(trial.file()).unwrap();

    let choice = trial.reopened();
    let kinds = [&choice["sides"][0]["kind"], &choice["sides"][1]["kind"]];
    assert_eq!(kinds, ["file", "accepted"]);
    assert_eq!(
        (&choice["only"], &choice["common"]["side"]),
        (&json!(0), &json!(1))
    );
    assert_eq!(
        items(&choice),
        [item("field", "Mail", "Password", json!(0))]
    );
    assert!(!trial.answers.iter().any(|one| one.contains("from a phone")));
    let reveal =
        |side: usize| json!({ "op": "choice_reveal", "side": side, "id": id, "field": "Password" });
    assert_eq!(trial.ok(reveal(0)), "from a phone");
    assert_eq!(trial.ok(reveal(1)), MARKER);

    let state = trial.ok(json!({ "op": "decide", "version": choice["sides"][0]["id"] }));
    assert_eq!(state["session"], "open");
    assert_eq!(
        fs::read(trial.file()).unwrap(),
        theirs,
        "the file is not written"
    );
    let mut expected = before;
    let mail = expected
        .iter_mut()
        .find(|entry| entry.value("Title") == "Mail")
        .unwrap();
    mail.fields[2].1 = "from a phone".into();
    assert_eq!(read::<Kdbx>(&trial.file()), expected);
    // Nothing waits any more.
    trial.ok(json!({ "op": "lock" }));
    assert_eq!(unlock(&mut trial)["session"], "open");
}

/// A database with two entries, a group, an attachment and two versions that
/// come from one: the own one in the file and the one of a phone. `next` puts
/// that next to the file, as a synchronization does, or in its place.
fn parted(next: bool) -> (Trial<Kdbx>, [String; 2], Vec<Entry>) {
    let mut trial = Trial::<Kdbx>::created();
    let ids = [trial.add("Mail"), trial.add("Shop")];
    trial.foreign_edits(|outline| {
        let mail = find(outline, "Mail");
        vec![attach(mail, "scan.pdf"), set(mail, "PIN", "1111")]
    });
    trial.reopened();
    let versions = trial.versions();
    trial.ok(json!({ "op": "decide", "version": versions[0]["id"] }));
    let common = fs::read(trial.file()).unwrap();
    let before = read::<Kdbx>(&trial.file());
    assert_eq!(
        trial.edit(&ids[0], "Password", "own password")["ok"],
        ids[0]
    );
    assert_eq!(trial.edit(&ids[1], "Notes", "own notes")["ok"], ids[1]);
    let to = if next { trial.copy() } else { trial.file() };
    trial.elsewhere(&common, &to, |outline| {
        let (mail, group) = (find(outline, "Mail"), Uuid([0x51; 16]));
        vec![
            set(mail, "UserName", "phone-user"),
            set(mail, "PIN", "2222"),
            Edit::AddGroup {
                group,
                parent: outline.root,
                name: "Phone".to_owned().into(),
            },
            new_entry(Uuid([0x52; 16]), group, "Taxi"),
        ]
    });
    (trial, ids, before)
}

/// AC-2. Both changes are in the new version, and everything else is as it was.
#[test]
fn independent_changes_of_both_versions_come_together() {
    for next in [true, false] {
        let (mut trial, _, before) = parted(next);
        let choice = trial.reopened();
        // The file is ours if the other version is a copy next to it.
        let (own, phone) = if next {
            (json!(0), json!(1))
        } else {
            (json!(1), json!(0))
        };
        assert_eq!(
            choice["sides"][1]["kind"],
            if next { "copy" } else { "accepted" }
        );
        assert_eq!(
            (&choice["only"], &choice["common"]["side"]),
            (&Value::Null, &Value::Null)
        );
        assert!(choice["common"]["saved"].is_number());
        assert_eq!(
            items(&choice),
            [
                item("entry", "Taxi", "", phone.clone()),
                item("field", "Mail", "PIN", phone.clone()),
                item("field", "Mail", "Password", own.clone()),
                item("field", "Mail", "UserName", phone.clone()),
                item("field", "Shop", "Notes", own.clone()),
                item("group", "Phone", "", phone.clone()),
            ]
        );
        let plan = trial.plan(0, &offers(&choice));
        assert_eq!(plan["lost"], json!([]));
        assert_eq!(plan["copied"], json!(next));
        let versions = [
            fs::read(trial.file()).unwrap(),
            copies(&trial).last().unwrap().clone(),
        ];
        if next {
            // The copy stays until the owner has moved it.
            let copy = fs::read(trial.copy()).unwrap();
            let failure = trial.write(&plan, &[]);
            assert_eq!(failure["failure"]["code"], "conflict_copy");
            assert_eq!(fs::read(trial.file()).unwrap(), versions[0]);
            assert_eq!(fs::read(trial.copy()).unwrap(), copy);
            fs::rename(trial.copy(), trial.folder.join("moved.kdbx")).unwrap();
        }
        let state = trial.write(&plan, &[]);
        assert_eq!(state["ok"]["session"], "open", "{state}");

        let mut expected = before;
        let taxi = Entry {
            group: "Phone".into(),
            bin: false,
            fields: [
                ("Title", "Taxi", false),
                ("UserName", "new-user", false),
                ("Password", "new-password", true),
                ("URL", "", false),
                ("Notes", "", false),
            ]
            .map(|(name, value, protected)| (name.into(), value.into(), protected))
            .into(),
            attachments: Vec::new(),
        };
        for entry in &mut expected {
            match entry.value("Title") {
                "Mail" => {
                    entry.fields[1].1 = "phone-user".into();
                    entry.fields[2].1 = "own password".into();
                    entry.fields[5].1 = "2222".into();
                }
                _ => entry.fields[4].1 = "own notes".into(),
            }
        }
        expected.push(taxi);
        expected.sort_by(|one, two| one.fields.cmp(&two.fields));
        assert_eq!(read::<Kdbx>(&trial.file()), expected);
        assert_eq!(named(&expected, "Mail").attachments, ["scan.pdf"]);
        assert!(
            copies(&trial).contains(&versions[0]),
            "the version in the file is kept"
        );
        // It is one version, and nothing waits after it.
        trial.ok(json!({ "op": "lock" }));
        assert_eq!(unlock(&mut trial)["session"], "open");
        // The other version is in the list of earlier ones, a copy too.
        let rows = trial.ok(json!({ "op": "history" }));
        let phone = &choice["sides"][usize::from(next)]["id"];
        assert!(
            rows.as_array()
                .unwrap()
                .iter()
                .any(|row| row["id"] == *phone)
        );
    }
}

/// AC-3. One field changed on both sides, and an entry that is deleted on one
/// side and changed on the other: in both directions, into the recycle bin and
/// for good.
#[test]
fn what_both_versions_have_changed_is_for_the_owner_to_decide() {
    let all = [[0, 0], [0, 1], [1, 0], [1, 1]];
    both_changed::<Standin>(&[(true, false), (false, false), (false, true)], &all);
    // A real file takes seconds in each round.
    both_changed::<Kdbx>(&[(true, false)], &[[1, 0]]);
    both_changed::<Kdbx>(&[(false, true)], &[[0, 0]]);
}

fn both_changed<E: Engine + Default>(ways: &[(bool, bool)], all: &[[usize; 2]]) {
    for &(own_deletes, good) in ways {
        for &answers in all {
            let mut trial = Trial::<E>::created();
            let ids = [trial.add("Mail"), trial.add("Shop")];
            let common = fs::read(trial.file()).unwrap();
            trial.edit(&ids[0], "Password", "own password");
            match own_deletes {
                true => drop(trial.ok(json!({ "op": "remove", "id": ids[1] }))),
                false => drop(trial.edit(&ids[1], "Notes", "own notes")),
            }
            trial.elsewhere(&common, &trial.copy(), |outline| {
                let (mail, shop) = (find(outline, "Mail"), find(outline, "Shop"));
                let mut edits = vec![set(mail, "Password", "phone password")];
                match (own_deletes, good) {
                    (true, _) => edits.push(set(shop, "Notes", "phone notes")),
                    (_, false) => edits.push(Edit::RemoveEntry { entry: shop }),
                    (_, true) => edits.extend([0, 1].map(|_| Edit::RemoveEntry { entry: shop })),
                }
                edits
            });
            let choice = trial.reopened();
            let kind = if good { "entry" } else { "place" };
            let mut open = items(&choice);
            open.retain(|item| item.3.is_null());
            assert_eq!(
                open,
                [
                    item(kind, "Shop", "", Value::Null),
                    item("field", "Mail", "Password", Value::Null),
                ]
                .into_iter()
                .rev()
                .collect::<Vec<_>>()
                .tap_sort()
            );
            let rows = choice["items"].as_array().unwrap();
            // Without a certain common version there is no word about who has
            // changed what, and everything is open.
            let clash = |row: &Value| row["clash"] == true || choice["common"].is_null();
            assert!(rows.iter().any(|row| row["kind"] == kind && clash(row)));

            // Without the answers nothing is written, whatever else is sent.
            let before = fs::read(trial.file()).unwrap();
            let none = json!({ "op": "choice_plan", "foundation": 0, "answers": offers(&choice) });
            trial.refused(none, "choice_open");
            trial.refused(
                json!({ "op": "choice_write", "plan": 1, "drops": [] }),
                "choice_open",
            );
            fs::remove_file(trial.copy()).unwrap();
            assert_eq!(fs::read(trial.file()).unwrap(), before);

            let given: Vec<_> = rows
                .iter()
                .map(|row| match row["offer"].is_null() {
                    false => row["offer"].clone(),
                    true if row["kind"] == "field" => json!(answers[0]),
                    true => json!(answers[1]),
                })
                .collect();
            let plan = trial.plan(0, &given);
            assert_eq!(trial.write(&plan, &[])["ok"]["session"], "open");
            let entries = read::<E>(&trial.file());
            let password = ["own password", "phone password"][answers[0]];
            assert_eq!(named(&entries, "Mail").value("Password"), password);
            let shop = named(&entries, "Shop");
            let deleted = (answers[1] == 0) == own_deletes;
            assert_eq!(shop.bin, deleted, "{own_deletes} {good} {answers:?}");
            let notes = if own_deletes {
                "phone notes"
            } else {
                "own notes"
            };
            if !deleted {
                assert!(["first\nsecond", notes].contains(&shop.value("Notes")));
            }
        }
    }
}

/// The phone has changed the field that this computer changed last. The history of
/// the entry tells whether it knew that change.
#[test]
fn a_field_that_was_changed_last_here_too_is_open_unless_the_phone_had_it() {
    for knew in [true, false] {
        let mut trial = Trial::<Standin>::created();
        let id = trial.add("Mail");
        let earlier = fs::read(trial.file()).unwrap();
        trial.edit(&id, "Password", "own password");
        let own = fs::read(trial.file()).unwrap();
        let from = if knew { own } else { earlier };
        trial.elsewhere(&from, &trial.file(), |outline| {
            let mail = outline.entries[0].id;
            vec![
                set(mail, "Password", "phone password"),
                set(mail, "URL", "phone"),
            ]
        });
        let choice = trial.reopened();
        let password = if knew { json!(0) } else { Value::Null };
        let only = if knew { json!(0) } else { Value::Null };
        assert_eq!(choice["only"], only, "{choice}");
        assert_eq!(
            items(&choice),
            [
                item("field", "Mail", "Password", password),
                item("field", "Mail", "URL", json!(0)),
            ]
        );
    }
}

/// AC-3. This program has changed a value, the phone had received that and has put
/// the earlier one back: the owner is asked, whatever else the phone has changed.
/// `clears` is the same with a note that was empty in the first version.
fn put_back<E: Engine + Default>(clears: bool, more: bool, next: bool) {
    let mut trial = Trial::<E>::created();
    let id = trial.add("Mail");
    let name = if clears { "Notes" } else { "Password" };
    let value = |trial: &Trial<E>| {
        let entries = read::<E>(&trial.file());
        named(&entries, "Mail").value(name).to_owned()
    };
    let earlier = value(&trial);
    trial.edit(&id, name, "shared or new");
    let known = fs::read(trial.file()).unwrap();
    if clears {
        trial.edit(&id, name, "computer");
    }
    let own = value(&trial);
    let to = if next { trial.copy() } else { trial.file() };
    trial.elsewhere(&known, &to, |outline| {
        let mail = find(outline, "Mail");
        let mut edits = vec![set(mail, name, &earlier)];
        edits.extend(more.then(|| set(mail, "URL", "phone")));
        edits
    });
    let choice = trial.reopened();
    let phone = usize::from(next);
    let mut expected = vec![item("field", "Mail", name, Value::Null)];
    // The history of the phone holds more than the version that is the closest.
    expected.extend(more.then(|| item("field", "Mail", "URL", Value::Null)));
    assert_eq!(items(&choice), expected.tap_sort(), "{choice}");
    let rows = choice["items"].as_array().unwrap();
    let row = rows.iter().find(|row| row["name"] == name).unwrap();
    assert_eq!(
        row["changed"],
        Value::Null,
        "nobody is said to be the only one"
    );
    assert_eq!(choice["only"], Value::Null);
    // The proposals alone are no answer.
    let plan = json!({ "op": "choice_plan", "foundation": 0, "answers": offers(&choice) });
    trial.refused(plan, "choice_open");
    if next {
        fs::remove_file(trial.copy()).unwrap();
    }
    for side in [phone, 1 - phone] {
        let answers: Vec<_> = offers(&choice)
            .into_iter()
            .map(|offer| if offer.is_null() { json!(side) } else { offer })
            .collect();
        trial.plan(phone, &answers);
    }
    let answers: Vec<_> = offers(&choice)
        .into_iter()
        .map(|offer| if offer.is_null() { json!(phone) } else { offer })
        .collect();
    let plan = trial.plan(1 - phone, &answers);
    assert_eq!(trial.write(&plan, &[])["ok"]["session"], "open");
    assert_eq!(value(&trial), earlier);
    assert_ne!(own, earlier);
}

#[test]
fn a_password_that_the_phone_has_put_back_is_open() {
    put_back::<Kdbx>(false, false, false);
}

#[test]
fn a_password_that_the_phone_has_put_back_with_another_change_is_open() {
    put_back::<Kdbx>(false, true, false);
}

#[test]
fn a_note_that_the_phone_has_cleared_is_open() {
    put_back::<Kdbx>(true, false, false);
}

#[test]
fn a_value_that_was_put_back_is_open_in_every_form() {
    for form in 0..8 {
        put_back::<Standin>(form & 1 > 0, form & 2 > 0, form & 4 > 0);
    }
}

/// What a device has done with a field of the shared entry.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Did {
    Nothing,
    New,
    Clear,
    /// The value from before the shared version.
    Back,
}

/// What a device has made of the shared entry.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Made {
    /// Its password and its notes.
    Fields([Did; 2]),
    Recycled,
    Purged,
}

const NAMES: [&str; 2] = ["Password", "Notes"];

impl Made {
    fn all() -> Vec<Self> {
        let ways = [Did::Nothing, Did::New, Did::Clear, Did::Back];
        let two = ways.map(|one| ways.map(|two| Self::Fields([one, two])));
        let mut all = two.concat();
        all.extend([Self::Recycled, Self::Purged]);
        all
    }

    fn did(self, field: usize) -> Did {
        match self {
            Self::Fields(did) => did[field],
            _ => Did::Nothing,
        }
    }

    fn gone(self) -> bool {
        matches!(self, Self::Recycled | Self::Purged)
    }

    /// The fields that it has changed, with their new values.
    fn values(self, device: &str, earlier: &[String; 2]) -> Vec<(&'static str, String)> {
        let value = |field: usize| match self.did(field) {
            Did::Nothing => None,
            Did::New => Some(format!("{device} {field}")),
            Did::Clear => Some(String::new()),
            Did::Back => Some(earlier[field].clone()),
        };
        let values = (0..2).filter_map(|field| Some((NAMES[field], value(field)?)));
        values.collect()
    }
}

/// Both devices have one shared entry and change it without each other. `next`
/// puts the file of the phone next to the one of the computer, not in its place.
/// `apart` lets the computer save each field on its own. Tells what is proposed.
fn meet<E: Engine + Default>(made: [Made; 2], next: bool, apart: bool) -> usize {
    let case = format!("{made:?} next {next} apart {apart}");
    let [computer, phone] = made;
    let mut trial = Trial::<E>::created();
    let id = trial.add("Mail");
    let entries = read::<E>(&trial.file());
    let earlier = NAMES.map(|name| named(&entries, "Mail").value(name).to_owned());
    let change = |trial: &mut Trial<E>, values: &[(&str, String)]| {
        let row = |(name, value): &(&str, String)| json!({ "name": name, "value": value });
        let fields: Vec<_> = values.iter().map(row).collect();
        trial.ok(json!({ "op": "change", "id": id, "fields": fields }));
    };
    let shared = NAMES.map(|name| (name, format!("shared {name}")));
    change(&mut trial, &shared);
    let known = fs::read(trial.file()).unwrap();

    let values = computer.values("computer", &earlier);
    for values in values.chunks(if apart { 1 } else { 2 }) {
        change(&mut trial, values);
    }
    if computer.gone() {
        trial.ok(json!({ "op": "remove", "id": id }));
    }
    if computer == Made::Purged {
        trial.ok(json!({ "op": "purge", "id": id }));
    }
    let to = if next { trial.copy() } else { trial.file() };
    if phone == Made::Fields([Did::Nothing; 2]) {
        fs::write(&to, &known).unwrap();
    } else {
        trial.elsewhere(&known, &to, |outline| {
            let mail = find(outline, "Mail");
            let values = phone.values("phone", &earlier);
            let mut edits: Vec<_> = values.iter().map(|(n, v)| set(mail, n, v)).collect();
            let times = [phone.gone(), phone == Made::Purged];
            let times = times.into_iter().filter(|one| *one);
            edits.extend(times.map(|_| Edit::RemoveEntry { entry: mail }));
            edits
        });
    }

    trial.ok(json!({ "op": "lock" }));
    let ends = |field: usize| {
        let end = |made: Made, device| {
            let values = made.values(device, &earlier);
            values.into_iter().find(|one| one.0 == NAMES[field])
        };
        [end(computer, "computer"), end(phone, "phone")]
    };
    let changed = |made: Made| (0..2).any(|field| made.did(field) != Did::Nothing);
    let disputed = |field: usize| match ends(field) {
        [Some(one), Some(two)] => one != two,
        _ => false,
    };
    let torn = computer.gone() && changed(phone) || phone.gone() && changed(computer);
    let dispute = torn || disputed(0) || disputed(1);
    if unlock(&mut trial)["session"] == "open" {
        assert!(!dispute, "{case}: nobody was asked");
        return 0;
    }
    let mut answer = trial.ok(json!({ "op": "versions" }));
    let choice = answer["choice"].take();
    if choice.is_null() {
        assert!(!dispute, "{case}: nobody was asked");
        return 0;
    }
    // The side of the phone.
    let theirs = usize::from(next);
    let mut open = 0;
    for row in choice["items"].as_array().unwrap() {
        let field = NAMES.iter().position(|name| row["name"] == **name);
        let (contested, did) = match field {
            Some(field) => (
                disputed(field),
                made.map(|made| made.did(field) != Did::Nothing),
            ),
            None => (torn, made.map(Made::gone)),
        };
        let offer = &row["offer"];
        if contested {
            assert_eq!(*offer, Value::Null, "{case}: {choice}");
            open += 1;
        }
        // Whatever is proposed is the change of that side, and of no other.
        let both_gone = made.iter().all(|made| made.gone());
        if let Some(side) = offer.as_u64().filter(|_| !both_gone) {
            let phone = side as usize == theirs;
            assert_eq!(did, [!phone, phone], "{case}: {choice}");
        }
    }
    let plan = json!({ "op": "choice_plan", "foundation": 0, "answers": offers(&choice) });
    if dispute {
        assert!(open > 0, "{case}: {choice}");
        assert_eq!(choice["only"], Value::Null, "{case}");
        trial.refused(plan, "choice_open");
    }
    let offers = offers(&choice);
    offers.iter().filter(|offer| offer.is_number()).count()
}

/// AC-3. Two devices and one shared entry, in every small form. Whenever both have
/// changed a field to different ends, or one has deleted what the other one has
/// changed, the owner is asked, and the proposals alone are no answer.
#[test]
fn what_two_devices_do_with_one_entry_is_never_decided_unasked() {
    let mut cases = Vec::new();
    for computer in Made::all() {
        for phone in Made::all() {
            for next in [false, true] {
                cases.push(([computer, phone], next, false));
                let both = |made: Made| (0..2).all(|field| made.did(field) != Did::Nothing);
                if both(computer) && both(phone) {
                    cases.push(([computer, phone], next, true));
                }
            }
        }
    }
    assert_eq!(cases.len(), 18 * 18 * 2 + 9 * 9 * 2);
    let proposed: usize = std::thread::scope(|scope| {
        let part = |cases: Vec<([Made; 2], bool, bool)>| {
            let meet = |(made, next, apart)| meet::<Standin>(made, next, apart);
            scope.spawn(move || cases.into_iter().map(meet).sum::<usize>())
        };
        // They mostly wait for the disk.
        let parts = cases.chunks(cases.len().div_ceil(16));
        let parts: Vec<_> = parts.map(|cases| part(cases.to_vec())).collect();
        parts.into_iter().map(|part| part.join().unwrap()).sum()
    });
    assert!(proposed > 100, "{proposed}: what is proved is proposed");
}

/// AC-1. The computer saves, and the phone changes that entry once: one answer.
#[test]
fn one_save_of_the_phone_stays_a_proposal() {
    let nothing = Made::Fields([Did::Nothing; 2]);
    for did in [
        [Did::New, Did::Nothing],
        [Did::New, Did::New],
        [Did::Clear, Did::New],
    ] {
        let changed = did.iter().filter(|did| **did != Did::Nothing).count();
        let proposed = meet::<Standin>([nothing, Made::Fields(did)], false, false);
        assert_eq!(proposed, changed, "{did:?}");
    }
    assert_eq!(meet::<Standin>([nothing, Made::Recycled], false, false), 1);
}

/// How much a database keeps of the earlier values of its entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Keeps {
    Usual,
    /// `HistoryMaxItems` is 0.
    Nothing,
    /// An attachment of 7 MB is larger than `HistoryMaxSize`. The values from
    /// before it are kept until the next change.
    NoneSoLarge,
}

/// A real file with one entry that this program has accepted.
fn keeping(keeps: Keeps) -> (Trial<Kdbx>, String) {
    let mut trial = Trial::<Kdbx>::created();
    let id = trial.add("Mail");
    trial.edit(&id, "Notes", "own notes");
    match keeps {
        Keeps::Usual => return (trial, id),
        Keeps::Nothing => {
            let key = ov_kdbx::CompositeKey::new().with_password(PHRASE);
            let mut database = ov_kdbx::read(&fs::read(trial.file()).unwrap(), &key).unwrap();
            database.meta.history_max_items = 0;
            ov_kdbx::entries::apply_history_rules(&mut database);
            fs::write(trial.file(), ov_kdbx::write(&database, &key).unwrap()).unwrap();
        }
        Keeps::NoneSoLarge => trial.foreign_edits(|outline| {
            vec![Edit::SetAttachment {
                entry: find(outline, "Mail"),
                name: "scan.pdf".into(),
                content: vec![b'7'; 7 << 20].into(),
            }]
        }),
    }
    let choice = trial.reopened();
    trial.ok(json!({ "op": "decide", "version": choice["sides"][0]["id"] }));
    (trial, id)
}

/// WP-APP-17 F-7. Two empty histories are alike and prove nothing.
#[test]
fn a_password_changed_twice_is_open_if_the_database_keeps_no_earlier_values() {
    for keeps in [Keeps::Usual, Keeps::Nothing, Keeps::NoneSoLarge] {
        let (mut trial, id) = keeping(keeps);
        let common = fs::read(trial.file()).unwrap();
        assert_eq!(trial.edit(&id, "Password", "computer")["ok"], id);
        trial.elsewhere(&common, &trial.file(), |outline| {
            vec![set(find(outline, "Mail"), "Password", "phone")]
        });
        let theirs = fs::read(trial.file()).unwrap();
        let choice = trial.reopened();
        let open = [item("field", "Mail", "Password", Value::Null)];
        assert_eq!(items(&choice), open, "{keeps:?}");
        assert_eq!(choice["only"], Value::Null, "{keeps:?}");
        for foundation in [0, 1] {
            let offers = offers(&choice);
            let plan = json!({ "op": "choice_plan", "foundation": foundation, "answers": offers });
            trial.refused(plan, "choice_open");
        }
        assert_eq!(fs::read(trial.file()).unwrap(), theirs);
        let plan = trial.plan(0, &[json!(1)]);
        assert_eq!(trial.write(&plan, &[])["ok"]["session"], "open");
        let entries = read::<Kdbx>(&trial.file());
        assert_eq!(named(&entries, "Mail").value("Password"), "computer");
    }
}

/// The other half: a change that the history proves takes one answer.
#[test]
fn a_change_of_the_phone_alone_is_proposed_only_if_the_history_proves_it() {
    for keeps in [Keeps::Usual, Keeps::Nothing, Keeps::NoneSoLarge] {
        let (mut trial, _) = keeping(keeps);
        trial.foreign_edits(|outline| vec![set(find(outline, "Mail"), "Password", "phone")]);
        let choice = trial.reopened();
        let proved = match keeps {
            Keeps::Usual => json!(0),
            _ => Value::Null,
        };
        let expected = [item("field", "Mail", "Password", proved.clone())];
        assert_eq!(items(&choice), expected, "{keeps:?}");
        assert_eq!(choice["only"], proved, "{keeps:?}");
    }
}

/// AC-3. The phone has deleted the entry for good. Its file does not tell which
/// state of it that was, so the owner is asked.
#[test]
fn a_deletion_for_good_by_the_phone_is_open() {
    let mut trial = Trial::<Standin>::created();
    trial.add("Mail");
    trial.foreign_edits(|outline| {
        let entry = find(outline, "Mail");
        vec![Edit::RemoveEntry { entry }, Edit::RemoveEntry { entry }]
    });
    let choice = trial.reopened();
    assert_eq!(items(&choice), [item("entry", "Mail", "", Value::Null)]);
    assert_eq!(choice["only"], Value::Null, "{choice}");
}

/// AC-3. This computer has changed the password and has put it back, and the phone
/// has another one: both have changed it.
#[test]
fn a_password_that_was_put_back_here_is_open() {
    let mut trial = Trial::<Standin>::created();
    let id = trial.add("Mail");
    let known = fs::read(trial.file()).unwrap();
    trial.edit(&id, "Password", "computer");
    trial.edit(&id, "Password", MARKER);
    trial.elsewhere(&known, &trial.file(), |outline| {
        vec![set(find(outline, "Mail"), "Password", "phone")]
    });
    let choice = trial.reopened();
    assert_eq!(
        items(&choice),
        [item("field", "Mail", "Password", Value::Null)]
    );
}

/// AC-3. Both devices have given the shared entry a password of their own and have
/// cleared the same note, so the version of this program is the closest one (F-6).
#[test]
fn two_passwords_and_one_cleared_note_are_no_change_of_the_phone_alone() {
    let made = Made::Fields([Did::New, Did::Clear]);
    assert_eq!(meet::<Kdbx>([made; 2], false, false), 0);
}

/// AC-3. The version of this program is the closest one, as it has changed more
/// since. An earlier version tells that the value was there before. A value that
/// is new is the change of the phone alone, as ever (AC-1).
#[test]
fn a_value_that_was_put_back_is_open_when_the_own_version_is_the_closest() {
    for (value, open) in [(MARKER, true), ("brand new", false)] {
        let mut trial = Trial::<Standin>::created();
        let id = trial.add("Mail");
        let fields = json!([
            { "name": "Password", "value": "new password" },
            { "name": "Notes", "value": "own notes" },
            { "name": "URL", "value": "own" },
        ]);
        trial.ok(json!({ "op": "change", "id": id, "fields": fields }));
        let known = fs::read(trial.file()).unwrap();
        trial.elsewhere(&known, &trial.file(), |outline| {
            vec![set(find(outline, "Mail"), "Password", value)]
        });
        let choice = trial.reopened();
        let (offer, only) = match open {
            true => (Value::Null, Value::Null),
            false => (json!(0), json!(0)),
        };
        assert_eq!(items(&choice), [item("field", "Mail", "Password", offer)]);
        assert_eq!(choice["only"], only, "{choice}");
    }
}

/// AC-3. The same after a conflict, where the store knows the common version.
#[test]
fn a_value_that_was_put_back_is_open_after_a_conflict() {
    let mut trial = Trial::<Stubborn>::created();
    let id = trial.add("Mail");
    trial.edit(&id, "Password", "new password");
    let known = fs::read(trial.file()).unwrap();
    let again = trial.folder.join("again");
    trial.elsewhere(&known, &again, |outline| {
        vec![set(find(outline, "Mail"), "Password", MARKER)]
    });
    let faster = Some((trial.file(), fs::read(&again).unwrap()));
    *trial.desk.engine.faster.lock().unwrap() = faster;
    trial.edit(&id, "Notes", "own notes");
    assert_eq!(trial.session(), "blocked");
    let choice = trial.choice();
    let password = items(&choice).into_iter().find(|item| item.2 == "Password");
    assert_eq!(
        password,
        Some(item("field", "Mail", "Password", Value::Null)),
        "{choice}"
    );
}

/// The phone comes back with a version from long ago. As far as the program looks
/// it finds the common one, and beyond that it does not guess.
#[test]
fn a_version_from_long_ago_is_no_change_of_the_other_side_alone() {
    for (saves, known) in [(20, true), (40, false)] {
        let mut trial = Trial::<Standin>::created();
        trial.add("Mail");
        let earlier = fs::read(trial.file()).unwrap();
        for number in 0..saves {
            trial.add(&format!("Own {number}"));
        }
        trial.elsewhere(&earlier, &trial.file(), |outline| {
            vec![set(find(outline, "Mail"), "URL", "phone")]
        });
        let choice = trial.reopened();
        assert_eq!(choice["common"].is_object(), known);
        assert_eq!(choice["only"], Value::Null);
        let offers = offers(&choice);
        let own = offers.iter().filter(|offer| **offer == 1).count();
        let theirs = offers.iter().filter(|offer| **offer == 0).count();
        assert_eq!((own, theirs), if known { (saves, 1) } else { (0, 0) });
    }
}

trait Sorted {
    fn tap_sort(self) -> Self;
}

impl Sorted for Vec<(String, String, String, Value)> {
    fn tap_sort(mut self) -> Self {
        self.sort_by_key(|item| (item.0.clone(), item.1.clone(), item.2.clone()));
        self
    }
}

/// Without a common version nothing is proposed.
#[test]
fn without_a_common_version_every_difference_is_open() {
    let mut trial = Trial::<Kdbx>::created();
    let id = trial.add("Mail");
    trial.elsewhere(&fs::read(trial.file()).unwrap(), &trial.copy(), |outline| {
        vec![
            set(find(outline, "Mail"), "Password", "phone password"),
            new_entry(Uuid([0x52; 16]), outline.root, "Taxi"),
        ]
    });
    let choice = trial.reopened();
    assert_eq!(
        (&choice["changed"], &choice["common"], &choice["only"]),
        (&Value::Null, &Value::Null, &Value::Null)
    );
    assert_eq!(offers(&choice), [Value::Null, Value::Null]);
    assert_eq!(choice["items"].as_array().unwrap().len(), 2);
    // The copy is taken whole once it is out of the way.
    let whole = json!({ "op": "decide", "version": choice["sides"][1]["id"] });
    trial.refused(whole.clone(), "conflict_copy");
    fs::remove_file(trial.copy()).unwrap();
    assert_eq!(trial.ok(whole)["session"], "open");
    let reveal = json!({ "op": "reveal", "id": id, "field": "Password" });
    assert_eq!(trial.ok(reveal), "phone password");
}

/// A copy that was compared and moved away before the choice still waits, also
/// after a lock. The copy of an earlier version has nothing new and does not.
#[test]
fn a_copy_that_was_moved_away_is_not_forgotten() {
    let (mut trial, _, _) = parted(true);
    trial.reopened();
    fs::remove_file(trial.copy()).unwrap();
    let choice = trial.reopened();
    assert_eq!(choice["sides"][1]["kind"], "other");
    let keep = json!({ "op": "decide", "version": choice["sides"][0]["id"] });
    assert_eq!(trial.ok(keep)["session"], "open");
    trial.ok(json!({ "op": "lock" }));
    assert_eq!(unlock(&mut trial)["session"], "open");

    let mut trial = Trial::<Standin>::created();
    trial.add("Mail");
    let earlier = fs::read(trial.file()).unwrap();
    trial.add("Shop");
    fs::write(trial.copy(), earlier).unwrap();
    // The program meets it while the database is open.
    let group = trial.ok(json!({ "op": "state" }))["root"].take();
    trial.refused(
        json!({ "op": "add_group", "parent": group, "name": "Cards" }),
        "conflict_copy",
    );
    assert_eq!(trial.session(), "blocked");
    let choice = trial.choice();
    assert_eq!(
        (&choice["only"], &choice["common"]["side"]),
        (&json!(0), &json!(1))
    );
    // There is nothing to decide, and without the copy the database opens.
    fs::remove_file(trial.copy()).unwrap();
    assert_eq!(trial.ok(json!({ "op": "versions" }))["session"], "open");
    assert_eq!(trial.titles(None, ""), ["Mail", "Shop"]);
}

/// Several copies come up one after another, and more of them than the store
/// has room for do not block the owner.
#[test]
fn copies_are_compared_one_after_another() {
    let mut trial = Trial::<Standin>::created();
    let id = trial.add("Mail");
    for round in 0..3 {
        let from = fs::read(trial.file()).unwrap();
        for number in [1, 2] {
            let copy = trial.folder.join(format!("base/demo ({number}).kdbx"));
            trial.elsewhere(&from, &copy, |outline| {
                vec![set(
                    outline.entries[0].id,
                    "Notes",
                    &format!("copy {round} {number}"),
                )]
            });
        }
        let first = trial.reopened();
        assert_eq!(first["sides"][1]["name"], "demo (1).kdbx");
        for number in [1, 2] {
            let _ = fs::remove_file(trial.folder.join(format!("base/demo ({number}).kdbx")));
        }
        let plan = trial.plan(0, &[json!(1)]);
        assert_eq!(
            trial.write(&plan, &[])["ok"]["session"],
            "blocked",
            "the second waits"
        );
        let second = trial.reopened();
        let reveal = json!({ "op": "choice_reveal", "side": 1, "id": id, "field": "Notes" });
        assert_eq!(trial.ok(reveal), format!("copy {round} 2"));
        let keep = json!({ "op": "decide", "version": second["sides"][0]["id"] });
        assert_eq!(trial.ok(keep)["session"], "open");
        let entry = trial.ok(json!({ "op": "entry", "id": id }));
        assert_eq!(entry["fields"][4]["value"], format!("copy {round} 1"));
    }
}

/// Files next to the database that are no version of it are named, never taken.
#[test]
fn a_copy_that_does_not_open_or_is_another_database_is_named() {
    let mut trial = Trial::<Standin>::created();
    trial.add("Mail");
    fs::write(trial.copy(), "someone's file").unwrap();
    trial.ok(json!({ "op": "lock" }));
    assert_eq!(unlock(&mut trial)["session"], "blocked");
    for _ in 0..6 {
        let answer = trial.ok(json!({ "op": "versions" }));
        assert_eq!(
            answer["problems"],
            json!([{ "name": "demo (1).kdbx", "code": "damaged" }])
        );
        assert_eq!(
            (&answer["choice"], &answer["copies"]),
            (&Value::Null, &json!(["demo (1).kdbx"]))
        );
        // Such files do not fill the store.
        fs::write(
            trial.copy(),
            format!("someone's file {}", trial.answers.len()),
        )
        .unwrap();
    }
    fs::remove_file(trial.copy()).unwrap();
    assert_eq!(trial.ok(json!({ "op": "versions" }))["session"], "open");

    let mut trial = Trial::<Kdbx>::created();
    trial.add("Mail");
    let other = Kdbx.create(&key(), "another", 5).unwrap();
    fs::write(trial.copy(), other).unwrap();
    let choice = trial.reopened();
    assert_eq!(choice["foreign"], true);
    let plan = json!({ "op": "choice_plan", "foundation": 0, "answers": [] });
    trial.refused(plan, "internal");
}

/// The file and what another program writes into it.
type Faster = (PathBuf, Vec<u8>);

/// A codec that refuses to write when a test says so, or lets another program
/// be faster.
#[derive(Clone, Default)]
struct Stubborn {
    codec: Standin,
    refuses: std::sync::Arc<AtomicBool>,
    faster: std::sync::Arc<Mutex<Option<Faster>>>,
}

type Checked<T> = std::result::Result<T, Refusal>;
type Inside = <Standin as Codec>::Snapshot;

impl Codec for Stubborn {
    type Snapshot = Inside;

    fn open(&self, file: &[u8], key: &Key) -> Checked<Inside> {
        self.codec.open(file, key)
    }

    fn read_only(&self, snapshot: &Inside) -> Option<ReadOnly> {
        self.codec.read_only(snapshot)
    }

    fn read(&self, snapshot: &Inside, entry: Uuid, field: &str) -> Checked<Secret> {
        self.codec.read(snapshot, entry, field)
    }

    fn edit(&self, snapshot: &Inside, edits: &[Edit], now: i64) -> Checked<Inside> {
        self.codec.edit(snapshot, edits, now)
    }

    /// The store asks for this once in a save, and has read the file before.
    fn encode(&self, snapshot: &Inside, key: &Key) -> Checked<Vec<u8>> {
        if self.refuses.load(Ordering::SeqCst) {
            return Err(Refusal::new(Reason::Failed, "invented"));
        }
        if let Some((file, bytes)) = self.faster.lock().unwrap().take() {
            fs::write(file, bytes).unwrap();
        }
        self.codec.encode(snapshot, key)
    }

    fn check(&self, file: &[u8], key: &Key, expected: &Inside) -> Checked<()> {
        self.codec.check(file, key, expected)
    }

    fn compare(&self, one: &Inside, two: &Inside) -> Checked<Vec<Difference>> {
        self.codec.compare(one, two)
    }
}

impl Browse for Stubborn {
    fn outline(&self, snapshot: &Inside) -> Checked<Outline> {
        self.codec.outline(snapshot)
    }

    fn former_groups(&self, snapshot: &Inside) -> Checked<Vec<FormerGroup>> {
        self.codec.former_groups(snapshot)
    }
}

impl Engine for Stubborn {
    fn create(&self, key: &Key, name: &str, now: i64) -> Checked<Vec<u8>> {
        self.codec.create(key, name, now)
    }
}

/// An own version and one of a phone in the place of the file.
fn stubborn() -> (Trial<Stubborn>, String, [Vec<u8>; 2]) {
    let mut trial = Trial::<Stubborn>::created();
    let id = trial.add("Mail");
    let common = fs::read(trial.file()).unwrap();
    trial.edit(&id, "Notes", "own notes");
    let own = fs::read(trial.file()).unwrap();
    let file = trial.file();
    trial.elsewhere(&common, &file, |outline| {
        vec![set(find(outline, "Mail"), "Password", "phone password")]
    });
    let phone = fs::read(&file).unwrap();
    (trial, id, [phone, own])
}

fn both_there(trial: &Trial<Stubborn>) {
    let entries = read::<Standin>(&trial.file());
    let mail = named(&entries, "Mail");
    assert_eq!(
        (mail.value("Password"), mail.value("Notes")),
        ("phone password", "own notes")
    );
}

/// AC-4. The write fails: the owner hears which version the file holds, both
/// are kept, and the same choice can be written again, also after a lock.
#[test]
fn a_choice_that_cannot_be_written_loses_nothing() {
    for (foundation, locked) in [(0, false), (1, false), (0, true), (1, true)] {
        let (mut trial, _, versions) = stubborn();
        let choice = trial.reopened();
        let plan = trial.plan(foundation, &offers(&choice));
        trial.desk.engine.refuses.store(true, Ordering::SeqCst);
        for _ in 0..2 {
            let failure = &trial.write(&plan, &[])["failure"];
            assert_eq!(
                (&failure["code"], &failure["saved"], &failure["holds"]),
                (&json!("check_failed"), &json!("no"), &json!(foundation))
            );
            assert_eq!(fs::read(trial.file()).unwrap(), versions[foundation]);
            assert_eq!(trial.session(), "blocked");
            let kept = copies(&trial);
            let waiting = trial.desk.inner();
            drop(waiting);
            assert!(kept.contains(&versions[foundation]));
            assert!(kept.contains(&versions[1]), "the own version is a copy");
        }
        trial.desk.engine.refuses.store(false, Ordering::SeqCst);
        let plan = match locked {
            false => plan,
            // The other version is not forgotten with the session.
            true => {
                let choice = trial.reopened();
                let foundation = choice["foundation"].as_u64().unwrap() as usize;
                trial.plan(foundation, &offers(&choice))
            }
        };
        assert_eq!(trial.write(&plan, &[])["ok"]["session"], "open");
        both_there(&trial);
        for version in &versions {
            assert!(copies(&trial).contains(version));
        }
    }
}

/// AC-4. Another program writes the file: before the owner confirms, and in the
/// middle of the write.
#[test]
fn a_change_by_another_program_during_the_choice_is_compared_again() {
    for during in [false, true] {
        let (mut trial, id, versions) = stubborn();
        let choice = trial.reopened();
        let plan = trial.plan(0, &offers(&choice));
        let again = trial.folder.join("again");
        trial.elsewhere(&versions[0], &again, |outline| {
            vec![set(
                find(outline, "Mail"),
                "URL",
                "https://later.example.com",
            )]
        });
        let later = fs::read(&again).unwrap();
        match during {
            false => fs::write(trial.file(), &later).unwrap(),
            true => {
                let faster = Some((trial.file(), later.clone()));
                *trial.desk.engine.faster.lock().unwrap() = faster;
            }
        }
        let failure = &trial.write(&plan, &[])["failure"];
        let code = if during {
            "choice_changed"
        } else {
            "changed_elsewhere"
        };
        assert_eq!(failure["code"], code);
        assert_eq!(failure.get("holds"), None);
        assert_eq!(
            fs::read(trial.file()).unwrap(),
            later,
            "it is not written over"
        );
        assert!(copies(&trial).contains(&versions[1]));

        // The next choice has all three. The phone has saved the entry twice since
        // the common version, which proves nothing about it: it is for the owner.
        // After a conflict its first save is the common version.
        let choice = trial.choice();
        let open = items(&choice).into_iter().filter(|item| item.3.is_null());
        let open: Vec<_> = open.map(|item| item.2).collect();
        let expected: &[&str] = match during {
            true => &[],
            false => &["Notes", "Password", "URL"],
        };
        assert_eq!(open, expected, "{choice}");
        let rows = choice["items"].as_array().unwrap().iter();
        let answers: Vec<_> = rows
            .map(|row| json!(usize::from(row["name"] == "Notes")))
            .collect();
        let plan = trial.plan(0, &answers);
        assert!(trial.write(&plan, &[])["ok"].is_object());
        // The two versions of the first choice are on the list too: it was not
        // carried out. They are compared as well, and nothing of them is taken
        // without an answer.
        let mut seen = Vec::new();
        while trial.session() == "blocked" {
            let choice = trial.choice();
            assert_eq!(choice["sides"][1]["kind"], "other");
            assert!(!seen.contains(&choice["sides"][1]["id"]), "asked twice");
            seen.push(choice["sides"][1]["id"].clone());
            let keep = json!({ "op": "decide", "version": choice["sides"][0]["id"] });
            trial.ok(keep);
        }
        both_there(&trial);
        let entry = trial.ok(json!({ "op": "entry", "id": id }));
        assert_eq!(entry["fields"][3]["value"], "https://later.example.com");
    }
}

/// AC-4. Another program writes the file while the owner takes the version of the
/// phone as a whole. That version still comes up, also after a lock.
#[test]
fn a_version_is_not_forgotten_when_the_file_changes_before_it_is_taken() {
    for locked in [false, true] {
        let mut trial = Trial::<Stubborn>::created();
        trial.add("Mail");
        let common = fs::read(trial.file()).unwrap();
        let file = trial.file();
        trial.elsewhere(&common, &file, |outline| {
            vec![set(find(outline, "Mail"), "Password", "phone password")]
        });
        let choice = trial.reopened();
        assert_eq!(choice["only"], 0);
        trial.elsewhere(&common, &file, |outline| {
            vec![set(find(outline, "Mail"), "Notes", "later notes")]
        });
        let first = choice["sides"][0]["id"].clone();
        let whole = json!({ "op": "decide", "version": first });
        trial.refused(whole, "changed_elsewhere");

        let choice = if locked {
            trial.reopened()
        } else {
            trial.choice()
        };
        assert_eq!(
            items(&choice),
            [item("field", "Mail", "Notes", json!(0))],
            "{choice}"
        );
        let whole = json!({ "op": "decide", "version": choice["sides"][0]["id"] });
        assert_eq!(trial.ok(whole)["session"], "blocked", "the phone waits");
        let choice = trial.choice();
        assert_eq!(choice["sides"][1]["id"], first);
        let password = |item: &(String, String, String, Value)| item.2 == "Password";
        assert!(items(&choice).iter().any(password), "{choice}");
        let rows = choice["items"].as_array().unwrap().iter();
        let answers: Vec<_> = rows
            .map(|row| json!(usize::from(row["name"] == "Password")))
            .collect();
        let plan = trial.plan(0, &answers);
        assert_eq!(trial.write(&plan, &[])["ok"]["session"], "open");
        let entries = read::<Standin>(&trial.file());
        let mail = named(&entries, "Mail");
        assert_eq!(
            (mail.value("Password"), mail.value("Notes")),
            ("phone password", "later notes")
        );
        let rows = trial.ok(json!({ "op": "history" }));
        assert!(
            rows.as_array()
                .unwrap()
                .iter()
                .any(|row| row["id"] == first)
        );
        // Both are decided about now.
        trial.ok(json!({ "op": "lock" }));
        assert_eq!(unlock(&mut trial)["session"], "open");
    }
}

/// AC-5. A copy with a changed entry and an attachment, and the entry is deleted
/// for good here: it needs an answer, also after the copy was moved away.
#[test]
fn a_copy_with_an_open_question_waits_after_it_was_moved_away() {
    let mut trial = Trial::<Kdbx>::created();
    let id = trial.add("Mail");
    trial.add("Shop");
    let common = fs::read(trial.file()).unwrap();
    trial.ok(json!({ "op": "remove", "id": id }));
    trial.ok(json!({ "op": "purge", "id": id }));
    trial.elsewhere(&common, &trial.copy(), |outline| {
        let mail = find(outline, "Mail");
        vec![
            set(mail, "Password", "phone password"),
            attach(mail, "scan.pdf"),
        ]
    });
    let copy = trial.reopened()["sides"][1]["id"].take();
    fs::remove_file(trial.copy()).unwrap();
    for locked in [false, true] {
        let choice = if locked {
            trial.reopened()
        } else {
            trial.choice()
        };
        assert_eq!(choice["sides"][1]["id"], copy);
        assert_eq!(choice["old"], false);
        assert_eq!(items(&choice), [item("entry", "Mail", "", Value::Null)]);
        assert_eq!(choice["items"][0]["clash"], true);
        assert_eq!(choice["loses"][0][0]["name"], "scan.pdf");
    }
    // Taken as an answer, the version is among the earlier ones.
    let choice = trial.choice();
    let plan = trial.plan(0, &[json!(0)]);
    assert_eq!(plan["lost"][0]["name"], "scan.pdf", "{choice}");
    assert_eq!(trial.write(&plan, &[0])["ok"]["session"], "open");
    let rows = trial.ok(json!({ "op": "history" }));
    assert!(rows.as_array().unwrap().iter().any(|row| row["id"] == copy));
}

/// AC-5. The owner has removed an attachment here that an old copy still has: the
/// copy has no other news, and the owner is asked all the same.
#[test]
fn an_old_copy_with_an_attachment_of_its_own_is_not_settled_unasked() {
    let mut trial = Trial::<Kdbx>::created();
    let id = trial.add("Mail");
    trial.foreign_edits(|outline| vec![attach(find(outline, "Mail"), "scan.pdf")]);
    let choice = trial.reopened();
    trial.ok(json!({ "op": "decide", "version": choice["sides"][0]["id"] }));
    let earlier = fs::read(trial.file()).unwrap();
    trial.ok(json!({ "op": "remove", "id": id }));
    trial.ok(json!({ "op": "purge", "id": id }));
    fs::write(trial.copy(), earlier).unwrap();
    let choice = trial.reopened();
    assert_eq!(choice["old"], false, "{choice}");
    fs::remove_file(trial.copy()).unwrap();
    let choice = trial.choice();
    assert_eq!(choice["loses"][0][0]["name"], "scan.pdf");
}

/// AC-6. A field was protected when the owner began to edit it. It is saved with
/// its protection, also on a version that has none for it or lacks the field.
#[test]
fn a_draft_keeps_the_protection_that_it_had() {
    for removed in [false, true] {
        let mut trial = Trial::<Kdbx>::created();
        let id = trial.add("Mail");
        let guard = |protected| {
            move |outline: &Outline| {
                vec![Edit::SetField {
                    entry: find(outline, "Mail"),
                    name: "UserName".into(),
                    value: "demo-user".to_owned().into(),
                    protected,
                }]
            }
        };
        trial.foreign_edits(guard(true));
        let choice = trial.reopened();
        trial.ok(json!({ "op": "decide", "version": choice["sides"][0]["id"] }));
        let entry = trial.ok(json!({ "op": "entry", "id": id }));
        assert_eq!(entry["fields"][1]["protected"], true);
        match removed {
            false => trial.foreign_edits(guard(false)),
            true => trial.foreign_edits(|outline| {
                vec![Edit::RemoveField {
                    entry: find(outline, "Mail"),
                    name: "UserName".into(),
                }]
            }),
        }
        let choice = trial.reopened();
        trial.ok(json!({ "op": "decide", "version": choice["sides"][0]["id"] }));
        let fields = json!([{ "name": "UserName", "value": "draft-user", "protected": true }]);
        trial.ok(json!({ "op": "change", "id": id, "fields": fields }));
        let entries = read::<Kdbx>(&trial.file());
        let fields = &named(&entries, "Mail").fields;
        let field = fields.iter().find(|field| field.0 == "UserName");
        assert_eq!(field, Some(&("UserName".into(), "draft-user".into(), true)));
        let entry = trial.ok(json!({ "op": "entry", "id": id })).to_string();
        let list = trial.ok(json!({ "op": "list", "group": null, "query": "" }));
        assert!(!entry.contains("draft-user"), "{entry}");
        assert!(!list.to_string().contains("draft-user"), "{list}");
    }
}

/// AC-5. An attachment that only one version has stays in the new version, or
/// the owner has said that it need not.
#[test]
fn an_attachment_of_one_version_is_not_lost_without_an_answer() {
    let make = || {
        let mut trial = Trial::<Kdbx>::created();
        let id = trial.add("Mail");
        let common = fs::read(trial.file()).unwrap();
        trial.edit(&id, "Notes", "own notes");
        trial.elsewhere(&common, &trial.copy(), |outline| {
            let (mail, taxi) = (find(outline, "Mail"), Uuid([0x52; 16]));
            vec![
                attach(mail, "scan.pdf"),
                new_entry(taxi, outline.root, "Taxi"),
                attach(taxi, "pass.png"),
            ]
        });
        let choice = trial.reopened();
        fs::remove_file(trial.copy()).unwrap();
        (trial, choice)
    };
    // It is proposed to begin with the version that has them.
    let (mut trial, choice) = make();
    assert_eq!(choice["foundation"], 1);
    assert_eq!(choice["attachments"][0]["name"], "scan.pdf");
    let lost: Vec<_> = choice["loses"][0]
        .as_array()
        .unwrap()
        .iter()
        .map(|one| one["name"].clone())
        .collect();
    assert_eq!(lost, ["scan.pdf", "pass.png"]);
    assert_eq!(choice["loses"][1], json!([]));
    let plan = trial.plan(1, &offers(&choice));
    assert_eq!(plan["lost"], json!([]));
    assert_eq!(trial.write(&plan, &[])["ok"]["session"], "open");
    let entries = read::<Kdbx>(&trial.file());
    assert_eq!(named(&entries, "Mail").attachments, ["scan.pdf"]);
    assert_eq!(named(&entries, "Mail").value("Notes"), "own notes");
    assert_eq!(named(&entries, "Taxi").attachments, ["pass.png"]);

    // With the other one, each of them needs a yes.
    let (mut trial, choice) = make();
    let before = fs::read(trial.file()).unwrap();
    let plan = trial.plan(0, &offers(&choice));
    assert_eq!(plan["lost"].as_array().unwrap().len(), 2);
    for drops in [&[][..], &[0], &[1]] {
        assert_eq!(
            trial.write(&plan, drops)["failure"]["code"],
            "choice_attachment"
        );
    }
    let whole = json!({ "op": "decide", "version": choice["sides"][0]["id"] });
    trial.refused(whole, "choice_attachment");
    assert_eq!(fs::read(trial.file()).unwrap(), before);
    assert_eq!(trial.write(&plan, &[0, 1])["ok"]["session"], "open");
    let entries = read::<Kdbx>(&trial.file());
    assert_eq!(named(&entries, "Mail").attachments, [""; 0]);
    assert_eq!(named(&entries, "Taxi").value("UserName"), "new-user");
}

/// Groups: a new name, an entry that moved, a group that came with the phone
/// and is not wanted, and one that the phone has deleted.
#[test]
fn groups_and_moves_are_decided_like_fields() {
    groups_and_moves::<Standin>(&[true, false]);
    groups_and_moves::<Kdbx>(&[true]);
}

fn groups_and_moves<E: Engine + Default>(takes: &[bool]) {
    let make = || {
        let mut trial = Trial::<E>::created();
        let id = trial.add("Mail");
        let root = trial.ok(json!({ "op": "state" }))["root"].take();
        let cards = trial.add_group(&root, "Cards");
        let common = fs::read(trial.file()).unwrap();
        trial.edit(&id, "Notes", "own notes");
        trial.elsewhere(&common, &trial.copy(), |outline| {
            let mut groups = outline.groups.iter();
            let cards = groups
                .find(|group| shown(&group.name) == "Cards")
                .unwrap()
                .id;
            let (mail, group) = (find(outline, "Mail"), Uuid([0x51; 16]));
            vec![
                Edit::RenameGroup {
                    group: cards,
                    name: "Bank".to_owned().into(),
                },
                Edit::MoveEntry {
                    entry: mail,
                    group: cards,
                },
                Edit::AddGroup {
                    group,
                    parent: cards,
                    name: "Phone".to_owned().into(),
                },
                new_entry(Uuid([0x52; 16]), group, "Taxi"),
            ]
        });
        let choice = trial.reopened();
        fs::remove_file(trial.copy()).unwrap();
        (trial, choice, cards)
    };
    for &take in takes {
        let (mut trial, choice, _) = make();
        assert_eq!(items(&choice).len(), 5, "{choice}");
        let rows = choice["items"].as_array().unwrap();
        // A file does not tell of a new name or of a move outside the recycle bin
        // what was there before: no proof, no proposal.
        let open = rows.iter().filter(|row| row["offer"].is_null());
        let open: Vec<_> = open.map(|row| row["kind"].as_str().unwrap()).collect();
        assert_eq!(open.len(), 2, "{choice}");
        assert!(
            open.contains(&"place") && open.contains(&"group_name"),
            "{open:?}"
        );
        let given: Vec<_> = rows
            .iter()
            .map(|row| match &row["offer"] {
                _ if row["kind"] == "group" => json!(usize::from(take)),
                Value::Null => json!(1),
                offer => offer.clone(),
            })
            .collect();
        let plan = trial.plan(0, &given);
        let at = rows.iter().position(|row| row["kind"] == "entry").unwrap();
        let path = if take {
            json!(["Bank", "Phone"])
        } else {
            json!(["Bank"])
        };
        assert_eq!(plan["places"][at]["path"], path);
        trial.write(&plan, &[]);
        let entries = read::<E>(&trial.file());
        assert_eq!(named(&entries, "Mail").group, "Bank");
        assert_eq!(named(&entries, "Mail").value("Notes"), "own notes");
        assert_eq!(
            named(&entries, "Taxi").group,
            if take { "Phone" } else { "Bank" }
        );
    }
    if takes.len() < 2 {
        return;
    }
    // On the foundation that has the group it cannot be left out.
    let (mut trial, choice, _) = make();
    let given: Vec<_> = choice["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| match row["kind"] == "group" {
            true => {
                assert_eq!(row["fixed"], json!([false, true]));
                json!(0)
            }
            false if row["offer"].is_null() => json!(1),
            false => row["offer"].clone(),
        })
        .collect();
    let plan = trial.plan(1, &given);
    trial.write(&plan, &[]);
    let entries = read::<E>(&trial.file());
    assert_eq!(named(&entries, "Taxi").group, "Phone");
    assert_eq!(named(&entries, "Mail").value("Notes"), "own notes");
}

/// An entry that the foundation has deleted for good comes back with its values:
/// its identity is in a deletion mark, so it gets another one.
#[test]
fn an_entry_that_was_deleted_for_good_can_be_kept() {
    let mut trial = Trial::<Kdbx>::created();
    let id = trial.add("Mail");
    trial.add("Shop");
    let common = fs::read(trial.file()).unwrap();
    let mail = find(&Kdbx.outline(&trial.on_disk()).unwrap(), "Mail");
    trial.ok(json!({ "op": "remove", "id": id }));
    trial.ok(json!({ "op": "purge", "id": id }));
    trial.elsewhere(&common, &trial.copy(), |outline| {
        let mail = find(outline, "Mail");
        vec![
            set(mail, "Password", "phone password"),
            Edit::RemoveField {
                entry: mail,
                name: "URL".into(),
            },
            new_entry(Uuid([0x52; 16]), outline.root, "Taxi"),
        ]
    });
    let choice = trial.reopened();
    fs::remove_file(trial.copy()).unwrap();
    assert_eq!(
        items(&choice),
        [
            item("entry", "Mail", "", Value::Null),
            item("entry", "Taxi", "", json!(1)),
        ]
    );
    let plan = trial.plan(0, &[json!(1), json!(1)]);
    assert_eq!(plan["copied"], true);
    trial.write(&plan, &[]);
    let entries = read::<Kdbx>(&trial.file());
    let kept = named(&entries, "Mail");
    assert_eq!(
        (kept.value("Password"), kept.fields.len(), kept.bin),
        ("phone password", 4, false)
    );
    assert_eq!(entries.len(), 3);
    // Only that one has a new identity.
    let outline = Kdbx.outline(&trial.on_disk()).unwrap();
    assert_ne!(find(&outline, "Mail"), mail);
    assert_eq!(find(&outline, "Taxi"), Uuid([0x52; 16]));
}

/// AC-6. Every way to lock drops both versions, and no answer has told a value
/// that nobody asked for.
#[test]
fn a_lock_during_the_choice_drops_both_versions() {
    for way in 0..3 {
        let (mut trial, id, _) = stubborn();
        let choice = trial.reopened();
        let plan = trial.plan(0, &offers(&choice));
        for answer in &trial.answers {
            for value in ["phone password", "own notes", MARKER] {
                assert!(!answer.contains(value), "{answer}");
            }
        }
        match way {
            0 => drop(trial.ok(json!({ "op": "lock" }))),
            1 => assert!(trial.desk.lock_now()),
            _ => {
                // The time that the comparison took does not count.
                trial.now = trial.now.after(IDLE_SECONDS + 600);
                assert!(trial.desk.tick(trial.now));
            }
        }
        assert_eq!(trial.session(), "locked");
        assert!(matches!(trial.desk.inner().session, Session::Chosen { .. }));
        for request in [
            json!({ "op": "choice_reveal", "side": 0, "id": id, "field": "Password" }),
            json!({ "op": "choice_plan", "foundation": 0, "answers": offers(&choice) }),
            json!({ "op": "choice_write", "plan": plan["plan"], "drops": [] }),
            json!({ "op": "copy_shown", "text": "text" }),
        ] {
            trial.refused(request, "not_open");
        }
    }
    // A write that was sent before an event writes nothing.
    let (mut trial, _, versions) = stubborn();
    let choice = trial.reopened();
    let plan = trial.plan(0, &offers(&choice));
    let late = json!({ "op": "choice_write", "plan": plan["plan"], "drops": [], "locks": 99 });
    trial.refused(late, "interrupted");
    assert_eq!(fs::read(trial.file()).unwrap(), versions[0]);
}

/// The import and the own change that wait come back after a choice by fields.
#[test]
fn an_import_waits_for_the_choice_by_fields() {
    let mut trial = Trial::<Standin>::created();
    let id = trial.add("Mail");
    let common = fs::read(trial.file()).unwrap();
    trial.edit(&id, "Notes", "own notes");
    let old = trial.folder.join("passwords.txt");
    fs::write(&old, "Shop\nlogin: a\npassword: b\n").unwrap();
    *trial.desk.host.picked.lock().unwrap() = Some(old);
    trial.ok(json!({ "op": "import_pick" }));
    let file = trial.file();
    trial.elsewhere(&common, &file, |outline| {
        vec![set(outline.entries[0].id, "URL", "phone")]
    });
    trial.edit(&id, "Notes", "more");
    assert_eq!(trial.ok(json!({ "op": "state" }))["importing"], true);
    let choice = trial.choice();
    let plan = trial.plan(0, &offers(&choice));
    let state = trial.write(&plan, &[]);
    assert_eq!(
        (&state["ok"]["session"], &state["ok"]["importing"]),
        (&json!("open"), &json!(true))
    );
    let entry = trial.ok(json!({ "op": "entry", "id": id }));
    assert_eq!(
        (&entry["fields"][3]["value"], &entry["fields"][4]["value"]),
        (&json!("phone"), &json!("own notes"))
    );
}
