//! Shared harness. Each target repairs authentication, so
//! mutated input reaches the parser behind it, then calls only the public API
//! that the codec probe uses. Synthetic data only.
mod mutate;

use aes::cipher::{BlockEncryptMut, KeyIvInit, StreamCipher};
use hmac::{Hmac, Mac};
use ov_kdbx::model::{Argon2Type, Cipher, Database, Entry, Group, Header, Kdf, XmlElement};
use sha2::{Digest, Sha256, Sha512};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::sync::{LazyLock, Mutex};

pub const PASSWORD: &str = "synthetic-trial";
const SIGNATURE: &[u8] = &[0x03, 0xd9, 0xa2, 0x9a, 0x67, 0xfb, 0x4b, 0xb5];
const AES: &[u8] = &[
    0x31, 0xc1, 0xf2, 0xe6, 0xbf, 0x71, 0x43, 0x50, 0xbe, 0x58, 0x05, 0x21, 0x6a, 0xfc, 0x5a, 0xff,
];
const AES_KDF: &[u8] = &[
    0xc9, 0xd9, 0xf3, 0x9a, 0x62, 0x8a, 0x44, 0x60, 0xbf, 0x74, 0x0d, 0x08, 0xc1, 0x8a, 0x4f, 0xea,
];

// ---- Counters: outcomes by reason, written to $FUZZ_STATS while running.

struct Stats {
    runs: u64,
    outcomes: BTreeMap<String, u64>,
}

static STATS: Mutex<Stats> = Mutex::new(Stats {
    runs: 0,
    outcomes: BTreeMap::new(),
});

/// Counts one outcome. Keeps the fixed part of a message, never input text.
fn count(stage: &str, message: &str) {
    let fixed: String = message
        .chars()
        .take_while(|c| c.is_ascii_alphabetic() || matches!(c, ' ' | '\'' | ','))
        .take(48)
        .collect();
    let mut stats = STATS.lock().unwrap_or_else(|e| e.into_inner());
    *stats
        .outcomes
        .entry(format!("{stage}: {}", fixed.trim()))
        .or_default() += 1;
}

fn finish_run() {
    let mut stats = STATS.lock().unwrap_or_else(|e| e.into_inner());
    stats.runs += 1;
    let every = if std::env::var_os("FUZZ_STATS_ALL").is_some() {
        1
    } else {
        1 << 10
    };
    if stats.runs % every == 0
        && let Some(path) = std::env::var_os("FUZZ_STATS")
    {
        let mut text = format!("runs\t{}\n", stats.runs);
        for (name, n) in &stats.outcomes {
            text += &format!("{name}\t{n}\n");
        }
        let _ = std::fs::write(path, text);
    }
}

// ---- Findings already in fuzz-report.txt, skipped so a run can get past them.
// FUZZ_ALL=1 disables the skips and reproduces them.

static SKIP: LazyLock<bool> = LazyLock::new(|| std::env::var_os("FUZZ_ALL").is_none());

/// argon2 0.5.3 multiplies the lane count by 8 before checking its range.
fn known_lanes(kdf: &Kdf) -> bool {
    *SKIP && matches!(kdf, Kdf::Argon2 { parallelism, .. } if *parallelism >= 1 << 29)
}

/// parse_time subtracts the epoch offset from any i64.
fn known_time(xml: &[u8]) -> bool {
    *SKIP
        && xml.split(|b| matches!(b, b'<' | b'>')).any(|text| {
            let text = text.trim_ascii();
            text.len() == 12 && text.ends_with(b"=") && {
                let digit = |b: u8| BASE64.iter().position(|c| *c == b).unwrap_or(0) as u64;
                let last = |i: usize| digit(text[i]);
                // Byte 7 of the little-endian value holds the sign.
                let top = (last(9) << 4 | last(10) >> 2) & 0xff;
                let next = (last(8) << 2 | last(9) >> 4) & 0xff;
                top == 0x80 && next == 0
            }
        })
}

/// The reader keeps characters that XML 1.0 forbids and the writer drops them.
fn known_controls(db: &Database) -> bool {
    // Debug output escapes them as \0 or \u{..}.
    let text = format!(
        "{:?}",
        (&db.meta, &db.root, &db.unknown_file, &db.unknown_root)
    );
    *SKIP
        && (text.contains("\\0")
            || text.split("\\u{").skip(1).any(|rest| {
                let code = rest.split('}').next().unwrap_or_default();
                u32::from_str_radix(code, 16).is_ok_and(|c| c < 0x20 || c == 0xfffe || c == 0xffff)
            }))
}

/// Names are read without the first prefix and written back as they are, so one
/// with a second colon changes on every save or stops being readable.
fn known_names(db: &Database) -> bool {
    fn odd(list: &[XmlElement]) -> bool {
        list.iter().any(|e| {
            e.name.contains(':')
                || e.attributes.iter().any(|(k, _)| k.contains(':'))
                || odd(&e.children)
        })
    }
    fn entry(e: &Entry) -> bool {
        odd(&e.unknown)
            || e.auto_type.as_ref().is_some_and(|a| odd(&a.unknown))
            || e.history.iter().any(entry)
    }
    fn group(g: &Group) -> bool {
        odd(&g.unknown) || g.entries.iter().any(entry) || g.groups.iter().any(group)
    }
    *SKIP
        && (odd(&db.unknown_file)
            || odd(&db.unknown_root)
            || odd(&db.meta.unknown)
            || group(&db.root))
}

// ---- Container: the same construction as compat/container.py.

fn sha(parts: &[&[u8]]) -> [u8; 32] {
    let mut h = Sha256::new();
    parts.iter().for_each(|p| h.update(p));
    h.finalize().into()
}

fn composite() -> [u8; 32] {
    sha(&[&sha(&[PASSWORD.as_bytes()])])
}

fn mac(index: u64, base: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    let key = Sha512::new()
        .chain_update(index.to_le_bytes())
        .chain_update(base)
        .finalize();
    let mut m = <Hmac<Sha256> as Mac>::new_from_slice(&key).unwrap();
    parts.iter().for_each(|p| m.update(p));
    m.finalize().into_bytes().into()
}

fn aes_kdf(seed: &[u8], rounds: u64) -> Option<[u8; 32]> {
    use aes::cipher::{BlockEncrypt, KeyInit};
    let cipher = aes::Aes256::new_from_slice(seed).ok()?;
    let mut raw = composite();
    for _ in 0..rounds {
        for half in raw.chunks_exact_mut(16) {
            cipher.encrypt_block(aes::Block::from_mut_slice(half));
        }
    }
    Some(sha(&[&raw]))
}

enum Derived {
    Key([u8; 32]),
    /// The library refuses these parameters before or during derivation.
    Refused,
    /// Legal but slow. Measured separately, see fuzz-report.txt.
    Expensive,
}

fn derive(kdf: &Kdf) -> Derived {
    if ov_kdbx::check_kdf_limits(kdf).is_err() {
        return Derived::Refused;
    }
    match kdf {
        Kdf::AesKdf { rounds, .. } if *rounds > 64 => Derived::Expensive,
        Kdf::AesKdf { rounds, seed } => {
            aes_kdf(seed, *rounds).map_or(Derived::Refused, Derived::Key)
        }
        Kdf::Argon2 {
            memory, iterations, ..
        } if *memory > 256 << 10 || *iterations > 4 => Derived::Expensive,
        Kdf::Argon2 {
            kind,
            salt,
            memory,
            iterations,
            parallelism,
            version,
            secret,
            associated_data,
        } => {
            let algorithm = match kind {
                Argon2Type::D => argon2::Algorithm::Argon2d,
                Argon2Type::Id => argon2::Algorithm::Argon2id,
            };
            let derived = || {
                let version = argon2::Version::try_from(*version).ok()?;
                let mut params = argon2::ParamsBuilder::new();
                params
                    .m_cost((*memory / 1024) as u32)
                    .t_cost(*iterations as u32);
                params.p_cost(*parallelism).output_len(32);
                if let Some(data) = associated_data {
                    params.data(argon2::AssociatedData::new(data).ok()?);
                }
                let params = params.build().ok()?;
                let secret = secret.as_deref().unwrap_or_default();
                let context =
                    argon2::Argon2::new_with_secret(secret, algorithm, version, params).ok()?;
                let mut out = [0; 32];
                context
                    .hash_password_into(&composite(), salt, &mut out)
                    .ok()?;
                Some(out)
            };
            derived().map_or(Derived::Refused, Derived::Key)
        }
        Kdf::Other(_) => Derived::Refused,
    }
}

fn encrypt(cipher: Cipher, key: &[u8; 32], iv: &[u8], data: &mut [u8]) {
    match cipher {
        // The padding is part of the input. Partial blocks stay as they are.
        Cipher::Aes256Cbc => {
            if let Ok(mut e) = cbc::Encryptor::<aes::Aes256>::new_from_slices(key, iv) {
                for block in data.chunks_exact_mut(16) {
                    e.encrypt_block_mut(aes::Block::from_mut_slice(block));
                }
            }
        }
        Cipher::ChaCha20 => {
            if let Ok(mut c) = chacha20::ChaCha20::new_from_slices(key, iv) {
                c.apply_keystream(data);
            }
        }
        _ => {}
    }
}

/// Offsets of the last value of each outer field, and the end of the header.
fn walk(data: &[u8], wide: bool) -> Option<(BTreeMap<u8, std::ops::Range<usize>>, usize)> {
    let mut fields = BTreeMap::new();
    let mut pos = 12;
    loop {
        let id = *data.get(pos)?;
        let (size, start) = if wide {
            (
                u32::from_le_bytes(data.get(pos + 1..pos + 5)?.try_into().unwrap()) as usize,
                pos + 5,
            )
        } else {
            (
                u16::from_le_bytes(data.get(pos + 1..pos + 3)?.try_into().unwrap()) as usize,
                pos + 3,
            )
        };
        pos = start.checked_add(size)?;
        data.get(start..pos)?;
        if id == 0 {
            return Some((fields, pos));
        }
        fields.insert(id, start..pos);
    }
}

/// Splits `file[pos..]` into (mac, size, body) records that fit.
fn records(file: &[u8], mut pos: usize, lead: usize) -> Vec<(usize, std::ops::Range<usize>)> {
    let mut found = Vec::new();
    while let Some(size) = file.get(pos + lead..pos + lead + 4) {
        let start = pos + lead + 4;
        let end = start.saturating_add(u32::from_le_bytes(size.try_into().unwrap()) as usize);
        if end > file.len() {
            break;
        }
        found.push((pos, start..end));
        pos = end;
        if start == end {
            break;
        }
    }
    found
}

/// Repairs digests, MACs and encryption of a file whose blocks hold plaintext.
/// None means the KDF is legal but too slow to run here.
fn repair(input: &[u8], header: &Header) -> Option<Vec<u8>> {
    let mut file = input.to_vec();
    let wide = header.version.major >= 4;
    let Some((fields, end)) = walk(input, wide) else {
        return Some(file);
    };
    let transformed = match derive(&header.kdf) {
        Derived::Key(key) => key,
        Derived::Refused => [0; 32],
        Derived::Expensive => return None,
    };
    let value = |id| fields.get(&id).map_or(&[][..], |r| &input[r.clone()]);
    let key = sha(&[value(4), &transformed]);
    if !wide {
        let body = end;
        if file.len() >= body + 32 && value(9).len() == 32 {
            file[body..body + 32].copy_from_slice(value(9));
            for (pos, data) in records(&file, body + 32, 36) {
                let digest = sha(&[&file[data]]);
                file[pos + 4..pos + 36].copy_from_slice(&digest);
            }
        }
        encrypt(header.cipher, &key, value(7), &mut file[body..]);
        return Some(file);
    }
    if file.len() < end + 64 {
        return Some(file);
    }
    let base = Sha512::new()
        .chain_update(value(4))
        .chain_update(transformed)
        .chain_update([1])
        .finalize();
    let digest = sha(&[&input[..end]]);
    file[end..end + 32].copy_from_slice(&digest);
    file[end + 32..end + 64].copy_from_slice(&mac(u64::MAX, &base, &[&input[..end]]));
    let blocks = records(&file, end + 64, 32);
    let mut body: Vec<u8> = blocks
        .iter()
        .flat_map(|(_, r)| file[r.clone()].to_vec())
        .collect();
    encrypt(header.cipher, &key, value(7), &mut body);
    let mut used = 0;
    for (index, (pos, range)) in blocks.into_iter().enumerate() {
        let size = range.len();
        file[range.clone()].copy_from_slice(&body[used..used + size]);
        used += size;
        let index = index as u64;
        let tag = mac(
            index,
            &base,
            &[
                &index.to_le_bytes(),
                &file[range.start - 4..range.start],
                &file[range],
            ],
        );
        file[pos..pos + 32].copy_from_slice(&tag);
    }
    Some(file)
}

fn put(out: &mut Vec<u8>, id: u8, value: &[u8]) {
    out.push(id);
    out.extend((value.len() as u32).to_le_bytes());
    out.extend(value);
}

/// A 4.1 file with a fixed header, one AES-KDF round and `body` as the payload.
fn seal(body: &[u8], compressed: bool) -> Vec<u8> {
    let (seed, iv) = ([7; 32], [9; 16]);
    let mut kdf = vec![0, 1];
    for (kind, name, value) in [
        (0x42, "$UUID", AES_KDF),
        (5, "R", &1u64.to_le_bytes()[..]),
        (0x42, "S", &[5; 32][..]),
    ] {
        put(&mut kdf, kind, name.as_bytes());
        kdf.extend((value.len() as u32).to_le_bytes());
        kdf.extend(value);
    }
    kdf.push(0);
    let mut file = [SIGNATURE, &[1, 0, 4, 0]].concat();
    put(&mut file, 2, AES);
    put(&mut file, 3, &u32::from(compressed).to_le_bytes());
    put(&mut file, 4, &seed);
    put(&mut file, 7, &iv);
    put(&mut file, 11, &kdf);
    put(&mut file, 0, b"\r\n\r\n");
    let transformed = aes_kdf(&[5; 32], 1).unwrap();
    let base = Sha512::new()
        .chain_update(seed)
        .chain_update(transformed)
        .chain_update([1])
        .finalize();
    let digest = sha(&[&file]);
    let tag = mac(u64::MAX, &base, &[&file]);
    file.extend(digest);
    file.extend(tag);
    let mut data = body.to_vec();
    let pad = 16 - data.len() % 16;
    data.resize(data.len() + pad, pad as u8);
    encrypt(
        Cipher::Aes256Cbc,
        &sha(&[&seed, &transformed]),
        &iv,
        &mut data,
    );
    for (index, block) in [&data[..], &[]].into_iter().enumerate() {
        let index = (index as u64).to_le_bytes();
        let size = (block.len() as u32).to_le_bytes();
        file.extend(mac(
            u64::from_le_bytes(index),
            &base,
            &[&index, &size, block],
        ));
        file.extend(size);
        file.extend(block);
    }
    file
}

fn gzip(data: &[u8]) -> Vec<u8> {
    let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::new(1));
    e.write_all(data).unwrap();
    e.finish().unwrap()
}

// ---- Oracle: a file that opens must save, reopen and hold the same model.

fn lost(before: &Database, after: &Database) -> Option<&'static str> {
    // write() assigns these field IDs itself and documents that it drops them.
    let kept = |h: &Header| -> Vec<_> {
        h.unknown_fields
            .iter()
            .filter(|(id, _)| !matches!(id, 0 | 2 | 3 | 4 | 7 | 11 | 12))
            .cloned()
            .collect()
    };
    let (a, b) = (&before.header, &after.header);
    if a.version.major == 4 && (a.kdf != b.kdf || kept(a) != kept(b)) {
        return Some("header");
    }
    if a.cipher != b.cipher
        || a.compression != b.compression
        || a.public_custom_data != b.public_custom_data
    {
        return Some("header");
    }
    for (name, same) in [
        ("meta", before.meta == after.meta),
        ("root", before.root == after.root),
        ("deleted", before.deleted_objects == after.deleted_objects),
        ("binaries", before.binaries == after.binaries),
        (
            "unknown",
            before.unknown_file == after.unknown_file && before.unknown_root == after.unknown_root,
        ),
    ] {
        if !same {
            return Some(name);
        }
    }
    None
}

fn check(file: &[u8]) {
    if let Some(directory) = std::env::var_os("FUZZ_DUMP") {
        let name: String = sha(&[file])
            .iter()
            .take(8)
            .map(|b| format!("{b:02x}"))
            .collect();
        std::fs::write(std::path::Path::new(&directory).join(name), file).unwrap();
    }
    let key = ov_kdbx::CompositeKey::new().with_password(PASSWORD);
    let mut db = match ov_kdbx::read(file, &key) {
        Ok(db) => db,
        Err(e) => return count("rejected", &e.message),
    };
    count("accepted", "");
    if known_names(&db) {
        return count("known", "names");
    }
    // After a known loss, hold the next generation to the full requirement.
    for generation in 0..2 {
        let saved = match ov_kdbx::write(&db, &key) {
            Ok(saved) => saved,
            Err(e) => return count("write refused", &e.message),
        };
        let again = match ov_kdbx::read(&saved, &key) {
            Ok(again) => again,
            Err(e) => panic!("saved file does not reopen: {}", e.message),
        };
        let Some(part) = lost(&db, &again) else {
            return;
        };
        if generation > 0 || !known_controls(&db) {
            if std::env::var_os("FUZZ_SHOW").is_some() {
                let (a, b) = (format!("{db:#?}"), format!("{again:#?}"));
                for (a, b) in a.lines().zip(b.lines()).filter(|(a, b)| a != b).take(6) {
                    eprintln!("- {}\n+ {}", a.trim(), b.trim());
                }
            }
            panic!("silent loss after save: {part}");
        }
        count("known", "control characters");
        db = again;
    }
}

// ---- Targets.

/// Input: a whole file whose blocks hold padded plaintext.
pub fn outer(data: &[u8]) {
    match ov_kdbx::peek_header(data) {
        Err(e) => count("header rejected", &e.message),
        Ok(header) if known_lanes(&header.kdf) => count("known", "lanes"),
        Ok(header) => match repair(data, &header) {
            Some(file) => check(&file),
            None => count("skipped", "expensive derivation"),
        },
    }
    finish_run();
}

/// Input: a mode byte, then a raw gzip stream (0), an inner header and XML to
/// compress (1) or the same without compression (2).
pub fn inner(data: &[u8]) {
    if let Some((mode, body)) = data.split_first() {
        let mut plain = Vec::new();
        if mode % 3 == 0 {
            let _ = flate2::read::MultiGzDecoder::new(body)
                .take(1 << 20)
                .read_to_end(&mut plain);
        }
        if known_time(if mode % 3 == 0 { &plain } else { body }) {
            count("known", "time");
        } else {
            check(&match mode % 3 {
                0 => seal(body, true),
                1 => seal(&gzip(body), true),
                _ => seal(body, false),
            });
        }
    }
    finish_run();
}

/// Input: XML with protected values in the clear. Encrypts them in place.
pub fn xml(data: &[u8]) {
    let mut body = Vec::new();
    put(&mut body, 1, &3u32.to_le_bytes());
    put(&mut body, 2, &[3; 64]);
    for blob in [&b"\x01first"[..], b"\x00second", b"\x01"] {
        put(&mut body, 3, blob);
    }
    put(&mut body, 0, b"");
    body.extend(protect(data, &[3; 64]));
    if known_time(data) {
        count("known", "time");
    } else {
        check(&seal(&body, false));
    }
    finish_run();
}

type Fallback = fn(&mut [u8], usize, usize) -> usize;

/// Applies structural edits to three inputs in four, bytes to the others.
fn mutate(
    data: &mut [u8],
    size: usize,
    limit: usize,
    seed: u32,
    fallback: Fallback,
    edit: impl Fn(&[u8], &mut mutate::Random) -> Option<Vec<u8>>,
) -> usize {
    let mut random = mutate::Random(seed.into());
    if random.below(4) > 0 {
        let mut current = data[..size].to_vec();
        for _ in 0..1 + random.below(3) {
            match edit(&current, &mut random) {
                Some(next) if next.len() <= limit => current = next,
                _ => break,
            }
        }
        if current != data[..size] {
            data[..current.len()].copy_from_slice(&current);
            return current.len();
        }
    }
    fallback(data, size, limit)
}

pub fn mutate_xml(
    data: &mut [u8],
    size: usize,
    limit: usize,
    seed: u32,
    fallback: Fallback,
) -> usize {
    mutate(data, size, limit, seed, fallback, mutate::document)
}

pub fn mutate_inner(
    data: &mut [u8],
    size: usize,
    limit: usize,
    seed: u32,
    fallback: Fallback,
) -> usize {
    mutate(data, size, limit, seed, fallback, |data, random| {
        let (mode, plain) = data.split_first()?;
        let edited = if random.below(2) == 0 {
            mutate::records(plain, random)?
        } else {
            let (head, xml) = plain.split_at(mutate::xml_start(plain)?);
            [head, &mutate::document(xml, random)?].concat()
        };
        Some([&[*mode], &edited[..]].concat())
    })
}

fn protect(xml: &[u8], stream_key: &[u8]) -> Vec<u8> {
    const MARK: &[u8] = b"Protected=\"True\">";
    let digest = Sha512::digest(stream_key);
    let mut stream = chacha20::ChaCha20::new_from_slices(&digest[..32], &digest[32..44]).unwrap();
    let mut out = Vec::with_capacity(xml.len() * 4 / 3);
    let mut rest = xml;
    while let Some(at) = rest.windows(MARK.len()).position(|w| w == MARK) {
        let (head, tail) = rest.split_at(at + MARK.len());
        let end = tail.iter().position(|b| *b == b'<').unwrap_or(tail.len());
        out.extend(head);
        let mut value = tail[..end].to_vec();
        stream.apply_keystream(&mut value);
        out.extend(base64(&value));
        rest = &tail[end..];
    }
    out.extend(rest);
    out
}

const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    for chunk in data.chunks(3) {
        let n = chunk.iter().fold(0u32, |n, b| n << 8 | u32::from(*b)) << (8 * (3 - chunk.len()));
        for i in 0..4 {
            out.push(if i <= chunk.len() {
                BASE64[(n >> (18 - 6 * i)) as usize & 63]
            } else {
                b'='
            });
        }
    }
    out
}
