//! All mutation is relative to a verified directory descriptor. The dedicated
//! directory and its ancestors must be protected from other writers.
use super::{Binding, Stamp, dialect};
use crate::{Error, MAX_FRAME, Result, journal::checkpoint};
use hmac::{Hmac, Mac};
use rustix::fs::{self, AtFlags, Mode, OFlags, RenameFlags, ResolveFlags};
use rustix::io::Errno;
use sha2::Sha256;
use std::fs::File;
use std::io::{Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;

impl From<Errno> for Error {
    fn from(_: Errno) -> Self {
        Self::Unavailable
    }
}

pub(super) type Key = [u8; 32];

impl crate::Receiver {
    // Never serialize this key, even in the temporary journal snapshot.
    pub(super) fn tag_key(&self, initialize: bool) -> Result<Key> {
        let mut path = self.dir.clone();
        if !path.add_extension("key") {
            return Err(Error::Invalid);
        }
        let mut key = Key::default();
        if initialize && !path.try_exists()? {
            getrandom::fill(&mut key).map_err(|_| Error::Unavailable)?;
            let mut file = File::options()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(&path)?;
            file.write_all(&key)?;
            file.sync_all()?;
            File::open(path.parent().ok_or(Error::Invalid)?)?.sync_all()?;
        }
        let mut file = File::from(fs::openat2(
            fs::CWD,
            &path,
            OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK,
            Mode::empty(),
            ResolveFlags::NO_SYMLINKS,
        )?);
        let meta = file.metadata()?;
        if !meta.is_file()
            || meta.nlink() != 1
            || meta.uid() != rustix::process::geteuid().as_raw()
            || meta.mode() & 0o7777 != 0o600
            || meta.len() != key.len() as u64
        {
            return Err(Error::Invalid);
        }
        file.read_exact(&mut key)?;
        Ok(key)
    }
}

/// These names are reserved for the receiver.
pub(super) fn own_slot(name: &[u8]) -> bool {
    name.starts_with(b".pv-")
}

pub(super) struct Directory<'a> {
    key: Key,
    dir: File,
    path: &'a str,
    live: &'a str,
    pub id: (u64, u64),
    pub stage: String,
    pub previous: String,
    uid: u32,
}

pub(super) fn verify_parent(mode: u32, owner: u32, service: u32) -> Result<()> {
    if mode & 0o022 != 0 || owner != rustix::process::geteuid().as_raw() || service != owner {
        return Err(Error::Invalid);
    }
    Ok(())
}

impl<'a> Directory<'a> {
    pub fn open(path: &'a str, uid: u32, id: &str, key: Key) -> Result<Self> {
        let parent = Path::new(path).parent().ok_or(Error::Invalid)?;
        let live = path.rsplit('/').next().ok_or(Error::Invalid)?;
        let dir = File::from(fs::openat2(
            fs::CWD,
            parent,
            OFlags::DIRECTORY | OFlags::RDONLY | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::NO_SYMLINKS,
        )?);
        let meta = dir.metadata()?;
        verify_parent(meta.mode(), meta.uid(), uid)?;
        Ok(Self {
            key,
            dir,
            path,
            live,
            id: (meta.dev(), meta.ino()),
            uid,
            stage: format!(".pv-{id}-stage"),
            previous: format!(".pv-{id}-previous"),
        })
    }

    pub fn verified(path: &'a str, binding: &Binding, key: Key) -> Result<Self> {
        let dir = Self::open(path, binding.uid, &binding.id, key)?;
        if dir.id != binding.parent {
            return Err(Error::Conflict);
        }
        Ok(dir)
    }

    pub fn check_slots_empty(&self) -> Result<()> {
        for entry in fs::Dir::read_from(&self.dir)? {
            if own_slot(entry?.file_name().to_bytes()) {
                return Err(Error::OrphanedFiles);
            }
        }
        Ok(())
    }

    // A dedicated directory can hold several targets of the current epoch.
    // Never claim another target's active slots or arbitrary hidden files.
    pub fn leftovers(
        &self,
        id: &str,
        since: u64,
    ) -> Result<super::BTreeMap<String, super::Leftover>> {
        let (current, _) = id.split_once('-').ok_or(Error::Invalid)?;
        let mut found = super::BTreeMap::new();
        for entry in fs::Dir::read_from(&self.dir)? {
            let entry = entry?;
            let Ok(slot) = entry.file_name().to_str() else {
                continue;
            };
            if let Ok(epoch) = super::slot_epoch(slot)
                && epoch != current
                && let Some(identity) = self.slot_identity(slot)?
            {
                found.insert(slot.to_owned(), super::Leftover { identity, since });
            }
        }
        Ok(found)
    }

    fn file(&self, name: &str) -> Result<Option<File>> {
        let fd = match fs::openat2(
            &self.dir,
            name,
            OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK,
            Mode::empty(),
            ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV,
        ) {
            Ok(fd) => fd,
            Err(Errno::NOENT) => return Ok(None),
            Err(_) => return Err(Error::Invalid),
        };
        let file = File::from(fd);
        let meta = file.metadata()?;
        if !meta.is_file()
            || meta.nlink() != 1
            || meta.mode() & 0o7777 != 0o600
            || meta.uid() != self.uid
            || meta.len() > MAX_FRAME as u64
        {
            return Err(Error::Invalid);
        }
        Ok(Some(file))
    }

    pub fn exists(&self, name: &str) -> Result<bool> {
        Ok(self.file(name)?.is_some())
    }

    fn contents(&self, file: File) -> Result<(super::Identity, Vec<u8>)> {
        let meta = file.metadata()?;
        let mut bytes = Vec::new();
        file.take(MAX_FRAME as u64 + 1).read_to_end(&mut bytes)?;
        let mut mac = Hmac::<Sha256>::new_from_slice(&self.key).map_err(|_| Error::Invalid)?;
        mac.update(&bytes);
        Ok((
            super::Identity {
                inode: (meta.dev(), meta.ino()),
                tag: mac.finalize().into_bytes().into(),
            },
            bytes,
        ))
    }

    pub fn move_aside(&self, slot: &str) -> Error {
        Error::MoveAsideAndRetry(Path::new(self.path).with_file_name(slot))
    }

    pub fn slot_identity(&self, slot: &str) -> Result<Option<super::Identity>> {
        self.file(slot)
            .map_err(|error| match error {
                Error::Invalid => self.move_aside(slot),
                other => other,
            })?
            .map(|file| self.contents(file).map(|pair| pair.0))
            .transpose()
    }

    pub fn read(&self, name: &str, revision: u64) -> Result<(Stamp, Vec<u8>)> {
        let (identity, bytes) = self.contents(self.file(name)?.ok_or(Error::NotFound)?)?;
        let names = dialect::parse(&bytes)?.into_keys().collect();
        let stamp = Stamp {
            revision,
            inode: identity.inode,
            names,
            tag: identity.tag,
        };
        Ok((stamp, bytes))
    }

    pub fn current(&self, revision: u64) -> Result<Stamp> {
        Ok(self.read(self.live, revision)?.0)
    }

    pub fn checked(&self, name: &str, expected: &Stamp) -> Result<Vec<u8>> {
        let (stamp, bytes) = self.read(name, expected.revision)?;
        if &stamp != expected {
            return Err(Error::Conflict);
        }
        Ok(bytes)
    }

    pub fn stage(&self, bytes: &[u8], revision: u64) -> Result<Stamp> {
        let mut temp = File::from(fs::openat(
            &self.dir,
            self.stage.as_str(),
            OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
            Mode::RUSR | Mode::WUSR,
        )?);
        checkpoint("file-created");
        temp.write_all(bytes)?;
        checkpoint("file-written");
        crate::journal::sync(&temp, "service-file")?;
        checkpoint("file-synced");
        let (stamp, readback) = self.read(&self.stage, revision)?;
        if readback != bytes || stamp.inode.1 != temp.metadata()?.ino() {
            return Err(Error::Conflict);
        }
        self.sync()?;
        checkpoint("stage-synced");
        Ok(stamp)
    }

    pub fn exchange(&self, binding: &Binding, next: &Stamp) -> Result<()> {
        let fresh = Self::verified(self.path, binding, self.key)?;
        fresh.checked(self.live, &binding.current)?;
        fresh.checked(&self.stage, next)?;
        fs::renameat_with(
            &self.dir,
            self.stage.as_str(),
            &self.dir,
            self.live,
            RenameFlags::EXCHANGE,
        )?;
        checkpoint("file-exchanged");
        self.sync()?;
        checkpoint("exchange-synced");
        self.checked(self.live, next)?;
        self.rotate(binding)?;
        Self::verified(self.path, binding, self.key)?.checked(self.live, next)?;
        Ok(())
    }

    pub fn check_previous(&self, binding: &Binding) -> Result<()> {
        if let Some(prior) = &binding.previous {
            self.checked(&self.previous, &prior.stamp)?;
        } else if self.exists(&self.previous)? {
            return Err(Error::Conflict);
        }
        Ok(())
    }

    pub fn rotate(&self, binding: &Binding) -> Result<()> {
        self.checked(&self.stage, &binding.current)?;
        self.check_previous(binding)?;
        fs::renameat(
            &self.dir,
            self.stage.as_str(),
            &self.dir,
            self.previous.as_str(),
        )?;
        checkpoint("previous-renamed");
        self.sync()?;
        checkpoint("previous-synced");
        self.checked(&self.previous, &binding.current)?;
        Ok(())
    }

    pub fn remove_leftover(&self, slot: &str, expected: &super::Identity) -> Result<()> {
        if let Some(identity) = self.slot_identity(slot)? {
            if &identity != expected {
                return Err(self.move_aside(slot));
            }
            // Two targets may have adopted the same restored directory.
            match fs::unlinkat(&self.dir, slot, AtFlags::empty()) {
                Ok(()) | Err(Errno::NOENT) => (),
                Err(error) => return Err(error.into()),
            }
        }
        self.sync()
    }

    pub fn remove(&self, name: &str) -> Result<()> {
        if self.exists(name)? {
            fs::unlinkat(&self.dir, name, AtFlags::empty())?;
            checkpoint("file-unlinked");
        }
        self.sync()
    }

    pub fn sync_live(&self) -> Result<()> {
        let file = self.file(self.live)?.ok_or(Error::NotFound)?;
        crate::journal::sync(&file, "service-file")?;
        self.sync()
    }

    pub fn sync(&self) -> Result<()> {
        crate::journal::sync(&self.dir, "service-directory")?;
        Ok(())
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    #[test]
    fn reject_other_writers_even_when_the_owner_matches() {
        let uid = rustix::process::geteuid().as_raw();
        for mode in [0o702, 0o720] {
            assert_eq!(verify_parent(mode, uid, uid), Err(Error::Invalid));
        }
        verify_parent(0o755, uid, uid).unwrap();
    }

    pub(in crate::managed) fn wrong_owner(dir: &mut Directory<'_>) {
        dir.uid += 1;
        assert!(matches!(dir.current(7), Err(Error::Invalid)));
        dir.uid -= 1;
    }
}
