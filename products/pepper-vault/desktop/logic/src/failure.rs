//! Every way in which a request can fail, as a code. The texts for the owner
//! are in page/texts.js: what happened, whether the data is intact, what to do.
use pepper_vault_codec::kdbx::CAUSES;
use pepper_vault_codec::{Reason, Refusal};
use pepper_vault_store::{Block, Error, FileError};
use serde::Serialize;

/// What is known about the change that was asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Saved {
    No,
    Yes,
    Unknown,
}

macro_rules! codes {
    ($($code:ident = $text:literal,)*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
        pub enum Code { $(#[serde(rename = $text)] $code,)* }

        /// The names as the page gets them.
        pub const CODES: &[&str] = &[$($text,)*];
    };
}

codes! {
    // The request came at the wrong time or makes no sense.
    Busy = "busy",
    NotOpen = "not_open",
    Interrupted = "interrupted",
    Internal = "internal",
    // Before a database is opened.
    ShortPhrase = "short_phrase",
    Exists = "exists",
    SimilarName = "similar_name",
    // The codec.
    WrongPhrase = "wrong_phrase",
    Damaged = "damaged",
    Unsupported = "unsupported",
    TooLarge = "too_large",
    ReadOnly = "read_only",
    NotFound = "not_found",
    InvalidEdit = "invalid_edit",
    SettingName = "setting_name",
    NoRecycleBin = "no_recycle_bin",
    Clock = "clock",
    CheckFailed = "check_failed",
    // The file and the state of the store.
    UsedElsewhere = "used_elsewhere",
    ChangedElsewhere = "changed_elsewhere",
    ConflictCopy = "conflict_copy",
    OthersCanChange = "others_can_change",
    FolderMissing = "folder_missing",
    FileMissing = "file_missing",
    FileUnreadable = "file_unreadable",
    InCloud = "in_cloud",
    StateUnusable = "state_unusable",
    Disk = "disk",
    // A save that did not simply fail.
    SavedNotFinished = "saved_not_finished",
    MaybeSaved = "maybe_saved",
    // The backup and the change of the phrase.
    BackupFolder = "backup_folder",
    BackupPlace = "backup_place",
    BackupFailed = "backup_failed",
    BackupLeft = "backup_left",
    BackupUnreadable = "backup_unreadable",
    FormerPhrase = "former_phrase",
    SamePhrase = "same_phrase",
    PhraseUnfinished = "phrase_unfinished",
    // The import.
    ImportUnreadable = "import_unreadable",
    ImportTooLarge = "import_too_large",
    ImportEncoding = "import_encoding",
    ImportAnswer = "import_answer",
    ImportMismatch = "import_mismatch",
    ImportUnchecked = "import_unchecked",
    // The choice between two versions.
    ChoiceOpen = "choice_open",
    ChoiceAttachment = "choice_attachment",
    ChoiceChanged = "choice_changed",
    // The update of the program.
    UpdateNone = "update_none",
    UpdateBusy = "update_busy",
    UpdateUnreachable = "update_unreachable",
    UpdateRejected = "update_rejected",
    UpdateOld = "update_old",
    UpdateDamaged = "update_damaged",
    UpdatePlace = "update_place",
    UpdateUnsaved = "update_unsaved",
    UpdateFailed = "update_failed",
    UpdateRestart = "update_restart",
    UpdateStranded = "update_stranded",
    // The actions of agents.
    AgentsUnusable = "agents_unusable",
    AgentsGone = "agents_gone",
    AgentsEntry = "agents_entry",
    AgentsProgram = "agents_program",
    AgentsChanged = "agents_changed",
    AgentsAddress = "agents_address",
    AgentsTaken = "agents_taken",
    AgentsFields = "agents_fields",
    AgentsKey = "agents_key",
    AgentsUrl = "agents_url",
    AgentsHeader = "agents_header",
    AgentsStatuses = "agents_statuses",
    AgentsServer = "agents_server",
    AgentsNoFile = "agents_no_file",
    AgentsTarget = "agents_target",
    AgentsNoTarget = "agents_no_target",
    AgentsTargetUsed = "agents_target_used",
    AgentsLine = "agents_line",
    AgentsNoSettings = "agents_no_settings",
    AgentsTooMuch = "agents_too_much",
    // The detail is the name of the field.
    AgentsValue = "agents_value",
    AgentsPlan = "agents_plan",
    // The rest.
    VersionGone = "version_gone",
    TooManyVersions = "too_many_versions",
    Recipe = "recipe",
    Clipboard = "clipboard",
}

/// Which of two phrases opens the file after a change that failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Opens {
    Former,
    New,
    Unknown,
}

/// What the page gets instead of an answer. `detail` is for a report about a
/// defect. It is made of texts of the program and the system, names of files
/// and fingerprints, never of a value.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Failure {
    pub code: Code,
    pub saved: Saved,
    pub detail: String,
    /// After a choice that was not written: which of the two versions the file
    /// holds. Both are kept.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub holds: Option<usize>,
    /// The file that a backup which failed may have left in the folder.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub left: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub opens: Option<Opens>,
}

pub type Result<T> = std::result::Result<T, Failure>;

impl Failure {
    pub fn new(code: Code, detail: impl std::fmt::Display) -> Self {
        Self {
            code,
            saved: Saved::No,
            detail: detail.to_string(),
            holds: None,
            left: None,
            opens: None,
        }
    }
}

impl From<Code> for Failure {
    fn from(code: Code) -> Self {
        Self::new(code, "")
    }
}

/// The codec tells some causes apart that the owner settles in different ways.
fn refused(refusal: &Refusal) -> Code {
    let cause = CAUSES.iter().find(|cause| cause.detail == refusal.detail);
    match cause.map(|cause| cause.code) {
        Some("no-recycle-bin") => return Code::NoRecycleBin,
        Some("edit-time") => return Code::Clock,
        _ => (),
    }
    match refusal.reason {
        Reason::Authentication => Code::WrongPhrase,
        Reason::Damaged => Code::Damaged,
        Reason::Unsupported => Code::Unsupported,
        Reason::Limit => Code::TooLarge,
        Reason::ReadOnly => Code::ReadOnly,
        Reason::NotFound => Code::NotFound,
        Reason::InvalidEdit => Code::InvalidEdit,
        Reason::Mismatch | Reason::Failed => Code::CheckFailed,
    }
}

impl From<Refusal> for Failure {
    fn from(refusal: Refusal) -> Self {
        Self::new(refused(&refusal), refusal)
    }
}

/// `decide` can settle this block.
pub fn decidable(block: &Block) -> bool {
    matches!(
        block,
        Block::RegistryMissing
            | Block::NotAccepted
            | Block::CopyMissing(_)
            | Block::CopyDamaged(_)
            | Block::FileMissing
            | Block::ExternalChange(_)
            | Block::OldVersion(_)
            | Block::Conflict(_)
    )
}

/// The owner can settle this block in the window. A conflict copy is compared
/// there first, and then the owner moves it away.
pub fn choosable(block: &Block) -> bool {
    decidable(block) || matches!(block, Block::ConflictCopy(_))
}

fn block(block: &Block) -> Code {
    match block {
        Block::NotSetUp => Code::Internal,
        Block::Busy => Code::UsedElsewhere,
        Block::OthersCanChange(_) => Code::OthersCanChange,
        Block::DirectoryMissing => Code::FolderMissing,
        Block::OtherFile | Block::StateNotApart | Block::State(_) | Block::Registry(_) => {
            Code::StateUnusable
        }
        Block::FileUnreadable(_) => Code::FileUnreadable,
        Block::FileMissing => Code::FileMissing,
        Block::ConflictCopy(_) => Code::ConflictCopy,
        block if decidable(block) => Code::ChangedElsewhere,
        _ => Code::StateUnusable,
    }
}

fn file(error: &FileError) -> Code {
    match error {
        FileError::Busy => Code::UsedElsewhere,
        FileError::Evicted => Code::InCloud,
        FileError::NotRegular => Code::FileUnreadable,
        FileError::TooLarge => Code::TooLarge,
        FileError::NoDirectory => Code::FolderMissing,
        FileError::OtherFile | FileError::StateNotApart | FileError::Damaged(_) => {
            Code::StateUnusable
        }
        FileError::OthersCanChange(_) => Code::OthersCanChange,
        FileError::Rejected(_) => Code::CheckFailed,
        FileError::Conflict(_) | FileError::Unsettled | FileError::Appeared => {
            Code::ChangedElsewhere
        }
        // The file may hold the new version, and nothing is accepted.
        FileError::Unconfirmed(_) => Code::MaybeSaved,
        _ => Code::Disk,
    }
}

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        let (code, saved) = match &error {
            // What no decision can settle comes first: it has to go before.
            Error::Blocked(blocks) => {
                let first = blocks.iter().find(|found| !decidable(found));
                let first = first.or(blocks.first());
                (first.map_or(Code::Internal, block), Saved::No)
            }
            Error::Refused(failure) => (refused(&failure.refusal), Saved::No),
            Error::Stale(_) | Error::FileChanged { .. } => (Code::ChangedElsewhere, Saved::No),
            Error::Conflict(_) => (Code::ChangedElsewhere, Saved::Unknown),
            Error::ChangedAfter { .. } => (Code::ChangedElsewhere, Saved::Yes),
            Error::AfterAcceptance { .. } => (Code::SavedNotFinished, Saved::Yes),
            Error::Unaccepted { .. } | Error::Uncertain { .. } => {
                (Code::MaybeSaved, Saved::Unknown)
            }
            Error::AlreadySetUp => (Code::StateUnusable, Saved::No),
            Error::UnknownVersion(_) | Error::DamagedCopy { .. } => (Code::VersionGone, Saved::No),
            Error::WaitingFull(_) => (Code::TooManyVersions, Saved::No),
            Error::File(error) => match file(error) {
                Code::MaybeSaved => (Code::MaybeSaved, Saved::Unknown),
                code => (code, Saved::No),
            },
            Error::Registry(_) => (Code::StateUnusable, Saved::No),
        };
        Self {
            code,
            saved,
            detail: error.to_string(),
            holds: None,
            left: None,
            opens: None,
        }
    }
}
