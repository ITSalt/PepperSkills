//! What a release says about itself, under one signature: the number, what is
//! new, and the size and the fingerprint of each file.
use ed25519_dalek::{Signature, VerifyingKey};
use pepper_vault_store::Digest;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;

/// The name of this system in a manifest.
pub const SYSTEM: &str = if cfg!(target_os = "macos") {
    "macos-arm64"
} else if cfg!(windows) {
    "windows-x64"
} else {
    "linux-x64"
};
/// No program of ours comes near that.
const LARGEST: u64 = 300 << 20;

/// Three numbers, without anything before or after them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version([u32; 3]);

impl Version {
    pub fn parse(text: &str) -> Option<Self> {
        let mut numbers = text.split('.').map(|part| {
            let plain = part == "0" || !part.starts_with('0');
            let digits = !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
            part.parse().ok().filter(|_| plain && digits)
        });
        let found = [numbers.next()??, numbers.next()??, numbers.next()??];
        numbers.next().is_none().then_some(Self(found))
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [major, minor, patch] = self.0;
        write!(f, "{major}.{minor}.{patch}")
    }
}

impl Serialize for Version {
    fn serialize<S: serde::Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        to.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Version {
    fn deserialize<D: serde::Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        let text = String::deserialize(from)?;
        Self::parse(&text).ok_or(serde::de::Error::custom("not a version"))
    }
}

/// What is new, in both languages.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Notes {
    pub ru: String,
    pub en: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct File {
    pub name: String,
    pub size: u64,
    pub sha256: String,
}

impl File {
    pub fn of(name: &str, content: &[u8]) -> Self {
        Self {
            name: name.into(),
            size: content.len() as u64,
            sha256: Digest::of(content).to_string(),
        }
    }

    pub fn is(&self, content: &[u8]) -> bool {
        *self == Self::of(&self.name, content)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub version: Version,
    pub notes: Notes,
    /// By the name of the system.
    pub files: BTreeMap<String, File>,
}

/// The file `update.json`. The signature is for the text as it stands.
#[derive(Debug, Serialize, Deserialize)]
struct Signed {
    manifest: String,
    signature: String,
}

/// Why a manifest does not count.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rejected {
    Form,
    Signature,
}

impl fmt::Display for Rejected {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Form => "the description of the version is not readable",
            Self::Signature => "the signature does not fit",
        })
    }
}

/// What is signed: a signature for anything else never counts here.
fn sign_text(manifest: &str) -> Vec<u8> {
    [b"pepper-vault update 1\n", manifest.as_bytes()].concat()
}

/// Exactly these bytes in hexadecimal digits.
pub fn bytes<const N: usize>(digits: &str) -> Option<[u8; N]> {
    let mut found = [0; N];
    if digits.len() != 2 * N || !digits.bytes().all(|digit| digit.is_ascii_hexdigit()) {
        return None;
    }
    for (index, byte) in found.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&digits[2 * index..][..2], 16).ok()?;
    }
    Some(found)
}

/// The other half, for the tool that makes a release. Never in the application.
#[cfg(any(test, feature = "signing"))]
pub mod signing {
    use super::{Manifest, Signed, sign_text};
    use ed25519_dalek::{Signer, SigningKey};

    fn digits(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    /// The key that the application is built with.
    pub fn public(secret: &[u8; 32]) -> String {
        digits(SigningKey::from_bytes(secret).verifying_key().as_bytes())
    }

    pub fn sign(manifest: &Manifest, secret: &[u8; 32]) -> serde_json::Result<Vec<u8>> {
        let manifest = serde_json::to_string(manifest)?;
        let signature = SigningKey::from_bytes(secret).sign(&sign_text(&manifest));
        serde_json::to_vec_pretty(&Signed {
            signature: digits(&signature.to_bytes()),
            manifest,
        })
    }
}

impl Manifest {
    /// Read a manifest that has the signature of this key.
    pub fn check(signed: &[u8], key: &[u8; 32]) -> Result<Self, Rejected> {
        let signed: Signed = serde_json::from_slice(signed).map_err(|_| Rejected::Form)?;
        let signature = bytes(&signed.signature).ok_or(Rejected::Form)?;
        let key = VerifyingKey::from_bytes(key).map_err(|_| Rejected::Signature)?;
        let text = sign_text(&signed.manifest);
        key.verify_strict(&text, &Signature::from_bytes(&signature))
            .map_err(|_| Rejected::Signature)?;
        let found: Self = serde_json::from_str(&signed.manifest).map_err(|_| Rejected::Form)?;
        found.proper().then_some(found).ok_or(Rejected::Form)
    }

    /// Each name goes into an address as it is.
    fn proper(&self) -> bool {
        let plain = |name: &str| {
            let good = |byte: u8| byte.is_ascii_alphanumeric() || b".-_".contains(&byte);
            !name.is_empty() && !name.starts_with('.') && name.bytes().all(good)
        };
        let good = |file: &File| plain(&file.name) && (1..=LARGEST).contains(&file.size);
        self.files.values().all(good)
    }

    /// The file for this system.
    pub fn file(&self) -> Option<&File> {
        self.files.get(SYSTEM)
    }
}
