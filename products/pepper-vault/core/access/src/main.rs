//! The command of the agent. It prints one object and nothing else.
use pepper_vault_access::wire::{self, Code, LIMIT, Method};
use pepper_vault_access::{client, mcp};
use std::io::{Read, Write, stdin, stdout};
use std::process::ExitCode;

const USAGE: &str = "usage: pepper-vault capabilities|request|status|cancel --json < input.json
       pepper-vault mcp
       pepper-vault relay";

fn main() -> ExitCode {
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    let arguments: Vec<_> = arguments.iter().filter_map(|one| one.to_str()).collect();
    let answer = match arguments[..] {
        ["mcp"] => {
            return match mcp::serve(stdin().lock(), stdout().lock(), client::call) {
                Ok(()) => ExitCode::SUCCESS,
                Err(_) => ExitCode::from(Code::Unavailable.exit()),
            };
        }
        // The application of the owner starts this on a server.
        #[cfg(unix)]
        ["relay"] => {
            return match pepper_vault_access::relay::serve(stdin(), stdout()) {
                Ok(()) => ExitCode::SUCCESS,
                Err(_) => {
                    eprintln!("pepper-vault: the socket for the agents cannot be opened");
                    ExitCode::from(Code::Unavailable.exit())
                }
            };
        }
        [name, "--json"] if Method::parse(name).is_some() => {
            let mut input = Vec::new();
            let read = stdin().take(LIMIT as u64 + 1).read_to_end(&mut input);
            let method = Method::parse(name).filter(|_| read.is_ok());
            method
                .ok_or(Code::Invalid)
                .and_then(|method| client::call(method, &input))
        }
        _ => {
            eprintln!("{USAGE}");
            Err(Code::Invalid)
        }
    };
    if writeln!(stdout(), "{}", wire::encode(&answer)).is_err() {
        return ExitCode::from(Code::Unavailable.exit());
    }
    ExitCode::from(answer.err().map_or(0, Code::exit))
}
