//! The name of an element. A document repeats a few dozen names hundreds of
//! thousands of times, so the names that KDBX has are kept once.
use std::fmt;

/// The names of KDBX 4.1 and of an XML key file.
const KNOWN: &[&str] = &[
    "Association",
    "AutoType",
    "BackgroundColor",
    "Binary",
    "Color",
    "CreationTime",
    "CustomData",
    "CustomIconUUID",
    "CustomIcons",
    "Data",
    "DataTransferObfuscation",
    "DatabaseDescription",
    "DatabaseDescriptionChanged",
    "DatabaseName",
    "DatabaseNameChanged",
    "DefaultAutoTypeSequence",
    "DefaultSequence",
    "DefaultUserName",
    "DefaultUserNameChanged",
    "DeletedObject",
    "DeletedObjects",
    "DeletionTime",
    "EnableAutoType",
    "EnableSearching",
    "Enabled",
    "Entry",
    "EntryTemplatesGroup",
    "EntryTemplatesGroupChanged",
    "Expires",
    "ExpiryTime",
    "ForegroundColor",
    "Generator",
    "Group",
    "History",
    "HistoryMaxItems",
    "HistoryMaxSize",
    "Icon",
    "IconID",
    "IsExpanded",
    "Item",
    "KeePassFile",
    "Key",
    "KeyFile",
    "KeystrokeSequence",
    "LastAccessTime",
    "LastModificationTime",
    "LastSelectedGroup",
    "LastTopVisibleEntry",
    "LastTopVisibleGroup",
    "LocationChanged",
    "MaintenanceHistoryDays",
    "MasterKeyChangeForce",
    "MasterKeyChangeForceOnce",
    "MasterKeyChangeRec",
    "MasterKeyChanged",
    "MemoryProtection",
    "Meta",
    "Name",
    "Notes",
    "OverrideURL",
    "PreviousParentGroup",
    "ProtectNotes",
    "ProtectPassword",
    "ProtectTitle",
    "ProtectURL",
    "ProtectUserName",
    "QualityCheck",
    "RecycleBinChanged",
    "RecycleBinEnabled",
    "RecycleBinUUID",
    "Root",
    "SettingsChanged",
    "String",
    "Tags",
    "Times",
    "UUID",
    "UsageCount",
    "Value",
    "Version",
    "Window",
];

#[derive(Clone)]
enum Kept {
    Known(&'static str),
    Other(Box<str>),
}

/// The name of an element: text that compares with `str`. Names are not
/// secret.
#[derive(Clone)]
pub struct Name(Kept);

impl Name {
    pub fn as_str(&self) -> &str {
        match &self.0 {
            Kept::Known(name) => name,
            Kept::Other(name) => name,
        }
    }
}

impl From<&str> for Name {
    fn from(name: &str) -> Self {
        match KNOWN.binary_search(&name) {
            Ok(index) => Self(Kept::Known(KNOWN[index])),
            Err(_) => Self(Kept::Other(name.into())),
        }
    }
}

impl From<String> for Name {
    fn from(name: String) -> Self {
        Self::from(name.as_str())
    }
}

impl Default for Name {
    fn default() -> Self {
        Self(Kept::Known(""))
    }
}

impl std::ops::Deref for Name {
    type Target = str;

    fn deref(&self) -> &str {
        self.as_str()
    }
}

impl PartialEq for Name {
    fn eq(&self, other: &Self) -> bool {
        self.as_str() == other.as_str()
    }
}

impl Eq for Name {}

impl PartialEq<str> for Name {
    fn eq(&self, other: &str) -> bool {
        self.as_str() == other
    }
}

impl PartialEq<&str> for Name {
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
    }
}

impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl fmt::Debug for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self.as_str(), f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_names_are_sorted_and_found() {
        // The search needs the order of bytes.
        assert!(KNOWN.windows(2).all(|pair| pair[0] < pair[1]));
        for name in KNOWN {
            assert!(matches!(Name::from(*name).0, Kept::Known(found) if found == *name));
        }
    }

    #[test]
    fn any_name_is_kept_as_it_is() {
        for name in ["", "Entry", "entry", "Entry2", "x:Entry", "\u{96ea}"] {
            let kept = Name::from(name);
            assert_eq!(kept.as_str(), name);
            assert!(kept == name && kept == *name && kept == Name::from(name.to_owned()));
            assert_eq!(format!("{kept}"), name);
        }
        let (known, other) = (Name::from("Entry"), Name::from("entry"));
        assert!(known != other);
        assert_eq!(Name::default().as_str(), "");
    }
}
