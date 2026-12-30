//! The choice between versions: the file is not what this computer accepted
//! last, or a synchronization has put a copy next to it.
use super::*;
use crate::choosing::{Apart, Kept, Version, doubt, plausible};
use pepper_vault_store::{Comparison, Conflict, Status};

/// So many earlier versions are looked through for the one that both come
/// from. Each of them takes a key derivation.
const EARLIER: usize = 24;

/// The search ends where so many versions before the closest one are farther
/// away. If it has to end sooner, a still closer one can lie before it.
const BEYOND: usize = 4;

/// A version that the owner has to compare with the one in the file.
struct Rival {
    choice: Choice,
    /// The name of its file, if it is a copy next to the database.
    name: Option<String>,
    /// The version that both come from, if the store knows it.
    common: Option<Digest>,
}

/// The two versions that the owner compares.
struct Pair<S> {
    sides: [Version<S>; 2],
    apart: Apart,
    name: Option<String>,
    common: Option<Digest>,
}

/// What both versions have changed since the one that they come from.
struct Common {
    /// Nothing if more than one version can be the common one.
    id: Option<Digest>,
    since: [Apart; 2],
}

fn conflicts(status: &Status) -> Vec<Conflict> {
    let blocks = status.blocks.iter();
    let conflicts = blocks.filter_map(|block| match block {
        Block::Conflict(conflict) => Some(conflict.clone()),
        _ => None,
    });
    conflicts.collect()
}

/// The copies next to the database, by the names of their files.
fn copies(status: &Status) -> Vec<String> {
    let blocks = status.blocks.iter();
    let names = blocks.filter_map(|block| match block {
        Block::ConflictCopy(name) => Some(name.clone()),
        _ => None,
    });
    names.collect()
}

impl<E: Engine, H: Host> Desk<E, H> {
    /// The list of the versions that the owner has not decided about.
    fn undecided(&self, file: &Path) -> Vec<Digest> {
        self.pending(file).map_or(Vec::new(), |list| list.read())
    }

    fn unlisted(&self, file: &Path, ids: &[Digest]) -> bool {
        self.pending(file)
            .is_some_and(|list| list.settle(ids).is_ok())
    }

    /// Those of them that the store still has and that are not in the file.
    fn waiting(&self, file: &Path, status: &Status, now: &Digest) -> Vec<Digest> {
        let mut ids = self.undecided(file);
        ids.retain(|id| {
            let waits = status.waiting.iter().any(|one| one.id == *id);
            id != now && (waits || status.copies.contains(id))
        });
        ids
    }

    pub(super) fn waits(&self, file: &Path, vault: &mut Vault<E>, now: &Digest) -> bool {
        // Mostly there is no list, and the look at the disk can be spared.
        !self.undecided(file).is_empty() && !self.waiting(file, &vault.status(), now).is_empty()
    }

    /// The versions that the owner has decided about. A copy of a
    /// synchronization that was not taken whole stays among those that wait in
    /// the store, and it has a date since the decision.
    pub(super) fn settled(&self, file: &Path, status: &Status) -> Vec<Digest> {
        let dates = self.dates(file).map_or(Vec::new(), |dates| dates.read());
        let waiting = status.waiting.iter().map(|one| one.id);
        let waiting = waiting.filter(|id| dates.iter().any(|(known, _)| known == id));
        let mut ids = status.copies.clone();
        ids.extend(waiting.filter(|id| !status.copies.contains(id)));
        ids
    }

    /// Compare two versions. If the store has no room for another one, those
    /// make room that the owner has decided about, the oldest decision first.
    fn compared(
        &self,
        file: &Path,
        vault: &mut Vault<E>,
        key: &Key,
        [first, second]: [Choice; 2],
    ) -> std::result::Result<Comparison<E::Snapshot>, Error> {
        let side = |choice: &Choice| Side {
            choice: choice.clone(),
            key,
        };
        let full = match vault.compare(side(&first), side(&second)) {
            Err(Error::WaitingFull(ids)) => ids,
            other => return other,
        };
        let dates = self.dates(file).map_or(Vec::new(), |dates| dates.read());
        let open = self.undecided(file);
        let mut dates = dates.iter();
        let oldest = dates.find(|(id, _)| full.contains(id) && !open.contains(id));
        let Some((oldest, _)) = oldest else {
            return Err(Error::WaitingFull(full));
        };
        vault.forget(oldest)?;
        vault.compare(side(&first), side(&second))
    }

    /// What the owner can choose from. If nothing is left to decide, for
    /// example since a copy was moved away, the database opens.
    pub(super) fn versions(&self, inner: &mut Inner<E>, now: Moment) -> Result<Value> {
        let Session::Blocked { file, blocked } = &mut inner.session else {
            return Err(Code::NotOpen.into());
        };
        (blocked.seen, blocked.choosing) = (None, None);
        let status = blocked.vault.status();
        if let Some(block) = status.blocks.iter().find(|block| !choosable(block)) {
            return Err(Error::Blocked(vec![block.clone()]).into());
        }
        let on_disk = status.file.ok_or(Code::FileUnreadable)?;
        let mut answer = json!({ "choice": null, "rows": [], "problems": [] });
        answer["copies"] = json!(copies(&status));
        let mut choices = Vec::new();
        if let Disk::Version(id) = on_disk {
            let waiting = self.waiting(file, &status, &id);
            if status.blocks.is_empty() && waiting.is_empty() {
                return self.resume(inner, now);
            }
            let rivals = rivals(file, &status, id, waiting);
            let (pair, problems) = self.pair(file, blocked, &status, id, rivals)?;
            answer["problems"] = json!(problems);
            if let Some(pair) = pair {
                let rival = pair.sides[1].id;
                let waits = pair.name.is_none() && self.undecided(file).contains(&rival);
                let mut choice = self.pair_up(file, blocked, &status, pair)?;
                // It came up again only since it was on the list: the file has
                // had all of it, and there is nothing to ask the owner.
                let old = blocked.choosing.as_ref().is_some_and(Choosing::old);
                let block = !status.blocks.is_empty();
                if waits && old && !block && self.unlisted(file, &[rival]) {
                    self.note(file, &rival, now);
                    return self.versions(inner, now);
                }
                choices.extend(blocked.choosing.iter().flat_map(Choosing::ids));
                answer["choice"] = choice.take();
            }
        }
        if choices.is_empty() {
            let rows = self.rows(file, blocked, &status, on_disk, &mut choices)?;
            // With a wrong phrase no version opens: ask for it again.
            if !rows.is_empty() && rows.iter().all(|row| row["opens"] == false) {
                let file = file.clone();
                inner.session = Session::Chosen { file, new: false };
                return Err(Code::WrongPhrase.into());
            }
            answer["rows"] = json!(rows);
        }
        blocked.seen = Some(Seen {
            file: on_disk,
            conflicts: conflicts(&status),
            new_registry: status.blocks.contains(&Block::RegistryMissing),
            choices,
        });
        Ok(answer)
    }

    /// Open the first of the other versions that can be compared with the file.
    /// Every other one is kept by the store and waits its turn, so that a copy
    /// can be moved away before it was compared. A copy that cannot be
    /// compared is named with the reason.
    #[allow(clippy::type_complexity)]
    fn pair(
        &self,
        file: &Path,
        blocked: &mut Blocked<E>,
        status: &Status,
        id: Digest,
        rivals: Vec<Rival>,
    ) -> Result<(Option<Pair<E::Snapshot>>, Vec<Value>)> {
        let (mut pair, mut later, mut problems) = (None, Vec::new(), Vec::new());
        for rival in rivals {
            if let (Some(_), Choice::Known(id)) = (&pair, &rival.choice) {
                later.push(*id);
                continue;
            }
            let sides = [Choice::Known(id), rival.choice];
            let found = self.compared(file, &mut blocked.vault, &blocked.key, sides);
            let found = match (found, &rival.name) {
                (Ok(found), _) => found,
                (Err(error), Some(name)) => {
                    let code = Failure::from(error).code;
                    problems.push(json!({ "name": name, "code": code }));
                    continue;
                }
                // Another version may still be good.
                (Err(Error::UnknownVersion(_) | Error::DamagedCopy { .. }), None) => continue,
                (Err(error), None) => return Err(error.into()),
            };
            let second = found.second.id;
            let (one, two) = match found.snapshots {
                [Some(one), Some(two)] => (one, two),
                [None, _] => return Ok((None, problems)),
                [_, None] => {
                    if let Some(name) = rival.name {
                        let refusal = found.second.refusal.ok_or(Code::Internal)?;
                        let code = Failure::from(refusal).code;
                        problems.push(json!({ "name": name, "code": code }));
                        // Its own file stays, so this keeps nothing from the
                        // owner and leaves the room to others.
                        if !status.waiting.iter().any(|one| one.id == second) {
                            let _ = blocked.vault.forget(&second);
                        }
                    }
                    continue;
                }
            };
            if pair.is_some() {
                later.push(second);
                continue;
            }
            let version = |id, snapshot: E::Snapshot| {
                let outline = self.engine.outline(&snapshot)?;
                Ok::<_, Failure>(Version {
                    id,
                    snapshot,
                    outline,
                })
            };
            let sides = [version(id, one)?, version(second, two)?];
            let differences = found.differences?;
            pair = Some(Pair {
                apart: Apart::new(&differences, &sides[0].outline, &sides[1].outline),
                sides,
                name: rival.name,
                common: rival.common,
            });
        }
        if let Some(pair) = &pair {
            later.retain(|id| *id != pair.sides[1].id);
            if let Some(list) = self.pending(file) {
                // A failure is no reason not to go on: only a lock before the
                // choice would then forget that another version is there.
                let _ = list.add(&later);
            }
        }
        Ok((pair, problems))
    }

    /// The choice as the page shows it.
    fn pair_up(
        &self,
        file: &Path,
        blocked: &mut Blocked<E>,
        status: &Status,
        pair: Pair<E::Snapshot>,
    ) -> Result<Value> {
        let accepted = status.accepted.map(|accepted| accepted.id);
        let common = self.common(file, blocked, status, &pair)?;
        let dated = self.dated(file, self.settled(file, status));
        let saved = |id: &Digest| {
            let known = dated.iter().find(|(known, _)| known == id);
            known.and_then(|(_, saved)| *saved)
        };
        let ids = pair.sides.each_ref().map(|side| side.id);
        let writing = conflicts(status).iter().any(|one| one.ours == ids[1]);
        let kinds = [
            match accepted == Some(ids[0]) {
                true => "both",
                false => "file",
            },
            match &pair.name {
                Some(_) => "copy",
                None if accepted == Some(ids[1]) => "accepted",
                None if writing => "own",
                None => "other",
            },
        ];
        let base = common.as_ref().map(|common| {
            let side = ids.iter().position(|id| Some(*id) == common.id);
            json!({ "saved": common.id.and_then(|id| saved(&id)), "side": side })
        });
        let since = common.map(|common| common.since);
        let choosing = Choosing::new(self.engine.clone(), pair.sides, pair.apart, since);
        let mut look = choosing.look()?;
        // If the other version is old, there is nothing to forget: the store
        // tells of the accepted one as long as nothing is decided.
        if !choosing.same()
            && !choosing.old()
            && let Some(list) = self.pending(file)
        {
            let _ = list.add(&ids[1..]);
        }
        blocked.choosing = Some(choosing);
        look["common"] = json!(base);
        look["sides"] = json!([0, 1].map(|side| json!({
            "id": ids[side].to_string(),
            "kind": kinds[side],
            "name": pair.name.as_ref().filter(|_| side == 1),
            "saved": saved(&ids[side]),
        })));
        Ok(look)
    }

    /// The version that both come from. The store knows it for a conflict. If
    /// the file was changed, it is the accepted version, unless another program
    /// has worked on an earlier one: then the file is closer to that. For a copy
    /// next to the database only an earlier version is taken for it. If several
    /// are equally close, what one side has changed last was changed by the other
    /// one too, or that one began later: nobody can tell, so all of them count.
    /// The entries that were deleted for good tell more than the distance does.
    /// In the end `doubt` takes back what only seems to be the change of one side.
    /// Without a common version the owner decides each difference.
    fn common(
        &self,
        file: &Path,
        blocked: &mut Blocked<E>,
        status: &Status,
        pair: &Pair<E::Snapshot>,
    ) -> Result<Option<Common>> {
        let sides = &pair.sides;
        let since = |base: &Version<E::Snapshot>| {
            let one = Apart::of(&self.engine, base, &sides[0])?;
            Ok::<_, Failure>([one, Apart::of(&self.engine, base, &sides[1])?])
        };
        let side = |side: usize| {
            let mut since = [Apart::default(), Apart::default()];
            since[1 - side] = pair.apart.clone();
            let id = Some(sides[side].id);
            Some(Common { id, since })
        };
        let accepted = status.accepted.map(|accepted| accepted.id);
        let ours = conflicts(status);
        // What this program has written, or the owner has accepted here.
        let own = |side: usize| {
            let id = sides[side].id;
            accepted == Some(id) || ours.iter().any(|conflict| conflict.ours == id)
        };
        let strangers = [!own(0), !own(1)];
        // The version that comes from elsewhere.
        let foreign = usize::from(strangers[1] || !strangers[0]);
        // The versions that count as the common one, apart from the sides.
        let mut bases = Vec::new();
        let (mut best, mut closest);
        if let Some(id) = pair.common {
            let Some(base) = self.opened_versions(file, blocked, &[id])?.pop() else {
                return Ok(None);
            };
            let since = since(&base)?;
            closest = since[foreign].distance;
            best = Some(Common {
                id: Some(id),
                since,
            });
            bases.push(base);
        } else {
            if accepted.is_none() {
                return Ok(None);
            }
            // The store has had it before, and not only since it waits.
            let id = sides[foreign].id;
            if status.copies.contains(&id) && !self.undecided(file).contains(&id) {
                return Ok(side(foreign));
            }
            closest = pair.apart.distance;
            best = match foreign {
                0 => side(1),
                _ => None,
            };
        }
        let earlier = self.dated(file, status.copies.clone()).into_iter();
        let earlier = earlier.map(|(id, _)| id);
        let earlier: Vec<_> = earlier
            .filter(|id| sides.iter().all(|side| side.id != *id) && pair.common != Some(*id))
            .collect();
        let (mut farther, mut kept) = (0, Vec::new());
        for ids in earlier[..earlier.len().min(EARLIER)].chunks(2) {
            if farther >= BEYOND {
                break;
            }
            for version in self.opened_versions(file, blocked, ids)? {
                farther += 1;
                let since = since(&version)?;
                kept.push(Kept {
                    since: since.clone(),
                    newer: false,
                });
                if !plausible(&self.engine, &version, sides) {
                    continue;
                }
                let distance = since[foreign].distance;
                if distance <= closest {
                    farther = 0;
                }
                if distance < closest {
                    closest = distance;
                    best = Some(Common {
                        id: Some(version.id),
                        since,
                    });
                    bases.clear();
                } else if distance == closest
                    && let Some(best) = &mut best
                {
                    let mut more = since.into_iter();
                    best.since.iter_mut().for_each(|one| {
                        one.join(more.next().unwrap_or_default());
                    });
                    best.id = None;
                } else {
                    continue;
                }
                // The latest come first.
                bases.push(version);
                let before = kept.len() - 1;
                kept[..before].iter_mut().for_each(|one| one.newer = true);
            }
        }
        // Without the end of the search nobody knows what is before it.
        let mut best = best.filter(|_| farther >= BEYOND || earlier.len() <= EARLIER);
        if let Some(best) = &mut best {
            let (engine, since) = (&self.engine, &mut best.since);
            if doubt(engine, sides, &pair.apart, since, &bases, &kept, strangers)? {
                best.id = None;
            }
        }
        Ok(best)
    }

    /// One or two kept versions, without those that do not open.
    fn opened_versions(
        &self,
        file: &Path,
        blocked: &mut Blocked<E>,
        ids: &[Digest],
    ) -> Result<Vec<Version<E::Snapshot>>> {
        let [first, .., last] = [ids[0], ids[0], *ids.last().ok_or(Code::Internal)?];
        let sides = [Choice::Known(first), Choice::Known(last)];
        let found = match self.compared(file, &mut blocked.vault, &blocked.key, sides) {
            Ok(found) => found,
            // One is lost: the other one may be good.
            Err(Error::UnknownVersion(_) | Error::DamagedCopy { .. }) => {
                let mut found = Vec::new();
                for id in ids.iter().filter(|_| ids.len() > 1) {
                    found.extend(self.opened_versions(file, blocked, &[*id])?);
                }
                return Ok(found);
            }
            Err(error) => return Err(error.into()),
        };
        let mut versions = Vec::new();
        for (id, snapshot) in ids.iter().zip(found.snapshots) {
            if let Some(snapshot) = snapshot {
                versions.push(Version {
                    id: *id,
                    outline: self.engine.outline(&snapshot)?,
                    snapshot,
                });
            }
        }
        Ok(versions)
    }

    /// Without two versions that open: each one that is there, against the
    /// accepted one.
    fn rows(
        &self,
        file: &Path,
        blocked: &mut Blocked<E>,
        status: &Status,
        on_disk: Disk,
        choices: &mut Vec<Digest>,
    ) -> Result<Vec<Value>> {
        let accepted = status.accepted.map(|accepted| accepted.id);
        let mut ids = Vec::new();
        if let Disk::Version(id) = on_disk {
            ids.push(id);
        }
        ids.extend(accepted);
        for conflict in conflicts(status) {
            ids.push(conflict.ours);
            ids.extend(&conflict.theirs);
        }
        let dated = self.dated(file, status.copies.clone());
        let mut rows = Vec::new();
        let look = |blocked: &mut Blocked<E>, id: Digest| -> Result<Option<Value>> {
            let mut compared = None;
            // Without the accepted version there is nothing to compare with.
            for base in [accepted.unwrap_or(id), id] {
                let sides = [Choice::Known(base), Choice::Known(id)];
                match self.compared(file, &mut blocked.vault, &blocked.key, sides) {
                    Ok(found) => {
                        compared = Some((base, found));
                        break;
                    }
                    // Another version may still be good.
                    Err(Error::UnknownVersion(_) | Error::DamagedCopy { .. }) => (),
                    Err(error) => return Err(error.into()),
                }
            }
            let Some((base, compared)) = compared else {
                return Ok(None);
            };
            let refusal = compared.second.refusal;
            let mut row = json!({
                "id": id.to_string(),
                "on_disk": on_disk == Disk::Version(id),
                "accepted": accepted == Some(id),
                "opens": refusal.is_none(),
                "damaged": refusal.is_some_and(|refusal| refusal.reason == Reason::Damaged),
                "saved": dated.iter().find(|(known, _)| *known == id).and_then(|(_, saved)| *saved),
            });
            if accepted == Some(base)
                && let Ok(differences) = &compared.differences
            {
                count(differences, &mut row);
            }
            Ok(Some(row))
        };
        for id in ids {
            if choices.contains(&id) {
                continue;
            }
            if let Some(row) = look(blocked, id)? {
                choices.push(id);
                rows.push(row);
            }
        }
        // The file is of no use, and neither is the copy of the accepted
        // version: offer the latest one that can be read.
        let good = |row: &Value| row["opens"] == true || row["accepted"] == true;
        if !rows.iter().any(good) {
            for (id, _) in &dated {
                if choices.contains(id) {
                    continue;
                }
                if let Some(row) = look(blocked, *id)? {
                    choices.push(*id);
                    rows.push(row);
                    break;
                }
            }
        }
        Ok(rows)
    }

    /// Take one version whole. Until the store has confirmed it, both stay on the
    /// list of those that wait: another program can replace the file meanwhile.
    pub(super) fn decide(
        &self,
        inner: &mut Inner<E>,
        version: &str,
        drops: bool,
        now: Moment,
    ) -> Result<()> {
        let Session::Blocked { file, blocked } = &mut inner.session else {
            return Err(Code::NotOpen.into());
        };
        let accept = Digest::parse(version).ok_or(Code::Internal)?;
        let seen = blocked.seen.as_ref().ok_or(Code::Internal)?;
        if !seen.choices.contains(&accept) {
            return Err(Code::Internal.into());
        }
        let choosing = blocked.choosing.as_ref();
        if !drops && choosing.is_some_and(|choosing| choosing.loses(&accept)) {
            return Err(Code::ChoiceAttachment.into());
        }
        // Only those that open: another one could not be compared later.
        let both = choosing.map(Choosing::ids);
        if let Some(both) = &both {
            let list = self.pending(file).ok_or(Code::FolderMissing)?;
            let added = list.add(both);
            added.map_err(|error| Failure::new(Code::Disk, error))?;
        }
        let decision = Decision {
            accept,
            replacing: Some(seen.file),
            conflicts: seen.conflicts.clone(),
            new_registry: seen.new_registry,
        };
        let opened = match blocked.vault.decide(&blocked.key, &decision) {
            Ok(opened) => opened,
            Err(error) => {
                // Unless nothing was tried, for example because a copy is still
                // there, the owner looks again before the next choice.
                if !matches!(error, Error::Blocked(_)) {
                    (blocked.seen, blocked.choosing) = (None, None);
                }
                if let (true, Some(both)) = (confirmed(&error), &both) {
                    self.unlisted(file, both);
                }
                return Err(error.into());
            }
        };
        let done = seen.choices.clone();
        self.done(inner, &done, opened, now)
    }

    /// Write the new version that the owner has confirmed: accept its foundation
    /// and save the edits. Until the store has confirmed them, both versions stay
    /// on the list of those that wait, whatever happens.
    pub(super) fn write_choice(
        &self,
        inner: &mut Inner<E>,
        plan: u64,
        drops: &[usize],
        now: Moment,
    ) -> Result<()> {
        let Session::Blocked { file, blocked } = &mut inner.session else {
            return Err(Code::NotOpen.into());
        };
        let Blocked {
            vault,
            key,
            seen: Some(seen),
            choosing: Some(choosing),
            ..
        } = &mut **blocked
        else {
            return Err(Code::Internal.into());
        };
        let ids = choosing.ids();
        let (foundation, edits) = choosing.confirmed(plan, drops)?;
        let list = self.pending(file).ok_or(Code::FolderMissing)?;
        let disk = |error| Failure::new(Code::Disk, error);
        list.add(&ids).map_err(disk)?;
        let decision = Decision {
            accept: ids[foundation],
            replacing: Some(seen.file),
            conflicts: seen.conflicts.clone(),
            new_registry: seen.new_registry,
        };
        let mut saving = false;
        let written = vault.decide(key, &decision).and_then(|opened| {
            if edits.is_empty() {
                return Ok(opened);
            }
            saving = true;
            vault.save(key, &opened.accepted, edits, now.unix())
        });
        let error = match written {
            Ok(opened) => return self.done(inner, &ids, opened, now),
            Err(error) => error,
        };
        // The new version is there, in the file or in the copies.
        let made = saving
            && matches!(
                error,
                Error::Conflict(_)
                    | Error::ChangedAfter { .. }
                    | Error::Unaccepted { .. }
                    | Error::Uncertain { .. }
                    | Error::AfterAcceptance { .. }
            );
        let finished = matches!(error, Error::AfterAcceptance { .. });
        let accepted = confirmed(&error);
        let mut failure = Failure::from(error);
        if made {
            // Otherwise the owner may have to choose again, from the new one too.
            if accepted {
                let _ = list.settle(&ids);
            }
            if finished && let Ok(opened) = vault.read(key) {
                self.done(inner, &ids, opened, now)?;
                return Err(failure);
            }
            if failure.code == Code::ChangedElsewhere {
                failure.code = Code::ChoiceChanged;
            }
            (blocked.seen, blocked.choosing) = (None, None);
            return Err(failure);
        }
        let status = vault.status();
        let holds = ids
            .iter()
            .position(|id| status.file == Some(Disk::Version(*id)));
        let known = conflicts(&status)
            .iter()
            .all(|conflict| seen.conflicts.contains(conflict));
        match holds.filter(|_| known) {
            Some(side) => {
                seen.file = Disk::Version(ids[side]);
                failure.holds = Some(side);
                failure.saved = Saved::No;
            }
            // Another program was faster: compare anew.
            None => (blocked.seen, blocked.choosing) = (None, None),
        }
        Err(failure)
    }

    /// The owner has decided about these versions, and the store has carried it
    /// out. The next one that waits comes up, or the database opens.
    fn done(
        &self,
        inner: &mut Inner<E>,
        ids: &[Digest],
        opened: Opened<E::Snapshot>,
        now: Moment,
    ) -> Result<()> {
        let Session::Blocked { file, blocked } = &mut inner.session else {
            return Err(Code::Internal.into());
        };
        // What this program saved has its date. The others are new to it.
        for id in ids.iter().filter(|id| **id != opened.accepted.id) {
            self.note(file, id, now);
        }
        if let Some(list) = self.pending(file) {
            let _ = list.settle(ids);
        }
        (blocked.seen, blocked.choosing) = (None, None);
        if self.waits(file, &mut blocked.vault, &opened.accepted.id) {
            self.note(file, &opened.accepted.id, now);
            return Ok(());
        }
        self.reopen(inner, opened, now)
    }

    /// Nothing is left to decide.
    fn resume(&self, inner: &mut Inner<E>, now: Moment) -> Result<Value> {
        let Session::Blocked { file, blocked } = &mut inner.session else {
            return Err(Code::NotOpen.into());
        };
        let opened = match blocked.vault.read(&blocked.key) {
            Ok(opened) => opened,
            Err(error) => {
                let failure = Failure::from(error);
                if failure.code == Code::WrongPhrase {
                    let file = file.clone();
                    inner.session = Session::Chosen { file, new: false };
                }
                return Err(failure);
            }
        };
        self.reopen(inner, opened, now)?;
        Ok(self.state(inner))
    }

    fn reopen(&self, inner: &mut Inner<E>, opened: Opened<E::Snapshot>, now: Moment) -> Result<()> {
        let session = std::mem::replace(&mut inner.session, Session::Start);
        let Session::Blocked { file, blocked } = session else {
            return Err(Code::Internal.into());
        };
        let Blocked {
            vault,
            key,
            importing,
            ..
        } = *blocked;
        let mut open = Box::new(Open::new(&self.engine, vault, key, opened)?);
        open.importing = importing;
        // The chosen version can be the one with the import in it.
        if holds_import(&open) {
            open.importing = None;
        }
        self.opened(inner, file, open, now);
        Ok(())
    }
}

/// The store has accepted the version all the same.
fn confirmed(error: &Error) -> bool {
    matches!(
        error,
        Error::AfterAcceptance { .. } | Error::ChangedAfter { .. }
    )
}

/// Every version that the owner has to compare with the one in the file, the
/// accepted one first.
fn rivals(file: &Path, status: &Status, now: Digest, waiting: Vec<Digest>) -> Vec<Rival> {
    let conflicts = conflicts(status);
    let known = |id: Digest, common| Rival {
        choice: Choice::Known(id),
        name: None,
        common,
    };
    let mut ids = vec![now];
    let mut rivals = Vec::new();
    let mut add = |id: Digest, common| {
        if !ids.contains(&id) {
            ids.push(id);
            rivals.push(known(id, common));
        }
    };
    // The version that a conflict began with is in all of its versions.
    let begun = |id: &Digest| conflicts.iter().any(|one| one.base == *id);
    if let Some(accepted) = status.accepted.filter(|accepted| !begun(&accepted.id)) {
        add(accepted.id, None);
    }
    for conflict in &conflicts {
        add(conflict.ours, Some(conflict.base));
        for id in &conflict.theirs {
            add(*id, Some(conflict.base));
        }
    }
    for id in waiting {
        add(id, None);
    }
    let folder = file.parent().unwrap_or(file);
    rivals.extend(copies(status).into_iter().map(|name| Rival {
        choice: Choice::Other(folder.join(&name)),
        name: Some(name),
        common: None,
    }));
    rivals
}
