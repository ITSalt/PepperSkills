//! What the owner has registered: an address and the action behind it.
use pepper_vault_codec::Uuid;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Environment {
    Dev,
    Stage,
}

impl Environment {
    pub fn name(self) -> &'static str {
        match self {
            Self::Dev => "dev",
            Self::Stage => "stage",
        }
    }

    pub(crate) fn parse(name: &str) -> Option<Self> {
        [Self::Dev, Self::Stage]
            .into_iter()
            .find(|environment| environment.name() == name)
    }
}

/// `vault://project/environment/name`. It holds no secret and proves nothing.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Address {
    pub project: String,
    pub environment: Environment,
    pub name: String,
}

/// 1 to 48 lowercase letters, digits and dashes, a letter first.
pub(crate) fn alias(text: &str) -> bool {
    text.len() <= 48
        && text.starts_with(|first: char| first.is_ascii_lowercase())
        && text
            .bytes()
            .all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'-'))
}

impl fmt::Display for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let environment = self.environment.name();
        write!(f, "vault://{}/{environment}/{}", self.project, self.name)
    }
}

impl FromStr for Address {
    type Err = &'static str;

    /// Only the exact spelling: nothing is decoded or normalized.
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let parts: Vec<_> = text
            .strip_prefix("vault://")
            .ok_or("not an address")?
            .split('/')
            .collect();
        match parts[..] {
            [project, environment, name] if alias(project) && alias(name) => Ok(Self {
                project: project.into(),
                environment: Environment::parse(environment).ok_or("unknown environment")?,
                name: name.into(),
            }),
            _ => Err("not an address"),
        }
    }
}

/// SHA-256 of the program file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Fingerprint(pub [u8; 32]);

impl From<Fingerprint> for String {
    fn from(fingerprint: Fingerprint) -> Self {
        hex(&fingerprint.0)
    }
}

impl TryFrom<String> for Fingerprint {
    type Error = &'static str;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        unhex(&text).map(Self).ok_or("not a fingerprint")
    }
}

/// The program and all of its arguments. The system shows arguments to every
/// account, so the owner must not put a secret there.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Program {
    pub path: PathBuf,
    pub fingerprint: Fingerprint,
    pub arguments: Vec<String>,
}

/// How a value reaches the program.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Delivery {
    Variable(String),
    Stdin,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Field {
    pub name: String,
    pub to: Delivery,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Rule {
    /// The owner decides about every request.
    Ask,
    Deny,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    pub address: Address,
    /// The name of the database, as `Values` knows it.
    pub base: String,
    #[serde(with = "entry")]
    pub entry: Uuid,
    pub fields: Vec<Field>,
    pub program: Program,
    pub rule: Rule,
}

impl Profile {
    pub(crate) fn check(&self) -> Result<(), &'static str> {
        if !alias(&self.address.project) || !alias(&self.address.name) {
            return Err("the address is not valid");
        }
        if self.base.is_empty() || self.fields.is_empty() {
            return Err("the database or the fields are missing");
        }
        let path = &self.program.path;
        if !path.is_absolute() {
            return Err("the path of the program is not absolute");
        }
        // It is stored as text, and the system ends a text at a zero.
        if path.to_str().is_none_or(|path| path.contains('\0'))
            || self
                .program
                .arguments
                .iter()
                .any(|text| text.contains('\0'))
        {
            return Err("the program cannot be started like this");
        }
        for (index, field) in self.fields.iter().enumerate() {
            if let Delivery::Variable(name) = &field.to
                && !variable(name)
            {
                return Err("the name of a variable is not allowed");
            }
            if self.fields[..index]
                .iter()
                .any(|other| other.to == field.to)
            {
                return Err("two fields go to one place");
            }
        }
        Ok(())
    }
}

/// `[A-Z_][A-Z0-9_]*`, and none that tells the system what to load.
fn variable(name: &str) -> bool {
    name.starts_with(|first: char| first.is_ascii_uppercase() || first == '_')
        && name
            .bytes()
            .all(|byte| matches!(byte, b'A'..=b'Z' | b'0'..=b'9' | b'_'))
        && !name.starts_with("LD_")
        && !name.starts_with("DYLD_")
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn unhex<const N: usize>(text: &str) -> Option<[u8; N]> {
    if text.len() != 2 * N || !text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let mut bytes = [0; N];
    for (index, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[2 * index..2 * index + 2], 16).ok()?;
    }
    Some(bytes)
}

mod entry {
    use super::{Uuid, hex, unhex};
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    pub fn serialize<S: Serializer>(entry: &Uuid, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&hex(&entry.0))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Uuid, D::Error> {
        unhex(&String::deserialize(deserializer)?)
            .map(Uuid)
            .ok_or_else(|| D::Error::custom("not an identity"))
    }
}
