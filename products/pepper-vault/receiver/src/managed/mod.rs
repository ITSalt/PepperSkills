//! Linux service-identity worker. Paths, UID and initial inventory come from
//! trusted owner configuration. Never expose owner methods to the SSH peer.
mod files;
mod look;
mod owner;
#[cfg(test)]
mod tests;

use self::files::Directory;
pub(crate) use self::look::{look, remains};
pub(crate) use self::owner::{list, service};
use crate::dialect;
use crate::{
    Error, Frame, Journal, Outcome, Plan, Receipt, Receiver, Registration, Result, Sender, Ticket,
    Values,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

const DAY: u64 = 86_400;

pub struct FileRegistration<'a> {
    pub target: Registration<'a>,
    pub service_uid: u32,
    /// Exact initial inventory independently verified by the owner.
    pub names: &'a [&'a str],
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Stamp {
    revision: u64,
    inode: (u64, u64),
    names: BTreeSet<String>,
    tag: [u8; 32],
}

/// Local owner observation of one revision, inode, inventory and file contents.
#[derive(Clone)]
pub struct FileObservation {
    live: Stamp,
    parent: (u64, u64),
    previous: Option<Identity>,
    stage: Option<Identity>,
}

/// Local owner report. Each reserved filename maps to its Unix expiry time.
#[derive(Debug, PartialEq, Eq)]
pub struct ReconciledFile {
    pub revision: u64,
    pub cleanup: BTreeMap<String, u64>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Leftover {
    identity: Identity,
    since: u64,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Identity {
    inode: (u64, u64),
    tag: [u8; 32],
}

impl Stamp {
    fn identity(&self) -> Identity {
        Identity {
            inode: self.inode,
            tag: self.tag,
        }
    }
}

impl Stamp {
    fn register_inode(&self, seen: &mut BTreeSet<(u64, u64)>) -> Result<()> {
        if !seen.insert(self.inode) {
            return Err(Error::Conflict);
        }
        Ok(())
    }

    fn inventory(&self, names: &[&str]) -> Result<()> {
        if names.len() != self.names.len()
            || names
                .iter()
                .copied()
                .collect::<BTreeSet<_>>()
                .into_iter()
                .ne(self.names.iter().map(String::as_str))
        {
            return Err(Error::Conflict);
        }
        Ok(())
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Version {
    stamp: Stamp,
    since: u64,
}

impl Version {
    fn expired(&self, now: u64) -> bool {
        now < self.since || now - self.since >= DAY
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Binding {
    id: String,
    uid: u32,
    parent: (u64, u64),
    current: Stamp,
    previous: Option<Version>,
    pending: Option<Version>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    leftovers: BTreeMap<String, Leftover>,
}

impl Binding {
    pub fn names(&self) -> &BTreeSet<String> {
        &self.current.names
    }
    pub fn revision(&self) -> u64 {
        self.current.revision
    }

    pub fn finish(&mut self, outcome: Outcome) -> Result<()> {
        if outcome == Outcome::Applied {
            let next = self.pending.take().ok_or(Error::Unknown)?;
            self.previous = Some(Version {
                stamp: std::mem::replace(&mut self.current, next.stamp),
                since: next.since,
            });
        } else {
            self.pending = None;
        }
        Ok(())
    }

    pub(super) fn check_restore(&self, revision: u64, names: &[&str], now: u64) -> Result<()> {
        let old = self.previous.as_ref().ok_or(Error::NotFound)?;
        if old.expired(now) || old.stamp.revision != revision {
            return Err(Error::Conflict);
        }
        old.stamp.inventory(names)
    }

    fn replacement(
        &self,
        dir: &Directory,
        frame: &Frame,
        restore: Option<u64>,
        now: u64,
    ) -> Result<Vec<u8>> {
        if self.current.revision != frame.expected_revision
            || dir.current(frame.expected_revision)? != self.current
            || dir.exists(&dir.stage)?
        {
            return Err(Error::Conflict);
        }
        if dir.exists(&dir.previous)? != self.previous.is_some() {
            return Err(Error::Conflict);
        }
        if let Some(previous) = &self.previous {
            let bytes = dir.checked(&dir.previous, &previous.stamp)?;
            if let Some(revision) = restore {
                if previous.expired(now)
                    || previous.stamp.revision != revision
                    || previous.stamp.names.iter().ne(frame.values.keys())
                {
                    return Err(Error::Conflict);
                }
                return Ok(bytes);
            }
        }
        if restore.is_some() {
            return Err(Error::NotFound);
        }
        dialect::encode(&frame.values)
    }

    fn inspect_stage(&self, dir: &Directory) -> Result<Option<Identity>> {
        let stage = dir.slot_identity(&dir.stage)?;
        if let (Some(identity), Some(next)) = (&stage, &self.pending)
            && *identity != self.current.identity()
            && *identity != next.stamp.identity()
        {
            return Err(dir.move_aside(&dir.stage));
        }
        Ok(stage)
    }

    // A crash can leave the old live inode in the staging slot. Only complete
    // housekeeping for an observed exchange. Never replay an exchange or ACK.
    fn recover(&mut self, dir: &Directory, prepared: bool) -> Result<bool> {
        if let Some(next) = &self.pending {
            let staged = self.inspect_stage(dir)?.is_some();
            if dir.current(next.stamp.revision)? == next.stamp {
                dir.sync()?;
                if staged {
                    dir.rotate(self)?;
                } else {
                    dir.checked(&dir.previous, &self.current)?;
                }
                self.finish(Outcome::Applied)?;
            } else if dir.current(self.revision())? == self.current {
                if staged {
                    dir.checked(&dir.stage, &next.stamp)?;
                    dir.remove(&dir.stage)?;
                }
                self.finish(Outcome::Rejected)?;
            } else {
                return Err(Error::Conflict);
            }
            return Ok(true);
        } else if dir.exists(&dir.stage)? {
            // Only an interrupted intent can own this reserved slot.
            if !prepared {
                return Err(Error::Conflict);
            }
            dir.remove(&dir.stage)?;
        }
        Ok(false)
    }

    // Owner confirmation authorizes discarding a lost or edited backup in
    // this reserved slot only. Never restore edited bytes or reset their age.
    fn reconcile_slots(
        &mut self,
        dir: &Directory,
        observed: &FileObservation,
        prepared: bool,
    ) -> Result<()> {
        let stage = self.inspect_stage(dir)?;
        if stage != observed.stage {
            return Err(Error::Conflict);
        }
        let staged = stage.is_some();
        let exchanged = if let Some(next) = &self.pending {
            if staged {
                let old_live = dir.read(&dir.stage, self.revision())?.0 == self.current;
                if !old_live {
                    dir.checked(&dir.stage, &next.stamp)?;
                }
                old_live
            } else {
                observed.previous == Some(self.current.identity())
            }
        } else {
            if staged && !prepared {
                return Err(Error::Conflict);
            }
            false
        };
        // Check again immediately before touching either slot. A changed
        // backup needs another observation, even if the live file matches.
        if dir.slot_identity(&dir.previous)? != observed.previous {
            return Err(Error::Conflict);
        }
        if (!exchanged || staged)
            && self.previous.as_ref().map(|old| old.stamp.identity()) != observed.previous
        {
            dir.remove(&dir.previous)?;
            self.previous = None;
        }
        if exchanged {
            if staged {
                dir.rotate(self)?;
            }
            self.previous = Some(Version {
                stamp: self.current.clone(),
                since: self.pending.as_ref().ok_or(Error::Conflict)?.since,
            });
        } else if staged {
            dir.remove(&dir.stage)?;
        }
        self.pending = None;
        Ok(())
    }

    fn expire(&mut self, dir: &Directory, now: u64) -> Result<bool> {
        if let Some(old) = &self.previous
            && old.expired(now)
        {
            if dir.exists(&dir.previous)? {
                dir.checked(&dir.previous, &old.stamp)?;
            }
            dir.remove(&dir.previous)?;
            self.previous = None;
            return Ok(true);
        }
        Ok(false)
    }

    fn expire_leftovers(&mut self, dir: &Directory, now: u64) -> Result<bool> {
        let mut result = Ok(());
        let before = self.leftovers.len();
        self.leftovers.retain(|slot, old| {
            if now >= old.since && now - old.since < DAY {
                return true;
            }
            match dir.remove_leftover(slot, &old.identity) {
                Ok(()) => false,
                Err(error) => {
                    result = Err(error);
                    true
                }
            }
        });
        result.map(|_| self.leftovers.len() != before)
    }
}

fn slot_epoch(slot: &str) -> Result<&str> {
    let mut parts = slot.split('-');
    let prefix = parts.next();
    let epoch = parts.next().ok_or(Error::Invalid)?;
    if prefix != Some(".pv")
        || epoch.len() != 32
        || !epoch.bytes().all(|c| c.is_ascii_hexdigit())
        || parts
            .next()
            .and_then(|index| index.parse::<usize>().ok())
            .is_none()
        || !matches!(parts.next(), Some("stage" | "previous"))
        || parts.next().is_some()
    {
        return Err(Error::Invalid);
    }
    Ok(epoch)
}

impl Receiver {
    /// Owner only, with all writers stopped after journal loss. Require
    /// explicit confirmation of each reserved slot in the dedicated directory.
    /// No trustworthy creation time remains, so unlink immediately.
    pub fn discard_orphan(&self, registration: &FileRegistration<'_>, slot: &str) -> Result<()> {
        slot_epoch(slot)?;
        let path = registration.target.path;
        if !path.starts_with('/') || path.rsplit('/').next() == Some(slot) {
            return Err(Error::Invalid);
        }
        let uid = registration.service_uid;
        let path = path.to_owned();
        let slot = slot.to_owned();
        self.bounded(move |worker| {
            let _lock = Journal::lock(&worker.dir)?;
            if worker.dir.join("journal").try_exists()? {
                return Err(Error::Conflict);
            }
            let dir = Directory::open(&path, uid, "inspection", [0; 32])?;
            dir.remove(&slot)
        })
    }

    /// Explicit owner registration of existing, independently reconciled files.
    pub fn register_files(&self, registrations: &[FileRegistration<'_>]) -> Result<()> {
        let mut state = Self::registration(registrations.iter().map(|item| &item.target))?;
        let journal = Journal::lock(&self.dir)?;
        if self.dir.join("journal").try_exists()? {
            return Err(Error::Conflict);
        }
        let key = self.tag_key(true)?;
        let mut seen = BTreeSet::new();
        for (index, item) in registrations.iter().enumerate() {
            let path = item.target.path;
            let id = format!("{}-{index}", state.epoch);
            let dir = Directory::open(path, item.service_uid, &id, key)?;
            dir.check_slots_empty()?;
            let current = dir.current(item.target.revision)?;
            current.inventory(item.names)?;
            current.register_inode(&mut seen)?;
            state.targets.get_mut(path).ok_or(Error::Invalid)?.file = Some(Binding {
                id,
                uid: item.service_uid,
                parent: dir.id,
                current,
                previous: None,
                pending: None,
                leftovers: BTreeMap::new(),
            });
        }
        journal.initialize(&state, "registered")
    }

    /// A duplicate with matching sender, path, generation, request, revision
    /// and names returns the first accepted frame's receipt, even if values differ.
    pub fn apply_file(&self, sender: Sender, frame: Frame) -> Result<Receipt> {
        self.deliver(sender, frame, None)
    }

    /// Owner only. Bind the independently revalidated previous key inventory
    /// and previous revision to a new request. Never send previous values.
    pub fn plan_restore(
        &self,
        sender: Sender,
        alias: &str,
        request: &str,
        previous_revision: u64,
        names: &[&str],
    ) -> Result<Plan> {
        self.plan_operation(sender, alias, request, names, Some(previous_revision))
    }

    /// Separate owner confirmation. Supply only names whose keys are still
    /// valid at the provider. This API never accepts replacement values.
    pub fn restore(
        &self,
        sender: Sender,
        confirmed: &Plan,
        previous_revision: u64,
        valid_names: &[&str],
    ) -> Result<Receipt> {
        let values: Values = valid_names
            .iter()
            .map(|s| (s.to_string(), String::new()))
            .collect();
        if values.len() != valid_names.len() {
            return Err(Error::Invalid);
        }
        self.deliver(
            sender,
            Frame {
                ticket: confirmed.ticket.clone(),
                expected_revision: confirmed.expected_revision,
                values,
            },
            Some(previous_revision),
        )
    }

    fn deliver(&self, sender: Sender, frame: Frame, restore: Option<u64>) -> Result<Receipt> {
        self.execute(
            sender,
            frame,
            restore,
            true,
            move |receiver, path, frame| {
                let (_, state) = receiver.open()?;
                let file = state
                    .targets
                    .get(&path)
                    .and_then(|t| t.file.as_ref())
                    .ok_or(Error::Invalid)?;
                let Ok(dir) = Directory::verified(&path, file, receiver.tag_key(false)?) else {
                    return Ok(Outcome::Rejected);
                };
                let Ok(bytes) = file.replacement(&dir, &frame, restore, receiver.now()?) else {
                    return Ok(Outcome::Rejected);
                };
                let stamp = dir.stage(&bytes, file.revision() + 1)?;
                let since = receiver.now()?;
                if restore.is_some() && file.previous.as_ref().is_none_or(|old| old.expired(since))
                {
                    dir.remove(&dir.stage)?;
                    return Ok(Outcome::Rejected);
                }
                // Persist both possible inode identities before the exchange.
                {
                    let (journal, mut latest) = receiver.open()?;
                    let (_, target) = latest.resolve(&frame.ticket.target_id)?;
                    if target.records.last().is_none_or(|record| {
                        record.phase != crate::Phase::Prepared
                            || record.intent.generation != frame.ticket.generation
                    }) {
                        return Err(Error::Conflict);
                    }
                    let binding = target.file.as_mut().ok_or(Error::Invalid)?;
                    binding.pending = Some(Version {
                        stamp: stamp.clone(),
                        since,
                    });
                    journal.commit(&latest, "file-intent")?;
                }
                dir.exchange(file, &stamp)?;
                Ok(Outcome::Applied)
            },
        )
    }

    // The caller owns the deadline. A stalled worker retains its target
    // lock until it actually stops. No service I/O holds the journal lock.
    pub(super) fn bounded<T: Send + 'static>(
        &self,
        work: impl FnOnce(Self) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let worker = self.clone();
        std::thread::Builder::new().spawn(move || {
            let _ = tx.send(work(worker));
        })?;
        rx.recv_timeout(self.effect_limit)
            .map_err(|_| Error::Unknown)?
    }

    /// Invoke at startup and from a persistent timer even during idle periods.
    /// A failed target must not prevent expiration on the remaining targets.
    pub fn maintain(&self) -> Result<()> {
        let (_, state) = self.open()?;
        let mut seen = BTreeSet::new();
        let (tx, rx) = std::sync::mpsc::channel();
        let mut outstanding = 0;
        let mut result = Ok(());
        for (alias, path) in state.aliases {
            if seen.insert(path) {
                let worker = self.clone();
                let tx = tx.clone();
                let started = std::thread::Builder::new().spawn(move || {
                    let attempt = worker
                        .guard_for(&alias, std::time::Duration::ZERO)
                        .and_then(|_lock| worker.maintain_locked(&alias));
                    let _ = tx.send(attempt);
                });
                if started.is_ok() {
                    outstanding += 1;
                } else {
                    result = Err(Error::Unavailable);
                }
            }
        }
        drop(tx);
        let start = std::time::Instant::now();
        for _ in 0..outstanding {
            match rx.recv_timeout(self.effect_limit.saturating_sub(start.elapsed())) {
                Ok(attempt) => result = result.and(attempt),
                Err(_) => return Err(Error::Unknown),
            }
        }
        result
    }

    pub(super) fn maintain_locked(&self, alias: &str) -> Result<()> {
        let (_, mut state) = self.open()?;
        let (path, target) = state.resolve(alias)?;
        let Some(mut file) = target.file.take() else {
            return Ok(());
        };
        #[cfg(test)]
        if let Some(hook) = &self.worker_probe {
            hook(alias);
        }
        let dir = Directory::verified(path, &file, self.tag_key(false)?)?;
        let save = |file: &Binding, step| {
            let (journal, mut latest) = self.open()?;
            latest.resolve(alias)?.1.file = Some(file.clone());
            journal.commit(&latest, step)
        };
        let prepared = target
            .records
            .last()
            .is_some_and(|record| record.phase == crate::Phase::Prepared);
        if file.recover(&dir, prepared)? {
            // Recovery may need the previous inode as evidence. Persist
            // the observed exchange before an overdue deletion can run.
            save(&file, "recovered")?;
        }
        let now = self.now()?;
        if file.expire(&dir, now)? {
            save(&file, "expired")?;
        }
        if file.expire_leftovers(&dir, now)? {
            save(&file, "cleaned")?;
        }
        Ok(())
    }

    /// Owner only. Capture the file state to confirm after inspecting the
    /// inventory. Keep other writers stopped through reconciliation.
    pub fn observe_file(
        &self,
        alias: &str,
        expected_revision: u64,
        names: &[&str],
    ) -> Result<FileObservation> {
        let (_, mut state) = self.open()?;
        let (path, target) = state.resolve(alias)?;
        if target.revision != expected_revision {
            return Err(Error::Conflict);
        }
        let file = target.file.as_ref().ok_or(Error::Invalid)?;
        let path = path.to_owned();
        let file = file.clone();
        let observed = self.bounded(move |worker| {
            let dir = Directory::open(&path, file.uid, &file.id, worker.tag_key(false)?)?;
            let stage = file.inspect_stage(&dir)?;
            Ok(FileObservation {
                stage,
                live: dir.current(expected_revision)?,
                parent: dir.id,
                previous: dir.slot_identity(&dir.previous)?,
            })
        })?;
        observed.live.inventory(names)?;
        Ok(observed)
    }

    fn adopt(
        &self,
        path: String,
        mut file: Binding,
        observed: FileObservation,
        revision: u64,
        prepared: bool,
        guard: crate::TargetGuard,
    ) -> Result<(Binding, crate::TargetGuard)> {
        self.bounded(move |worker| {
            file.parent = observed.parent;
            let key = worker.tag_key(false)?;
            let dir = Directory::verified(&path, &file, key)?;
            if dir.current(observed.live.revision)? != observed.live {
                return Err(Error::Conflict);
            }
            // A restore can retain the directory or reuse its inode. Scan on
            // every owner adoption without extending an unchanged slot's life.
            let mut found = dir.leftovers(&file.id, worker.now()?)?;
            for (slot, entry) in &mut found {
                if let Some(old) = file.leftovers.get(slot)
                    && old.identity == entry.identity
                {
                    entry.since = old.since;
                }
            }
            file.leftovers = found;
            dir.sync_live()?;
            file.reconcile_slots(&dir, &observed, prepared)?;
            file.current =
                Directory::verified(&path, &file, key)?.current(observed.live.revision)?;
            if file.current != observed.live {
                return Err(Error::Conflict);
            }
            file.current.revision = revision;
            #[cfg(test)]
            if let Some(hook) = &worker.worker_probe {
                hook("adopted");
            }
            Ok((file, guard))
        })
    }

    /// Owner only. Close this exact prepared intent without asserting an
    /// outcome. Adopt the confirmed file in the same durable transition.
    pub fn close_and_reconcile_file(
        &self,
        sender: Sender,
        ticket: &Ticket,
        observed: &FileObservation,
    ) -> Result<Receipt> {
        let alias = &ticket.target_id;
        let guard = self.guard_for(alias, std::time::Duration::ZERO)?;
        let (_, mut state) = self.open()?;
        let (path, target) = state.resolve(alias)?;
        let record = target.records.last().ok_or(Error::NotFound)?;
        if !record.intent.matches(sender, ticket) {
            return Err(Error::NotFound);
        }
        if record.phase != crate::Phase::Prepared || target.revision != observed.live.revision {
            return Err(Error::Conflict);
        }
        let sequence = target.next()?;
        let receipt = record.intent.result(Outcome::OwnerClosedUnknown)?;
        let file = target.file.take().ok_or(Error::Invalid)?;
        let (file, _guard) = self.adopt(
            path.to_owned(),
            file,
            observed.clone(),
            receipt.revision,
            true,
            guard,
        )?;
        let (journal, mut latest) = self.open()?;
        let (_, target) = latest.resolve(alias)?;
        let record = target.lookup(sender, ticket)?;
        record.phase = crate::Phase::Closed(receipt.outcome);
        target.sequence = sequence;
        target.revision = receipt.revision;
        target.file = Some(file);
        target.plans.clear();
        journal.commit(&latest, "reconciled")?;
        Ok(receipt)
    }

    /// Owner only, after independently inspecting an out-of-band change.
    /// For a prepared delivery use close_and_reconcile_file. For a known
    /// receipt, close or acknowledge it first.
    pub fn reconcile_file(
        &self,
        alias: &str,
        expected_revision: u64,
        names: &[&str],
    ) -> Result<ReconciledFile> {
        let guard = self.guard_for(alias, std::time::Duration::ZERO)?;
        let (_, mut state) = self.open()?;
        let (path, target) = state.resolve(alias)?;
        if target.blocked() {
            return Err(Error::Busy);
        }
        if target.revision != expected_revision {
            return Err(Error::Conflict);
        }
        let revision = expected_revision.checked_add(1).ok_or(Error::Conflict)?;
        let file = target.file.take().ok_or(Error::Invalid)?;
        let observed = self.observe_file(alias, expected_revision, names)?;
        let (file, _guard) = self.adopt(path.to_owned(), file, observed, revision, false, guard)?;
        let cleanup = file
            .leftovers
            .iter()
            .map(|(slot, old)| (slot.clone(), old.since.saturating_add(DAY)))
            .collect();
        let (journal, mut latest) = self.open()?;
        let (_, target) = latest.resolve(alias)?;
        target.sequence = target.next()?;
        target.revision = revision;
        target.file = Some(file);
        target.plans.clear();
        journal.commit(&latest, "reconciled")?;
        Ok(ReconciledFile { revision, cleanup })
    }
}
