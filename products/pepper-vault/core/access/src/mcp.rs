//! The same four calls as tools of the Model Context Protocol, over stdio.
use crate::wire::{self, Answer, Code, Method, Operation};
use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::{Value, json};
use std::io::{self, BufRead, Read, Write};

/// The revisions with structured results, the preferred one first.
const REVISIONS: [&str; 2] = ["2025-11-25", "2025-06-18"];
/// The largest message, in bytes. The input of a tool has its own limit.
const MESSAGE: u64 = 4 * wire::LIMIT as u64;

#[derive(Deserialize)]
struct Message<'a> {
    jsonrpc: &'a str,
    #[serde(borrow)]
    id: Option<&'a RawValue>,
    method: Option<String>,
    #[serde(borrow)]
    params: Option<&'a RawValue>,
}

#[derive(Deserialize)]
struct Initialize {
    #[serde(rename = "protocolVersion")]
    revision: String,
}

#[derive(Deserialize)]
struct ToolCall<'a> {
    name: String,
    /// Kept as it was written, so that repeated names are still seen.
    #[serde(borrow)]
    arguments: Option<&'a RawValue>,
}

/// Serve until the input ends. `call` makes one call.
pub fn serve(
    mut input: impl BufRead,
    mut output: impl Write,
    call: impl Fn(Method, &[u8]) -> Result<Answer, Code>,
) -> io::Result<()> {
    loop {
        let mut line = Vec::new();
        (&mut input).take(MESSAGE).read_until(b'\n', &mut line)?;
        if line.is_empty() {
            return Ok(());
        }
        let whole = line.ends_with(b"\n") || (line.len() as u64) < MESSAGE;
        let reply = if whole {
            answer(&line, &call)
        } else {
            input.skip_until(b'\n')?;
            Some(failure(None, -32600, "the message is too long"))
        };
        if let Some(reply) = reply {
            writeln!(output, "{reply}")?;
            output.flush()?;
        }
    }
}

fn failure(id: Option<&RawValue>, code: i32, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

/// `None` for a notification.
fn answer(line: &[u8], call: impl Fn(Method, &[u8]) -> Result<Answer, Code>) -> Option<Value> {
    if line.trim_ascii().is_empty() {
        return None;
    }
    let message = match serde_json::from_slice::<Message>(line) {
        Ok(message) if message.jsonrpc == "2.0" => message,
        Ok(message) => return Some(failure(message.id, -32600, "not JSON-RPC 2.0")),
        Err(error) if error.is_data() => return Some(failure(None, -32600, "not a message")),
        Err(_) => return Some(failure(None, -32700, "not JSON")),
    };
    let id = message.id?;
    let params = message.params.map_or("{}", RawValue::get);
    let result = match message.method?.as_str() {
        "initialize" => serde_json::from_str(params).ok().map(initialize),
        "ping" => Some(json!({})),
        "tools/list" => Some(json!({"tools": Method::ALL.map(tool)})),
        "tools/call" => serde_json::from_str(params)
            .ok()
            .and_then(|request| run(&request, call)),
        _ => return Some(failure(Some(id), -32601, "no such method")),
    };
    Some(match result {
        Some(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
        None => failure(Some(id), -32602, "the parameters are not valid"),
    })
}

fn initialize(asked: Initialize) -> Value {
    let known = REVISIONS.contains(&asked.revision.as_str());
    json!({
        "protocolVersion": if known { &asked.revision } else { REVISIONS[0] },
        "capabilities": {"tools": {}},
        "serverInfo": {"name": "pepper-vault", "version": env!("CARGO_PKG_VERSION")},
    })
}

fn run(request: &ToolCall, call: impl Fn(Method, &[u8]) -> Result<Answer, Code>) -> Option<Value> {
    let method = Method::parse(request.name.strip_prefix("vault_")?)?;
    let arguments = request.arguments.map_or("{}", RawValue::get);
    let answer = call(method, arguments.as_bytes());
    let content = wire::encode(&answer);
    Some(json!({
        "content": [{"type": "text", "text": content.to_string()}],
        "structuredContent": content,
        "isError": answer.is_err(),
    }))
}

/// The schemas are simpler than the rules, since some clients refuse a schema
/// with alternatives at the top. `wire::parse` decides.
fn tool(method: Method) -> Value {
    let uuid = json!({
        "type": "string",
        "pattern": "^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$",
    });
    let alias = json!({"type": "string", "pattern": "^[a-z][a-z0-9-]{0,47}$"});
    let version = json!({"type": "string", "const": "1"});
    let lookup = json!({"version": version, "request_id": uuid});
    let (description, properties) = match method {
        Method::Capabilities => ("What Pepper Vault can do for this session.", json!({})),
        Method::Request => (
            "Ask the owner for the action vault://project/environment/profile. run.profile runs a \
             program, for dev and stage, api.call sends one GET with a key, for stage only, and \
             deploy.env replaces the settings of a service on a server, for stage and prod: each \
             action takes one of them. The owner decides in a window of the application, so the first answer \
             is usually pending: ask vault_status until the state is final. Values of secrets \
             and what a server answers are never returned. Make a new UUIDv4 for request_id, and \
             repeat a call with the same one.",
            json!({
                "version": version,
                "task_id": {"type": "string", "pattern": "^[A-Za-z0-9][A-Za-z0-9._-]{0,95}$"},
                "attempt_id": uuid,
                "request_id": uuid,
                "project": alias,
                "environment": {"type": "string", "enum": ["dev", "stage", "prod"]},
                "operation": {"type": "string", "enum": Operation::ALL.map(Operation::name)},
                "profile": alias,
            }),
        ),
        Method::Status => (
            "The state of a request of this session. unknown means that nobody can tell what has \
             happened: do not ask for the action again, tell the owner.",
            lookup,
        ),
        Method::Cancel => (
            "Cancel a request of this session. An action that has begun is not stopped.",
            lookup,
        ),
    };
    let required: Vec<_> = properties.as_object().into_iter().flatten().collect();
    let required: Vec<_> = required.into_iter().map(|(name, _)| name).collect();
    json!({
        "name": format!("vault_{}", method.name()),
        "description": description,
        "inputSchema": {
            "type": "object",
            "properties": properties,
            "required": required,
            "additionalProperties": false,
        },
    })
}
