//! Behind the key: authenticate every block, decrypt, decompress within the
//! limit, read the inner header and the XML, and decrypt protected values.
use crate::keys::Keys;
use crate::outer::{Outer, field};
use crate::text::{Crc, base64};
use crate::{Attachment, Document, Element, FIELD_LIMIT, INFLATED_LIMIT, Place, Stop, xml};
use aes::cipher::{BlockDecryptMut, KeyIvInit, StreamCipher};
use miniz_oxide::inflate::TINFLStatus;
use miniz_oxide::inflate::core::{DecompressorOxide, decompress};
use sha2::{Digest, Sha256, Sha512};
use std::collections::HashSet;
use zeroize::Zeroizing;

type Bytes = Zeroizing<Vec<u8>>;

fn reserve(length: usize) -> Result<Bytes, Stop> {
    let mut bytes = Zeroizing::new(Vec::new());
    bytes.try_reserve_exact(length).map_err(|_| Stop::Memory)?;
    Ok(bytes)
}

fn word(bytes: &[u8]) -> u32 {
    u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

/// Check the MAC of the header and of every block, the empty last one too,
/// and only then return the encrypted content in one piece.
///
/// The MAC of the header proves the key: `inspect` has held the header to
/// its checksum already. So a block that fails afterwards is damage behind a
/// key that fits, and is told apart from a wrong key.
fn authenticated(file: &[u8], outer: &Outer<'_>, keys: &Keys) -> Result<Bytes, Stop> {
    let header = outer.header;
    let stated = &file[header.len() + 32..header.len() + 64];
    if !keys.authentic(u64::MAX, &[header], stated) {
        return Err(Stop::Authentication);
    }
    // `inspect` has walked these lengths: none passes the end of the file.
    let mut sealed = reserve(outer.sealed)?;
    let mut at = header.len() + 64;
    for index in 0u64.. {
        let (tag, length) = (&file[at..at + 32], &file[at + 32..at + 36]);
        let size = word(length) as usize;
        let block = &file[at + 36..at + 36 + size];
        if !keys.authentic(index, &[&index.to_le_bytes(), length, block], tag) {
            return Err(Stop::Block);
        }
        if size == 0 {
            break;
        }
        sealed.extend_from_slice(block);
        at += 36 + size;
    }
    Ok(sealed)
}

/// AES-256-CBC with the padding of PKCS 7, in place.
fn decrypt(mut sealed: Bytes, keys: &Keys, iv: &[u8]) -> Result<Bytes, Stop> {
    type Aes = cbc::Decryptor<aes::Aes256>;
    let cipher = Aes::new_from_slices(&keys.cipher[..], iv).map_err(|_| Stop::Invalid)?;
    let plain = cipher
        .decrypt_padded_mut::<cbc::cipher::block_padding::Pkcs7>(&mut sealed)
        .map_err(|_| Stop::Invalid)?;
    let length = plain.len();
    sealed.truncate(length);
    Ok(sealed)
}

/// The length of the header of one gzip member.
fn member(gzip: &[u8]) -> Result<usize, Stop> {
    let [0x1f, 0x8b, 8, flags, _, _, _, _, _, _, rest @ ..] = gzip else {
        return Err(Stop::Invalid);
    };
    if flags & 0b1110_0000 != 0 {
        return Err(Stop::Invalid);
    }
    let mut at = 0usize;
    if flags & 4 != 0 {
        let length = rest.get(..2).ok_or(Stop::Invalid)?;
        at = 2 + usize::from(u16::from_le_bytes([length[0], length[1]]));
    }
    // A name and a comment, each up to a zero byte.
    for flag in [8, 16] {
        if flags & flag != 0 {
            let text = rest.get(at..).ok_or(Stop::Invalid)?;
            let end = text.iter().position(|byte| *byte == 0);
            at += end.ok_or(Stop::Invalid)? + 1;
        }
    }
    if flags & 2 != 0 {
        at += 2;
    }
    if at > rest.len() {
        return Err(Stop::Invalid);
    }
    Ok(10 + at)
}

/// Inflate every member of `gzip` and check its length and checksum. `sink`
/// gets each piece of output and may stop. The window is erased afterwards.
fn inflate(gzip: &[u8], mut sink: impl FnMut(&[u8]) -> Result<(), Stop>) -> Result<(), Stop> {
    // A power of two that holds the distance that DEFLATE can look back.
    let mut window = reserve(1 << 16)?;
    window.resize(1 << 16, 0);
    let mut at = 0;
    while at < gzip.len() {
        at += member(&gzip[at..])?;
        let mut state = Box::<DecompressorOxide>::default();
        let (mut filled, mut crc, mut size) = (0, Crc::new(), 0u32);
        loop {
            let (status, read, written) =
                decompress(&mut state, &gzip[at..], &mut window, filled, 0);
            at += read;
            let piece = &window[filled..filled + written];
            sink(piece)?;
            crc.update(piece);
            // gzip states the length modulo 2^32.
            size = size.wrapping_add(written as u32);
            filled = (filled + written) % window.len();
            match status {
                TINFLStatus::Done => break,
                TINFLStatus::HasMoreOutput => {}
                _ => return Err(Stop::Invalid),
            }
        }
        let trailer = gzip.get(at..at + 8).ok_or(Stop::Invalid)?;
        if word(&trailer[..4]) != crc.finish() || word(&trailer[4..]) != size {
            return Err(Stop::Invalid);
        }
        at += 8;
    }
    Ok(())
}

/// Decompress within the limit. The output is counted first, through a
/// window of fixed size, and only a count within the limit is given memory.
fn inflated(gzip: &[u8]) -> Result<Bytes, Stop> {
    let mut total = 0usize;
    inflate(gzip, |piece| {
        total += piece.len();
        if total > INFLATED_LIMIT {
            return Err(Stop::InflatedLimit);
        }
        Ok(())
    })?;
    let mut plain = reserve(total)?;
    inflate(gzip, |piece| {
        plain.extend_from_slice(piece);
        Ok(())
    })?;
    Ok(plain)
}

/// The records of the inner header and the XML behind it.
#[derive(Default)]
struct Inner<'a> {
    stream: Vec<&'a [u8]>,
    key: Vec<&'a [u8]>,
    pool: Vec<&'a [u8]>,
    unknown: Vec<(u8, &'a [u8])>,
    xml: &'a [u8],
}

fn inner(plain: &[u8]) -> Result<Inner<'_>, Stop> {
    let mut found = Inner::default();
    let mut at = 0usize;
    loop {
        let head = plain.get(at..at + 5).ok_or(Stop::Truncated)?;
        let end = at + 5 + word(&head[1..]) as usize;
        let value = plain.get(at + 5..end).ok_or(Stop::Truncated)?;
        at = end;
        match head[0] {
            // The end field may hold data. The XML starts behind it.
            0 => break,
            1 => found.stream.push(value),
            2 => found.key.push(value),
            // An attachment is one byte of flags and its content.
            3 if value.is_empty() => return Err(Stop::Invalid),
            3 => found.pool.push(value),
            tag => found.unknown.push((tag, value)),
        }
    }
    found.xml = &plain[at..];
    Ok(found)
}

/// What no reader may take in two ways: a value that is compressed by
/// itself, which only KDBX 3.1 has, a name that is encrypted, and two fields
/// of one name in an entry, live or in its history.
///
/// This runs before the protected values are decrypted, so it sees a name
/// as the file spells it. Because no `Key` may be protected, that is also
/// the name after decryption, and the names of an entry are unique in both.
/// No known program encrypts a name.
fn unambiguous(element: &Element) -> Result<(), Stop> {
    if element.attribute("Compressed").is_some() {
        return Err(Stop::Compression);
    }
    if element.name == "Key" && element.protected() {
        return Err(Stop::ProtectedName);
    }
    if element.name == "Entry" {
        // The count first. Whatever reads this entry afterwards, the
        // library included, then has a bounded number of fields to search.
        if element.children_named("String").count() > FIELD_LIMIT {
            return Err(Stop::FieldLimit);
        }
        let fields = element.children_named("String");
        let keys = fields.flat_map(|field| field.children_named("Key"));
        let mut seen = HashSet::new();
        if !keys.into_iter().all(|key| seen.insert(key.text.as_str())) {
            return Err(Stop::DuplicateField);
        }
    }
    element.children.iter().try_for_each(unambiguous)
}

/// Decrypt the values with `Protected="True"` in the order of the document.
/// They share one stream, so each one depends on all before it.
fn reveal(element: &mut Element, stream: &mut chacha20::ChaCha20) -> Result<(), Stop> {
    if element.protected() {
        // Text around children could be joined in more than one way.
        if !element.children.is_empty() {
            return Err(Stop::Invalid);
        }
        let mut value = base64(&element.text).ok_or(Stop::Invalid)?;
        stream
            .try_apply_keystream(&mut value)
            .map_err(|_| Stop::Invalid)?;
        let text = String::from_utf8(std::mem::take(&mut *value));
        let text = text.map_err(|error| drop(Zeroizing::new(error.into_bytes())));
        element.text = Zeroizing::new(text.map_err(|()| Stop::Invalid)?);
    }
    let mut children = element.children.iter_mut();
    children.try_for_each(|child| reveal(child, stream))
}

/// The `Ref` of every attachment must name one of the pool that is there.
/// A `Ref` at any other place is an attribute of an extension: it may say
/// anything and is kept as it is written.
fn attached(element: &Element, place: Place, pool: usize) -> Result<(), Stop> {
    if place == Place::Content
        && let Some(reference) = element.attribute("Ref")
    {
        reference_index(reference)
            .filter(|index| *index < pool)
            .ok_or(Stop::Invalid)?;
    }
    let mut children = element.children.iter();
    children.try_for_each(|child| attached(child, place.child(&child.name), pool))
}

/// SHA-256, to tell whether two attachments are the same without going
/// through their bytes again at every place that names them.
pub fn digest(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

/// The number in a `Ref`: decimal digits and nothing else.
pub fn reference_index(reference: &str) -> Option<usize> {
    let plain = !reference.is_empty() && reference.bytes().all(|byte| byte.is_ascii_digit());
    reference.parse().ok().filter(|_| plain)
}

pub(crate) fn open(file: &[u8], outer: &Outer<'_>, keys: &Keys) -> Result<Document, Stop> {
    let sealed = authenticated(file, outer, keys)?;
    let mut plain = decrypt(sealed, keys, outer.iv)?;
    if outer.compressed {
        plain = inflated(&plain)?;
    }
    let inner = inner(&plain)?;
    let xml::Parsed { mut root, markup } = xml::parse(inner.xml)?;
    if xml::namespaced(&root) {
        return Err(Stop::Namespace);
    }
    unambiguous(&root)?;
    let (&[stream], &[key]) = (&inner.stream[..], &inner.key[..]) else {
        return Err(Stop::InnerHeader);
    };
    // ChaCha20. Salsa20 belongs to KDBX 3.1, and a reader that takes one for
    // the other decrypts every protected value into noise.
    if stream != [3, 0, 0, 0] {
        return Err(Stop::InnerStream);
    }
    let digest = Zeroizing::new(<[u8; 64]>::from(Sha512::digest(key)));
    let mut stream = chacha20::ChaCha20::new_from_slices(&digest[..32], &digest[32..44])
        .map_err(|_| Stop::Invalid)?;
    reveal(&mut root, &mut stream)?;
    attached(&root, Place::File, inner.pool.len())?;
    let mut pool = Vec::new();
    for value in &inner.pool {
        let mut content = reserve(value.len() - 1)?;
        content.extend_from_slice(&value[1..]);
        pool.push(Attachment {
            flags: value[0],
            content,
        });
    }
    let unknown = |tag: &u8| Some((*tag, field(outer.header, *tag)?.to_vec()));
    let secret = |(tag, value): &(u8, &[u8])| (*tag, Zeroizing::new(value.to_vec()));
    let digest = |part: &[u8]| <[u8; 32]>::from(Sha256::digest(part));
    Ok(Document {
        version: outer.version,
        public: outer.public.unwrap_or_default().to_vec(),
        public_field: outer.public.is_some(),
        outer_unknown: outer.unknown.iter().filter_map(unknown).collect(),
        compressed: outer.compressed,
        costs: outer.costs,
        inner_unknown: inner.unknown.iter().map(secret).collect(),
        inner_key_length: key.len(),
        pool,
        root,
        markup,
        randoms: [
            digest(outer.salt),
            digest(outer.seed),
            digest(outer.iv),
            digest(key),
        ],
    })
}
