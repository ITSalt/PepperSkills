//! What a file says before any key is derived: the header and the sizes of
//! its blocks. Nothing here allocates for the content, and every length is
//! compared with the bytes that are left before it is used.
use crate::{FILE_LIMIT, LANES_LIMIT, MEMORY_LIMIT, PASSES_LIMIT, Stop};
use sha2::{Digest, Sha256};

const SIGNATURE: [u8; 8] = [0x03, 0xd9, 0xa2, 0x9a, 0x67, 0xfb, 0x4b, 0xb5];
const AES: [u8; 16] = [
    0x31, 0xc1, 0xf2, 0xe6, 0xbf, 0x71, 0x43, 0x50, 0xbe, 0x58, 0x05, 0x21, 0x6a, 0xfc, 0x5a, 0xff,
];
const ARGON2ID: [u8; 16] = [
    0x9e, 0x29, 0x8b, 0x19, 0x56, 0xdb, 0x47, 0x73, 0xb2, 0x3d, 0xfc, 0x3e, 0xc6, 0xf0, 0xa1, 0xe6,
];
/// The header of a file that is complete and within the limits.
#[derive(Debug)]
pub struct Outer<'a> {
    pub version: u32,
    /// The header up to and including its end field.
    pub header: &'a [u8],
    pub seed: &'a [u8],
    pub iv: &'a [u8],
    pub salt: &'a [u8],
    pub compressed: bool,
    /// Memory in bytes, passes and lanes.
    pub costs: (u64, u64, u32),
    /// The public custom data, if the field is there.
    pub public: Option<&'a [u8]>,
    /// The identifiers of the fields that this reader does not know.
    pub unknown: Vec<u8>,
    /// The encrypted bytes of all blocks together.
    pub sealed: usize,
}

struct Cursor<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Cursor<'a> {
    fn left(&self) -> usize {
        self.bytes.len() - self.at
    }

    fn take(&mut self, length: usize) -> Result<&'a [u8], Stop> {
        if length > self.left() {
            return Err(Stop::Truncated);
        }
        let taken = &self.bytes[self.at..self.at + length];
        self.at += length;
        Ok(taken)
    }

    fn word(&mut self) -> Result<u32, Stop> {
        let bytes = self.take(4)?;
        Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn sized(&mut self) -> Result<&'a [u8], Stop> {
        let length = self.word()?;
        // A u32 always fits: this crate is not built for 16 bits.
        self.take(length as usize)
    }
}

/// Go over the fields of the header up to and including its end field, by
/// their lengths alone. Nothing is judged here but that the file goes on.
fn end(cursor: &mut Cursor<'_>) -> Result<(), Stop> {
    loop {
        let tag = cursor.take(1)?[0];
        cursor.sized()?;
        if tag == 0 {
            return Ok(());
        }
    }
}

/// The fields of a header that `end` has gone over, by identifier. A
/// repeated one is refused.
fn fields<'a>(cursor: &mut Cursor<'a>) -> Result<[Option<&'a [u8]>; 256], Stop> {
    let mut found = [None; 256];
    loop {
        let tag = cursor.take(1)?[0];
        let value = cursor.sized()?;
        if found[usize::from(tag)].is_some() {
            return Err(Stop::Header);
        }
        found[usize::from(tag)] = Some(value);
        if tag == 0 {
            return Ok(found);
        }
    }
}

struct Derivation<'a> {
    kind: &'a [u8],
    salt: &'a [u8],
    version: u32,
    costs: (u64, u64, u32),
}

/// The dictionary of the key derivation: exactly these six entries, each of
/// its type and width, in any order.
fn derivation(field: &[u8]) -> Result<Derivation<'_>, Stop> {
    if field.len() > 256 {
        return Err(Stop::Kdf);
    }
    let mut cursor = Cursor {
        bytes: field,
        at: 0,
    };
    if cursor.take(2)? != [0, 1] {
        return Err(Stop::Dictionary);
    }
    const NAMES: [(&[u8], u8, usize); 6] = [
        (b"$UUID", 0x42, 16),
        (b"S", 0x42, 32),
        (b"V", 4, 4),
        (b"M", 5, 8),
        (b"I", 5, 8),
        (b"P", 4, 4),
    ];
    let mut values: [Option<&[u8]>; 6] = [None; 6];
    loop {
        let kind = cursor.take(1)?[0];
        if kind == 0 {
            break;
        }
        let (name, value) = (cursor.sized()?, cursor.sized()?);
        let known = |(known, _, _): &(&[u8], u8, usize)| *known == name;
        let Some(index) = NAMES.iter().position(known) else {
            return Err(Stop::Kdf);
        };
        if values[index].is_some() || (NAMES[index].1, NAMES[index].2) != (kind, value.len()) {
            return Err(Stop::Kdf);
        }
        values[index] = Some(value);
    }
    let [
        Some(kind),
        Some(salt),
        Some(version),
        Some(memory),
        Some(passes),
        Some(lanes),
    ] = values
    else {
        return Err(Stop::Kdf);
    };
    if cursor.left() != 0 {
        return Err(Stop::Kdf);
    }
    let word = |bytes: &[u8]| u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let long = |bytes: &[u8]| {
        let mut eight = [0; 8];
        eight.copy_from_slice(bytes);
        u64::from_le_bytes(eight)
    };
    Ok(Derivation {
        kind,
        salt,
        version: word(version),
        costs: (long(memory), long(passes), word(lanes)),
    })
}

/// Check everything that can be checked without the key.
///
/// Refuses a file above the size limit, a version, cipher or key derivation
/// outside the profile, costs above the limits, and a file that ends early
/// or goes on after its last block. Takes no memory beyond a short list.
///
/// The order is that of the advice. The size, the signature and the
/// version come first: they say whether this is a file for this reader at
/// all. Then the header is held to its checksum, and only a header that
/// matches it is judged field by field. So a header that was altered is
/// called altered, whatever the alteration made of a field, and a cause
/// that names a field is said of what the writer wrote.
pub fn inspect(file: &[u8]) -> Result<Outer<'_>, Stop> {
    if file.len() > FILE_LIMIT {
        return Err(Stop::FileLimit);
    }
    if file.len() < 12 {
        return Err(Stop::Truncated);
    }
    if file[..8] != SIGNATURE {
        return Err(Stop::Signature);
    }
    let mut cursor = Cursor { bytes: file, at: 8 };
    let version = cursor.word()?;
    if version != 0x40000 && version != 0x40001 {
        return Err(Stop::Version);
    }
    let start = cursor.at;
    end(&mut cursor)?;
    let header = &file[..cursor.at];
    if Sha256::digest(header).as_slice() != cursor.take(32)? {
        return Err(Stop::Digest);
    }
    let fields = fields(&mut Cursor {
        bytes: header,
        at: start,
    })?;
    let (Some(end), Some(cipher), Some(compression), Some(seed), Some(iv), Some(kdf)) = (
        fields[0], fields[2], fields[3], fields[4], fields[7], fields[11],
    ) else {
        return Err(Stop::Header);
    };
    if !(end.is_empty() || end == b"\r\n\r\n") || seed.len() != 32 || iv.len() != 16 {
        return Err(Stop::Header);
    }
    let compressed = match compression {
        [0, 0, 0, 0] => false,
        [1, 0, 0, 0] => true,
        _ => return Err(Stop::Compression),
    };
    let derivation = derivation(kdf)?;
    if cipher != AES {
        return Err(Stop::Cipher);
    }
    if derivation.kind != ARGON2ID || derivation.version != 0x13 {
        return Err(Stop::Kdf);
    }
    // In bytes, before the division that Argon2 needs: one byte too many is
    // too many. A cost above a limit is named first, since lowering it is
    // what the owner has to do, whatever else the header says.
    let (memory, passes, lanes) = derivation.costs;
    if lanes > LANES_LIMIT || passes > PASSES_LIMIT || memory > MEMORY_LIMIT {
        return Err(Stop::KdfLimit);
    }
    // Without a pass or a lane, or below eight blocks for each lane, Argon2
    // does not run: no key was ever derived with such a cost.
    if lanes == 0 || passes == 0 || memory < 8192 * u64::from(lanes) {
        return Err(Stop::KdfFloor);
    }
    // The HMAC of the header, which needs the key. Then the blocks: a MAC,
    // a length and that many bytes, up to an empty one.
    cursor.take(32)?;
    let mut sealed = 0;
    loop {
        if cursor.left() < 36 {
            return Err(Stop::Truncated);
        }
        cursor.at += 32;
        let length = cursor.sized()?.len();
        if length == 0 {
            break;
        }
        // Cannot overflow: the sum is below the length of the file.
        sealed += length;
    }
    if cursor.left() != 0 {
        return Err(Stop::TrailingData);
    }
    let known = [0, 2, 3, 4, 7, 11, 12];
    let unknown = (0..=255u8).filter(|tag| fields[usize::from(*tag)].is_some());
    Ok(Outer {
        version,
        header,
        seed,
        iv,
        salt: derivation.salt,
        compressed,
        costs: derivation.costs,
        public: fields[12],
        unknown: unknown.filter(|tag| !known.contains(tag)).collect(),
        sealed,
    })
}

/// The value of a header field, for the fields that `inspect` reports as
/// unknown.
pub(crate) fn field(header: &[u8], wanted: u8) -> Option<&[u8]> {
    let mut cursor = Cursor {
        bytes: header,
        at: 12,
    };
    while cursor.left() >= 5 {
        let tag = cursor.take(1).ok()?[0];
        let value = cursor.sized().ok()?;
        if tag == wanted {
            return Some(value);
        }
    }
    None
}
