//! An independent reading of a KDBX 4 file.
//!
//! The codec opens a database with a KDBX library and with this crate, and
//! releases nothing unless both read the same. So this crate shares no
//! parsing with any KDBX library: the container, the gzip frame, the inner
//! header, the XML and base64 are read by the code here. It shares only
//! primitives, as crates: SHA-2, HMAC, AES, CBC, ChaCha20, Argon2 and the
//! DEFLATE decoder. See ../README.md.
//!
//! The bytes of a file are untrusted. Sizes, arithmetic and the cost of the
//! key derivation are checked before any memory is taken for them, the
//! header and every block are authenticated before anything is decrypted, and
//! the limits below hold for what is decrypted. Nothing here touches the file
//! system, prints or logs.
#![forbid(unsafe_code, clippy::disallowed_methods, clippy::disallowed_types)]

mod keys;
mod outer;
mod payload;
mod text;
mod xml;

use zeroize::Zeroizing;

pub use outer::{Outer, inspect};
pub use payload::reference_index;
pub use text::base64;

/// The largest file.
pub const FILE_LIMIT: usize = 64 << 20;
/// The largest content after decompression, inner header and attachments
/// included.
pub const INFLATED_LIMIT: usize = 256 << 20;
/// The most memory that the key derivation may ask for, in bytes.
pub const MEMORY_LIMIT: u64 = 512 << 20;
/// The most passes of the key derivation.
pub const PASSES_LIMIT: u64 = 10;
/// The most lanes of the key derivation.
pub const LANES_LIMIT: u32 = 8;
/// The deepest nesting of elements. A group in a group adds one.
pub const DEPTH_LIMIT: usize = 128;
/// The most elements and attributes in the document.
pub const NODE_LIMIT: usize = 1 << 21;
/// The key derivation that a save writes: bytes, passes, lanes.
pub const PROFILE: (u64, u64, u32) = (64 << 20, 3, 4);

/// Why a file was not read. `name` is the short code of each.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    /// Larger than [`FILE_LIMIT`].
    FileLimit,
    /// The file ends inside a field or a block.
    Truncated,
    /// Not a KDBX file.
    Signature,
    /// Not KDBX 4.0 or 4.1.
    Version,
    /// A header field is repeated, missing or has a wrong size.
    Header,
    /// An unknown compression, or a value that is compressed by itself.
    Compression,
    /// Another cipher than AES-256-CBC.
    Cipher,
    /// Another key derivation than Argon2id 1.3 with exactly its parameters.
    Kdf,
    /// The parameters of the key derivation are not a dictionary.
    Dictionary,
    /// A cost of the key derivation above the limits, or below what Argon2
    /// takes.
    KdfLimit,
    /// Bytes after the last block.
    TrailingData,
    /// The header does not match its checksum.
    Digest,
    /// The key file is not an XML key file of version 2.0.
    KeyFile,
    /// The key does not open the file, or the file was changed.
    Authentication,
    /// More than [`INFLATED_LIMIT`] after decompression.
    InflatedLimit,
    /// The inner header lacks the stream cipher or its key, or repeats them.
    InnerHeader,
    /// Another inner stream cipher than ChaCha20.
    InnerStream,
    /// A document type declaration.
    Doctype,
    /// A namespace declaration or a name with a prefix.
    Namespace,
    /// Two fields of one name in an entry.
    DuplicateField,
    /// Elements nested deeper than [`DEPTH_LIMIT`].
    DepthLimit,
    /// More than [`NODE_LIMIT`] elements and attributes.
    NodeLimit,
    /// Damaged content behind a valid authentication: padding, compression,
    /// XML that is not well-formed, base64, text outside UTF-8, or an
    /// attachment that is not there.
    Invalid,
    /// The system gave no memory.
    Memory,
}

impl Stop {
    pub const ALL: [Self; 24] = [
        Self::FileLimit,
        Self::Truncated,
        Self::Signature,
        Self::Version,
        Self::Header,
        Self::Compression,
        Self::Cipher,
        Self::Kdf,
        Self::Dictionary,
        Self::KdfLimit,
        Self::TrailingData,
        Self::Digest,
        Self::KeyFile,
        Self::Authentication,
        Self::InflatedLimit,
        Self::InnerHeader,
        Self::InnerStream,
        Self::Doctype,
        Self::Namespace,
        Self::DuplicateField,
        Self::DepthLimit,
        Self::NodeLimit,
        Self::Invalid,
        Self::Memory,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::FileLimit => "file-limit",
            Self::Truncated => "truncated",
            Self::Signature => "signature",
            Self::Version => "version",
            Self::Header => "header",
            Self::Compression => "compression",
            Self::Cipher => "cipher",
            Self::Kdf => "kdf",
            Self::Dictionary => "dictionary",
            Self::KdfLimit => "kdf-limit",
            Self::TrailingData => "trailing-data",
            Self::Digest => "digest",
            Self::KeyFile => "keyfile",
            Self::Authentication => "authentication",
            Self::InflatedLimit => "inflated-limit",
            Self::InnerHeader => "inner-header",
            Self::InnerStream => "inner-stream",
            Self::Doctype => "doctype",
            Self::Namespace => "namespace",
            Self::DuplicateField => "duplicate-field",
            Self::DepthLimit => "depth-limit",
            Self::NodeLimit => "node-limit",
            Self::Invalid => "invalid",
            Self::Memory => "memory",
        }
    }
}

impl std::fmt::Display for Stop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

impl std::error::Error for Stop {}

/// One element of the document. Text and attribute values are erased when
/// dropped. `Debug` shows the name only.
#[derive(Clone, Default)]
pub struct Element {
    pub name: String,
    /// In the order of the file. Names are unique.
    pub attributes: Vec<(String, Zeroizing<String>)>,
    /// The text before the first child, or all of it without children. For
    /// an element with `Protected="True"` this is the decrypted value.
    pub text: Zeroizing<String>,
    /// The text between the end of this element and the next sibling or the
    /// end of the parent.
    pub tail: Zeroizing<String>,
    pub children: Vec<Element>,
}

impl Element {
    pub fn attribute(&self, name: &str) -> Option<&str> {
        let found = self.attributes.iter().find(|(key, _)| key == name);
        found.map(|(_, value)| value.as_str())
    }

    /// The first child of this name.
    pub fn child(&self, name: &str) -> Option<&Element> {
        self.children.iter().find(|child| child.name == name)
    }

    pub fn children_named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Element> {
        self.children.iter().filter(move |child| child.name == name)
    }

    /// Whether the value was encrypted in the inner stream.
    pub fn protected(&self) -> bool {
        self.attribute("Protected") == Some("True")
    }
}

impl std::fmt::Debug for Element {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Element({})", self.name)
    }
}

/// The content of an attachment and its flags. Erased when dropped.
#[derive(Clone)]
pub struct Attachment {
    pub flags: u8,
    pub content: Zeroizing<Vec<u8>>,
}

/// A file that was authenticated, decrypted and parsed. `Debug` shows no
/// content.
#[derive(Clone)]
pub struct Document {
    /// The whole version word, `0x40000` or `0x40001`.
    pub version: u32,
    /// The public custom data of the header as it is, empty if there is none.
    pub public: Vec<u8>,
    /// Whether the header has the field for public custom data at all.
    pub public_field: bool,
    /// Header fields that this reader does not know, by identifier.
    pub outer_unknown: Vec<(u8, Vec<u8>)>,
    pub compressed: bool,
    /// Bytes, passes and lanes of the key derivation.
    pub costs: (u64, u64, u32),
    /// Inner header fields that this reader does not know.
    pub inner_unknown: Vec<(u8, Zeroizing<Vec<u8>>)>,
    /// The length of the key of the inner stream.
    pub inner_key_length: usize,
    /// The attachments, in the order of the inner header.
    pub pool: Vec<Attachment>,
    pub root: Element,
    /// Whether the XML holds a comment or a processing instruction.
    pub markup: bool,
    /// SHA-256 of the salt, the master seed, the IV and the inner key, to
    /// tell whether a save drew new ones.
    pub randoms: [[u8; 32]; 4],
}

impl std::fmt::Debug for Document {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Document(..)")
    }
}

/// Authenticate, decrypt and parse a complete file.
///
/// `passphrase` is used as it is, an empty one too. `key_file` is the content
/// of an XML key file of version 2.0.
pub fn read(file: &[u8], passphrase: &[u8], key_file: Option<&[u8]>) -> Result<Document, Stop> {
    let outer = inspect(file)?;
    let keys = keys::Keys::derive(&outer, passphrase, key_file)?;
    payload::open(file, &outer, &keys)
}
