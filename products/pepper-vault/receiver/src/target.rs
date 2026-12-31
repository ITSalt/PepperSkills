//! What both sides know about a target. The receiver prints it as one line,
//! and the owner gives this line to the sender. Nothing in it is secret.
use crate::frame::valid_alias;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Target {
    pub target_id: String,
    /// The account for deliveries. The key of the sender logs in to it.
    pub account: String,
    /// The account of the service. It owns the file.
    pub service: String,
    pub path: String,
    /// The type and the key, without a comment.
    pub host_key: String,
}

impl Target {
    /// The line that the receiver has printed. Everything that ends up in an
    /// argument or in a file for SSH is checked here.
    pub fn parse(line: &str) -> Option<Self> {
        let target: Self = serde_json::from_str(line.trim()).ok()?;
        let fine = valid_alias(&target.target_id)
            && valid_account(&target.account)
            && valid_account(&target.service)
            && valid_path(&target.path)
            && key(&target.host_key).as_ref() == Some(&target.host_key);
        fine.then_some(target)
    }

    pub fn line(&self) -> String {
        // Strings only, so this cannot fail.
        serde_json::to_string(self).unwrap_or_default()
    }

    /// Goes along with every call. It shows that both sides mean the same file.
    pub(crate) fn digest(&self) -> String {
        format!("{:x}", Sha256::digest(self.line()))
    }
}

/// The names that need no escape in sudoers, in a unit or on a command line.
pub(crate) fn valid_account(name: &str) -> bool {
    let known = |byte: u8| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte);
    (1..=32).contains(&name.len())
        && name.starts_with(|first: char| first.is_ascii_alphabetic() || first == '_')
        && name.bytes().all(known)
}

pub(crate) fn valid_path(path: &str) -> bool {
    path.strip_prefix('/').is_some_and(|rest| {
        !rest.contains(|c: char| c.is_control())
            && !rest.split('/').any(|part| matches!(part, "" | "." | ".."))
    })
}

/// A public Ed25519 key without its comment. Anything else, such as options in
/// front of it or a second line, is refused.
pub(crate) fn key(text: &str) -> Option<String> {
    // The length and the name of the type, then the length of the key.
    const START: &str = "AAAAC3NzaC1lZDI1NTE5AAAAI";
    if text.trim_end().contains(|c: char| c.is_control()) {
        return None;
    }
    let mut words = text.split_ascii_whitespace();
    let (kind, key) = (words.next()?, words.next()?);
    let base64 = |byte: u8| byte.is_ascii_alphanumeric() || b"+/".contains(&byte);
    let fine = kind == "ssh-ed25519"
        && key.len() == 68
        && key.starts_with(START)
        && key.bytes().all(base64);
    fine.then(|| format!("{kind} {key}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_comes_back_and_a_changed_one_is_refused() {
        let own = format!("ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAI{}", "b".repeat(43));
        let target = Target {
            target_id: "app".into(),
            account: "pv-app".into(),
            service: "demo".into(),
            path: "/srv/demo/app.env".into(),
            host_key: own.clone(),
        };
        assert_eq!(
            Target::parse(&format!("{}\n", target.line())),
            Some(target.clone())
        );
        type Change<'a> = &'a dyn Fn(&mut Target);
        let changes: [Change; 8] = [
            &|t| t.target_id = "App".into(),
            &|t| t.account = "-oProxyCommand=x".into(),
            &|t| t.account = "a b".into(),
            &|t| t.service = "%h".into(),
            &|t| t.path = "srv/app.env".into(),
            &|t| t.path = "/srv/../app.env".into(),
            &|t| t.host_key += "\npv-other ssh-ed25519 AAAA",
            &|t| t.host_key = "ssh-rsa AAAA".into(),
        ];
        for change in changes {
            let mut other = target.clone();
            change(&mut other);
            assert_eq!(Target::parse(&other.line()), None, "{other:?}");
            assert_ne!(other.digest(), target.digest());
        }
        assert_eq!(key(&format!("{own} me@example.com\n")), Some(own.clone()));
        for bad in [
            format!("command=\"sh\" {own}"),
            format!("{own}\n{own}"),
            own.replace("AAAAI", "AAAAJ"),
            own[..60].into(),
        ] {
            assert_eq!(key(&bad), None, "{bad}");
        }
    }
}
