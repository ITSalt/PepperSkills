//! One JSON apply frame, terminated by EOF. Never expose parser diagnostics,
//! derive Debug for a frame, or serialize values into a journal.
use crate::{Error, Result, Ticket};
use serde::Deserialize;
use serde::de::{MapAccess, Visitor};
use std::{collections::BTreeMap, fmt, io::Read};

pub const MAX_FRAME: usize = 256 * 1024;
pub(crate) const MAX_NAMES: usize = 4096;
pub type Values = BTreeMap<String, String>;

pub struct Frame {
    pub(crate) ticket: Ticket,
    pub(crate) expected_revision: u64,
    pub(crate) values: Values,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Wire {
    version: String,
    request_id: String,
    target_id: String,
    generation: String,
    expected_revision: u64,
    #[serde(deserialize_with = "values")]
    values: Values,
}

impl Frame {
    pub fn read(input: impl Read) -> Result<Self> {
        // Never size a buffer from an untrusted hint. A single extra byte
        // distinguishes an exactly full frame from a truncated prefix.
        let limit = MAX_FRAME + 1;
        let mut bytes = Vec::with_capacity(limit);
        input.take(limit as u64).read_to_end(&mut bytes)?;
        if bytes.len() > MAX_FRAME || bytes.iter().find(|b| !b.is_ascii_whitespace()) != Some(&b'{')
        {
            return Err(Error::Invalid);
        }
        let wire: Wire = serde_json::from_slice(&bytes).map_err(|_| Error::Invalid)?;
        if wire.version != "1"
            || !valid_request(&wire.request_id)
            || !valid_alias(&wire.target_id)
            || !valid_generation(&wire.generation)
        {
            return Err(Error::Invalid);
        }
        Ok(Self {
            ticket: Ticket {
                request_id: wire.request_id,
                target_id: wire.target_id,
                generation: wire.generation,
            },
            expected_revision: wire.expected_revision,
            values: wire.values,
        })
    }
}

fn values<'de, D: serde::Deserializer<'de>>(decoder: D) -> std::result::Result<Values, D::Error> {
    struct Unique;
    impl<'de> Visitor<'de> for Unique {
        type Value = Values;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a bounded map of unique names")
        }

        fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> std::result::Result<Values, M::Error> {
            let mut values = Values::new();
            while let Some(name) = map.next_key::<String>()? {
                if values.len() == MAX_NAMES || !valid_name(&name) || values.contains_key(&name) {
                    return Err(serde::de::Error::custom("invalid map"));
                }
                values.insert(name, map.next_value()?);
            }
            Ok(values)
        }
    }
    decoder.deserialize_map(Unique)
}

pub(crate) fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .enumerate()
            .all(|(i, b)| b.is_ascii_uppercase() || b == b'_' || (i > 0 && b.is_ascii_digit()))
}

pub(crate) fn valid_alias(alias: &str) -> bool {
    (1..=48).contains(&alias.len())
        && alias.as_bytes()[0].is_ascii_lowercase()
        && alias
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn valid_generation(generation: &str) -> bool {
    let Some((epoch, sequence)) = generation.split_once('-') else {
        return false;
    };
    epoch.len() == 32
        && epoch
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
        && sequence.starts_with(|c| matches!(c, '1'..='9'))
        && sequence.parse::<u64>().is_ok()
}

/// A new UUID, version 4.
#[cfg(unix)]
pub(crate) fn new_request() -> Result<String> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|_| Error::Unavailable)?;
    bytes[6] = bytes[6] & 0x0f | 0x40;
    bytes[8] = bytes[8] & 0x3f | 0x80;
    let mut id = format!("{:032x}", u128::from_be_bytes(bytes));
    for place in [20, 16, 12, 8] {
        id.insert(place, '-');
    }
    Ok(id)
}

pub(crate) fn valid_request(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            14 => b == b'4',
            19 => matches!(b, b'8' | b'9' | b'a' | b'b'),
            _ => b.is_ascii_digit() || matches!(b, b'a'..=b'f'),
        })
}
