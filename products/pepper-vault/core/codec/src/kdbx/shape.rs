//! The tree of groups and entries, and the rules that give each of them one
//! place and one identity.
use crate::Uuid;
use pepper_vault_kdbx_reader::{Element, base64};
use std::collections::{HashMap, HashSet};

/// The 16 bytes of an identity. White space around the base64 is allowed,
/// as every reader allows it.
pub(super) fn identity(text: &str) -> Option<Uuid> {
    let bytes = base64(text.trim())?;
    Some(Uuid(<[u8; 16]>::try_from(&bytes[..]).ok()?))
}

/// The only child of this name, if it has no children of its own.
pub(super) fn leaf<'a>(element: &'a Element, name: &'a str) -> Option<&'a Element> {
    let mut found = element.children_named(name);
    let first = found.next().filter(|child| child.children.is_empty())?;
    found.next().is_none().then_some(first)
}

/// The identity of a group or of an entry: exactly one `UUID`.
pub(super) fn own(element: &Element) -> Result<Uuid, &'static str> {
    leaf(element, "UUID")
        .and_then(|child| identity(&child.text))
        .ok_or("identity")
}

/// The recycle bin that the settings name, if they name one.
pub(super) fn bin(file: &Element) -> Option<Uuid> {
    let named = leaf(file.child("Meta")?, "RecycleBinUUID")?;
    identity(&named.text).filter(|bin| bin.0 != [0; 16])
}

/// Where the live entries are: for each identity the indexes of the children
/// to follow from the root of the document.
pub(super) struct Shape {
    pub(super) entries: HashMap<Uuid, Vec<u32>>,
}

struct Walk {
    entries: HashMap<Uuid, Vec<u32>>,
    groups: HashSet<Uuid>,
    path: Vec<u32>,
}

/// No entry outside the tree of groups. A reader that walks the tree would
/// not show it, and one that searches the document would. Earlier versions
/// of entries live under `History` and are not looked at here.
fn stray(element: &Element) -> bool {
    element.name != "History" && (element.name == "Entry" || strays(element))
}

fn strays(element: &Element) -> bool {
    element.children.iter().any(stray)
}

impl Walk {
    fn group(&mut self, group: &Element) -> Result<(), &'static str> {
        let identity = own(group)?;
        if !self.groups.insert(identity) {
            return Err("duplicate-identity");
        }
        for (index, child) in group.children.iter().enumerate() {
            self.path.push(index as u32);
            match child.name.as_str() {
                "Group" => self.group(child)?,
                "Entry" => {
                    let identity = own(child)?;
                    if strays(child) {
                        return Err("structure");
                    }
                    if self.entries.insert(identity, self.path.clone()).is_some() {
                        return Err("duplicate-entry");
                    }
                }
                _ if stray(child) => return Err("structure"),
                _ => {}
            }
            self.path.pop();
        }
        Ok(())
    }
}

/// Check the document and find its entries. A refusal is the code of its
/// cause.
pub(super) fn shape(file: &Element) -> Result<Shape, &'static str> {
    let one = |element: &Element, name: &str| element.children_named(name).count() == 1;
    if file.name != "KeePassFile" || !one(file, "Meta") || !one(file, "Root") {
        return Err("structure");
    }
    let mut walk = Walk {
        entries: HashMap::new(),
        groups: HashSet::new(),
        path: Vec::new(),
    };
    for (index, part) in file.children.iter().enumerate() {
        if part.name != "Root" {
            if stray(part) {
                return Err("structure");
            }
            continue;
        }
        if !one(part, "Group") {
            return Err("structure");
        }
        for (inner, child) in part.children.iter().enumerate() {
            if child.name == "Group" {
                walk.path = vec![index as u32, inner as u32];
                walk.group(child)?;
            } else if stray(child) {
                return Err("structure");
            }
        }
    }
    // `Metadata` of a difference names a group or an entry by its identity
    // alone, so the two kinds must not share one.
    if walk.entries.keys().any(|entry| walk.groups.contains(entry)) {
        return Err("duplicate-identity");
    }
    Ok(Shape {
        entries: walk.entries,
    })
}

/// The element at a path that `shape` has recorded.
pub(super) fn at<'a>(file: &'a Element, path: &[u32]) -> Option<&'a Element> {
    path.iter()
        .try_fold(file, |element, index| element.children.get(*index as usize))
}
