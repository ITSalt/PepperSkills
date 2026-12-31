//! What the owner has registered: an address and the action behind it.
use crate::wire::Operation;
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
    /// Only for a delivery of settings.
    Prod,
}

impl Environment {
    pub fn name(self) -> &'static str {
        match self {
            Self::Dev => "dev",
            Self::Stage => "stage",
            Self::Prod => "prod",
        }
    }

    pub(crate) fn parse(name: &str) -> Option<Self> {
        [Self::Dev, Self::Stage, Self::Prod]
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

/// How the key reaches the server.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Authorization {
    /// `Authorization: Bearer KEY`
    Bearer,
    /// The key alone in the header of this name.
    Header(String),
    /// The key is the password of this user.
    Basic(String),
}

/// One GET to a pinned address. Whoever registers it asks the executor whether it is
/// fit: the rules for the parts are there.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiCall {
    pub url: String,
    pub authorization: Authorization,
    /// The statuses that count as success. None named: every 2xx.
    pub accepted: Vec<u16>,
    /// The name may lead to an address that is private, local or reserved.
    pub private: bool,
    /// The name of the field with the key.
    pub field: String,
}

/// All settings of the entry go to one target and replace its file as a whole. Which
/// fields are settings, `Values` says.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Deployment {
    /// The name of the target, as the executor knows it.
    pub target: String,
}

/// What is done after a yes. In the registry each kind looks as it did before there was
/// another one, so profiles of an earlier version open.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Action {
    Run {
        fields: Vec<Field>,
        program: Program,
    },
    Call {
        call: ApiCall,
    },
    Deploy {
        deploy: Deployment,
    },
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
    #[serde(flatten)]
    pub action: Action,
    pub rule: Rule,
}

impl Profile {
    /// The only operation that a request for this profile can name.
    pub fn operation(&self) -> Operation {
        match self.action {
            Action::Run { .. } => Operation::Run,
            Action::Call { .. } => Operation::Call,
            Action::Deploy { .. } => Operation::Deploy,
        }
    }

    /// The names of the fields whose values the action gets, in its order. None for a
    /// delivery: it gets what the entry has at that time.
    pub fn fields(&self) -> Vec<String> {
        match &self.action {
            Action::Run { fields, .. } => fields.iter().map(|field| field.name.clone()).collect(),
            Action::Call { call } => vec![call.field.clone()],
            Action::Deploy { .. } => Vec::new(),
        }
    }

    pub(crate) fn check(&self) -> Result<(), &'static str> {
        if !alias(&self.address.project) || !alias(&self.address.name) {
            return Err("the address is not valid");
        }
        let deploys = self.operation() == Operation::Deploy;
        if self.base.is_empty() || (self.fields().is_empty() && !deploys) {
            return Err("the database or the fields are missing");
        }
        let environment = self.address.environment;
        let (fields, program) = match &self.action {
            Action::Run { .. } if environment == Environment::Prod => {
                return Err("a program is for dev and stage only");
            }
            Action::Run { fields, program } => (fields, program),
            Action::Call { .. } if environment != Environment::Stage => {
                return Err("a call of an API is for stage only");
            }
            Action::Call { .. } => return Ok(()),
            Action::Deploy { .. } if environment == Environment::Dev => {
                return Err("a delivery of settings is for stage and prod only");
            }
            Action::Deploy { deploy } if deploy.target.is_empty() => {
                return Err("the target is missing");
            }
            Action::Deploy { .. } => return Ok(()),
        };
        let path = &program.path;
        if !path.is_absolute() {
            return Err("the path of the program is not absolute");
        }
        // It is stored as text, and the system ends a text at a zero.
        if path.to_str().is_none_or(|path| path.contains('\0'))
            || program.arguments.iter().any(|text| text.contains('\0'))
        {
            return Err("the program cannot be started like this");
        }
        for (index, field) in fields.iter().enumerate() {
            if let Delivery::Variable(name) = &field.to
                && !variable(name)
            {
                return Err("the name of a variable is not allowed");
            }
            if fields[..index].iter().any(|other| other.to == field.to) {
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
