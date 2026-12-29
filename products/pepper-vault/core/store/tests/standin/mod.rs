//! A stand-in codec for the tests of the store. Its format is made up and
//! does not encrypt anything: it is for invented data only.
#![allow(dead_code, reason = "each test program uses a part of it")]
use pepper_vault_codec::{
    Change, Codec, Difference, Edit, Key, Parent, Place, ReadOnly, Reason, Refusal, Secret, Uuid,
    ZeroizeOnDrop,
};

pub const MARKER: &str = "synthetic-marker-7319";
pub const ENTRY: Uuid = Uuid([1; 16]);
pub const NEW: Uuid = Uuid([3; 16]);
pub const ROOT: Uuid = Uuid([9; 16]);
pub const OTHER: Uuid = Uuid([8; 16]);
pub const BIN: Uuid = Uuid([7; 16]);
pub const ABSENT: Uuid = Uuid([2; 16]);

/// The groups are fixed: `ROOT` holds `OTHER` and the recycle bin `BIN`. A
/// file is a sequence of sized parts: the passphrase, the key file, a note
/// that only a newer program understands, then for each entry its identity,
/// its group, the times of its last change and last access, the number of its
/// states, and each state with the earlier ones first and the current one
/// last. A state is the number of its fields, then name, protection and value
/// of each. The order of the fields counts.
///
/// Of the edits it knows `SetField` and `AddEntry`. The others are refused.
#[derive(Default)]
pub struct Toy {
    /// Encode wrongly: leave out the last field.
    pub forgetful: bool,
}

pub struct Field {
    pub name: String,
    pub protected: bool,
    pub value: Secret,
}

pub struct Entry {
    pub id: Uuid,
    pub group: Uuid,
    /// The last change and the last access in Unix seconds.
    pub times: [i64; 2],
    /// The fields before each change, the oldest first.
    pub history: Vec<Vec<Field>>,
    pub fields: Vec<Field>,
}

pub struct Database {
    pub note: Secret,
    pub entries: Vec<Entry>,
}

impl ZeroizeOnDrop for Database {}

fn copy(secret: &Secret) -> Secret {
    secret.expose().to_vec().into()
}

fn copies(fields: &[Field]) -> Vec<Field> {
    let copy = |field: &Field| Field::new(&field.name, field.protected, &field.value);
    fields.iter().map(copy).collect()
}

fn same(one: &[Field], two: &[Field]) -> bool {
    let equal = |(one, two): (&Field, &Field)| {
        one.name == two.name
            && one.protected == two.protected
            && one.value.expose() == two.value.expose()
    };
    one.len() == two.len() && one.iter().zip(two).all(equal)
}

impl Field {
    pub fn new(name: &str, protected: bool, value: &Secret) -> Self {
        Self {
            name: name.into(),
            protected,
            value: copy(value),
        }
    }
}

impl Entry {
    fn copy(&self) -> Self {
        Self {
            id: self.id,
            group: self.group,
            times: self.times,
            history: self.history.iter().map(|state| copies(state)).collect(),
            fields: copies(&self.fields),
        }
    }

    fn field(&self, name: &str) -> Option<&Field> {
        self.fields.iter().find(|field| field.name == name)
    }

    fn parent(&self) -> Option<Parent> {
        parent(self.group)
    }
}

pub fn parent(group: Uuid) -> Option<Parent> {
    let recycled = group == BIN;
    Some(Parent { group, recycled })
}

impl Database {
    pub fn entry(&self, id: Uuid) -> Option<&Entry> {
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
        for time in entry.times {
            part(&mut file, &time.to_le_bytes())?;
        }
        part(&mut file, &vec![0; entry.history.len() + 1])?;
        for fields in entry.history.iter().chain([&entry.fields]) {
            part(&mut file, &vec![0; fields.len()])?;
            for field in fields {
                part(&mut file, field.name.as_bytes())?;
                part(&mut file, &[field.protected.into()])?;
                part(&mut file, field.value.expose())?;
            }
        }
    }
    Ok(file)
}

fn time(bytes: &[u8]) -> Result<i64, Refusal> {
    let bytes = bytes.try_into();
    Ok(i64::from_le_bytes(
        bytes.map_err(|_| Refusal::new(Reason::Damaged, "time"))?,
    ))
}

fn state(file: &mut &[u8]) -> Result<Vec<Field>, Refusal> {
    let mut fields: Vec<Field> = Vec::new();
    for _ in take(file)? {
        let name =
            std::str::from_utf8(take(file)?).map_err(|_| Refusal::new(Reason::Damaged, "name"))?;
        if fields.iter().any(|field| field.name == name) {
            return Err(Refusal::new(Reason::Unsupported, "duplicate field"));
        }
        let protected = match take(file)? {
            [0] => false,
            [1] => true,
            _ => return Err(Refusal::new(Reason::Damaged, "protection")),
        };
        let value = take(file)?.to_vec().into();
        fields.push(Field::new(name, protected, &value));
    }
    Ok(fields)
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
            let times = [time(take(&mut file)?)?, time(take(&mut file)?)?];
            let mut history = Vec::new();
            for _ in take(&mut file)? {
                history.push(state(&mut file)?);
            }
            let fields = history.pop();
            let entry = Entry {
                id,
                group,
                times,
                fields: fields.ok_or(Refusal::new(Reason::Damaged, "no state"))?,
                history,
            };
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

    fn edit(&self, snapshot: &Database, edits: &[Edit], now: i64) -> Result<Database, Refusal> {
        if let Some(cause) = self.read_only(snapshot) {
            return Err(cause.into());
        }
        if edits.is_empty() {
            return Err(Refusal::new(Reason::InvalidEdit, "nothing to change"));
        }
        let mut result = Database {
            note: Vec::new().into(),
            entries: snapshot.entries.iter().map(Entry::copy).collect(),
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
                    entry.history.push(copies(&entry.fields));
                    entry.times = [now; 2];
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
                        times: [now; 2],
                        history: Vec::new(),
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
            let mut states = old.history.iter().zip(&new.history);
            if old.history.len() != new.history.len() || !states.all(|(one, two)| same(one, two)) {
                note(Change::Changed, Place::History { entry });
            }
            // The order of the fields that both have, and the times.
            let shared = |one: &Entry, two: &Entry| -> Vec<String> {
                let names = one.fields.iter().map(|field| field.name.clone());
                names.filter(|name| two.field(name).is_some()).collect()
            };
            if shared(old, new) != shared(new, old) || old.times != new.times {
                note(Change::Changed, Place::Metadata(entry));
            }
        }
        Ok(found)
    }
}

pub fn whole(entry: Uuid, from: Option<Parent>, to: Option<Parent>) -> Place {
    Place::Entry { entry, from, to }
}

pub fn value(entry: Uuid, name: &str) -> Place {
    let name = name.into();
    Place::Field { entry, name }
}

pub fn protection(entry: Uuid, name: &str) -> Place {
    let name = name.into();
    Place::Protection { entry, name }
}

pub fn key(passphrase: &str) -> Key {
    Key {
        passphrase: passphrase.to_owned().into(),
        key_file: Some(MARKER.to_owned().into()),
    }
}

/// A file with one entry in a group. Only its password is protected.
pub fn within(group: Uuid, key: &Key, note: &str, fields: &[(&str, &str)]) -> Vec<u8> {
    let field = |(name, value): &(&str, &str)| {
        Field::new(name, *name == "Password", &(*value).to_owned().into())
    };
    let entry = Entry {
        id: ENTRY,
        group,
        times: [0; 2],
        history: Vec::new(),
        fields: fields.iter().map(field).collect(),
    };
    let database = Database {
        note: note.to_owned().into(),
        entries: vec![entry],
    };
    file(key, &database).unwrap()
}

pub fn base(key: &Key, note: &str, fields: &[(&str, &str)]) -> Vec<u8> {
    within(ROOT, key, note, fields)
}

pub fn open(file: &[u8], key: &Key) -> Database {
    Toy::default()
        .open(file, key)
        .unwrap_or_else(|e| panic!("{e}"))
}

/// What every change of an existing entry brings along.
pub fn touched(entry: Uuid) -> [(Change, Place); 2] {
    [
        (Change::Changed, Place::History { entry }),
        (Change::Changed, Place::Metadata(entry)),
    ]
}

pub fn set(entry: Uuid, value: String) -> Edit {
    Edit::SetField {
        entry,
        name: "Password".into(),
        value: value.into(),
        protected: true,
    }
}

pub fn add(entry: Uuid, group: Uuid) -> Edit {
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
