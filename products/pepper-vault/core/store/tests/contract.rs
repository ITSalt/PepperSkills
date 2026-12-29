//! The whole contract with a stand-in codec. Its format is made up and does
//! not encrypt anything: it is for invented data in this test only.
use pepper_vault_codec::{
    Change, Codec, Difference, Edit, Key, Place, ReadOnly, Reason, Refusal, Secret, Uuid,
    ZeroizeOnDrop,
};
use pepper_vault_store::{Failure, Step, prepare};
use std::error::Error;

const MARKER: &str = "synthetic-marker-7319";
const ENTRY: Uuid = Uuid([1; 16]);
const NEW: Uuid = Uuid([3; 16]);
const ROOT: Uuid = Uuid([9; 16]);
const ABSENT: Uuid = Uuid([2; 16]);

/// A file is a sequence of sized parts: the passphrase, the key file, a note
/// that only a newer program understands, then entry, name and value of each
/// field. An entry is there if it has a field. All are in the group `ROOT`.
#[derive(Default)]
struct Toy {
    /// Encode wrongly: leave out the last field.
    forgetful: bool,
}

struct Field {
    entry: Uuid,
    name: String,
    value: Secret,
}

struct Fields {
    fields: Vec<Field>,
    unknown: bool,
}

impl ZeroizeOnDrop for Fields {}

impl Fields {
    fn has(&self, entry: Uuid) -> bool {
        self.fields.iter().any(|field| field.entry == entry)
    }

    fn get(&self, entry: Uuid, name: &str) -> Option<&Secret> {
        let mut fields = self.fields.iter();
        let found = fields.find(|field| field.entry == entry && field.name == name)?;
        Some(&found.value)
    }

    fn set(&mut self, entry: Uuid, name: &str, value: &Secret) {
        self.fields
            .retain(|field| field.entry != entry || field.name != name);
        self.fields.push(Field {
            entry,
            name: name.into(),
            value: value.expose().to_vec().into(),
        });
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

fn file(key: &Key, unknown: &[u8], fields: &[Field]) -> Result<Vec<u8>, Refusal> {
    let mut file = Vec::new();
    for bytes in [key.passphrase.expose(), key_file(key), unknown] {
        part(&mut file, bytes)?;
    }
    for field in fields {
        part(&mut file, &field.entry.0)?;
        part(&mut file, field.name.as_bytes())?;
        part(&mut file, field.value.expose())?;
    }
    Ok(file)
}

impl Codec for Toy {
    type Snapshot = Fields;

    fn open(&self, mut file: &[u8], key: &Key) -> Result<Fields, Refusal> {
        let opens = take(&mut file)? == key.passphrase.expose();
        if take(&mut file)? != key_file(key) || !opens {
            return Err(Refusal::new(Reason::Authentication, "key"));
        }
        let unknown = !take(&mut file)?.is_empty();
        let mut fields = Vec::new();
        while !file.is_empty() {
            let entry = take(&mut file)?.try_into();
            let entry = Uuid(entry.map_err(|_| Refusal::new(Reason::Damaged, "entry"))?);
            let name = String::from_utf8(take(&mut file)?.to_vec())
                .map_err(|_| Refusal::new(Reason::Damaged, "name"))?;
            let value = take(&mut file)?.to_vec().into();
            fields.push(Field { entry, name, value });
        }
        Ok(Fields { fields, unknown })
    }

    fn read_only(&self, snapshot: &Fields) -> Option<ReadOnly> {
        snapshot.unknown.then_some(ReadOnly::UnknownContent)
    }

    fn read(&self, snapshot: &Fields, entry: Uuid, field: &str) -> Result<Secret, Refusal> {
        match snapshot.get(entry, field) {
            Some(value) => Ok(value.expose().to_vec().into()),
            None => Err(Refusal::new(Reason::NotFound, "field")),
        }
    }

    fn edit(&self, snapshot: &Fields, edits: &[Edit], _now: i64) -> Result<Fields, Refusal> {
        if let Some(cause) = self.read_only(snapshot) {
            return Err(cause.into());
        }
        if edits.is_empty() {
            return Err(Refusal::new(Reason::InvalidEdit, "nothing to change"));
        }
        let mut result = Fields {
            fields: Vec::new(),
            unknown: false,
        };
        for field in &snapshot.fields {
            result.set(field.entry, &field.name, &field.value);
        }
        for edit in edits {
            match edit {
                Edit::SetField {
                    entry, name, value, ..
                } => {
                    if !result.has(*entry) {
                        return Err(Refusal::new(Reason::NotFound, "entry"));
                    }
                    result.set(*entry, name, value);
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
                    if *group != ROOT {
                        return Err(Refusal::new(Reason::NotFound, "group"));
                    }
                    if *entry == Uuid([0; 16]) || result.has(*entry) {
                        return Err(Refusal::new(Reason::InvalidEdit, "identity in use"));
                    }
                    for (name, value) in [
                        ("Title", title),
                        ("UserName", username),
                        ("Password", password),
                        ("URL", url),
                        ("Notes", notes),
                    ] {
                        result.set(*entry, name, value);
                    }
                }
                _ => return Err(Refusal::new(Reason::InvalidEdit, "not in this format")),
            }
        }
        Ok(result)
    }

    fn encode(&self, snapshot: &Fields, key: &Key) -> Result<Vec<u8>, Refusal> {
        if let Some(cause) = self.read_only(snapshot) {
            return Err(cause.into());
        }
        let kept = snapshot.fields.len() - usize::from(self.forgetful);
        file(key, &[], &snapshot.fields[..kept])
    }

    fn check(&self, file: &[u8], key: &Key, expected: &Fields) -> Result<(), Refusal> {
        let found = self.open(file, key)?;
        if self.compare(expected, &found)?.is_empty() {
            Ok(())
        } else {
            Err(Refusal::new(Reason::Mismatch, "content"))
        }
    }

    fn compare(&self, before: &Fields, after: &Fields) -> Result<Vec<Difference>, Refusal> {
        let mut found = Vec::new();
        let mut note = |change, place| {
            let difference = Difference { change, place };
            if !found.contains(&difference) {
                found.push(difference);
            }
        };
        if before.unknown != after.unknown {
            note(Change::Changed, Place::Database);
        }
        // Forwards for what was removed or changed, backwards for what is new.
        for (from, to, change) in [
            (before, after, Change::Removed),
            (after, before, Change::Added),
        ] {
            for Field { entry, name, value } in &from.fields {
                let (entry, name) = (*entry, name.clone());
                match to.get(entry, &name) {
                    _ if !to.has(entry) => note(change, Place::Entry(entry)),
                    None => note(change, Place::Field { entry, name }),
                    Some(other) if other.expose() != value.expose() => {
                        note(Change::Changed, Place::Field { entry, name });
                    }
                    Some(_) => (),
                }
            }
        }
        Ok(found)
    }
}

fn key(passphrase: &str) -> Key {
    Key {
        passphrase: passphrase.to_owned().into(),
        key_file: Some(MARKER.to_owned().into()),
    }
}

/// A file with one entry.
fn base(key: &Key, unknown: &str, fields: &[(&str, &str)]) -> Vec<u8> {
    let field = |(name, value): &(&str, &str)| Field {
        entry: ENTRY,
        name: (*name).into(),
        value: (*value).to_owned().into(),
    };
    let fields: Vec<_> = fields.iter().map(field).collect();
    file(key, unknown.as_bytes(), &fields).unwrap()
}

fn open(file: &[u8], key: &Key) -> Fields {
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
    let value = || MARKER.to_owned().into();
    Edit::AddEntry {
        entry,
        group,
        title: value(),
        username: value(),
        password: value(),
        url: value(),
        notes: value(),
    }
}

fn difference(change: Change, place: Place) -> Difference {
    Difference { change, place }
}

fn password(entry: Uuid) -> Place {
    Place::Field {
        entry,
        name: "Password".into(),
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
    let value = |name| codec.read(&reread, NEW, name).unwrap();
    assert_eq!(value("Password").expose(), b"second");
    assert_eq!(value("Title").expose(), MARKER.as_bytes());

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
    let old = open(
        &base(&key, "", &[("Title", "demo"), ("Password", MARKER)]),
        &key,
    );
    let changed = codec
        .edit(
            &old,
            &[set(ENTRY, format!("new {MARKER}")), add(NEW, ROOT)],
            0,
        )
        .unwrap_or_else(|e| panic!("{e}"));
    let forwards = codec.compare(&old, &changed).unwrap();
    assert_eq!(
        forwards,
        [
            difference(Change::Changed, password(ENTRY)),
            difference(Change::Added, Place::Entry(NEW)),
        ]
    );
    assert!(!format!("{forwards:?}").contains(MARKER));
    let backwards = codec.compare(&changed, &old).unwrap();
    assert_eq!(backwards.len(), 2);
    assert!(backwards.contains(&difference(Change::Changed, password(ENTRY))));
    assert!(backwards.contains(&difference(Change::Removed, Place::Entry(NEW))));

    let less = open(&base(&key, MARKER, &[("Title", "demo")]), &key);
    assert_eq!(
        codec.compare(&old, &less).unwrap(),
        [
            difference(Change::Changed, Place::Database),
            difference(Change::Removed, password(ENTRY)),
        ]
    );
    // No difference is an empty list, for the same content read twice.
    let again = open(&codec.encode(&old, &key).unwrap(), &key);
    assert_eq!(codec.compare(&old, &again), Ok(vec![]));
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
