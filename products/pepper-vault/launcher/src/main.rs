//! Install the environment of the agent, open a session in it, remove it. See README.md.
mod agent;
mod install;
mod session;
mod wire;

use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = "usage:
  pepper-vault-launcher install --client PEPPER_VAULT   make the account of the agent
  pepper-vault-launcher install-claude                  install Claude Code in it again
  pepper-vault-launcher session [PROJECT] [-- COMMAND]  start Claude Code or COMMAND in it
  pepper-vault-launcher remove [--with-work]            remove the account and its files";

type Result<T> = std::result::Result<T, String>;

/// Say what was being done when the system refused.
trait During<T> {
    fn during(self, what: &str) -> Result<T>;
}

impl<T, E: std::fmt::Display> During<T> for std::result::Result<T, E> {
    fn during(self, what: &str) -> Result<T> {
        self.map_err(|error| format!("{what}: {error}"))
    }
}

fn run(words: &[String]) -> Result<u8> {
    let texts: Vec<&str> = words.iter().map(String::as_str).collect();
    match texts[..] {
        ["install", "--client", client] => install::install(client),
        ["install-claude"] => install::claude(),
        ["remove"] => install::remove(false),
        ["remove", "--with-work"] => install::remove(true),
        ["session", ref rest @ ..] => {
            let (before, command) = match rest.iter().position(|word| *word == "--") {
                Some(place) => (&rest[..place], &rest[place + 1..]),
                None => (rest, &["claude"][..]),
            };
            let project = match before {
                [] => None,
                [path] => Some(PathBuf::from(path)),
                _ => return Err(USAGE.into()),
            };
            if command.is_empty() {
                return Err(USAGE.into());
            }
            session::open(project.as_deref(), command)
        }
        // Not for people: with the rights of root, and as the job of launchd.
        ["as-root", "install", client] => install::install_as_root(client),
        ["as-root", "remove"] => install::remove_as_root(),
        ["inside"] => agent::run(),
        _ => Err(USAGE.into()),
    }
}

fn main() -> ExitCode {
    let words: Vec<String> = std::env::args().skip(1).collect();
    match run(&words) {
        Ok(code) => code.into(),
        Err(reason) => {
            eprintln!("{reason}");
            ExitCode::from(125)
        }
    }
}
