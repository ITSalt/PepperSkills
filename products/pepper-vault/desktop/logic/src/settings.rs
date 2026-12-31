//! The recent files, the folder for backups and the language. Nothing from a database is kept here.
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

const RECENT: usize = 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    Ru,
    En,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Settings {
    pub language: Option<Language>,
    #[serde(default)]
    pub recent: Vec<PathBuf>,
    /// The folder that the owner has chosen for backups.
    #[serde(default)]
    pub backups: Option<PathBuf>,
}

impl Settings {
    /// A missing or unreadable file means the defaults: only the list of
    /// recent files is lost with it.
    pub fn load(directory: &Path) -> Self {
        fs::read(directory.join("settings.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, directory: &Path) -> io::Result<()> {
        let new = directory.join("settings.json.new");
        let mut file = fs::File::create(&new)?;
        file.write_all(&serde_json::to_vec_pretty(self)?)?;
        file.sync_all()?;
        drop(file);
        fs::rename(new, directory.join("settings.json"))
    }

    pub fn remember(&mut self, file: &Path) {
        self.recent.retain(|known| known != file);
        self.recent.insert(0, file.to_owned());
        self.recent.truncate(RECENT);
    }
}
