//! From the passphrase and the key file to the keys of one file.
use crate::outer::Outer;
use crate::text::hex;
use crate::{Stop, xml};
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256, Sha512};
use zeroize::Zeroizing;

/// The keys of one file. Erased when dropped.
pub(crate) struct Keys {
    /// For the MACs of the header and of the blocks.
    base: Zeroizing<[u8; 64]>,
    /// For the content.
    pub(crate) cipher: Zeroizing<[u8; 32]>,
}

/// The 32 bytes of an XML key file of version 2.0.
///
/// Other forms of a key file are refused: this profile writes none, and a
/// file that is taken as raw bytes by one reader and as XML by another would
/// give two keys.
fn key_file(content: &[u8]) -> Result<Zeroizing<[u8; 32]>, Stop> {
    let document = xml::parse(content).map_err(|_| Stop::KeyFile)?;
    let root = &document.root;
    if root.name != "KeyFile" || xml::namespaced(root) {
        return Err(Stop::KeyFile);
    }
    let version = root.child("Meta").and_then(|meta| meta.child("Version"));
    let data = root.child("Key").and_then(|key| key.child("Data"));
    let (Some(version), Some(data)) = (version, data) else {
        return Err(Stop::KeyFile);
    };
    // Exactly this version, as the programs write it. Another one may mean
    // another way to the key, and a reader that guesses takes the wrong one.
    let stated = version.children.is_empty() && version.attributes.is_empty();
    if !stated || version.text.as_str() != "2.0" || !data.children.is_empty() {
        return Err(Stop::KeyFile);
    }
    let mut digits = Zeroizing::new(Vec::with_capacity(data.text.len()));
    digits.extend(data.text.bytes().filter(|byte| !b" \t\r\n".contains(byte)));
    let mut key = Zeroizing::new([0; 32]);
    let mut check = [0; 4];
    let stated = data.attribute("Hash").ok_or(Stop::KeyFile)?;
    if !hex(&digits, &mut key[..]) || !hex(stated.as_bytes(), &mut check) {
        return Err(Stop::KeyFile);
    }
    if Sha256::digest(&key[..])[..4] != check {
        return Err(Stop::KeyFile);
    }
    Ok(key)
}

/// Argon2id 1.3 into 32 bytes. The memory is asked for in a way that can
/// fail, and is erased afterwards.
fn argon2id(input: &[u8; 32], outer: &Outer<'_>) -> Result<Zeroizing<[u8; 32]>, Stop> {
    let (memory, passes, lanes) = outer.costs;
    // `inspect` has bounded all three, so the conversions cannot fail.
    let blocks = u32::try_from(memory / 1024).map_err(|_| Stop::KdfLimit)?;
    let passes = u32::try_from(passes).map_err(|_| Stop::KdfLimit)?;
    let params =
        argon2::Params::new(blocks, passes, lanes, Some(32)).map_err(|_| Stop::KdfLimit)?;
    let mut memory = Zeroizing::new(Vec::new());
    memory
        .try_reserve_exact(params.block_count())
        .map_err(|_| Stop::Memory)?;
    memory.resize(params.block_count(), argon2::Block::default());
    let mut key = Zeroizing::new([0; 32]);
    argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params)
        .hash_password_into_with_memory(input, outer.salt, &mut key[..], memory.as_mut_slice())
        .map_err(|_| Stop::KdfLimit)?;
    Ok(key)
}

impl Keys {
    /// Derive the keys. This is the expensive step: `inspect` has made sure
    /// that its cost is within the limits.
    pub(crate) fn derive(
        outer: &Outer<'_>,
        passphrase: &[u8],
        file: Option<&[u8]>,
    ) -> Result<Self, Stop> {
        let mut composite = Sha256::new();
        composite.update(Zeroizing::new(<[u8; 32]>::from(Sha256::digest(passphrase))));
        if let Some(file) = file {
            composite.update(key_file(file)?);
        }
        let composite = Zeroizing::new(<[u8; 32]>::from(composite.finalize()));
        let transformed = argon2id(&composite, outer)?;
        let mut base = Sha512::new();
        base.update(outer.seed);
        base.update(&transformed[..]);
        base.update([1]);
        let mut cipher = Sha256::new();
        cipher.update(outer.seed);
        cipher.update(&transformed[..]);
        Ok(Self {
            base: Zeroizing::new(base.finalize().into()),
            cipher: Zeroizing::new(cipher.finalize().into()),
        })
    }

    /// Whether `tag` is the MAC of `parts` under the key of this index. The
    /// comparison takes the same time wherever the tags differ.
    pub(crate) fn authentic(&self, index: u64, parts: &[&[u8]], tag: &[u8]) -> bool {
        let mut key = Sha512::new();
        key.update(index.to_le_bytes());
        key.update(&self.base[..]);
        let key = Zeroizing::new(<[u8; 64]>::from(key.finalize()));
        let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(&key[..]) else {
            return false;
        };
        for part in parts {
            mac.update(part);
        }
        mac.verify_slice(tag).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An XML key file with this version text and a valid checksum.
    fn file(version: &str) -> String {
        let key = [0x5a; 32];
        let hex =
            |bytes: &[u8]| -> String { bytes.iter().map(|byte| format!("{byte:02X}")).collect() };
        let check = hex(&Sha256::digest(key)[..4]);
        format!(
            "<KeyFile><Meta>{version}</Meta><Key><Data Hash=\"{check}\">{}</Data></Key></KeyFile>",
            hex(&key)
        )
    }

    #[test]
    fn only_version_2_0_of_the_key_file_is_taken() {
        let taken = |version: &str| key_file(file(version).as_bytes()).map(|key| *key);
        assert_eq!(taken("<Version>2.0</Version>"), Ok([0x5a; 32]));
        for version in [
            "<Version>2.1</Version>",
            "<Version>2.invalid</Version>",
            "<Version>2.</Version>",
            "<Version>2.00</Version>",
            "<Version>2.0.1</Version>",
            "<Version>2</Version>",
            "<Version>1.0</Version>",
            "<Version>1.00</Version>",
            "<Version>3.0</Version>",
            "<Version> 2.0</Version>",
            "<Version>2.0\n</Version>",
            "<Version></Version>",
            "<Version>2.0<x/></Version>",
            "<Version x=\"1\">2.0</Version>",
            "",
        ] {
            assert_eq!(taken(version), Err(Stop::KeyFile), "{version}");
        }
    }
}
