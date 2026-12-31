//! Prepares a new version of a database through the codec contract, in
//! memory only.
use pepper_vault_codec::{Codec, Edit, Key, Refusal};
use std::fmt;

/// Where a save stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Also a database that opened but is read-only.
    Open,
    Edit,
    Encode,
    Check,
    /// The check repeated on what was reread from disk.
    Reread,
}

/// The codec refused at one step. Nothing was prepared.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Failure {
    pub step: Step,
    pub refusal: Refusal,
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let step = match self.step {
            Step::Open => "open",
            Step::Edit => "edit",
            Step::Encode => "encode",
            Step::Check => "check",
            Step::Reread => "reread",
        };
        write!(f, "{step}: {}", self.refusal)
    }
}

impl std::error::Error for Failure {}

/// A new version that the codec has checked. Only [`prepare`] makes one.
pub struct Prepared<S> {
    snapshot: S,
    file: Vec<u8>,
}

impl<S> Prepared<S> {
    /// What the new file must hold when it is reread from disk.
    pub fn snapshot(&self) -> &S {
        &self.snapshot
    }

    /// The encrypted bytes to write.
    pub fn file(&self) -> &[u8] {
        &self.file
    }

    pub(crate) fn into_snapshot(self) -> S {
        self.snapshot
    }
}

/// Open `base`, change it and return the checked bytes of the new version.
/// `now` is the time of the change in Unix seconds.
pub fn prepare<C: Codec>(
    codec: &C,
    key: &Key,
    base: &[u8],
    edits: &[Edit],
    now: i64,
) -> Result<Prepared<C::Snapshot>, Failure> {
    let opened = writable(codec, key, base)?;
    let snapshot = codec.edit(&opened, edits, now).map_err(at(Step::Edit))?;
    encrypted(codec, key, snapshot)
}

/// Open `base` with `former` and return the checked bytes of the same content
/// that `new` opens.
pub(crate) fn rekey<C: Codec>(
    codec: &C,
    former: &Key,
    new: &Key,
    base: &[u8],
) -> Result<Prepared<C::Snapshot>, Failure> {
    encrypted(codec, new, writable(codec, former, base)?)
}

fn at(step: Step) -> impl Fn(Refusal) -> Failure {
    move |refusal| Failure { step, refusal }
}

fn writable<C: Codec>(codec: &C, key: &Key, base: &[u8]) -> Result<C::Snapshot, Failure> {
    let opened = codec.open(base, key).map_err(at(Step::Open))?;
    match codec.read_only(&opened) {
        Some(cause) => Err(at(Step::Open)(cause.into())),
        None => Ok(opened),
    }
}

fn encrypted<C: Codec>(
    codec: &C,
    key: &Key,
    snapshot: C::Snapshot,
) -> Result<Prepared<C::Snapshot>, Failure> {
    let file = codec.encode(&snapshot, key).map_err(at(Step::Encode))?;
    codec
        .check(&file, key, &snapshot)
        .map_err(at(Step::Check))?;
    Ok(Prepared { snapshot, file })
}
