//! Another program at work on the database, for the walk through the page. The
//! development server and the probe of the finished application include it. It
//! reads and writes real files with invented data and knows nothing of the
//! application.
use pepper_vault_codec::{Edit, Key};
use pepper_vault_desktop_logic::Engine;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// The phrase of walk.js.
const PHRASE: &str = "invented phrase 7319";
/// The entry of tests/import.txt that it changes.
const TITLE: &[u8] = b"Example shop";

/// The folder for the backups of a walk.
pub fn copies(folder: &Path) -> PathBuf {
    folder.join("copies")
}

/// The last backup in there: the names begin alike and go on with the time.
pub fn copy(folder: &Path) -> Option<PathBuf> {
    let entries = std::fs::read_dir(copies(folder)).ok()?;
    entries.flatten().map(|entry| entry.path()).max()
}

/// The version that this program has seen last.
#[derive(Default)]
pub struct Another(Mutex<Vec<u8>>);

impl Another {
    /// `phone` changes the file in its place. `copy` puts a change of that
    /// version next to the file, as a synchronization does. `moved` moves that
    /// copy to `aside`. `None` for any other name.
    pub fn act<E: Engine>(
        &self,
        engine: &E,
        name: &str,
        file: &Path,
        aside: &Path,
    ) -> Option<Result<(), String>> {
        let stem = file.file_stem().unwrap_or_default().to_string_lossy();
        let copy = file.with_file_name(format!("{stem} (1).kdbx"));
        let failed = |error: std::io::Error| error.to_string();
        let mut seen = self.0.lock().unwrap_or_else(|error| error.into_inner());
        Some(match name {
            "phone" => (|| {
                let old = std::fs::read(file).map_err(failed)?;
                *seen = change(engine, &old, "UserName", "phone-user")?;
                std::fs::write(file, &*seen).map_err(failed)
            })(),
            "copy" => change(engine, &seen, "URL", "phone.example.com")
                .and_then(|new| std::fs::write(copy, new).map_err(failed)),
            "moved" => std::fs::rename(copy, aside.join("moved.kdbx")).map_err(failed),
            _ => return None,
        })
    }
}

fn change<E: Engine>(engine: &E, old: &[u8], field: &str, value: &str) -> Result<Vec<u8>, String> {
    let key = Key {
        passphrase: PHRASE.to_owned().into(),
        key_file: None,
    };
    let refused = |error| format!("another program: {error:?}");
    let opened = engine.open(old, &key).map_err(refused)?;
    let outline = engine.outline(&opened).map_err(refused)?;
    let mut entries = outline.entries.iter();
    let entry = entries.find(|entry| entry.title.expose() == TITLE);
    let edit = Edit::SetField {
        entry: entry.ok_or("another program: no entry")?.id,
        name: field.into(),
        value: value.to_owned().into(),
        protected: false,
    };
    let new = engine
        .edit(&opened, &[edit], 1_800_000_000)
        .map_err(refused)?;
    engine.encode(&new, &key).map_err(refused)
}
