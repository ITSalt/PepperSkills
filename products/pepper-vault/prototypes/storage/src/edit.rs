//! Edits for compat/adapter.py, through the entry functions of the library
//! where it has them. Nothing here is trusted: the adapter compares the saved
//! result with its own prediction, read by its own parsers.
use ov_kdbx::entries::{self, EntryData, EntryEdit, FieldValue};
use ov_kdbx::model::{Binary, BinaryRef, Database, Entry, Uuid};

use crate::{Result, component};

struct Script<'a>(&'a [u8]);

impl Script<'_> {
    fn bytes(&mut self) -> Result<Vec<u8>> {
        component(&mut self.0).map_err(|_| "edit")
    }

    fn text(&mut self) -> Result<String> {
        String::from_utf8(self.bytes()?).map_err(|_| "edit")
    }

    fn uuid(&mut self) -> Result<Uuid> {
        Ok(Uuid::from_bytes(
            self.bytes()?.try_into().map_err(|_| "edit")?,
        ))
    }
}

/// Archive the current state and set the times, as every edit of the library
/// does, and return the entry for a change that the library has no call for.
fn touched(db: &mut Database, id: Uuid, now: i64) -> Result<&mut Entry> {
    entries::edit_entry(db, id, &EntryEdit::default(), now).map_err(|_| "entry")?;
    entries::find_entry_mut(&mut db.root, id).ok_or("entry")
}

/// The script holds the time in Unix seconds and then the operations, each
/// as a name followed by its arguments.
pub fn apply(db: &mut Database, script: &[u8]) -> Result<()> {
    let mut script = Script(script);
    let now = i64::from_le_bytes(script.bytes()?.try_into().map_err(|_| "edit")?);
    while !script.0.is_empty() {
        match script.text()?.as_str() {
            "set-field" => {
                let (id, key, value) = (script.uuid()?, script.text()?, script.text()?);
                let protected = script.bytes()? == [1];
                let field = FieldValue {
                    value: value.into(),
                    protected,
                };
                let edit = EntryEdit {
                    fields: vec![(key, field)],
                    ..Default::default()
                };
                entries::edit_entry(db, id, &edit, now).map_err(|_| "entry")?;
            }
            "remove-field" => {
                let (id, key) = (script.uuid()?, script.text()?);
                let entry = entries::find_entry(&db.root, id).ok_or("entry")?;
                entry.field(&key).ok_or("field")?;
                touched(db, id, now)?
                    .strings
                    .retain(|field| field.key != key);
            }
            "add-entry" => {
                let group = script.uuid()?;
                let data = EntryData {
                    title: script.text()?,
                    username: script.text()?,
                    password_value: script.text()?.into(),
                    url: script.text()?,
                    notes: script.text()?,
                    ..Default::default()
                };
                entries::add_entry(db, group, &data, now).map_err(|_| "group")?;
            }
            "remove-entry" => {
                let id = script.uuid()?;
                entries::delete_entry(db, id, now).map_err(|_| "entry")?;
            }
            "set-attachment" => {
                let (id, name, content) = (script.uuid()?, script.text()?, script.bytes()?);
                let index = u32::try_from(db.binaries.len()).map_err(|_| "edit")?;
                let entry = touched(db, id, now)?;
                match entry.binaries.iter_mut().find(|item| item.name == name) {
                    Some(item) => item.index = index,
                    None => entry.binaries.push(BinaryRef { name, index }),
                }
                // Earlier content stays in the pool: history refers to it.
                db.binaries.push(Binary {
                    data: content.into(),
                    protected: true,
                });
            }
            "remove-attachment" => {
                let (id, name) = (script.uuid()?, script.text()?);
                let entry = entries::find_entry(&db.root, id).ok_or("entry")?;
                if !entry.binaries.iter().any(|item| item.name == name) {
                    return Err("attachment");
                }
                touched(db, id, now)?
                    .binaries
                    .retain(|item| item.name != name);
            }
            _ => return Err("edit"),
        }
    }
    Ok(())
}
