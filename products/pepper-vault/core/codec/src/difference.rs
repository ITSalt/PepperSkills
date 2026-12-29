use crate::Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Added,
    Removed,
    Changed,
}

/// Where two databases differ. It holds identities and names, never a value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Place {
    /// A whole group. `Changed` means that it moved to another group.
    Group(Uuid),
    /// A whole entry. `Changed` means that it moved to another group. What an
    /// added or removed entry holds is not listed again.
    Entry(Uuid),
    /// The value or the protection of a field.
    Field { entry: Uuid, name: String },
    /// The content of an attachment.
    Attachment { entry: Uuid, name: String },
    /// The earlier versions of an entry.
    History { entry: Uuid },
    /// Anything else of one group or entry: times, icon, tags and so on.
    Metadata(Uuid),
    /// Anything else of the file: settings, deletion marks, its header.
    Database,
}

/// One difference, for showing to the owner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Difference {
    pub change: Change,
    pub place: Place,
}
