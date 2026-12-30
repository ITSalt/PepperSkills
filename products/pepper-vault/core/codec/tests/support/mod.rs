//! Shared by the tests of the feature `kdbx`.
#![allow(dead_code)]
pub mod count;
pub mod seal;
use pepper_vault_codec::kdbx::{CAUSES, Kdbx, Snapshot};
use pepper_vault_codec::{Codec, Key, Refusal, Secret};

/// One file of the corpus with the answer of the Python guard of the
/// storage prototype. See judge/judge.py.
pub struct Case {
    pub name: &'static str,
    pub passphrase: &'static str,
    pub key_file: bool,
    /// `writable`, `read-only CODE` or `refused CODE`.
    pub verdict: &'static str,
    /// A digest of the whole content as the prototype read it, or empty.
    pub content: &'static str,
    pub file: &'static [u8],
}

include!("../corpus/index.rs");

pub const KEY_FILE: &[u8] = include_bytes!("../corpus/marker.keyx");

pub fn case(name: &str) -> &'static Case {
    CASES.iter().find(|case| case.name == name).expect(name)
}

pub fn key(passphrase: &[u8], key_file: Option<&[u8]>) -> Key {
    Key {
        passphrase: Secret::from(passphrase.to_vec()),
        key_file: key_file.map(|file| Secret::from(file.to_vec())),
    }
}

impl Case {
    pub fn key(&self) -> Key {
        key(
            self.passphrase.as_bytes(),
            self.key_file.then_some(KEY_FILE),
        )
    }

    pub fn open(&self) -> Result<Snapshot, Refusal> {
        Kdbx.open(self.file, &self.key())
    }
}

/// The code of a refusal: its text is one line of the table of causes.
pub fn code(refusal: &Refusal) -> &'static str {
    let cause = CAUSES.iter().find(|cause| cause.detail == refusal.detail);
    let cause = cause.unwrap_or_else(|| panic!("no cause says: {}", refusal.detail));
    assert_eq!(cause.reason, refusal.reason, "{}", cause.code);
    cause.code
}

/// The answer of the codec in the words of the corpus.
pub fn verdict(opened: &Result<Snapshot, Refusal>) -> String {
    match opened {
        Err(refusal) => format!("refused {}", code(refusal)),
        Ok(snapshot) => match snapshot.cause() {
            Some(cause) => format!("read-only {}", cause.code),
            None => "writable".into(),
        },
    }
}
