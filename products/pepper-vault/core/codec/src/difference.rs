use crate::Uuid;

/// What happened to a [`Place`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Added,
    Removed,
    Changed,
}

/// The group that directly holds an entry or another group.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Parent {
    pub group: Uuid,
    /// This group is the recycle bin or lies in it, at any depth.
    pub recycled: bool,
}

/// Where two databases differ. It holds identities and names, never a value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Place {
    /// A whole group. `from` is its parent before and `to` its parent after:
    /// `Added` has only `to` and `Removed` only `from`. A group or an entry
    /// that is there on both sides is listed as `Changed` if and only if its
    /// `from` differs from its `to`: it has another parent group, or its
    /// parent has come into the recycle bin or out of it. So a group that
    /// moves into the recycle bin or out of it is listed together with all
    /// that it holds at any depth, and a group that moves otherwise is
    /// listed alone. What an added or removed group holds is listed, each
    /// group and entry for itself. The root group has no parent: if its
    /// identity differs, both parents are `None`.
    Group {
        group: Uuid,
        from: Option<Parent>,
        to: Option<Parent>,
    },
    /// A whole entry, with `from` and `to` as for a group. The fields,
    /// attachments, history and metadata of an added or removed entry are not
    /// listed. Those of a moved entry are, if they differ.
    Entry {
        entry: Uuid,
        from: Option<Parent>,
        to: Option<Parent>,
    },
    /// The value of a field, or the whole field if it was added or removed.
    Field { entry: Uuid, name: String },
    /// Whether a field is protected. Always `Changed`: a field that was added
    /// or removed is one `Field`. If the value differs too, both are listed.
    Protection { entry: Uuid, name: String },
    /// The content of an attachment, or the whole attachment.
    Attachment { entry: Uuid, name: String },
    /// The earlier versions of an entry. Always `Changed`.
    History { entry: Uuid },
    /// Anything else of one group or entry: a group's name, times, icon, tags,
    /// the order of an entry's fields and so on. Always `Changed`.
    Metadata(Uuid),
    /// Anything else of the file: settings, deletion marks, unknown content
    /// and the public data of its header. Always `Changed`.
    Database,
}

/// One difference, for showing to the owner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Difference {
    pub change: Change,
    pub place: Place,
}
