use std::fmt;

/// What a caller can act on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    /// A wrong passphrase or key file, or a changed file. The format cannot
    /// always tell them apart.
    Authentication,
    /// Not a complete, well-formed file.
    Damaged,
    /// A version, cipher or structure that the codec does not read.
    Unsupported,
    /// A size or a cost above the limits.
    Limit,
    /// The database can be read, but saving it could lose data.
    ReadOnly,
    /// No such entry, group, field or attachment.
    NotFound,
    /// The edit asks for something that the format cannot hold.
    InvalidEdit,
    /// Two readings that must agree do not.
    Mismatch,
    /// The codec itself failed, for example without randomness.
    Failed,
}

impl fmt::Display for Reason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Authentication => "authentication",
            Self::Damaged => "damaged",
            Self::Unsupported => "unsupported",
            Self::Limit => "limit",
            Self::ReadOnly => "read-only",
            Self::NotFound => "not found",
            Self::InvalidEdit => "invalid edit",
            Self::Mismatch => "mismatch",
            Self::Failed => "failed",
        })
    }
}

/// Why the codec refused. The detail is text from the program, so nothing
/// that was read from a database or entered by the owner fits in:
///
/// ```compile_fail,E0597
/// use pepper_vault_codec::{Reason, Refusal};
/// let refusal = {
///     let value = String::from("read from a database");
///     Refusal::new(Reason::Damaged, &value)
/// };
/// println!("{refusal}");
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Refusal {
    pub reason: Reason,
    pub detail: &'static str,
}

impl Refusal {
    pub fn new(reason: Reason, detail: &'static str) -> Self {
        Self { reason, detail }
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.reason, self.detail)
    }
}

impl std::error::Error for Refusal {}

/// Why a database that can be read must not be saved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadOnly {
    /// Someone's data in the part of the file that is not encrypted.
    PublicData,
    /// Elements or fields that the codec does not know.
    UnknownContent,
    /// Another cipher, cost or compression than the profile that we write.
    Profile,
    /// A save would change or lose something that the codec does know.
    Loss,
}

impl fmt::Display for ReadOnly {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(Refusal::from(*self).detail)
    }
}

impl From<ReadOnly> for Refusal {
    fn from(cause: ReadOnly) -> Self {
        let detail = match cause {
            ReadOnly::PublicData => "public data in the header",
            ReadOnly::UnknownContent => "unknown content",
            ReadOnly::Profile => "another profile",
            ReadOnly::Loss => "saving would lose data",
        };
        Self::new(Reason::ReadOnly, detail)
    }
}
