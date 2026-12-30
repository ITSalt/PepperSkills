//! When each version was saved here or was seen here first. The store names a
//! version only by its fingerprint. Losing this file loses nothing but dates.
use pepper_vault_store::Digest;
use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;

/// One line for each version, the oldest first: its fingerprint and the Unix
/// time.
pub struct Dates(pub PathBuf);

impl Dates {
    pub fn read(&self) -> Vec<(Digest, i64)> {
        let text = fs::read_to_string(&self.0).unwrap_or_default();
        let line = |line: &str| {
            let (id, time) = line.split_once(' ')?;
            Some((Digest::parse(id)?, time.parse().ok()?))
        };
        text.lines().filter_map(line).collect()
    }

    /// Only the first date of a version counts.
    pub fn note(&self, id: &Digest, now: i64) -> io::Result<()> {
        if self.read().iter().any(|(known, _)| known == id) {
            return Ok(());
        }
        let mut file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.0)?;
        // An interrupted line before this one must not take it along.
        file.write_all(format!("\n{id} {now}\n").as_bytes())
    }
}
