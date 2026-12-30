//! What the codec knows of a file, and so what it may save again.
use pepper_vault_kdbx_reader::{Document, Element, PROFILE};

/// The elements that the codec knows, by parent, inside earlier versions of
/// an entry too. A list by name alone would take an unknown `Times/Name`.
const CHILDREN: &[(&str, &[&str])] = &[
    ("KeePassFile", &["Meta", "Root"]),
    (
        "Meta",
        &[
            "Generator",
            "DatabaseName",
            "DatabaseNameChanged",
            "DatabaseDescription",
            "DatabaseDescriptionChanged",
            "DefaultUserName",
            "DefaultUserNameChanged",
            "MaintenanceHistoryDays",
            "Color",
            "MasterKeyChanged",
            "MasterKeyChangeRec",
            "MasterKeyChangeForce",
            "MasterKeyChangeForceOnce",
            "MemoryProtection",
            "CustomIcons",
            "RecycleBinEnabled",
            "RecycleBinUUID",
            "RecycleBinChanged",
            "EntryTemplatesGroup",
            "EntryTemplatesGroupChanged",
            "LastSelectedGroup",
            "LastTopVisibleGroup",
            "HistoryMaxItems",
            "HistoryMaxSize",
            "SettingsChanged",
            "CustomData",
        ],
    ),
    (
        "MemoryProtection",
        &[
            "ProtectTitle",
            "ProtectUserName",
            "ProtectPassword",
            "ProtectURL",
            "ProtectNotes",
        ],
    ),
    ("CustomIcons", &["Icon"]),
    ("Icon", &["UUID", "Name", "LastModificationTime", "Data"]),
    ("CustomData", &["Item"]),
    ("Item", &["Key", "Value", "LastModificationTime"]),
    ("Root", &["Group", "DeletedObjects"]),
    ("DeletedObjects", &["DeletedObject"]),
    ("DeletedObject", &["UUID", "DeletionTime"]),
    (
        "Group",
        &[
            "UUID",
            "Name",
            "Notes",
            "Tags",
            "IconID",
            "CustomIconUUID",
            "Times",
            "IsExpanded",
            "DefaultAutoTypeSequence",
            "EnableAutoType",
            "EnableSearching",
            "LastTopVisibleEntry",
            "CustomData",
            "PreviousParentGroup",
            "Entry",
            "Group",
        ],
    ),
    (
        "Entry",
        &[
            "UUID",
            "IconID",
            "CustomIconUUID",
            "ForegroundColor",
            "BackgroundColor",
            "OverrideURL",
            "Tags",
            "Times",
            "QualityCheck",
            "PreviousParentGroup",
            "String",
            "Binary",
            "AutoType",
            "CustomData",
            "History",
        ],
    ),
    (
        "Times",
        &[
            "LastModificationTime",
            "CreationTime",
            "LastAccessTime",
            "ExpiryTime",
            "Expires",
            "UsageCount",
            "LocationChanged",
        ],
    ),
    ("String", &["Key", "Value"]),
    ("Binary", &["Key", "Value"]),
    (
        "AutoType",
        &[
            "Enabled",
            "DataTransferObfuscation",
            "DefaultSequence",
            "Association",
        ],
    ),
    ("Association", &["Window", "KeystrokeSequence"]),
    ("History", &["Entry"]),
];

/// Space, tab and line ends: what XML itself calls white space. Indentation
/// is made of it and of nothing else.
pub(super) fn blank(text: &str) -> bool {
    text.bytes().all(|byte| b" \t\r\n".contains(&byte))
}

fn known(element: &Element, parent: &str) -> bool {
    let name = element.name.as_str();
    let attributes = &element.attributes;
    let plain = match (parent, name) {
        // The reader has checked that the number names an attachment.
        ("Binary", "Value") => attributes.len() == 1 && attributes[0].0 == "Ref",
        ("String", "Value") => {
            attributes.is_empty() || (attributes.len() == 1 && element.protected())
        }
        _ => attributes.is_empty(),
    };
    let pair = || {
        element
            .children
            .iter()
            .map(|child| child.name.as_str())
            .eq(["Key", "Value"])
    };
    if !plain || (matches!(name, "String" | "Binary") && !pair()) {
        return false;
    }
    let container = CHILDREN.iter().find(|(parent, _)| *parent == name);
    if container.is_some() && !blank(&element.text) {
        return false;
    }
    let allowed = container.map_or(&[][..], |(_, children)| children);
    let fits = |child: &Element| {
        allowed.contains(&child.name.as_str()) && blank(&child.tail) && known(child, name)
    };
    element.children.iter().all(fits)
}

/// Why a file that opens must not be saved, as far as its own content
/// tells, or `None`. The first cause in the order of the file wins: the
/// header, the profile, the inner header, the document.
///
/// `output` is for a file that the codec has written itself. Such a file has
/// no field for public data at all, not even an empty one.
pub(super) fn reason(document: &Document, output: bool) -> Option<&'static str> {
    judged(document, output, true)
}

/// The same for a file that the codec has written for itself alone, to read
/// a changed database back: it is held to everything but the costs of the
/// profile, which it does not need.
pub(super) fn scratch(document: &Document) -> Option<&'static str> {
    judged(document, true, false)
}

fn judged(document: &Document, output: bool, profile: bool) -> Option<&'static str> {
    if !document.public.is_empty() || (output && document.public_field) {
        return Some("public");
    }
    if !document.outer_unknown.is_empty() {
        return Some("outer-extension");
    }
    if (profile && document.costs != PROFILE) || !document.compressed {
        return Some("profile");
    }
    let flags = document.pool.iter().all(|attachment| attachment.flags <= 1);
    let key = matches!(document.inner_key_length, 32 | 64);
    if !flags || !key || !document.inner_unknown.is_empty() {
        return Some("inner-extension");
    }
    let root = &document.root;
    let markup = !document.markup.is_empty();
    if markup || root.name != "KeePassFile" || !blank(&root.tail) || !known(root, "") {
        return Some("xml-extension");
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_parent_is_listed_once() {
        for (index, (name, _)) in CHILDREN.iter().enumerate() {
            assert!(
                CHILDREN[..index].iter().all(|(other, _)| other != name),
                "{name}"
            );
        }
    }
}
