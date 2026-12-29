//! Internal codec probe for compat/adapter.py. Synthetic input only.
//! No file access. Keep diagnostics separate from the binary reply.
use keepass::{Database, DatabaseKey, config::KdfConfig};
use neotales_keepass::{
    KdbxCredentials, KdbxFile, KdbxKeyFile, KdbxReadLimits, KdbxUuid, KdbxWriteOptions,
};
use ov_kdbx::model::{Argon2Type, Cipher, Compression, KdbxVersion, Kdf, Uuid};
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
}

fn component(input: &mut impl Read) -> Result<Vec<u8>> {
    let mut length = [0; 4];
    input.read_exact(&mut length).map_err(|_| "frame")?;
    let mut bytes = vec![0; u32::from_le_bytes(length) as usize];
    input.read_exact(&mut bytes).map_err(|_| "frame")?;
    Ok(bytes)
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
            Operation::Open => Ok(vec![]),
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
            Operation::Open => Ok(vec![]),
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
            Operation::Open => Ok(vec![]),
            Operation::Read(id, name) => {
                let entry =
                    ov_kdbx::entries::find_entry(&db.root, Uuid::from_bytes(*id)).ok_or("entry")?;
                Ok(entry.field(name).ok_or("field")?.value.as_bytes().to_vec())
            }
            Operation::Save => {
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

fn run() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let candidate = args.next().ok_or("candidate")?;
    let request = Request::receive(&args.next().ok_or("operation")?)?;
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
