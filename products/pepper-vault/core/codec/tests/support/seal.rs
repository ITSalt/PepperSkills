//! Makes KDBX 4 files for the tests, from a tree of elements. It shares no
//! code with the codec or its reader: only the primitives.
use aes::cipher::{BlockEncryptMut, KeyIvInit, StreamCipher};
use hmac::{Hmac, Mac};
use pepper_vault_kdbx_reader::Element;
use sha2::{Digest, Sha256, Sha512};
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
use zeroize::Zeroizing;

pub const PASSPHRASE: &[u8] = b"synthetic-trial";
/// The least that Argon2 takes: such a file opens at once, and for reading
/// only, so that no trial save follows.
pub const CHEAP: (u64, u64, u32) = (8192, 1, 1);
/// What a save writes.
pub const PROFILE: (u64, u64, u32) = (64 << 20, 3, 4);

/// Everything that a file is made of.
pub struct Plan {
    pub version: u32,
    pub costs: (u64, u64, u32),
    pub compressed: bool,
    pub public: Option<Vec<u8>>,
    /// More fields of the outer header.
    pub outer: Vec<(u8, Vec<u8>)>,
    /// The key of the inner stream.
    pub stream: Vec<u8>,
    /// Flags and content of the attachments.
    pub pool: Vec<(u8, Vec<u8>)>,
    /// More fields of the inner header.
    pub inner: Vec<(u8, Vec<u8>)>,
    pub xml: Vec<u8>,
    pub passphrase: Vec<u8>,
}

impl Plan {
    pub fn new(xml: Vec<u8>) -> Self {
        Self {
            version: 0x40001,
            costs: CHEAP,
            compressed: true,
            public: None,
            outer: Vec::new(),
            stream: (0..64).collect(),
            pool: Vec::new(),
            inner: Vec::new(),
            xml,
            passphrase: PASSPHRASE.to_vec(),
        }
    }

    pub fn of(root: &Element) -> Self {
        let mut plan = Self::new(Vec::new());
        plan.xml = written(root, &plan.stream);
        plan
    }
}

fn sized(out: &mut Vec<u8>, tag: u8, value: &[u8]) {
    out.push(tag);
    out.extend_from_slice(&(value.len() as u32).to_le_bytes());
    out.extend_from_slice(value);
}

/// Bytes that differ from call to call and repeat from run to run.
fn distinct(length: usize) -> Vec<u8> {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let seed = NEXT.fetch_add(1, SeqCst).to_le_bytes();
    let digest = Sha512::digest(seed);
    digest[..length].to_vec()
}

pub fn dictionary(items: &[(u8, &str, &[u8])]) -> Vec<u8> {
    let mut out = vec![0, 1];
    for (kind, name, value) in items {
        out.push(*kind);
        out.extend_from_slice(&(name.len() as u32).to_le_bytes());
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(&(value.len() as u32).to_le_bytes());
        out.extend_from_slice(value);
    }
    out.push(0);
    out
}

/// The outer header with these costs, and its salt, seed and IV.
pub fn header(plan: &Plan) -> (Vec<u8>, [Vec<u8>; 3]) {
    let (salt, seed, iv) = (distinct(32), distinct(32), distinct(16));
    let (memory, passes, lanes) = plan.costs;
    let kdf = dictionary(&[
        (
            0x42,
            "$UUID",
            &[
                0x9e, 0x29, 0x8b, 0x19, 0x56, 0xdb, 0x47, 0x73, 0xb2, 0x3d, 0xfc, 0x3e, 0xc6, 0xf0,
                0xa1, 0xe6,
            ],
        ),
        (0x04, "V", &0x13u32.to_le_bytes()),
        (0x42, "S", &salt),
        (0x05, "M", &memory.to_le_bytes()),
        (0x05, "I", &passes.to_le_bytes()),
        (0x04, "P", &lanes.to_le_bytes()),
    ]);
    let mut out = vec![0x03, 0xd9, 0xa2, 0x9a, 0x67, 0xfb, 0x4b, 0xb5];
    out.extend_from_slice(&plan.version.to_le_bytes());
    let cipher = [
        0x31, 0xc1, 0xf2, 0xe6, 0xbf, 0x71, 0x43, 0x50, 0xbe, 0x58, 0x05, 0x21, 0x6a, 0xfc, 0x5a,
        0xff,
    ];
    sized(&mut out, 2, &cipher);
    sized(&mut out, 3, &u32::from(plan.compressed).to_le_bytes());
    sized(&mut out, 4, &seed);
    sized(&mut out, 7, &iv);
    sized(&mut out, 11, &kdf);
    if let Some(public) = &plan.public {
        sized(&mut out, 12, public);
    }
    for (tag, value) in &plan.outer {
        sized(&mut out, *tag, value);
    }
    sized(&mut out, 0, b"\r\n\r\n");
    (out, [salt, seed, iv])
}

pub fn crc(bytes: &[u8]) -> u32 {
    let mut table = [0u32; 256];
    for (index, entry) in table.iter_mut().enumerate() {
        let mut value = index as u32;
        for _ in 0..8 {
            value = if value & 1 != 0 {
                0xedb8_8320 ^ (value >> 1)
            } else {
                value >> 1
            };
        }
        *entry = value;
    }
    let step = |crc: u32, byte: &u8| table[((crc ^ u32::from(*byte)) & 0xff) as usize] ^ (crc >> 8);
    !bytes.iter().fold(!0, step)
}

pub fn gzip(plain: &[u8]) -> Vec<u8> {
    let mut out = vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 0xff];
    out.extend_from_slice(&miniz_oxide::deflate::compress_to_vec(plain, 1));
    out.extend_from_slice(&crc(plain).to_le_bytes());
    out.extend_from_slice(&(plain.len() as u32).to_le_bytes());
    out
}

/// The inner header and the XML behind it.
pub fn body(plan: &Plan) -> Vec<u8> {
    let mut out = Vec::new();
    sized(&mut out, 1, &3u32.to_le_bytes());
    sized(&mut out, 2, &plan.stream);
    for (flags, content) in &plan.pool {
        out.push(3);
        out.extend_from_slice(&(content.len() as u32 + 1).to_le_bytes());
        out.push(*flags);
        out.extend_from_slice(content);
    }
    for (tag, value) in &plan.inner {
        sized(&mut out, *tag, value);
    }
    sized(&mut out, 0, &[]);
    out.extend_from_slice(&plan.xml);
    out
}

fn mac(base: &[u8], index: u64, parts: &[&[u8]]) -> Vec<u8> {
    let key = Sha512::new()
        .chain_update(index.to_le_bytes())
        .chain_update(base)
        .finalize();
    let mut mac = Hmac::<Sha256>::new_from_slice(&key).unwrap();
    parts.iter().for_each(|part| mac.update(part));
    mac.finalize().into_bytes().to_vec()
}

/// Encrypt a finished payload under this header.
pub fn sealed(
    header: &[u8],
    [salt, seed, iv]: &[Vec<u8>; 3],
    plan: &Plan,
    payload: &[u8],
) -> Vec<u8> {
    let (memory, passes, lanes) = plan.costs;
    let composite = Sha256::digest(Sha256::digest(&plan.passphrase));
    let params =
        argon2::Params::new((memory / 1024) as u32, passes as u32, lanes, Some(32)).unwrap();
    let argon = argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params);
    let mut transformed = [0; 32];
    argon
        .hash_password_into(&composite, salt, &mut transformed)
        .unwrap();
    let base = Sha512::new()
        .chain_update(seed)
        .chain_update(transformed)
        .chain_update([1])
        .finalize();
    let key = Sha256::new()
        .chain_update(seed)
        .chain_update(transformed)
        .finalize();
    let cipher = cbc::Encryptor::<aes::Aes256>::new_from_slices(&key, iv).unwrap();
    let sealed = cipher.encrypt_padded_vec_mut::<cbc::cipher::block_padding::Pkcs7>(payload);

    let mut out = header.to_vec();
    out.extend_from_slice(&Sha256::digest(header));
    out.extend_from_slice(&mac(&base, u64::MAX, &[header]));
    let blocks = sealed.chunks(1 << 20).chain(std::iter::once(&[][..]));
    for (index, block) in blocks.enumerate() {
        let (index, length) = (
            (index as u64).to_le_bytes(),
            (block.len() as u32).to_le_bytes(),
        );
        out.extend_from_slice(&mac(
            &base,
            u64::from_le_bytes(index),
            &[&index, &length, block],
        ));
        out.extend_from_slice(&length);
        out.extend_from_slice(block);
    }
    out
}

pub fn seal(plan: &Plan) -> Vec<u8> {
    let (header, randoms) = header(plan);
    let body = body(plan);
    let payload = if plan.compressed { gzip(&body) } else { body };
    sealed(&header, &randoms, plan, &payload)
}

pub fn base64(bytes: &[u8]) -> String {
    const SYMBOLS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let word = chunk
            .iter()
            .fold(0u32, |word, byte| (word << 8) | u32::from(*byte))
            << (8 * (3 - chunk.len()));
        for index in 0..4 {
            let symbol = SYMBOLS[((word >> (18 - 6 * index)) & 63) as usize] as char;
            out.push(if index <= chunk.len() { symbol } else { '=' });
        }
    }
    out
}

fn escaped(text: &str, attribute: bool, out: &mut String) {
    for symbol in text.chars() {
        match symbol {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\r' => out.push_str("&#13;"),
            '\n' | '\t' if attribute => out.push_str(&format!("&#{};", symbol as u32)),
            other => out.push(other),
        }
    }
}

/// Markup to write as it is: `inside` right behind the start tag of the
/// element `at`, and `behind` right behind its end tag.
#[derive(Clone, Copy)]
pub struct Note<'a> {
    pub at: &'a Element,
    pub inside: &'a str,
    pub behind: &'a str,
}

fn element(
    element: &Element,
    stream: &mut chacha20::ChaCha20,
    note: Option<Note<'_>>,
    out: &mut String,
) {
    let noted = note.filter(|note| std::ptr::eq(note.at, element));
    out.push('<');
    out.push_str(&element.name);
    for (name, value) in &element.attributes {
        out.push_str(&format!(" {name}=\""));
        escaped(value, true, out);
        out.push('"');
    }
    out.push('>');
    out.push_str(noted.map_or("", |note| note.inside));
    if element.protected() {
        let mut value = element.text.as_bytes().to_vec();
        stream.apply_keystream(&mut value);
        out.push_str(&base64(&value));
    } else {
        escaped(&element.text, false, out);
    }
    for child in &element.children {
        self::element(child, stream, note, out);
    }
    out.push_str(&format!("</{}>", element.name));
    out.push_str(noted.map_or("", |note| note.behind));
    escaped(&element.tail, false, out);
}

/// The document as XML, with protected values encrypted under this key of
/// the inner stream.
pub fn written(root: &Element, stream: &[u8]) -> Vec<u8> {
    noted(root, stream, None)
}

/// The same with markup at one element of the document.
pub fn noted(root: &Element, stream: &[u8], note: Option<Note<'_>>) -> Vec<u8> {
    let digest = Sha512::digest(stream);
    let mut stream = chacha20::ChaCha20::new_from_slices(&digest[..32], &digest[32..44]).unwrap();
    let mut out = String::from("<?xml version=\"1.0\" encoding=\"utf-8\" standalone=\"yes\"?>\n");
    element(root, &mut stream, note, &mut out);
    out.into_bytes()
}

/// An element with this text and these children.
pub fn node(name: &str, text: &str, children: Vec<Element>) -> Element {
    Element {
        name: name.into(),
        text: Zeroizing::new(text.into()),
        children,
        ..Element::default()
    }
}

pub fn leaf(name: &str, text: &str) -> Element {
    node(name, text, Vec::new())
}

pub fn with(mut element: Element, name: &str, value: &str) -> Element {
    element
        .attributes
        .push((name.into(), Zeroizing::new(value.into())));
    element
}
