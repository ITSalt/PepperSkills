//! Internal codec probe for compat/adapter.py. Synthetic input only.
//! No file access. Keep diagnostics separate from the binary reply.
mod edit;

use keepass::{Database, DatabaseKey, config::KdfConfig};
use neotales_keepass::{
    KdbxCredentials, KdbxFile, KdbxKeyFile, KdbxReadLimits, KdbxUuid, KdbxWriteOptions,
};
use ov_kdbx::model::{Argon2Type, Cipher, Compression, Group, KdbxVersion, Kdf, Uuid};
use sha2::{Digest, Sha256};
use std::io::{self, Read, Write};
use std::process::ExitCode;

type Result<T> = std::result::Result<T, &'static str>;

struct Request {
    password: String,
    keyfile: Vec<u8>,
    data: Vec<u8>,
    operation: Operation,
}

enum Operation {
    Open,
    Read([u8; 16], String),
    Save,
    /// Apply this script, then save. See edit.rs.
    Edit(Vec<u8>),
}

fn component(input: &mut impl Read) -> Result<Vec<u8>> {
    let mut length = [0; 4];
    input.read_exact(&mut length).map_err(|_| "frame")?;
    let mut bytes = vec![0; u32::from_le_bytes(length) as usize];
    input.read_exact(&mut bytes).map_err(|_| "frame")?;
    Ok(bytes)
}

/// Everything that a read could release: live entries and their fields.
///
/// Leaves the process only as one digest. compat/policy.py computes the same
/// from its own reading, and the adapter releases nothing unless they match.
#[derive(Default)]
struct Listing(Vec<[u8; 32]>);

impl Listing {
    fn add(&mut self, parts: &[&[u8]]) {
        let mut hash = Sha256::new();
        for part in parts {
            hash.update((part.len() as u64).to_le_bytes());
            hash.update(part);
        }
        self.0.push(hash.finalize().into());
    }

    fn entry(&mut self, id: &[u8; 16]) {
        self.add(&[id]);
    }

    fn field(&mut self, id: &[u8; 16], name: &str, value: &str, protected: bool) {
        self.add(&[id, name.as_bytes(), value.as_bytes(), &[protected.into()]]);
    }

    /// The order of entries and fields does not matter, their number does.
    fn digest(mut self) -> Vec<u8> {
        self.0.sort_unstable();
        Sha256::digest(self.0.concat()).to_vec()
    }
}

// Only the instrumented Linux build pauses. Keep stdin identical to the
// normal codec frame, including EOF. The extra pipe carries acknowledgments.
#[cfg(feature = "memory-trial")]
fn checkpoint(stage: &str) -> Result<()> {
    if let Some(fd) = std::env::var_os("MEMORY_TRIAL_FD") {
        let fd: u32 = fd.to_str().and_then(|s| s.parse().ok()).ok_or("fd")?;
        let mut pipe = std::fs::File::open(format!("/proc/self/fd/{fd}")).map_err(|_| "pipe")?;
        println!("{stage}");
        pipe.read_exact(&mut [0]).map_err(|_| "ack")?;
    }
    Ok(())
}

impl Request {
    fn receive(operation: &str) -> Result<Self> {
        let mut input = io::stdin().lock();
        let password = String::from_utf8(component(&mut input)?).map_err(|_| "password")?;
        let keyfile = component(&mut input)?;
        let operation = match operation {
            "open" => Operation::Open,
            "read" => Operation::Read(
                component(&mut input)?.try_into().map_err(|_| "uuid")?,
                String::from_utf8(component(&mut input)?).map_err(|_| "field")?,
            ),
            "save" => Operation::Save,
            "edit" => Operation::Edit(component(&mut input)?),
            _ => return Err("operation"),
        };
        let mut data = Vec::new();
        input.read_to_end(&mut data).map_err(|_| "input")?;
        Ok(Self {
            password,
            keyfile,
            data,
            operation,
        })
    }

    fn keepass(&self) -> Result<Vec<u8>> {
        let mut key = DatabaseKey::new().with_password(&self.password);
        if !self.keyfile.is_empty() {
            key = key
                .with_keyfile(&mut self.keyfile.as_slice())
                .map_err(|_| "keyfile")?;
        }
        let mut db = Database::open(&mut self.data.as_slice(), key.clone()).map_err(|_| "open")?;
        match &self.operation {
            Operation::Open => {
                let mut listing = Listing::default();
                for entry in db.iter_all_entries() {
                    let id = entry.id().uuid();
                    listing.entry(id.as_bytes());
                    for (name, value) in &entry.fields {
                        listing.field(id.as_bytes(), name, value, value.is_protected());
                    }
                }
                Ok(listing.digest())
            }
            Operation::Read(id, name) => {
                let entry = db.entry(Uuid::from_bytes(*id).into()).ok_or("entry")?;
                Ok(entry.get(name).ok_or("field")?.as_bytes().to_vec())
            }
            Operation::Save => {
                // The outer guard has checked the input Argon2 version.
                let KdfConfig::Argon2id { version, .. } = db.config.kdf_config else {
                    return Err("profile");
                };
                db.config = Default::default();
                db.config.kdf_config = KdfConfig::Argon2id {
                    memory: 64 << 20,
                    iterations: 3,
                    parallelism: 4,
                    version,
                };
                let mut out = Vec::new();
                db.save(&mut out, key).map_err(|_| "save")?;
                Ok(out)
            }
            Operation::Edit(_) => Err("operation"),
        }
    }

    fn neotales(&self) -> Result<Vec<u8>> {
        let mut key = if self.keyfile.is_empty() {
            KdbxCredentials::password(&self.password)
        } else {
            let file = KdbxKeyFile::parse(&self.keyfile).map_err(|_| "keyfile")?;
            KdbxCredentials::with_provider(Some(&self.password), Box::new(file))
        }
        .map_err(|_| "credentials")?;
        let limits = KdbxReadLimits::default()
            .with_max_decompressed_bytes(256 << 20)
            .with_max_binary_bytes(256 << 20)
            .with_max_binary_record_bytes(256 << 20);
        let db =
            KdbxFile::load(self.data.as_slice(), &mut key, &limits).map_err(|e| match e.kind {
                neotales_keepass::KdbxFailureKind::Unsupported => "unsupported",
                neotales_keepass::KdbxFailureKind::ResourceLimit => "limit",
                _ => "open",
            })?;
        match &self.operation {
            Operation::Open => {
                let mut listing = Listing::default();
                let mut groups = vec![&db.root];
                while let Some(group) = groups.pop() {
                    groups.extend(&group.groups);
                    for entry in &group.entries {
                        listing.entry(entry.id.as_bytes());
                        for field in entry.fields() {
                            let value = field.value.reveal_text().map_err(|_| "read")?;
                            let protected = field.protected || field.protect_in_memory;
                            listing.field(entry.id.as_bytes(), field.key(), &value, protected);
                        }
                    }
                }
                Ok(listing.digest())
            }
            Operation::Read(id, name) => {
                let entry = db.find_entry(KdbxUuid::from_bytes(*id)).ok_or("entry")?;
                let value = entry
                    .reveal_field(name)
                    .map_err(|_| "read")?
                    .ok_or("field")?;
                Ok(value.as_bytes().to_vec())
            }
            Operation::Save => {
                if !db.can_save_losslessly() {
                    return Err("lossless-refusal");
                }
                let options = KdbxWriteOptions::recommended().with_argon2(64 << 10, 3, 4);
                let mut out = Vec::new();
                KdbxFile::save(&db, &mut out, &mut key, options, &limits).map_err(|_| "save")?;
                Ok(out)
            }
            Operation::Edit(_) => Err("operation"),
        }
    }

    fn openvireo(&self) -> Result<Vec<u8>> {
        let mut key = ov_kdbx::CompositeKey::new().with_password(&self.password);
        if !self.keyfile.is_empty() {
            key = key.with_key_file(&self.keyfile);
        }
        let mut db = ov_kdbx::read(&self.data, &key).map_err(|_| "open")?;
        #[cfg(feature = "memory-trial")]
        checkpoint("open")?;
        match &self.operation {
            Operation::Open => {
                fn walk(group: &Group, listing: &mut Listing) {
                    for entry in &group.entries {
                        listing.entry(entry.uuid.as_bytes());
                        for f in &entry.strings {
                            listing.field(entry.uuid.as_bytes(), &f.key, &f.value, f.protected);
                        }
                    }
                    group.groups.iter().for_each(|child| walk(child, listing));
                }
                let mut listing = Listing::default();
                walk(&db.root, &mut listing);
                Ok(listing.digest())
            }
            Operation::Read(id, name) => {
                let entry =
                    ov_kdbx::entries::find_entry(&db.root, Uuid::from_bytes(*id)).ok_or("entry")?;
                Ok(entry.field(name).ok_or("field")?.value.as_bytes().to_vec())
            }
            Operation::Save | Operation::Edit(_) => {
                if let Operation::Edit(script) = &self.operation {
                    edit::apply(&mut db, script)?;
                }
                // write() reuses the model salt. Supply fresh OS entropy each time.
                let mut salt = vec![0; 32];
                getrandom::fill(&mut salt).map_err(|_| "entropy")?;
                db.header.version = KdbxVersion { major: 4, minor: 1 };
                db.header.cipher = Cipher::Aes256Cbc;
                db.header.compression = Compression::Gzip;
                db.header.kdf = Kdf::Argon2 {
                    kind: Argon2Type::Id,
                    salt,
                    memory: 64 << 20,
                    iterations: 3,
                    parallelism: 4,
                    version: 19,
                    secret: None,
                    associated_data: None,
                };
                ov_kdbx::write(&db, &key).map_err(|_| "save")
            }
        }
    }
}

/// Argon2id, AES-256-CBC and ChaCha20 for the Python readers where ctypes
/// finds no libcrypto and libargon2, that is outside Linux. These are the
/// crates that the library uses, so there the readers share primitives with
/// it. Their parsing stays separate.
fn primitive(operation: &str) -> Result<Vec<u8>> {
    use aes::cipher::{
        BlockDecryptMut, BlockEncryptMut, KeyIvInit, StreamCipher, StreamCipherSeek,
    };
    use cbc::cipher::block_padding::Pkcs7;
    let mut input = io::stdin().lock();
    let (first, second) = (component(&mut input)?, component(&mut input)?);
    if operation == "derive" {
        let costs = component(&mut input)?;
        let [memory, passes, lanes] = *costs.as_chunks::<4>().0 else {
            return Err("frame");
        };
        let [memory, passes, lanes] = [memory, passes, lanes].map(u32::from_le_bytes);
        let params = argon2::Params::new(memory, passes, lanes, Some(32)).map_err(|_| "kdf")?;
        let mut key = vec![0; 32];
        argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params)
            .hash_password_into(&first, &second, &mut key)
            .map_err(|_| "kdf")?;
        return Ok(key);
    }
    let (key, iv) = (first, second);
    let mut data = Vec::new();
    input.read_to_end(&mut data).map_err(|_| "input")?;
    match operation {
        "encrypt" => Ok(cbc::Encryptor::<aes::Aes256>::new_from_slices(&key, &iv)
            .map_err(|_| "key")?
            .encrypt_padded_vec_mut::<Pkcs7>(&data)),
        "decrypt" => cbc::Decryptor::<aes::Aes256>::new_from_slices(&key, &iv)
            .map_err(|_| "key")?
            .decrypt_padded_vec_mut::<Pkcs7>(&data)
            .map_err(|_| "cipher"),
        // The 16 bytes are the block counter and the nonce, as OpenSSL takes them.
        "stream" => {
            let (counter, nonce) = iv.split_first_chunk::<4>().ok_or("key")?;
            let mut cipher = chacha20::ChaCha20::new_from_slices(&key, nonce).map_err(|_| "key")?;
            cipher
                .try_seek(u64::from(u32::from_le_bytes(*counter)) * 64)
                .map_err(|_| "key")?;
            cipher
                .try_apply_keystream(&mut data)
                .map_err(|_| "cipher")?;
            Ok(data)
        }
        _ => Err("operation"),
    }
}

fn run() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let candidate = args.next().ok_or("candidate")?;
    let operation = args.next().ok_or("operation")?;
    if candidate == "primitive" {
        let output = primitive(&operation)?;
        return io::stdout().lock().write_all(&output).map_err(|_| "output");
    }
    let request = Request::receive(&operation)?;
    let output = match candidate.as_str() {
        "keepass" => request.keepass(),
        "neotales" => request.neotales(),
        "openvireo" => request.openvireo(),
        _ => Err("candidate"),
    }?;
    #[cfg(feature = "memory-trial")]
    {
        drop(request);
        checkpoint("closed")?;
    }
    io::stdout().lock().write_all(&output).map_err(|_| "output")
}

fn main() -> ExitCode {
    std::panic::set_hook(Box::new(|_| {}));
    match std::panic::catch_unwind(run).unwrap_or(Err("panic")) {
        Ok(()) => ExitCode::SUCCESS,
        Err(reason) => {
            eprintln!("{reason}");
            ExitCode::FAILURE
        }
    }
}
