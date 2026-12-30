//! A stand-in codec for the tests. It derives no key, so it is fast, and its
//! file is readable JSON, so a test can change it like another program. It
//! encrypts nothing.
use crate::Engine;
use pepper_vault_codec::{
    Browse, Change, Codec, Difference, Edit, EntryInfo, FieldInfo, GroupInfo, Key, Outline, Parent,
    Place, ReadOnly, Reason, Refusal, Secret, Uuid, ZeroizeOnDrop,
};
use pepper_vault_store::Digest;
use serde::{Deserialize, Serialize};
use zeroize::Zeroize;

const ROOT: [u8; 16] = [9; 16];
const BIN: [u8; 16] = [7; 16];

#[derive(Clone, Copy, Debug, Default)]
pub struct Standin;

#[derive(Clone, Serialize, Deserialize)]
struct Field {
    name: String,
    protected: bool,
    value: String,
}

impl Drop for Field {
    fn drop(&mut self) {
        self.value.zeroize();
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Entry {
    id: [u8; 16],
    group: [u8; 16],
    modified: i64,
    fields: Vec<Field>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Database {
    name: String,
    entries: Vec<Entry>,
}

impl ZeroizeOnDrop for Database {}

#[derive(Serialize, Deserialize)]
struct File {
    warning: String,
    /// Fresh for each version, as in a real codec.
    random: [u8; 16],
    phrase: String,
    database: Database,
}

impl Database {
    fn entry(&self, id: Uuid) -> Option<&Entry> {
        self.entries.iter().find(|entry| entry.id == id.0)
    }
}

impl Database {
    fn find(&mut self, id: &Uuid) -> Result<&mut Entry, Refusal> {
        let entry = self.entries.iter_mut().find(|entry| entry.id == id.0);
        entry.ok_or(Refusal::new(Reason::NotFound, "entry"))
    }
}

impl Entry {
    fn field(&self, name: &str) -> Option<&Field> {
        self.fields.iter().find(|field| field.name == name)
    }

    fn parent(&self) -> Option<Parent> {
        Some(Parent {
            group: Uuid(self.group),
            recycled: self.group == BIN,
        })
    }
}

fn string(secret: &Secret) -> Result<String, Refusal> {
    let invalid = |_| Refusal::new(Reason::InvalidEdit, "not UTF-8");
    String::from_utf8(secret.expose().to_vec()).map_err(invalid)
}

fn mark(random: &[u8], key: &Key) -> String {
    Digest::of(&[random, key.passphrase.expose()].concat()).to_string()
}

impl Codec for Standin {
    type Snapshot = Database;

    fn open(&self, file: &[u8], key: &Key) -> Result<Database, Refusal> {
        let damaged = |_| Refusal::new(Reason::Damaged, "not a stand-in file");
        let file: File = serde_json::from_slice(file).map_err(damaged)?;
        match file.phrase == mark(&file.random, key) {
            true => Ok(file.database),
            false => Err(Refusal::new(Reason::Authentication, "key")),
        }
    }

    fn read_only(&self, snapshot: &Database) -> Option<ReadOnly> {
        (snapshot.name == "read-only").then_some(ReadOnly::UnknownContent)
    }

    fn read(&self, snapshot: &Database, entry: Uuid, field: &str) -> Result<Secret, Refusal> {
        let field = snapshot.entry(entry).and_then(|entry| entry.field(field));
        let field = field.ok_or(Refusal::new(Reason::NotFound, "entry or field"))?;
        Ok(field.value.clone().into())
    }

    fn edit(&self, snapshot: &Database, edits: &[Edit], now: i64) -> Result<Database, Refusal> {
        if let Some(cause) = self.read_only(snapshot) {
            return Err(cause.into());
        }
        if edits.is_empty() {
            return Err(Refusal::new(Reason::InvalidEdit, "nothing to change"));
        }
        let mut new = snapshot.clone();
        for edit in edits {
            match edit {
                Edit::SetField {
                    entry,
                    name,
                    value,
                    protected,
                } => {
                    let entry = new.find(entry)?;
                    let field = Field {
                        name: name.clone(),
                        protected: *protected,
                        value: string(value)?,
                    };
                    entry.modified = now;
                    match entry.fields.iter_mut().find(|field| field.name == *name) {
                        Some(known) => *known = field,
                        None => entry.fields.push(field),
                    }
                }
                // A database that keeps no recycle bin.
                Edit::RemoveEntry { entry } if new.name == "no-bin" => {
                    new.entries.retain(|known| known.id != entry.0);
                }
                Edit::RemoveEntry { entry } => {
                    let entry = new.find(entry)?;
                    entry.group = BIN;
                    entry.modified = now;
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
                    if ![ROOT, BIN].contains(&group.0) {
                        return Err(Refusal::new(Reason::NotFound, "group"));
                    }
                    let mut fields = Vec::new();
                    for (name, value) in [
                        ("Title", title),
                        ("UserName", username),
                        ("Password", password),
                        ("URL", url),
                        ("Notes", notes),
                    ] {
                        fields.push(Field {
                            name: name.into(),
                            protected: name == "Password",
                            value: string(value)?,
                        });
                    }
                    new.entries.push(Entry {
                        id: entry.0,
                        group: group.0,
                        modified: now,
                        fields,
                    });
                }
                _ => return Err(Refusal::new(Reason::InvalidEdit, "not in the stand-in")),
            }
        }
        Ok(new)
    }

    fn encode(&self, snapshot: &Database, key: &Key) -> Result<Vec<u8>, Refusal> {
        let failed = Refusal::new(Reason::Failed, "encode");
        let mut random = [0; 16];
        getrandom::fill(&mut random).map_err(|_| failed)?;
        let file = File {
            warning: "stand-in file, nothing is encrypted, invented data only".into(),
            random,
            phrase: mark(&random, key),
            database: snapshot.clone(),
        };
        serde_json::to_vec_pretty(&file).map_err(|_| failed)
    }

    fn check(&self, file: &[u8], key: &Key, expected: &Database) -> Result<(), Refusal> {
        let found = self.open(file, key)?;
        match self.compare(expected, &found)?.is_empty() {
            true => Ok(()),
            false => Err(Refusal::new(Reason::Mismatch, "content")),
        }
    }

    fn compare(&self, before: &Database, after: &Database) -> Result<Vec<Difference>, Refusal> {
        let mut found = Vec::new();
        for new in &after.entries {
            let entry = Uuid(new.id);
            let Some(old) = before.entry(entry) else {
                let place = Place::Entry {
                    entry,
                    from: None,
                    to: new.parent(),
                };
                found.push(Difference {
                    change: Change::Added,
                    place,
                });
                continue;
            };
            if old.group != new.group {
                let place = Place::Entry {
                    entry,
                    from: old.parent(),
                    to: new.parent(),
                };
                found.push(Difference {
                    change: Change::Changed,
                    place,
                });
            }
            for field in &new.fields {
                let same =
                    |old: &Field| old.value == field.value && old.protected == field.protected;
                if !old.field(&field.name).is_some_and(same) {
                    let name = field.name.clone();
                    found.push(Difference {
                        change: Change::Changed,
                        place: Place::Field { entry, name },
                    });
                }
            }
            if old.modified != new.modified {
                found.push(Difference {
                    change: Change::Changed,
                    place: Place::Metadata(entry),
                });
            }
        }
        for old in &before.entries {
            let entry = Uuid(old.id);
            if after.entry(entry).is_none() {
                let place = Place::Entry {
                    entry,
                    from: old.parent(),
                    to: None,
                };
                found.push(Difference {
                    change: Change::Removed,
                    place,
                });
            }
        }
        Ok(found)
    }
}

impl Browse for Standin {
    fn outline(&self, snapshot: &Database) -> Result<Outline, Refusal> {
        let value = |entry: &Entry, name| {
            let field = entry.field(name);
            Secret::from(field.map_or_else(String::new, |field| field.value.clone()))
        };
        let entry = |entry: &Entry| EntryInfo {
            id: Uuid(entry.id),
            group: Uuid(entry.group),
            title: value(entry, "Title"),
            username: value(entry, "UserName"),
            url: value(entry, "URL"),
            modified: entry.modified,
            in_bin: entry.group == BIN,
            fields: entry
                .fields
                .iter()
                .map(|field| FieldInfo {
                    name: field.name.clone(),
                    protected: field.protected,
                })
                .collect(),
            attachments: Vec::new(),
        };
        let group = |id, parent, name: &str, bin| GroupInfo {
            id: Uuid(id),
            parent,
            name: name.to_owned().into(),
            bin,
        };
        Ok(Outline {
            root: Uuid(ROOT),
            groups: vec![
                group(ROOT, None, &snapshot.name, false),
                group(BIN, Some(Uuid(ROOT)), "Recycle Bin", true),
            ],
            entries: snapshot.entries.iter().map(entry).collect(),
        })
    }
}

impl Engine for Standin {
    fn create(&self, key: &Key, name: &str, _now: i64) -> Result<Vec<u8>, Refusal> {
        let database = Database {
            name: name.into(),
            entries: Vec::new(),
        };
        self.encode(&database, key)
    }
}
