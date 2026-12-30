//! What the installation put where. One file, written by root, is the only record of it.
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

/// No space in it: the tools of a developer live below this path.
pub const BASE: &str = "/Library/PepperVaultAgent";
/// The account of the agent and its group.
pub const ACCOUNT: &str = "pepperagent";
/// The launchd job that starts a session.
pub const LABEL: &str = "pepper-vault-agent-session";

/// The accounts of an installation. Everyone may read it, only root may change it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Installation {
    /// The person whose application answers the agent.
    pub owner: u32,
    /// The account of the agent. Its group has the same number.
    pub agent: u32,
    /// The directory service knows the two records by these. A name alone proves nothing.
    pub user_id: String,
    pub group_id: String,
}

impl Installation {
    /// The installation of this computer. An error if there is none.
    pub fn load() -> io::Result<Self> {
        let path = Self::record();
        if fs::symlink_metadata(&path)?.uid() != 0 {
            return Err(io::Error::other(
                "the record of the installation is not root's",
            ));
        }
        Self::parse(&fs::read_to_string(path)?)
            .ok_or_else(|| io::Error::other("the record of the installation is damaged"))
    }

    pub fn record() -> PathBuf {
        Path::new(BASE).join("record")
    }

    pub fn text(&self) -> String {
        format!(
            "{}\n{}\n{}\n{}\n",
            self.owner, self.agent, self.user_id, self.group_id
        )
    }

    fn parse(text: &str) -> Option<Self> {
        let lines: Vec<&str> = text.lines().collect();
        let [owner, agent, user_id, group_id] = lines[..] else {
            return None;
        };
        let (owner, agent) = (owner.parse().ok()?, agent.parse().ok()?);
        (owner != 0 && agent != 0 && owner != agent).then(|| Self {
            owner,
            agent,
            user_id: user_id.into(),
            group_id: group_id.into(),
        })
    }

    /// The directory of the owner that the agent may enter but not list or change.
    pub fn channel() -> PathBuf {
        Path::new(BASE).join("channel")
    }

    /// The socket on which the application of the owner answers the agent.
    pub fn socket() -> PathBuf {
        Self::channel().join("agent.sock")
    }

    /// Locked by the command of the owner while a session is open, with its number inside.
    pub fn session() -> PathBuf {
        Self::channel().join("session")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn record_is_read_back_and_damage_is_noticed() {
        let installation = Installation {
            owner: 501,
            agent: 700,
            user_id: "A".into(),
            group_id: "B".into(),
        };
        let text = installation.text();
        assert_eq!(Installation::parse(&text), Some(installation));
        for damaged in ["", "501\n700\nA\n", "0\n700\nA\nB\n", "501\n501\nA\nB\n"] {
            assert_eq!(Installation::parse(damaged), None, "{damaged}");
        }
    }
}
