//! Signs a release. No part of the application. See ../../RELEASE.ru.md.
//!
//! `public` prints the key that the application is built with.
//! `sign VERSION FOLDER SYSTEM…` writes `update.json` next to the files of these
//! systems. `NOTES_RU` and `NOTES_EN` say what is new.
//!
//! The secret comes in `PEPPER_VAULT_UPDATE_KEY` as 64 hexadecimal digits, and
//! nothing here prints or writes it.
use pepper_vault_desktop_logic::update::{File, Manifest, Notes, Version, bytes, signing};
use std::collections::BTreeMap;
use std::path::Path;
use std::process::ExitCode;

const SECRET: &str = "PEPPER_VAULT_UPDATE_KEY";
/// The systems and the names of their files in a release.
const FILES: [(&str, &str); 3] = [
    ("macos-arm64", "Pepper-Vault-macos-arm64.zip"),
    ("windows-x64", "Pepper-Vault-windows-x64.exe"),
    // For the tests of this tool.
    ("linux-x64", "Pepper-Vault-linux-x64"),
];

fn secret(value: Option<String>) -> Result<[u8; 32], String> {
    let value = value.unwrap_or_default();
    if value.trim().is_empty() {
        return Err(format!(
            "The secret {SECRET} is missing, so nothing was built or signed. The owner of the \
             repository sets it once: see products/pepper-vault/desktop/RELEASE.ru.md. \
             / Нет секрета {SECRET}, поэтому ничего не собрано и не подписано. Владелец \
             задаёт его один раз: products/pepper-vault/desktop/RELEASE.ru.md"
        ));
    }
    bytes(value.trim()).ok_or(format!("{SECRET} is not made of 64 hexadecimal digits"))
}

fn note(name: &str) -> Result<String, String> {
    let text = std::env::var(name).unwrap_or_default();
    match text.trim() {
        "" => Err(format!("{name} is empty: say what is new")),
        text => Ok(text.to_owned()),
    }
}

/// Neither as it is nor in digits.
fn holds(content: &[u8], secret: &[u8; 32]) -> bool {
    let digits: String = secret.iter().map(|byte| format!("{byte:02x}")).collect();
    let within = |part: &[u8]| content.windows(part.len()).any(|found| found == part);
    within(secret) || within(digits.as_bytes()) || within(digits.to_uppercase().as_bytes())
}

fn sign(
    secret: &[u8; 32],
    version: &str,
    folder: &Path,
    systems: &[String],
    notes: Notes,
) -> Result<Vec<u8>, String> {
    let version = Version::parse(version).ok_or("The version is not like 0.1.2")?;
    let mut files = BTreeMap::new();
    for system in systems {
        let known = FILES.iter().find(|(name, _)| name == system);
        let (_, name) = known.ok_or(format!("unknown system {system}"))?;
        let content = std::fs::read(folder.join(name)).map_err(|e| format!("{name}: {e}"))?;
        if holds(&content, secret) {
            return Err(format!("{name} holds the secret. Do not publish it"));
        }
        files.insert(system.clone(), File::of(name, &content));
    }
    if files.is_empty() {
        return Err("which systems?".into());
    }
    let manifest = Manifest {
        version,
        notes,
        files,
    };
    let signed = signing::sign(&manifest, secret).map_err(|error| error.to_string())?;
    // As the application will read it.
    let public = bytes(&signing::public(secret)).ok_or("no public key")?;
    match Manifest::check(&signed, &public) {
        Ok(read) if read == manifest => Ok(signed),
        Ok(_) => Err("the signed text says something else".into()),
        Err(rejected) => Err(rejected.to_string()),
    }
}

fn run() -> Result<(), String> {
    let arguments: Vec<_> = std::env::args().skip(1).collect();
    let secret = || secret(std::env::var(SECRET).ok());
    match arguments.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["public"] => println!("{}", signing::public(&secret()?)),
        ["sign", version, folder, ..] => {
            let notes = Notes {
                ru: note("NOTES_RU")?,
                en: note("NOTES_EN")?,
            };
            let folder = Path::new(folder);
            let signed = sign(&secret()?, version, folder, &arguments[3..], notes)?;
            let to = folder.join("update.json");
            std::fs::write(to, signed).map_err(|error| error.to_string())?;
        }
        _ => return Err("public | sign VERSION FOLDER SYSTEM…".into()),
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(wrong) => {
            eprintln!("{wrong}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn without_a_proper_secret_it_says_what_to_do() {
        for none in [None, Some(String::new()), Some(" \n".into())] {
            let wrong = secret(none).unwrap_err();
            assert!(wrong.contains(SECRET) && wrong.contains("RELEASE.ru.md"));
        }
        let wrong = secret(Some("1234 and not a key".into())).unwrap_err();
        assert!(!wrong.contains("1234"), "it does not repeat what it got");
        // As `openssl rand -hex 32` gives it, with the end of the line.
        assert_eq!(secret(Some("07".repeat(32) + "\n")), Ok([7; 32]));
    }

    #[test]
    fn a_release_is_signed_only_if_it_is_whole_and_holds_no_secret() {
        let folder = std::env::temp_dir().join(format!("pepper-release-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let notes = || Notes {
            ru: "Новое".into(),
            en: "News".into(),
        };
        let systems = [FILES[0].0.to_owned(), FILES[1].0.to_owned()];
        let own = [0xa7; 32];
        let sign = |version| sign(&own, version, &folder, &systems, notes());
        std::fs::write(folder.join(FILES[0].1), "one").unwrap();
        assert!(sign("0.1.2").unwrap_err().contains(FILES[1].1));
        for leak in [own.to_vec(), "a7".repeat(32).into(), "A7".repeat(32).into()] {
            std::fs::write(folder.join(FILES[1].1), [&b"two "[..], &leak].concat()).unwrap();
            assert!(sign("0.1.2").unwrap_err().contains("holds the secret"));
        }
        std::fs::write(folder.join(FILES[1].1), "two").unwrap();
        assert!(sign("v0.1.2").is_err());
        let signed = sign("0.1.2").unwrap();
        assert!(!holds(&signed, &own));
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
