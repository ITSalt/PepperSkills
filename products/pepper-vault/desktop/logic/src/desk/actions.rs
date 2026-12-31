//! What the actions of agents need of the open database. None of this counts as
//! activity: an agent does not keep a database open.
use super::*;

/// An entry as the owner knows it. A name that is a secret is `None`.
#[cfg_attr(not(unix), allow(dead_code))]
pub(crate) struct Known {
    pub title: Option<String>,
    pub username: Option<String>,
    /// Its groups, the outermost first.
    pub groups: Vec<String>,
    pub fields: Vec<String>,
    /// Those of them that can hold the key of a call: the window shows none of these
    /// before Show, and none of them names the entry.
    pub keys: Vec<String>,
    /// Those that are settings for a server, by their names.
    pub settings: Vec<String>,
}

/// `[A-Z_][A-Z0-9_]*`, the names of settings.
pub(super) fn setting(name: &str) -> bool {
    let first = |first: char| first.is_ascii_uppercase() || first == '_';
    let known = |byte: u8| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_';
    name.starts_with(first) && name.bytes().all(known)
}

/// The names of what a delivery of this entry sends, for the delivery and for the window.
pub(super) fn settings(entry: &EntryInfo) -> Vec<String> {
    // Every entry has the address, mostly an empty one. It counts if there is one.
    let there = |name: &str| name != "URL" || !entry.url.expose().is_empty();
    let names = entry.fields.iter().map(|field| field.name.clone());
    let mut names: Vec<_> = names.filter(|one| setting(one) && there(one)).collect();
    names.sort();
    names
}

/// The title, the user name and the address stand for the entry in the window, also if
/// another program has protected them.
fn key(field: &FieldInfo) -> bool {
    secret(field) && !["Title", "UserName", "URL"].contains(&&*field.name)
}

impl<E: Engine, H: Host> Desk<E, H> {
    /// The open database and its revision. The revision is another one after each
    /// save and each opening, so nothing that was asked before outlives them.
    pub(crate) fn held(&self) -> Option<(String, String)> {
        held(&self.inner())
    }

    /// `None` if this database is not open or the entry is gone or deleted.
    pub(crate) fn known(&self, base: &str, id: Uuid) -> Option<Known> {
        let inner = self.inner();
        let Session::Open {
            base: own, open, ..
        } = &inner.session
        else {
            return None;
        };
        let mut entries = open.outline.entries.iter();
        let entry = entries.find(|entry| entry.id == id && !entry.in_bin && own == base)?;
        let plain = |name, value| {
            let hidden = |field: &FieldInfo| field.name == name && secret(field);
            (!entry.fields.iter().any(hidden)).then(|| shown(value))
        };
        let mut groups = Vec::new();
        let mut next = Some(entry.group);
        while let Some(group) = next.and_then(|id| open.group(id).ok()) {
            // The root has the name of the database.
            if group.parent.is_some() {
                groups.insert(0, shown(&group.name));
            }
            next = group.parent;
        }
        Some(Known {
            title: plain("Title", &entry.title),
            username: plain("UserName", &entry.username),
            groups,
            fields: entry
                .fields
                .iter()
                .map(|field| field.name.clone())
                .collect(),
            keys: entry
                .fields
                .iter()
                .filter(|field| key(field))
                .map(|field| field.name.clone())
                .collect(),
            settings: settings(entry),
        })
    }

    /// The values of these fields at exactly this revision, in one step.
    pub(crate) fn take(
        &self,
        base: &str,
        revision: &str,
        entry: Uuid,
        fields: &[String],
    ) -> Option<Vec<Secret>> {
        let inner = self.inner();
        let (own, current) = held(&inner)?;
        let Session::Open { open, .. } = &inner.session else {
            return None;
        };
        let mut entries = open.outline.entries.iter();
        let there = entries.any(|one| one.id == entry && !one.in_bin);
        if own != base || current != revision || !there {
            return None;
        }
        let read = |name: &String| self.engine.read(&open.snapshot, entry, name).ok();
        fields.iter().map(read).collect()
    }
}

fn held<E: Engine>(inner: &Inner<E>) -> Option<(String, String)> {
    match &inner.session {
        Session::Open {
            base,
            opening,
            open,
            ..
        } => Some((base.clone(), format!("{} {opening}", open.accepted.id))),
        _ => None,
    }
}
