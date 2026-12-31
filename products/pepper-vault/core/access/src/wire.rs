//! What an agent can say and what it gets back. The server reads every request
//! with these functions, whatever the client has checked already.
use crate::profile::{Address, Environment, alias};
use serde::Deserialize;
use serde_json::{Value, json};

/// The largest input of one call, in bytes.
pub const LIMIT: usize = 16 * 1024;

/// Why a call was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Code {
    Invalid,
    Unsupported,
    Forbidden,
    NotFound,
    Locked,
    Busy,
    Unavailable,
    Conflict,
    Stale,
}

impl Code {
    const ALL: [Self; 9] = [
        Self::Invalid,
        Self::Unsupported,
        Self::Forbidden,
        Self::NotFound,
        Self::Locked,
        Self::Busy,
        Self::Unavailable,
        Self::Conflict,
        Self::Stale,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Invalid => "INVALID",
            Self::Unsupported => "UNSUPPORTED",
            Self::Forbidden => "FORBIDDEN",
            Self::NotFound => "NOT_FOUND",
            Self::Locked => "LOCKED",
            Self::Busy => "BUSY",
            Self::Unavailable => "UNAVAILABLE",
            Self::Conflict => "CONFLICT",
            Self::Stale => "STALE",
        }
    }

    pub fn exit(self) -> u8 {
        match self {
            Self::Invalid | Self::Unsupported => 2,
            Self::Forbidden | Self::NotFound => 3,
            Self::Locked | Self::Busy | Self::Unavailable => 4,
            Self::Conflict | Self::Stale => 5,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    Capabilities,
    Request,
    Status,
    Cancel,
}

impl Method {
    pub const ALL: [Self; 4] = [
        Self::Capabilities,
        Self::Request,
        Self::Status,
        Self::Cancel,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Capabilities => "capabilities",
            Self::Request => "request",
            Self::Status => "status",
            Self::Cancel => "cancel",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|method| method.name() == name)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Pending,
    Approved,
    Executing,
    Succeeded,
    Failed,
    Denied,
    Expired,
    Revoked,
    Unknown,
}

impl State {
    const ALL: [Self; 9] = [
        Self::Pending,
        Self::Approved,
        Self::Executing,
        Self::Succeeded,
        Self::Failed,
        Self::Denied,
        Self::Expired,
        Self::Revoked,
        Self::Unknown,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Approved => "approved",
            Self::Executing => "executing",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Denied => "denied",
            Self::Expired => "expired",
            Self::Revoked => "revoked",
            Self::Unknown => "unknown",
        }
    }

    pub(crate) fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|state| state.name() == name)
    }
}

/// What a request asks for. The profile has to be of this kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    Run,
    Call,
}

impl Operation {
    pub const ALL: [Self; 2] = [Self::Run, Self::Call];

    pub fn name(self) -> &'static str {
        match self {
            Self::Run => "run.profile",
            Self::Call => "api.call",
        }
    }

    #[cfg_attr(not(feature = "controller"), allow(dead_code))]
    pub(crate) fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|one| one.name() == name)
    }
}

/// A request for the action of a profile.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub id: String,
    pub task: String,
    pub attempt: String,
    pub operation: Operation,
    pub address: Address,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Call {
    Capabilities,
    Request(Request),
    Status(String),
    Cancel(String),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Nothing {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Lookup {
    version: String,
    request_id: String,
}

// Texts only: serde takes more than one spelling for an enum.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Full {
    version: String,
    task_id: String,
    attempt_id: String,
    request_id: String,
    project: String,
    environment: String,
    operation: String,
    profile: String,
}

/// Read a whole call as it comes over a socket: the name of the method, a line
/// feed and the input.
#[cfg_attr(windows, allow(dead_code))]
pub(crate) fn call(bytes: &[u8]) -> Result<Call, Code> {
    let end = bytes.iter().position(|byte| *byte == b'\n');
    let (name, input) = bytes.split_at(end.ok_or(Code::Invalid)?);
    let method = std::str::from_utf8(name).ok().and_then(Method::parse);
    parse(method.ok_or(Code::Invalid)?, &input[1..])
}

/// Read the input of one call. Repeated and unknown names, other types and
/// anything nested are refused.
pub fn parse(method: Method, input: &[u8]) -> Result<Call, Code> {
    match method {
        Method::Capabilities => object::<Nothing>(input).map(|_| Call::Capabilities),
        Method::Request => request(object(input)?).map(Call::Request),
        Method::Status => lookup(object(input)?).map(Call::Status),
        Method::Cancel => lookup(object(input)?).map(Call::Cancel),
    }
}

fn object<'a, T: Deserialize<'a>>(input: &'a [u8]) -> Result<T, Code> {
    // serde would also take a list with the values in their order.
    let first = input.iter().find(|byte| !byte.is_ascii_whitespace());
    if input.len() > LIMIT || first != Some(&b'{') {
        return Err(Code::Invalid);
    }
    serde_json::from_slice(input).map_err(|_| Code::Invalid)
}

fn valid(condition: bool) -> Result<(), Code> {
    condition.then_some(()).ok_or(Code::Invalid)
}

fn lookup(raw: Lookup) -> Result<String, Code> {
    valid(raw.version == "1" && uuid(&raw.request_id))?;
    Ok(raw.request_id)
}

fn request(raw: Full) -> Result<Request, Code> {
    valid(raw.version == "1" && uuid(&raw.request_id) && uuid(&raw.attempt_id))?;
    valid(task(&raw.task_id) && alias(&raw.project) && alias(&raw.profile))?;
    let (operation, environment) = match (raw.operation.as_str(), raw.environment.as_str()) {
        ("run.profile", name) => (
            Operation::Run,
            Environment::parse(name).ok_or(Code::Invalid)?,
        ),
        ("api.call", "stage") => (Operation::Call, Environment::Stage),
        ("deploy.env", "stage" | "prod") => return Err(Code::Unsupported),
        _ => return Err(Code::Invalid),
    };
    Ok(Request {
        id: raw.request_id,
        task: raw.task_id,
        attempt: raw.attempt_id,
        operation,
        address: Address {
            project: raw.project,
            environment,
            name: raw.profile,
        },
    })
}

/// Version 4, in lowercase.
fn uuid(text: &str) -> bool {
    text.len() == 36
        && text.bytes().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => byte == b'-',
            14 => byte == b'4',
            19 => matches!(byte, b'8' | b'9' | b'a' | b'b'),
            _ => matches!(byte, b'0'..=b'9' | b'a'..=b'f'),
        })
}

fn task(text: &str) -> bool {
    text.len() <= 96
        && text.starts_with(|first: char| first.is_ascii_alphanumeric())
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    Capabilities { enabled: bool },
    Status { request: String, state: State },
}

pub fn encode(answer: &Result<Answer, Code>) -> Value {
    match answer {
        Ok(Answer::Capabilities { enabled: true }) => {
            let operations = Operation::ALL.map(Operation::name);
            json!({"version": "1", "operations": operations, "mode": "bound"})
        }
        Ok(Answer::Capabilities { enabled: false }) => {
            json!({"version": "1", "operations": [], "mode": "disabled"})
        }
        Ok(Answer::Status { request, state }) => {
            json!({"version": "1", "request_id": request, "state": state.name()})
        }
        Err(code) => json!({"version": "1", "error": code.name()}),
    }
}

/// Read an answer. Anything else than an answer is `Unavailable`.
#[cfg_attr(windows, allow(dead_code))]
pub(crate) fn decode(bytes: &[u8]) -> Result<Answer, Code> {
    let value: Value = serde_json::from_slice(bytes).map_err(|_| Code::Unavailable)?;
    let text = |name: &str| value.get(name).and_then(Value::as_str);
    if let Some(error) = text("error") {
        let known = Code::ALL.into_iter().find(|code| code.name() == error);
        return Err(known.unwrap_or(Code::Unavailable));
    }
    if let Some(mode) = text("mode") {
        return Ok(Answer::Capabilities {
            enabled: mode == "bound",
        });
    }
    match (text("request_id"), text("state").and_then(State::parse)) {
        (Some(request), Some(state)) => Ok(Answer::Status {
            request: request.into(),
            state,
        }),
        _ => Err(Code::Unavailable),
    }
}
