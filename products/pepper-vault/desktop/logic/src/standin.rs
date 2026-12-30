//! A stand-in codec for the tests. It derives no key, so it is fast, and its
//! file is readable JSON, so a test can change it like another program. It
//! encrypts nothing.
use crate::Engine;
use pepper_vault_codec::{
    Browse, Change, Codec, Difference, Edit, EntryInfo, FieldInfo, FormerGroup, GroupInfo, Key,
    Outline, Parent, Place, ReadOnly, Reason, Refusal, Secret, Uuid, ZeroizeOnDrop,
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
    /// The group that it was moved from last.
    former: Option<[u8; 16]>,
    modified: i64,
    /// When each earlier version of it was changed. A real codec keeps them whole.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    history: Vec<i64>,
    fields: Vec<Field>,
    /// The name and the content, as text.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    attachments: Vec<(String, String)>,
}

/// A group besides the root and the recycle bin, which are always there.
#[derive(Clone, Serialize, Deserialize)]
struct Group {
    id: [u8; 16],
    parent: [u8; 16],
    name: String,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Database {
    name: String,
    /// A parent before the groups in it.
    groups: Vec<Group>,
    entries: Vec<Entry>,
    /// The entries that were deleted for good.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    deleted: Vec<[u8; 16]>,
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

    fn group(&self, id: [u8; 16]) -> Option<&Group> {
        self.groups.iter().find(|group| group.id == id)
    }

    /// The recycle bin, or a group in it at any depth.
    fn recycled(&self, id: [u8; 16]) -> bool {
        id == BIN || self.group(id).is_some_and(|g| self.recycled(g.parent))
    }

    fn parent(&self, id: [u8; 16]) -> Option<Parent> {
        Some(Parent {
            group: Uuid(id),
            recycled: self.recycled(id),
        })
    }

    fn holds(&self, group: &Uuid) -> Result<[u8; 16], Refusal> {
        match [ROOT, BIN].contains(&group.0) || self.group(group.0).is_some() {
            true => Ok(group.0),
            false => Err(Refusal::new(Reason::NotFound, "group")),
        }
    }

    fn carry(&mut self, entry: &Uuid, group: [u8; 16]) -> Result<(), Refusal> {
        let entry = self.find(entry)?;
        if entry.group != group {
            entry.former = Some(entry.group);
            entry.group = group;
        }
        Ok(())
    }

    fn find(&mut self, id: &Uuid) -> Result<&mut Entry, Refusal> {
        let entry = self.entries.iter_mut().find(|entry| entry.id == id.0);
        entry.ok_or(Refusal::new(Reason::NotFound, "entry"))
    }
}

impl Entry {
    fn field(&self, name: &str) -> Option<&Field> {
        self.fields.iter().find(|field| field.name == name)
    }
}

fn string(secret: &Secret) -> Result<String, Refusal> {
    let invalid = |_| Refusal::new(Reason::InvalidEdit, "not UTF-8");
    String::from_utf8(secret.expose().to_vec()).map_err(invalid)
}

fn title(name: &Secret) -> Result<String, Refusal> {
    match string(name)? {
        name if name.is_empty() => Err(Refusal::new(Reason::InvalidEdit, "no name")),
        name => Ok(name),
    }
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
        // One call makes one earlier version of an entry.
        for entry in &mut new.entries {
            let changes = |edit: &Edit| {
                matches!(edit, Edit::SetField { entry: id, .. } | Edit::RemoveField { entry: id, .. }
                    if id.0 == entry.id)
            };
            if edits.iter().any(changes) {
                entry.history.push(entry.modified);
            }
        }
        for edit in edits {
            match edit {
                // A codec that loses something and does not notice.
                Edit::SetField { name, .. } if new.name == "careless" && name == "Notes" => (),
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
                Edit::RemoveEntry { entry } => {
                    let group = new.find(entry)?.group;
                    // For good from the bin, or if the database keeps none.
                    match new.recycled(group) || new.name == "no-bin" {
                        true => {
                            new.entries.retain(|known| known.id != entry.0);
                            new.deleted.push(entry.0);
                        }
                        false => new.carry(entry, BIN)?,
                    }
                }
                Edit::MoveEntry { entry, group } => {
                    let group = new.holds(group)?;
                    new.carry(entry, group)?;
                }
                Edit::AddGroup {
                    group,
                    parent,
                    name,
                } => {
                    let group = Group {
                        id: group.0,
                        parent: new.holds(parent)?,
                        name: title(name)?,
                    };
                    new.groups.push(group);
                }
                Edit::RenameGroup { group, name } => {
                    let mut groups = new.groups.iter_mut();
                    let known = groups.find(|known| known.id == group.0);
                    known.ok_or(Refusal::new(Reason::NotFound, "group"))?.name = title(name)?;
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
                    if new.deleted.contains(&entry.0) || new.entry(*entry).is_some() {
                        return Err(Refusal::new(Reason::InvalidEdit, "identity in use"));
                    }
                    let group = new.holds(group)?;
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
                        group,
                        former: None,
                        modified: now,
                        history: Vec::new(),
                        fields,
                        attachments: Vec::new(),
                    });
                }
                Edit::RemoveField { entry, name } => {
                    let fields = &mut new.find(entry)?.fields;
                    fields.retain(|field| field.name != *name);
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
        for (one, other, change) in [
            (after, before, Change::Added),
            (before, after, Change::Removed),
        ] {
            for new in &one.groups {
                let (group, parent) = (Uuid(new.id), one.parent(new.parent));
                let place = match (other.group(new.id), change) {
                    (Some(old), Change::Added) if old.name != new.name => {
                        found.push(Difference {
                            change: Change::Changed,
                            place: Place::Metadata(group),
                        });
                        continue;
                    }
                    (Some(_), _) => continue,
                    (None, Change::Added) => Place::Group {
                        group,
                        from: None,
                        to: parent,
                    },
                    (None, _) => Place::Group {
                        group,
                        from: parent,
                        to: None,
                    },
                };
                found.push(Difference { change, place });
            }
        }
        for new in &after.entries {
            let entry = Uuid(new.id);
            let Some(old) = before.entry(entry) else {
                let place = Place::Entry {
                    entry,
                    from: None,
                    to: after.parent(new.group),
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
                    from: before.parent(old.group),
                    to: after.parent(new.group),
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
            for field in &old.fields {
                if new.field(&field.name).is_none() {
                    let name = field.name.clone();
                    found.push(Difference {
                        change: Change::Removed,
                        place: Place::Field { entry, name },
                    });
                }
            }
            for (one, other, change) in [(new, old, Change::Added), (old, new, Change::Removed)] {
                for (name, content) in &one.attachments {
                    let known = other.attachments.iter().find(|(known, _)| known == name);
                    let change = match known {
                        None => change,
                        // Once, not from both sides.
                        Some((_, known)) if known != content && change == Change::Added => {
                            Change::Changed
                        }
                        Some(_) => continue,
                    };
                    let name = name.clone();
                    found.push(Difference {
                        change,
                        place: Place::Attachment { entry, name },
                    });
                }
            }
            if old.history != new.history {
                found.push(Difference {
                    change: Change::Changed,
                    place: Place::History { entry },
                });
            }
            if (old.modified, old.former) != (new.modified, new.former) {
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
                    from: before.parent(old.group),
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
            in_bin: snapshot.recycled(entry.group),
            fields: entry
                .fields
                .iter()
                .map(|field| FieldInfo {
                    name: field.name.clone(),
                    protected: field.protected,
                })
                .collect(),
            attachments: entry
                .attachments
                .iter()
                .map(|(name, _)| name.clone())
                .collect(),
        };
        let group = |id, parent, name: &str, bin| GroupInfo {
            id: Uuid(id),
            parent,
            name: name.to_owned().into(),
            bin,
        };
        let mut groups = vec![
            group(ROOT, None, &snapshot.name, false),
            group(BIN, Some(Uuid(ROOT)), "Recycle Bin", true),
        ];
        let own = snapshot.groups.iter();
        groups.extend(own.map(|own| group(own.id, Some(Uuid(own.parent)), &own.name, false)));
        Ok(Outline {
            root: Uuid(ROOT),
            groups,
            entries: snapshot.entries.iter().map(entry).collect(),
        })
    }

    fn former_groups(&self, snapshot: &Database) -> Result<Vec<FormerGroup>, Refusal> {
        let former = |entry: &Entry| {
            let group = snapshot.holds(&Uuid(entry.former?)).ok()?;
            (snapshot.recycled(entry.group) && !snapshot.recycled(group)).then_some(FormerGroup {
                entry: Uuid(entry.id),
                group: Uuid(group),
            })
        };
        Ok(snapshot.entries.iter().filter_map(former).collect())
    }
}

impl Engine for Standin {
    fn create(&self, key: &Key, name: &str, _now: i64) -> Result<Vec<u8>, Refusal> {
        let database = Database {
            name: name.into(),
            groups: Vec::new(),
            entries: Vec::new(),
            deleted: Vec::new(),
        };
        self.encode(&database, key)
    }
}
