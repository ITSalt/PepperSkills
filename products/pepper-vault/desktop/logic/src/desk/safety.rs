//! The backups and the phrase. The store does the work and knows the last backup.
//! This program remembers the folder, and reminds the owner in time.
use super::*;
use crate::failure::Opens;
use pepper_vault_store::{FileError, KeyError, Phrase};

const DAY: i64 = 24 * 60 * 60;
/// After so many seconds it is time for another backup.
const FRESH: i64 = 7 * DAY;

/// Why the owner needs a new backup, if so.
fn due(backup: &Option<Option<Backup>>, now: i64) -> Option<&'static str> {
    match backup {
        None => Some("unknown"),
        Some(None) => Some("none"),
        Some(Some(backup)) if backup.phrase_changed => Some("phrase"),
        // A day ahead is a clock that was corrected. More tells nothing.
        Some(Some(backup)) if !(-DAY..=FRESH).contains(&(now - backup.time)) => Some("old"),
        Some(Some(_)) => None,
    }
}

/// What the page shows of the backups.
pub(super) fn backup<E: Engine>(open: &Open<E>, folder: Option<&Path>, now: i64) -> Value {
    let last = open.backup.flatten();
    json!({
        "folder": folder.map(|folder| folder.to_string_lossy()),
        "saved": last.map(|last| last.time),
        "current": last.is_some_and(|last| last.id == open.accepted.id),
        "due": due(&open.backup, now),
    })
}

/// Open the chosen file with this phrase and compare it with the database. It is
/// only read.
pub(super) fn check_backup<E: Engine>(open: &mut Open<E>, phrase: Secret) -> Result<Value> {
    let file = open.checking.clone().ok_or(Code::Internal)?;
    let found = open.vault.check_backup(&open.key, &file, &phrased(phrase));
    let found = found.map_err(|error| match error {
        Error::File(error) => Failure::new(Code::BackupUnreadable, error),
        error => error.into(),
    })?;
    let same = found.differences.as_ref().is_ok_and(Vec::is_empty);
    let mut row = differing(open, found)?;
    row["same"] = json!(same);
    row["name"] = json!(file_name(&file));
    Ok(row)
}

fn file_name(file: &Path) -> String {
    let name = file.file_name().unwrap_or_default();
    name.to_string_lossy().into_owned()
}

impl<E: Engine, H: Host> Desk<E, H> {
    pub(super) fn pick_backups(&self, now: Moment) -> Result<Value> {
        self.picked(Pick::Backups, now, |inner, folder| {
            inner.settings.backups = Some(folder);
            self.keep_settings(inner);
            Ok(self.state(inner))
        })
    }

    pub(super) fn pick_backup(&self, now: Moment) -> Result<Value> {
        self.picked(Pick::Backup, now, |inner, file| {
            let name = file_name(&file);
            opened(inner)?.checking = Some(file);
            Ok(json!(name))
        })
    }

    /// `Ok` means that the store has written the backup, read it back and opened it.
    pub(super) fn back_up(&self, inner: &mut Inner<E>, now: Moment) -> Result<Value> {
        let folder = inner.settings.backups.clone().ok_or(Code::BackupFolder)?;
        let open = opened(inner)?;
        let error = match open.vault.back_up(&open.key, &folder, now.unix()) {
            Ok(done) => {
                open.backup = Some(Some(done.backup));
                let mut state = self.state(inner);
                state["made"] = json!({
                    "name": done.name,
                    "saved": done.backup.time,
                    // The program will remind the owner again.
                    "unrecorded": done.unrecorded.is_some(),
                });
                return Ok(state);
            }
            Err(error) => error,
        };
        let (code, left) = match &error {
            Error::File(FileError::BackupLeft { name, .. }) => {
                (Some(Code::BackupLeft), Some(name.clone()))
            }
            Error::File(FileError::BackupNotApart) => (Some(Code::BackupPlace), None),
            Error::File(FileError::NoDirectory) => (Some(Code::BackupFolder), None),
            Error::File(_) => (Some(Code::BackupFailed), None),
            _ => (None, None),
        };
        // The database itself was only read.
        let failure = self.after(inner, error, now);
        Err(Failure {
            code: code.unwrap_or(failure.code),
            saved: Saved::No,
            left,
            ..failure
        })
    }

    /// `Ok` means that only the new phrase opens the database. Any failure says
    /// which of the two does.
    pub(super) fn change_phrase(
        &self,
        inner: &mut Inner<E>,
        former: Secret,
        new: Secret,
        now: Moment,
    ) -> Result<()> {
        long_enough(&new)?;
        let open = opened(inner)?;
        let (former, new) = (phrased(former), phrased(new));
        let (opens, cause) = match open.vault.change_key(&former, &new) {
            Ok(changed) => {
                open.key = new;
                open.spare = None;
                open.returned = false;
                open.accepted = changed.accepted;
                open.snapshot = changed.snapshot;
                // The content is the same, and so is the outline.
                open.backup = open.vault.status().backup.ok();
                self.note_current(inner, now);
                if let Session::Open { file, .. } = &inner.session {
                    let _ = self.note_returned(file, false);
                }
                return Ok(());
            }
            Err(KeyError::SamePhrase) => return Err(Code::SamePhrase.into()),
            Err(KeyError::Failed { opens, cause }) => (opens, *cause),
        };
        if let Error::Refused(refused) = &cause
            && refused.refusal.reason == Reason::Authentication
        {
            // Nothing was tried: the file has the phrase that it had.
            return Err(Failure::new(Code::FormerPhrase, cause));
        }
        // The session goes on with the phrase that opens the file.
        match opens {
            Some(Phrase::Former) => (),
            Some(Phrase::New) => open.spare = Some(std::mem::replace(&mut open.key, new)),
            None => open.spare = Some(new),
        }
        let mut failure = self.after(inner, cause, now);
        failure.opens = Some(match opens {
            Some(Phrase::Former) => Opens::Former,
            Some(Phrase::New) => Opens::New,
            None => Opens::Unknown,
        });
        match &mut inner.session {
            Session::Blocked { .. } if opens == Some(Phrase::New) => {
                failure.code = Code::PhraseUnfinished;
            }
            Session::Open { open, .. } => {
                open.backup = open.vault.status().backup.ok();
            }
            _ => (),
        }
        Err(failure)
    }

    /// Next to the state directory, which belongs to the store alone. The file is
    /// there while the owner has to be told that the phrase is another one.
    fn returned_note(&self, file: &Path) -> Option<PathBuf> {
        Some(self.place(file).ok()?.state.with_extension("phrase"))
    }

    pub(super) fn was_returned(&self, file: &Path) -> bool {
        self.returned_note(file).is_some_and(|note| note.exists())
    }

    pub(super) fn note_returned(&self, file: &Path, returned: bool) -> std::io::Result<()> {
        let note = self.returned_note(file).ok_or(ErrorKind::NotFound)?;
        match returned {
            true => fs::write(note, ""),
            false => match fs::remove_file(note) {
                Err(error) if error.kind() != ErrorKind::NotFound => Err(error),
                _ => Ok(()),
            },
        }
    }

    pub(super) fn phrase_right(&self, inner: &mut Inner<E>) -> Result<()> {
        opened(inner)?.returned = false;
        if let Session::Open { file, .. } = &inner.session {
            let forgotten = self.note_returned(file, false);
            forgotten.map_err(|error| Failure::new(Code::Disk, error))?;
        }
        Ok(())
    }
}
