//! The input against the published examples and rules.
use pepper_vault_access::wire::{Answer, Call, Code, Method, encode, parse};
use pepper_vault_access::{Address, Operation, State};
use serde_json::{Value, json};

fn example(name: &str) -> Value {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../../docs/pepper-vault/examples/"
    );
    let text = std::fs::read_to_string(format!("{path}{name}")).unwrap();
    serde_json::from_str(&text).unwrap()
}

fn ask(input: &Value) -> Result<Call, Code> {
    parse(Method::Request, input.to_string().as_bytes())
}

#[test]
fn the_published_examples_are_understood() {
    let request = example("request.json");
    let Ok(Call::Request(read)) = ask(&request) else {
        panic!()
    };
    assert_eq!(read.address.to_string(), "vault://demo/stage/smoke");
    assert_eq!(read.operation, Operation::Run);
    let mut other = request.clone();
    other["operation"] = "api.call".into();
    let Ok(Call::Request(call)) = ask(&other) else {
        panic!()
    };
    assert_eq!(
        (call.operation, call.address),
        (Operation::Call, read.address.clone())
    );
    for environment in ["stage", "prod"] {
        other["operation"] = "deploy.env".into();
        other["environment"] = environment.into();
        let Ok(Call::Request(delivery)) = ask(&other) else {
            panic!()
        };
        assert_eq!(delivery.operation, Operation::Deploy);
        let address = format!("vault://demo/{environment}/smoke");
        assert_eq!(delivery.address.to_string(), address);
    }
    let state = State::Pending;
    let answer = encode(&Ok(Answer::Status {
        request: read.id,
        state,
    }));
    assert_eq!(answer, example("status.json"));
}

#[test]
fn every_other_input_is_refused() {
    let request = example("request.json");
    for name in request.as_object().unwrap().keys() {
        let mut less = request.clone();
        less.as_object_mut().unwrap().remove(name);
        assert_eq!(ask(&less), Err(Code::Invalid), "without {name}");
    }
    let id = request["request_id"].as_str().unwrap();
    for (name, value) in [
        ("version", json!(1)),
        ("version", json!("2")),
        ("task_id", json!("")),
        ("task_id", json!("-a")),
        ("task_id", json!("a".repeat(97))),
        ("attempt_id", json!("test")),
        ("request_id", json!(id.to_uppercase())),
        ("request_id", json!(id.replacen("-4", "-1", 1))),
        ("request_id", json!(format!("{id}\n"))),
        ("project", json!("demo\n")),
        ("project", json!("a".repeat(49))),
        ("profile", json!("../other")),
        ("profile", json!("Smoke")),
        ("profile", json!({"smoke": null})),
        ("environment", json!("prod")),
        ("environment", json!({"stage": null})),
        ("operation", json!("read.secret")),
        ("url", json!("x")),
    ] {
        let mut other = request.clone();
        other[name] = value;
        assert_eq!(ask(&other), Err(Code::Invalid), "{other}");
    }
    for (operation, environment) in [
        ("deploy.env", "dev"),
        ("deploy.env", "production"),
        ("api.call", "dev"),
        ("api.call", "prod"),
        ("run.profile", "prod"),
    ] {
        let mut other = request.clone();
        other["operation"] = operation.into();
        other["environment"] = environment.into();
        assert_eq!(ask(&other), Err(Code::Invalid), "{other}");
    }
    // serde would read a list as the values in their order.
    let list = json!(["1", id]);
    let list = parse(Method::Status, list.to_string().as_bytes());
    assert_eq!(list, Err(Code::Invalid));
    for text in ["", "null", "{} {}", "{\"a\":{}}", "{\"\u{0}\":1}"] {
        let read = parse(Method::Capabilities, text.as_bytes());
        assert_eq!(read, Err(Code::Invalid), "{text}");
    }
}

#[test]
fn an_address_has_one_spelling() {
    let good = "vault://demo/stage/smoke";
    assert_eq!(good.parse::<Address>().unwrap().to_string(), good);
    for bad in [
        "vault://demo/stage",
        "vault://demo/stage/smoke/",
        "vault://demo:1/stage/smoke",
        "vault://me@demo/stage/smoke",
        "vault://demo/stage/smoke?x",
        "vault://demo/stage/smoke#x",
        "vault://demo/stage/%73moke",
        "vault://demo/stage/../smoke",
        "vault://demo/production/smoke",
        "VAULT://demo/stage/smoke",
    ] {
        assert!(bad.parse::<Address>().is_err(), "{bad}");
    }
}

/// Where no boundary has been confirmed, the command says so.
#[cfg(windows)]
#[test]
fn actions_do_not_exist_here() {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let run = |method: &str, input: &str| {
        let mut child = Command::new(env!("CARGO_BIN_EXE_pepper-vault"))
            .args([method, "--json"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(input.as_bytes()).unwrap();
        drop(stdin);
        let output = child.wait_with_output().unwrap();
        let answer: Value = serde_json::from_slice(&output.stdout).unwrap();
        (answer, output.status.code())
    };
    let disabled = json!({"version": "1", "operations": [], "mode": "disabled"});
    assert_eq!(run("capabilities", "{}"), (disabled, Some(0)));
    let request = example("request.json").to_string();
    let refused = json!({"version": "1", "error": "UNSUPPORTED"});
    assert_eq!(run("request", &request), (refused, Some(2)));
}
