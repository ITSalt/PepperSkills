//! The versions that the owner has not decided about yet. The file does not
//! show them any more once one of two is accepted, so they are written down
//! next to the state directory. Losing this file loses no version: the store
//! keeps them all.
use pepper_vault_store::Digest;
use std::fs;
use std::io;
use std::path::PathBuf;

/// One fingerprint in each line.
pub struct Pending(pub PathBuf);

impl Pending {
    pub fn read(&self) -> Vec<Digest> {
        let text = fs::read_to_string(&self.0).unwrap_or_default();
        text.lines().filter_map(Digest::parse).collect()
    }

    fn write(&self, ids: &[Digest]) -> io::Result<()> {
        if ids.is_empty() {
            return match fs::remove_file(&self.0) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
                _ => Ok(()),
            };
        }
        let new = self.0.with_extension("choice-new");
        let lines: String = ids.iter().map(|id| format!("{id}\n")).collect();
        fs::write(&new, lines)?;
        fs::rename(new, &self.0)
    }

    pub fn add(&self, more: &[Digest]) -> io::Result<()> {
        let mut ids = self.read();
        let known = ids.len();
        for id in more {
            if !ids.contains(id) {
                ids.push(*id);
            }
        }
        match ids.len() == known {
            true => Ok(()),
            false => self.write(&ids),
        }
    }

    /// The owner has decided about these.
    pub fn settle(&self, done: &[Digest]) -> io::Result<()> {
        let mut ids = self.read();
        ids.retain(|id| !done.contains(id));
        self.write(&ids)
    }
}
