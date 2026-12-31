//! The receiver of settings on the server of the owner. See README.ru.md.
#[cfg(target_os = "linux")]
fn main() -> std::process::ExitCode {
    linux::main()
}

#[cfg(not(target_os = "linux"))]
fn main() -> std::process::ExitCode {
    eprintln!("the receiver runs on Linux only");
    std::process::ExitCode::FAILURE
}

#[cfg(target_os = "linux")]
mod linux {
    use pepper_vault_receiver::{Error, install, transport};
    use std::process::ExitCode;

    const USAGE: &str = "usage, as root:
  pepper-vault-receiver add NAME --user SERVICE --file /PATH/app.env --key \"ssh-ed25519 ...\"
  pepper-vault-receiver list
  pepper-vault-receiver accept NAME    take the file as it is after a change by hand
  pepper-vault-receiver restore NAME   bring the previous version back
  pepper-vault-receiver remove NAME    take everything away except the file";

    fn wanted<'a>(name: &'a str, rest: &[&'a str]) -> Option<install::Wanted<'a>> {
        let [mut user, mut file, mut key] = [None; 3];
        let (pairs, []) = rest.as_chunks::<2>() else {
            return None;
        };
        for [option, value] in pairs {
            let place = match *option {
                "--user" => &mut user,
                "--file" => &mut file,
                "--key" => &mut key,
                _ => return None,
            };
            if place.replace(value).is_some() {
                return None;
            }
        }
        Some(install::Wanted {
            name,
            user: user?,
            file: file?,
            key: key?,
        })
    }

    fn run(words: &[&str]) -> Result<bool, String> {
        let done = |()| true;
        match *words {
            ["add", name, ref rest @ ..] => {
                let wanted = wanted(name, rest).ok_or(USAGE)?;
                install::add(&wanted).map(done)
            }
            ["list"] => install::list().map(done),
            ["remove", name] => install::remove(name).map(done),
            ["accept" | "restore", name] => install::owner(name, words[0]),
            // Not for people: started by `install`, sudo and systemd.
            ["service", name, verb] => install::inside(name, verb).map(done),
            ["worker", name, operation] => transport::worker(name, operation)
                .map(done)
                .map_err(|error| format!("{error:?}")),
            ["maintain", name] => transport::maintain(name)
                .map(done)
                .map_err(|error| format!("{name} could not be cleaned up: {error:?}")),
            _ => Err(USAGE.into()),
        }
    }

    pub fn main() -> ExitCode {
        let words: Vec<String> = std::env::args().skip(1).collect();
        let words: Vec<&str> = words.iter().map(String::as_str).collect();
        if let ["-c", forced] = words[..] {
            // Over SSH. The sender tells the reasons apart by this number.
            return match transport::front(forced) {
                Error::NotFound => ExitCode::from(3),
                _ => ExitCode::from(1),
            };
        }
        match run(&words) {
            Ok(true) => ExitCode::SUCCESS,
            Ok(false) => ExitCode::FAILURE,
            Err(reason) => {
                eprintln!("{reason}");
                ExitCode::FAILURE
            }
        }
    }
}
