//! Every cause that the codec names, with what the owner can do about it.
use crate::{ReadOnly, Reason, Refusal};

/// A short code, the reason that a caller acts on, and one line for the
/// owner: what is wrong, then what to do. The text is fixed, so nothing from a
/// database fits in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cause {
    pub code: &'static str,
    pub reason: Reason,
    pub detail: &'static str,
}

const fn cause(code: &'static str, reason: Reason, detail: &'static str) -> Cause {
    Cause {
        code,
        reason,
        detail,
    }
}

/// Why `open` refuses, and after the `ReadOnly` mark why a database opens
/// for reading only. README.md has the same table.
pub const CAUSES: &[Cause] = &[
    cause(
        "authentication",
        Reason::Authentication,
        "the passphrase or the key file does not fit this file: check both, and if both are \
         right, the header of the file was altered, so take an earlier copy",
    ),
    cause(
        "block",
        Reason::Damaged,
        "the key fits, but the content of the file is damaged or was changed: the passphrase is \
         right, take an earlier copy of the file",
    ),
    cause(
        "file-limit",
        Reason::Limit,
        "the file is larger than 64 MiB: move large attachments out of the database in the \
         program that wrote it",
    ),
    cause(
        "inflated-limit",
        Reason::Limit,
        "the content is larger than 256 MiB when unpacked: move large attachments out of the \
         database in the program that wrote it",
    ),
    cause(
        "kdf-limit",
        Reason::Limit,
        "the key derivation asks for more than 512 MiB, 10 passes or 8 lanes: lower its cost in \
         the program that wrote the file",
    ),
    cause(
        "attribute-limit",
        Reason::Limit,
        "an element has more than 16 attributes, where a database has one at most: do not trust \
         this file, take an earlier copy",
    ),
    cause(
        "field-limit",
        Reason::Limit,
        "an entry has more than 1024 fields: move fields to other entries in the program that \
         wrote the file",
    ),
    cause(
        "depth-limit",
        Reason::Limit,
        "groups are nested deeper than this program reads: flatten them in the program that \
         wrote the file",
    ),
    cause(
        "node-limit",
        Reason::Limit,
        "the database holds more elements than this program reads: split it in the program that \
         wrote it",
    ),
    cause(
        "key-limit",
        Reason::Limit,
        "the passphrase or the key file is larger than 1 MiB: check that the right file was \
         chosen as the key file",
    ),
    cause(
        "signature",
        Reason::Unsupported,
        "this is not a KDBX file: check that the right file was chosen",
    ),
    cause(
        "version",
        Reason::Unsupported,
        "the file is not KDBX 4.0 or 4.1: save it as KDBX 4 in the program that wrote it",
    ),
    cause(
        "compression",
        Reason::Unsupported,
        "the file uses a compression that this program does not read: save it as KDBX 4 with \
         GZip in the program that wrote it",
    ),
    cause(
        "cipher",
        Reason::Unsupported,
        "the file is encrypted with another cipher than AES-256: choose AES-256 in the program \
         that wrote it",
    ),
    cause(
        "kdf",
        Reason::Unsupported,
        "the key is derived with another function than Argon2id 1.3: choose Argon2id in the \
         program that wrote the file",
    ),
    cause(
        "inner-stream",
        Reason::Unsupported,
        "protected values are encrypted with another cipher than ChaCha20: save the file as \
         KDBX 4 in the program that wrote it",
    ),
    cause(
        "keyfile",
        Reason::Unsupported,
        "the key file is not an XML key file of version 2.0 with a valid checksum: check that \
         the right file was chosen",
    ),
    cause(
        "passphrase",
        Reason::Unsupported,
        "the passphrase is not valid UTF-8: enter it as text",
    ),
    cause(
        "doctype",
        Reason::Unsupported,
        "the content declares a document type, which no KDBX file needs: do not trust this \
         file, take an earlier copy",
    ),
    cause(
        "namespace",
        Reason::Unsupported,
        "the content uses XML namespaces, which readers take in different ways: save the file \
         anew in the program that wrote it",
    ),
    cause(
        "duplicate-field",
        Reason::Unsupported,
        "an entry has two fields of one name: rename one of them in the program that wrote the \
         file",
    ),
    cause(
        "protected-name",
        Reason::Unsupported,
        "the name of a field, an attachment or a custom item is encrypted, which no known program \
         writes: save the file anew in the program that wrote it",
    ),
    cause(
        "duplicate-entry",
        Reason::Unsupported,
        "two entries have one identity: remove one of them in the program that wrote the file",
    ),
    cause(
        "duplicate-identity",
        Reason::Unsupported,
        "two groups, or a group and an entry, have one identity: save the file anew in the \
         program that wrote it",
    ),
    cause(
        "identity",
        Reason::Unsupported,
        "a group or an entry has no identity, or more than one: save the file anew in the \
         program that wrote it",
    ),
    cause(
        "structure",
        Reason::Unsupported,
        "the content is not one settings part and one root group with entries inside groups: \
         save the file anew in the program that wrote it",
    ),
    cause(
        "time-range",
        Reason::Unsupported,
        "a time lies before the year 1: correct it in the program that wrote the file",
    ),
    cause(
        "truncated",
        Reason::Damaged,
        "the file ends too early: copy it again from its source, or take an earlier copy",
    ),
    cause(
        "header",
        Reason::Damaged,
        "a header field is missing, repeated or has a wrong size: take an earlier copy of the \
         file",
    ),
    cause(
        "kdf-floor",
        Reason::Damaged,
        "the key derivation asks for no pass, no lane or less than 8 KiB of memory for each lane, \
         and no key is derived with that: take an earlier copy of the file, or raise the cost in \
         the program that wrote it",
    ),
    cause(
        "dictionary",
        Reason::Damaged,
        "the parameters of the key derivation cannot be read: take an earlier copy of the file",
    ),
    cause(
        "trailing-data",
        Reason::Damaged,
        "there are bytes after the end of the database: take an earlier copy of the file",
    ),
    cause(
        "digest",
        Reason::Damaged,
        "the header does not match its checksum: copy the file again from its source, or take \
         an earlier copy",
    ),
    cause(
        "inner-header",
        Reason::Damaged,
        "the inner header lacks the cipher of protected values or its key, or repeats them: \
         take an earlier copy of the file",
    ),
    cause(
        "invalid",
        Reason::Damaged,
        "the content is damaged although the key fits: take an earlier copy of the file",
    ),
    cause(
        "open",
        Reason::Mismatch,
        "the second reading of the file failed where the first succeeded: nothing was released, \
         report the file to the developers",
    ),
    cause(
        "reader-disagreement",
        Reason::Mismatch,
        "two independent readings of the file differ: nothing was released, open the file in the \
         program that wrote it and save it anew",
    ),
    cause(
        "memory",
        Reason::Failed,
        "the system gave no memory for this file: close other programs and try again",
    ),
    cause(
        "entropy",
        Reason::Failed,
        "the system gave no random numbers: try again",
    ),
    cause(
        "panic",
        Reason::Failed,
        "the KDBX library stopped on this file: nothing was released, report the file to the \
         developers",
    ),
    // Read-only. The database opens, and `read_only` gives one of the four
    // causes of the contract.
    cause(
        "public",
        Reason::ReadOnly,
        "the header holds public data of another program, which a save here would not keep: \
         edit the database in that program",
    ),
    cause(
        "outer-extension",
        Reason::ReadOnly,
        "the header holds fields that this program does not know: edit the database in the \
         program that wrote it",
    ),
    cause(
        "inner-extension",
        Reason::ReadOnly,
        "the inner header holds fields or flags that this program does not know: edit the \
         database in the program that wrote it",
    ),
    cause(
        "xml-extension",
        Reason::ReadOnly,
        "the content holds elements, attributes, text, comments or instructions that this \
         program does not know: edit the database in the program that wrote it",
    ),
    cause(
        "profile",
        Reason::ReadOnly,
        "the file is not compressed with GZip, or its key derivation is not Argon2id with \
         64 MiB, 3 passes and 4 lanes: set these in the program that wrote it",
    ),
    cause(
        "loss",
        Reason::ReadOnly,
        "a trial save changed the content: edit the database in the program that wrote it",
    ),
    cause(
        "recycle-bin",
        Reason::ReadOnly,
        "the settings name a recycle bin that is not there, or that is there twice: repair it in \
         the program that wrote the file",
    ),
    cause(
        "save",
        Reason::ReadOnly,
        "a trial save failed: edit the database in the program that wrote it",
    ),
    cause(
        "saved-size",
        Reason::ReadOnly,
        "a trial save gave a file larger than 64 MiB, or 256 MiB when unpacked: move large \
         attachments out of the database in the program that wrote it",
    ),
    cause(
        "saved-file",
        Reason::ReadOnly,
        "a trial save gave a file that does not open or is not in the profile: edit the database \
         in the program that wrote it",
    ),
    cause(
        "reused-randomness",
        Reason::ReadOnly,
        "a trial save reused a salt, a seed or a key: nothing was written, report this to the \
         developers",
    ),
];

/// The cause with this code.
pub fn cause_of(code: &str) -> Option<&'static Cause> {
    CAUSES.iter().find(|cause| cause.code == code)
}

pub(super) fn refusal(code: &'static str) -> Refusal {
    match cause_of(code) {
        Some(cause) => Refusal::new(cause.reason, cause.detail),
        None => Refusal::new(
            Reason::Failed,
            "the codec named a cause that it does not know",
        ),
    }
}

/// Which of the four causes of the contract a code belongs to.
pub(super) fn read_only(code: &str) -> ReadOnly {
    match code {
        "public" => ReadOnly::PublicData,
        "outer-extension" | "inner-extension" | "xml-extension" => ReadOnly::UnknownContent,
        "profile" => ReadOnly::Profile,
        _ => ReadOnly::Loss,
    }
}
