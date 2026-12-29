//! The whole contract with a stand-in codec. Its format is made up and does
//! not encrypt anything: it is for invented data in this test only.
use pepper_vault_codec::{Codec, Edit, Key, Reason, Refusal, Secret, Uuid, ZeroizeOnDrop};
use pepper_vault_store::{Failure, Step, prepare};
use std::error::Error;

const MARKER: &str = "synthetic-marker-7319";
const ENTRY: Uuid = Uuid([1; 16]);
const ABSENT: Uuid = Uuid([2; 16]);

/// A file is a sequence of sized parts: the passphrase, the key file, a note
/// that only a newer program understands, then name and value of each field of
/// the only entry.
#[derive(Default)]
struct Toy {
    /// Encode wrongly: leave out the last field.
    forgetful: bool,
}

struct Fields {
    fields: Vec<(String, Secret)>,
    unknown: bool,
}

impl ZeroizeOnDrop for Fields {}

fn part(file: &mut Vec<u8>, bytes: &[u8]) {
    file.push(u8::try_from(bytes.len()).unwrap());
    file.extend(bytes);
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

fn file(key: &Key, unknown: &[u8], fields: &[(&str, &str)]) -> Vec<u8> {
    let mut file = Vec::new();
    for bytes in [key.passphrase.expose(), key_file(key), unknown] {
        part(&mut file, bytes);
    }
    for (name, value) in fields {
        part(&mut file, name.as_bytes());
        part(&mut file, value.as_bytes());
    }
    file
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
            let name = String::from_utf8(take(&mut file)?.to_vec())
                .map_err(|_| Refusal::new(Reason::Damaged, "name"))?;
            fields.push((name, take(&mut file)?.to_vec().into()));
        }
        Ok(Fields { fields, unknown })
    }

    fn read(&self, snapshot: &Fields, entry: Uuid, field: &str) -> Result<Secret, Refusal> {
        let mut fields = snapshot.fields.iter();
        match fields.find(|(name, _)| entry == ENTRY && name == field) {
            Some((_, value)) => Ok(value.expose().to_vec().into()),
            None => Err(Refusal::new(Reason::NotFound, "field")),
        }
    }

    fn edit(&self, snapshot: &Fields, edits: &[Edit], _now: i64) -> Result<Fields, Refusal> {
        if edits.is_empty() {
            return Err(Refusal::new(Reason::InvalidEdit, "nothing to change"));
        }
        let copy = |(name, value): &(String, Secret)| {
            let value = value.expose().to_vec().into();
            (name.clone(), value)
        };
        let mut fields: Vec<_> = snapshot.fields.iter().map(copy).collect();
        for edit in edits {
            match edit {
                Edit::SetField { entry, .. } if *entry != ENTRY => {
                    return Err(Refusal::new(Reason::NotFound, "entry"));
                }
                Edit::SetField { name, value, .. } => {
                    fields.retain(|(known, _)| known != name);
                    fields.push((name.clone(), value.expose().to_vec().into()));
                }
                _ => return Err(Refusal::new(Reason::InvalidEdit, "not in this format")),
            }
        }
        Ok(Fields {
            fields,
            unknown: snapshot.unknown,
        })
    }

    fn encode(&self, snapshot: &Fields, key: &Key) -> Result<Vec<u8>, Refusal> {
        if snapshot.unknown {
            return Err(Refusal::new(Reason::ReadOnly, "unknown note"));
        }
        let mut result = file(key, &[], &[]);
        let kept = snapshot.fields.len() - usize::from(self.forgetful);
        for (name, value) in &snapshot.fields[..kept] {
            part(&mut result, name.as_bytes());
            part(&mut result, value.expose());
        }
        Ok(result)
    }

    fn check(&self, file: &[u8], key: &Key, expected: &Fields) -> Result<(), Refusal> {
        let found = self.open(file, key)?;
        let same = found.unknown == expected.unknown
            && found.fields.len() == expected.fields.len()
            && (found.fields.iter().zip(&expected.fields))
                .all(|(a, b)| a.0 == b.0 && a.1.expose() == b.1.expose());
        if same {
            Ok(())
        } else {
            Err(Refusal::new(Reason::Mismatch, "fields"))
        }
    }
}

fn key(passphrase: &str) -> Key {
    Key {
        passphrase: passphrase.to_owned().into(),
        key_file: Some(MARKER.to_owned().into()),
    }
}

fn set(entry: Uuid) -> Edit {
    Edit::SetField {
        entry,
        name: "Password".into(),
        value: format!("new {MARKER}").into(),
        protected: true,
    }
}

#[test]
fn open_change_check_and_get_the_bytes() {
    let (codec, key) = (Toy::default(), key(MARKER));
    let base = file(&key, &[], &[("Title", "demo"), ("Password", "old")]);
    let prepared = prepare(&codec, &key, &base, &[set(ENTRY)], 0).unwrap_or_else(|e| panic!("{e}"));

    // The new bytes alone hold the change and what was there before.
    let reread = codec
        .open(prepared.file(), &key)
        .unwrap_or_else(|e| panic!("{e}"));
    let value = |name| codec.read(&reread, ENTRY, name).unwrap();
    assert_eq!(
        value("Password").expose(),
        format!("new {MARKER}").as_bytes()
    );
    assert_eq!(value("Title").expose(), b"demo");

    // What the store asks after rereading a file from disk.
    let expected = prepared.snapshot();
    assert_eq!(codec.check(prepared.file(), &key, expected), Ok(()));
    let foreign = codec.check(&base, &key, expected).unwrap_err();
    assert_eq!(foreign.reason, Reason::Mismatch);
}

#[test]
fn every_step_refuses_with_its_reason_and_without_secrets() {
    let good = key(MARKER);
    let fields = [("Title", MARKER), ("Password", MARKER)];
    let base = file(&good, &[], &fields);
    let newer = file(&good, MARKER.as_bytes(), &fields);
    let (toy, forgetful) = (Toy::default(), Toy { forgetful: true });
    let wrong = key("synthetic-marker-7319 mistyped");
    let cut = &base[..base.len() - 1];
    let change = || vec![set(ENTRY)];

    let refused = |codec: &Toy, key: &Key, base: &[u8], edits: Vec<Edit>| {
        prepare(codec, key, base, &edits, 0).err().unwrap()
    };
    let cases = [
        (
            refused(&toy, &wrong, &base, change()),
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
            refused(&toy, &good, &base, vec![set(ABSENT)]),
            Step::Edit,
            Reason::NotFound,
            "edit: not found: entry",
        ),
        (
            refused(&toy, &good, &base, vec![]),
            Step::Edit,
            Reason::InvalidEdit,
            "edit: invalid edit: nothing to change",
        ),
        (
            refused(&toy, &good, &newer, change()),
            Step::Encode,
            Reason::ReadOnly,
            "encode: read-only: unknown note",
        ),
        (
            refused(&forgetful, &good, &base, change()),
            Step::Check,
            Reason::Mismatch,
            "check: mismatch: fields",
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
    let opened = toy.open(&newer, &good).unwrap_or_else(|e| panic!("{e}"));
    let missing = toy.read(&opened, ENTRY, MARKER).unwrap_err();
    assert_eq!(missing, Refusal::new(Reason::NotFound, "field"));
    assert!(!format!("{missing} {missing:?}").contains(MARKER));
}
