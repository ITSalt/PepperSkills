use std::fmt;
use zeroize::{ZeroizeOnDrop, Zeroizing};

/// Bytes that are never printed and are erased when dropped.
///
/// It takes over the buffer it is made from. Copies that existed before, and
/// copies made by the system, are out of its reach. `Debug` hides the content
/// and its length, and there is no `Display`:
///
/// ```compile_fail,E0277
/// let secret = pepper_vault_codec::Secret::from(String::from("invented"));
/// println!("{secret}");
/// ```
pub struct Secret(Zeroizing<Vec<u8>>);

impl Secret {
    /// Look at the content. Do not copy it into anything that is not erased.
    pub fn expose(&self) -> &[u8] {
        &self.0
    }
}

impl From<Vec<u8>> for Secret {
    fn from(bytes: Vec<u8>) -> Self {
        Self(Zeroizing::new(bytes))
    }
}

impl From<String> for Secret {
    fn from(text: String) -> Self {
        text.into_bytes().into()
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(..)")
    }
}

impl ZeroizeOnDrop for Secret {}

/// What opens a database.
#[derive(Debug)]
pub struct Key {
    pub passphrase: Secret,
    /// The content of the key file, not its path.
    pub key_file: Option<Secret>,
}

impl ZeroizeOnDrop for Key {}
