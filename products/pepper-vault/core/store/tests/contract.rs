//! The whole contract with a stand-in codec. Its format is made up and does
//! not encrypt anything: it is for invented data in this test only.
use pepper_vault_codec::{
    Change, Codec, Difference, Edit, Key, Parent, Place, ReadOnly, Reason, Refusal, Secret, Uuid,
    ZeroizeOnDrop,
};
use pepper_vault_store::{Failure, Step, prepare};
use std::error::Error;

const MARKER: &str = "synthetic-marker-7319";
const ENTRY: Uuid = Uuid([1; 16]);
const NEW: Uuid = Uuid([3; 16]);
const ROOT: Uuid = Uuid([9; 16]);
const OTHER: Uuid = Uuid([8; 16]);
const BIN: Uuid = Uuid([7; 16]);
const ABSENT: Uuid = Uuid([2; 16]);

/// The groups are fixed: `ROOT` holds `OTHER` and the recycle bin `BIN`. A
/// file is a sequence of sized parts: the passphrase, the key file, a note
/// that only a newer program understands, then for each entry its identity,
/// its group and the number of its fields, then name, protection and value of
/// each field. The order of the fields counts.
#[derive(Default)]
struct Toy {
    /// Encode wrongly: leave out the last field.
    forgetful: bool,
}

struct Field {
    name: String,
    protected: bool,
    value: Secret,
}

struct Entry {
    id: Uuid,
    group: Uuid,
    fields: Vec<Field>,
}

struct Database {
    note: Secret,
    entries: Vec<Entry>,
}

impl ZeroizeOnDrop for Database {}

fn copy(secret: &Secret) -> Secret {
    secret.expose().to_vec().into()
}

impl Field {
    fn new(name: &str, protected: bool, value: &Secret) -> Self {
        Self {
            name: name.into(),
            protected,
            value: copy(value),
        }
    }
}

impl Entry {
    fn field(&self, name: &str) -> Option<&Field> {
        self.fields.iter().find(|field| field.name == name)
    }

    fn parent(&self) -> Option<Parent> {
        parent(self.group)
    }
}

fn parent(group: Uuid) -> Option<Parent> {
    let recycled = group == BIN;
    Some(Parent { group, recycled })
}

impl Database {
    fn entry(&self, id: Uuid) -> Option<&Entry> {
        self.entries.iter().find(|entry| entry.id == id)
    }

    fn knows(&self, id: Uuid) -> bool {
        [Uuid([0; 16]), ROOT, OTHER, BIN].contains(&id) || self.entry(id).is_some()
    }
}

fn part(file: &mut Vec<u8>, bytes: &[u8]) -> Result<(), Refusal> {
    let long = |_| Refusal::new(Reason::Limit, "longer than 255 bytes");
    file.push(u8::try_from(bytes.len()).map_err(long)?);
    file.extend(bytes);
    Ok(())
}

fn take<'a>(file: &mut &'a [u8]) -> Result<&'a [u8], Refusal> {
    let damaged = Refusal::new(Reason::Damaged, "truncated");
    let (length, rest) = file.split_first().ok_or(damaged)?;
    let (part, rest) = rest.split_at_checked(*length as usize).ok_or(damaged)?;
    *file = rest;
    Ok(part)
}

fn key_file(key: &Key) -> &[u8] {
    key.key_file.as_ref().map_or(&[], Secret::expose)
}

fn file(key: &Key, database: &Database) -> Result<Vec<u8>, Refusal> {
    let mut file = Vec::new();
    for bytes in [
        key.passphrase.expose(),
        key_file(key),
        database.note.expose(),
    ] {
        part(&mut file, bytes)?;
    }
    for entry in &database.entries {
        part(&mut file, &entry.id.0)?;
        part(&mut file, &entry.group.0)?;
        part(&mut file, &vec![0; entry.fields.len()])?;
        for field in &entry.fields {
            part(&mut file, field.name.as_bytes())?;
            part(&mut file, &[field.protected.into()])?;
            part(&mut file, field.value.expose())?;
        }
    }
    Ok(file)
}

fn uuid(bytes: &[u8]) -> Result<Uuid, Refusal> {
    let bytes = bytes.try_into();
    Ok(Uuid(
        bytes.map_err(|_| Refusal::new(Reason::Damaged, "identity"))?,
    ))
}

impl Codec for Toy {
    type Snapshot = Database;

    fn open(&self, mut file: &[u8], key: &Key) -> Result<Database, Refusal> {
        let opens = take(&mut file)? == key.passphrase.expose();
        if take(&mut file)? != key_file(key) || !opens {
            return Err(Refusal::new(Reason::Authentication, "key"));
        }
        let mut database = Database {
            note: take(&mut file)?.to_vec().into(),
            entries: Vec::new(),
        };
        while !file.is_empty() {
            let (id, group) = (uuid(take(&mut file)?)?, uuid(take(&mut file)?)?);
            if ![ROOT, OTHER, BIN].contains(&group) || database.knows(id) {
                return Err(Refusal::new(Reason::Damaged, "identity"));
            }
            let mut entry = Entry {
                id,
                group,
                fields: Vec::new(),
            };
            for _ in take(&mut file)? {
                let name = std::str::from_utf8(take(&mut file)?)
                    .map_err(|_| Refusal::new(Reason::Damaged, "name"))?;
                if entry.field(name).is_some() {
                    return Err(Refusal::new(Reason::Unsupported, "duplicate field"));
                }
                let protected = take(&mut file)? == [1];
                let value = take(&mut file)?.to_vec().into();
                entry.fields.push(Field::new(name, protected, &value));
            }
            database.entries.push(entry);
        }
        Ok(database)
    }

    fn read_only(&self, snapshot: &Database) -> Option<ReadOnly> {
        let unknown = !snapshot.note.expose().is_empty();
        unknown.then_some(ReadOnly::UnknownContent)
    }

    fn read(&self, snapshot: &Database, entry: Uuid, field: &str) -> Result<Secret, Refusal> {
        let entry = snapshot.entry(entry);
        let entry = entry.ok_or(Refusal::new(Reason::NotFound, "entry"))?;
        let field = entry.field(field);
        let field = field.ok_or(Refusal::new(Reason::NotFound, "field"))?;
        Ok(copy(&field.value))
    }

    fn edit(&self, snapshot: &Database, edits: &[Edit], _now: i64) -> Result<Database, Refusal> {
        if let Some(cause) = self.read_only(snapshot) {
            return Err(cause.into());
        }
        if edits.is_empty() {
            return Err(Refusal::new(Reason::InvalidEdit, "nothing to change"));
        }
        let fields = |entry: &Entry| {
            let fields = entry.fields.iter();
            fields
                .map(|field| Field::new(&field.name, field.protected, &field.value))
                .collect()
        };
        let entries = snapshot.entries.iter().map(|entry| Entry {
            id: entry.id,
            group: entry.group,
            fields: fields(entry),
        });
        let mut result = Database {
            note: Vec::new().into(),
            entries: entries.collect(),
        };
        for edit in edits {
            match edit {
                Edit::SetField {
                    entry,
                    name,
                    value,
                    protected,
                } => {
                    let entry = result.entries.iter_mut().find(|known| known.id == *entry);
                    let entry = entry.ok_or(Refusal::new(Reason::NotFound, "entry"))?;
                    let new = Field::new(name, *protected, value);
                    match entry.fields.iter_mut().find(|field| field.name == *name) {
                        Some(field) => *field = new,
                        None => entry.fields.push(new),
                    }
                }
                Edit::AddEntry {
                    entry,
                    group,
                    title,
                    username,
                    password,
                    url,
                    notes,
                } => {
                    if ![ROOT, OTHER, BIN].contains(group) {
                        return Err(Refusal::new(Reason::NotFound, "group"));
                    }
                    if result.knows(*entry) {
                        return Err(Refusal::new(Reason::InvalidEdit, "identity in use"));
                    }
                    result.entries.push(Entry {
                        id: *entry,
                        group: *group,
                        fields: vec![
                            Field::new("Title", false, title),
                            Field::new("UserName", false, username),
                            Field::new("Password", true, password),
                            Field::new("URL", false, url),
                            Field::new("Notes", false, notes),
                        ],
                    });
                }
                _ => return Err(Refusal::new(Reason::InvalidEdit, "not in this format")),
            }
        }
        Ok(result)
    }

    fn encode(&self, snapshot: &Database, key: &Key) -> Result<Vec<u8>, Refusal> {
        if let Some(cause) = self.read_only(snapshot) {
            return Err(cause.into());
        }
        let mut result = file(key, snapshot)?;
        if self.forgetful {
            let mut less = self.open(&result, key)?;
            less.entries.last_mut().and_then(|last| last.fields.pop());
            result = file(key, &less)?;
        }
        Ok(result)
    }

    fn check(&self, file: &[u8], key: &Key, expected: &Database) -> Result<(), Refusal> {
        let found = self.open(file, key)?;
        if self.compare(expected, &found)?.is_empty() {
            Ok(())
        } else {
            Err(Refusal::new(Reason::Mismatch, "content"))
        }
    }

    fn compare(&self, before: &Database, after: &Database) -> Result<Vec<Difference>, Refusal> {
        let mut found = Vec::new();
        let mut note = |change, place| found.push(Difference { change, place });
        if before.note.expose() != after.note.expose() {
            note(Change::Changed, Place::Database);
        }
        for new in &after.entries {
            if before.entry(new.id).is_none() {
                note(Change::Added, whole(new.id, None, new.parent()));
            }
        }
        for old in &before.entries {
            let entry = old.id;
            let Some(new) = after.entry(entry) else {
                note(Change::Removed, whole(entry, old.parent(), None));
                continue;
            };
            if old.group != new.group {
                note(Change::Changed, whole(entry, old.parent(), new.parent()));
            }
            for field in &new.fields {
                if old.field(&field.name).is_none() {
                    note(Change::Added, value(entry, &field.name));
                }
            }
            for field in &old.fields {
                let Some(other) = new.field(&field.name) else {
                    note(Change::Removed, value(entry, &field.name));
                    continue;
                };
                if field.value.expose() != other.value.expose() {
                    note(Change::Changed, value(entry, &field.name));
                }
                if field.protected != other.protected {
                    note(Change::Changed, protection(entry, &field.name));
                }
            }
            // The order of the fields that both have.
            let shared = |one: &Entry, two: &Entry| -> Vec<String> {
                let names = one.fields.iter().map(|field| field.name.clone());
                names.filter(|name| two.field(name).is_some()).collect()
            };
            if shared(old, new) != shared(new, old) {
                note(Change::Changed, Place::Metadata(entry));
            }
        }
        Ok(found)
    }
}

fn whole(entry: Uuid, from: Option<Parent>, to: Option<Parent>) -> Place {
    Place::Entry { entry, from, to }
}

fn value(entry: Uuid, name: &str) -> Place {
    let name = name.into();
    Place::Field { entry, name }
}

fn protection(entry: Uuid, name: &str) -> Place {
    let name = name.into();
    Place::Protection { entry, name }
}

fn key(passphrase: &str) -> Key {
    Key {
        passphrase: passphrase.to_owned().into(),
        key_file: Some(MARKER.to_owned().into()),
    }
}

/// A file with one entry in a group. Only its password is protected.
fn within(group: Uuid, key: &Key, note: &str, fields: &[(&str, &str)]) -> Vec<u8> {
    let field = |(name, value): &(&str, &str)| {
        Field::new(name, *name == "Password", &(*value).to_owned().into())
    };
    let entry = Entry {
        id: ENTRY,
        group,
        fields: fields.iter().map(field).collect(),
    };
    let database = Database {
        note: note.to_owned().into(),
        entries: vec![entry],
    };
    file(key, &database).unwrap()
}

fn base(key: &Key, note: &str, fields: &[(&str, &str)]) -> Vec<u8> {
    within(ROOT, key, note, fields)
}

fn open(file: &[u8], key: &Key) -> Database {
    Toy::default()
        .open(file, key)
        .unwrap_or_else(|e| panic!("{e}"))
}

fn set(entry: Uuid, value: String) -> Edit {
    Edit::SetField {
        entry,
        name: "Password".into(),
        value: value.into(),
        protected: true,
    }
}

fn add(entry: Uuid, group: Uuid) -> Edit {
    let value = |name| format!("{name} {MARKER}").into();
    Edit::AddEntry {
        entry,
        group,
        title: value("Title"),
        username: value("UserName"),
        password: value("Password"),
        url: value("URL"),
        notes: value("Notes"),
    }
}

/// Compare in both directions. The order of a list means nothing.
fn assert_differences(before: &Database, after: &Database, expected: &[(Change, Place)]) {
    let codec = Toy::default();
    let turned: Vec<_> = expected
        .iter()
        .map(|(change, place)| {
            let change = match change {
                Change::Added => Change::Removed,
                Change::Removed => Change::Added,
                Change::Changed => Change::Changed,
            };
            let place = match place.clone() {
                Place::Entry { entry, from, to } => whole(entry, to, from),
                other => other,
            };
            (change, place)
        })
        .collect();
    for (found, expected) in [
        (codec.compare(before, after).unwrap(), expected),
        (codec.compare(after, before).unwrap(), &turned),
    ] {
        assert_eq!(found.len(), expected.len(), "{found:?}");
        for (change, place) in expected.iter().cloned() {
            let difference = Difference { change, place };
            assert!(found.contains(&difference), "{difference:?} in {found:?}");
        }
        assert!(!format!("{found:?}").contains(MARKER));
    }
}

#[test]
fn open_change_check_and_get_the_bytes() {
    let (codec, key) = (Toy::default(), key(MARKER));
    let base = base(&key, "", &[("Title", "demo"), ("Password", "old")]);
    let new = format!("new {MARKER}");
    let prepared = prepare(&codec, &key, &base, &[set(ENTRY, new.clone())], 0)
        .unwrap_or_else(|e| panic!("{e}"));

    // The new bytes alone hold the change and what was there before.
    let reread = open(prepared.file(), &key);
    let value = |name| codec.read(&reread, ENTRY, name).unwrap();
    assert_eq!(value("Password").expose(), new.as_bytes());
    assert_eq!(value("Title").expose(), b"demo");

    // What the store asks after rereading a file from disk.
    let expected = prepared.snapshot();
    assert_eq!(codec.check(prepared.file(), &key, expected), Ok(()));
    let foreign = codec.check(&base, &key, expected).unwrap_err();
    assert_eq!(foreign.reason, Reason::Mismatch);
}

#[test]
fn a_new_entry_is_addressed_by_the_identity_the_caller_chose() {
    let (codec, key) = (Toy::default(), key(MARKER));
    let base = base(&key, "", &[("Title", "demo")]);
    // In the same list of edits, and in the file that comes out.
    let edits = [add(NEW, ROOT), set(NEW, "second".into())];
    let prepared = prepare(&codec, &key, &base, &edits, 0).unwrap_or_else(|e| panic!("{e}"));
    let reread = open(prepared.file(), &key);
    let entry = reread.entry(NEW).unwrap();
    let fields: Vec<_> = entry
        .fields
        .iter()
        .map(|field| {
            let value = codec.read(&reread, NEW, &field.name).unwrap();
            let value = String::from_utf8(value.expose().to_vec()).unwrap();
            (field.name.as_str(), field.protected, value)
        })
        .collect();
    let given = |name: &str| format!("{name} {MARKER}");
    assert_eq!(
        fields,
        [
            ("Title", false, given("Title")),
            ("UserName", false, given("UserName")),
            ("Password", true, "second".into()),
            ("URL", false, given("URL")),
            ("Notes", false, given("Notes")),
        ]
    );

    // Not before it is there, not twice, not without an identity.
    for (edits, reason, detail) in [
        (
            vec![set(NEW, "early".into()), add(NEW, ROOT)],
            Reason::NotFound,
            "entry",
        ),
        (
            vec![add(NEW, ROOT), add(NEW, ROOT)],
            Reason::InvalidEdit,
            "identity in use",
        ),
        (
            vec![add(ENTRY, ROOT)],
            Reason::InvalidEdit,
            "identity in use",
        ),
        (
            vec![add(Uuid([0; 16]), ROOT)],
            Reason::InvalidEdit,
            "identity in use",
        ),
        (
            vec![add(ROOT, ROOT)],
            Reason::InvalidEdit,
            "identity in use",
        ),
        (vec![add(BIN, ROOT)], Reason::InvalidEdit, "identity in use"),
        (vec![add(NEW, ABSENT)], Reason::NotFound, "group"),
    ] {
        let failure = prepare(&codec, &key, &base, &edits, 0).err().unwrap();
        let refusal = Refusal::new(reason, detail);
        assert_eq!((failure.step, failure.refusal), (Step::Edit, refusal));
    }
}

#[test]
fn read_only_is_known_after_open_with_its_cause() {
    let (codec, key) = (Toy::default(), key(MARKER));
    let fields = [("Title", "demo")];
    let plain = open(&base(&key, "", &fields), &key);
    assert_eq!(codec.read_only(&plain), None);

    let newer = base(&key, MARKER, &fields);
    let opened = open(&newer, &key);
    let cause = codec.read_only(&opened).unwrap();
    assert_eq!(cause, ReadOnly::UnknownContent);
    assert_eq!(cause.to_string(), "unknown content");
    // It can be read and compared, but neither edited nor encoded.
    assert_eq!(
        codec.read(&opened, ENTRY, "Title").unwrap().expose(),
        b"demo"
    );
    assert_eq!(codec.compare(&opened, &opened), Ok(vec![]));
    let edited = codec.edit(&opened, &[set(ENTRY, "x".into())], 0);
    assert_eq!(edited.err(), Some(cause.into()));
    assert_eq!(codec.encode(&opened, &key), Err(cause.into()));
    // The store stops before the edit: this one alone would be refused too.
    let failure = prepare(&codec, &key, &newer, &[], 0).err().unwrap();
    assert_eq!(failure.step, Step::Open);
    assert_eq!(failure.to_string(), "open: read-only: unknown content");

    let causes = [
        ReadOnly::PublicData,
        ReadOnly::UnknownContent,
        ReadOnly::Profile,
        ReadOnly::Loss,
    ];
    let details: Vec<_> = causes
        .map(|cause| {
            let refusal = Refusal::from(cause);
            assert_eq!(refusal.reason, Reason::ReadOnly);
            refusal.detail
        })
        .into();
    for (index, detail) in details.iter().enumerate() {
        assert!(!details[..index].contains(detail));
    }
}

#[test]
fn differences_name_places_and_no_values() {
    let (codec, key) = (Toy::default(), key(MARKER));
    let fields = [("Title", "demo"), ("Password", MARKER)];
    let read = |note, fields: &[(&str, &str)]| open(&base(&key, note, fields), &key);
    let old = read("", &fields);
    let edited = |edits: &[Edit]| {
        let result = codec.edit(&old, edits, 0);
        result.unwrap_or_else(|e| panic!("{e}"))
    };
    assert_differences(
        &old,
        &edited(&[set(ENTRY, format!("new {MARKER}")), add(NEW, OTHER)]),
        &[
            (Change::Changed, value(ENTRY, "Password")),
            (Change::Added, whole(NEW, None, parent(OTHER))),
        ],
    );
    // Protection alone, and together with the value.
    let open_password = |value: &str| Edit::SetField {
        entry: ENTRY,
        name: "Password".into(),
        value: value.to_owned().into(),
        protected: false,
    };
    let unprotected = (Change::Changed, protection(ENTRY, "Password"));
    assert_differences(
        &old,
        &edited(&[open_password(MARKER)]),
        std::slice::from_ref(&unprotected),
    );
    assert_differences(
        &old,
        &edited(&[open_password("x")]),
        &[unprotected, (Change::Changed, value(ENTRY, "Password"))],
    );
    // A missing field, and the order of the fields.
    assert_differences(
        &old,
        &read("", &fields[..1]),
        &[(Change::Removed, value(ENTRY, "Password"))],
    );
    assert_differences(
        &old,
        &read("", &[fields[1], fields[0]]),
        &[(Change::Changed, Place::Metadata(ENTRY))],
    );
    // Content that the codec does not understand, but can tell apart.
    for note in ["", "another note"] {
        let place = (Change::Changed, Place::Database);
        assert_differences(&read(note, &fields), &read(MARKER, &fields), &[place]);
    }
    // No difference is an empty list, for the same content read twice.
    let again = open(&codec.encode(&old, &key).unwrap(), &key);
    assert_differences(&old, &again, &[]);
}

#[test]
fn a_moved_entry_names_both_groups_and_the_recycle_bin() {
    let key = key(MARKER);
    let fields = [("Title", "demo")];
    let read = |group| open(&within(group, &key, "", &fields), &key);
    let at = |group, recycled| Some(Parent { group, recycled });
    // Between two groups, into the bin and, turned around, out of it.
    for (from, to) in [
        (at(ROOT, false), at(OTHER, false)),
        (at(OTHER, false), at(BIN, true)),
        (at(BIN, true), at(ROOT, false)),
    ] {
        let moved = (Change::Changed, whole(ENTRY, from, to));
        let (from, to) = (from.unwrap().group, to.unwrap().group);
        assert_differences(&read(from), &read(to), &[moved]);
    }
    // Moved here and edited there: the other places are listed next to it.
    let edited = open(&within(BIN, &key, "", &[("Title", "new")]), &key);
    assert_differences(
        &read(ROOT),
        &edited,
        &[
            (
                Change::Changed,
                whole(ENTRY, at(ROOT, false), at(BIN, true)),
            ),
            (Change::Changed, value(ENTRY, "Title")),
        ],
    );
    // An entry that is gone names the group that it was in.
    let mut empty = read(BIN);
    empty.entries.clear();
    let gone = (Change::Removed, whole(ENTRY, at(BIN, true), None));
    assert_differences(&read(BIN), &empty, &[gone]);
}

#[test]
fn a_value_that_the_format_cannot_hold_is_refused() {
    let (codec, key) = (Toy::default(), key(MARKER));
    let base = base(&key, "", &[("Title", "demo")]);
    let save = |length| {
        let edits = [set(ENTRY, "x".repeat(length))];
        prepare(&codec, &key, &base, &edits, 0).map(|_| ())
    };
    assert_eq!(save(255), Ok(()));
    let failure = save(256).unwrap_err();
    assert_eq!(failure.to_string(), "encode: limit: longer than 255 bytes");
}

#[test]
fn every_step_refuses_with_its_reason_and_without_secrets() {
    let good = key(MARKER);
    let fields = [("Title", MARKER), ("Password", MARKER)];
    let plain = base(&good, "", &fields);
    let newer = base(&good, MARKER, &fields);
    let (toy, forgetful) = (Toy::default(), Toy { forgetful: true });
    let wrong = key("synthetic-marker-7319 mistyped");
    let cut = &plain[..plain.len() - 1];
    let change = || vec![set(ENTRY, MARKER.into())];

    let refused = |codec: &Toy, key: &Key, base: &[u8], edits: Vec<Edit>| {
        prepare(codec, key, base, &edits, 0).err().unwrap()
    };
    let cases = [
        (
            refused(&toy, &wrong, &plain, change()),
            Step::Open,
            Reason::Authentication,
            "open: authentication: key",
        ),
        (
            refused(&toy, &good, cut, change()),
            Step::Open,
            Reason::Damaged,
            "open: damaged: truncated",
        ),
        (
            refused(&toy, &good, &plain, vec![set(ABSENT, MARKER.into())]),
            Step::Edit,
            Reason::NotFound,
            "edit: not found: entry",
        ),
        (
            refused(&toy, &good, &plain, vec![]),
            Step::Edit,
            Reason::InvalidEdit,
            "edit: invalid edit: nothing to change",
        ),
        (
            refused(&toy, &good, &newer, change()),
            Step::Open,
            Reason::ReadOnly,
            "open: read-only: unknown content",
        ),
        (
            refused(&toy, &good, &plain, vec![set(ENTRY, MARKER.repeat(20))]),
            Step::Encode,
            Reason::Limit,
            "encode: limit: longer than 255 bytes",
        ),
        (
            refused(
                &toy,
                &good,
                &base(&good, "", &[fields[1], fields[1]]),
                change(),
            ),
            Step::Open,
            Reason::Unsupported,
            "open: unsupported: duplicate field",
        ),
        (
            refused(&forgetful, &good, &plain, change()),
            Step::Check,
            Reason::Mismatch,
            "check: mismatch: content",
        ),
    ];
    for (failure, step, reason, text) in cases {
        let Failure { step: at, refusal } = failure;
        assert_eq!((at, refusal.reason), (step, reason));
        assert_eq!(failure.to_string(), text);
        assert!(!format!("{failure:?} {failure:#?}").contains(MARKER));
        assert!(failure.source().is_none());
    }

    // Reading refuses on its own: it is not a step of a save.
    let opened = open(&newer, &good);
    let missing = toy.read(&opened, ENTRY, MARKER).unwrap_err();
    assert_eq!(missing, Refusal::new(Reason::NotFound, "field"));
    assert!(!format!("{missing} {missing:?}").contains(MARKER));
}
