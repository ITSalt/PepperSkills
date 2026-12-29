//! Hex, base64, CRC-32 and buffers that leave no copy behind when they grow.
use zeroize::Zeroizing;

/// Decode exactly `out.len()` bytes of hex, in either case.
pub(crate) fn hex(digits: &[u8], out: &mut [u8]) -> bool {
    let nibble = |digit: u8| char::from(digit).to_digit(16).map(|value| value as u8);
    if digits.len() != out.len() * 2 {
        return false;
    }
    for ([high, low], byte) in digits.as_chunks::<2>().0.iter().zip(out) {
        match (nibble(*high), nibble(*low)) {
            (Some(high), Some(low)) => *byte = high << 4 | low,
            _ => return false,
        }
    }
    true
}

fn sextet(symbol: u8) -> Option<u8> {
    match symbol {
        b'A'..=b'Z' => Some(symbol - b'A'),
        b'a'..=b'z' => Some(symbol - b'a' + 26),
        b'0'..=b'9' => Some(symbol - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

/// Decode standard base64 with its padding. Spaces, tabs and line breaks
/// between symbols are skipped. Everything else that a strict decoder
/// refuses is refused: other symbols, missing or surplus padding and bits
/// that belong to no byte.
pub fn base64(text: &str) -> Option<Zeroizing<Vec<u8>>> {
    let symbols = || text.bytes().filter(|byte| !b" \t\r\n".contains(byte));
    let count = symbols().count();
    if count % 4 != 0 {
        return None;
    }
    let mut out = Zeroizing::new(Vec::new());
    out.try_reserve_exact(count / 4 * 3).ok()?;
    let mut quad = [0u8; 4];
    let (mut filled, mut padding) = (0, 0);
    for symbol in symbols() {
        if symbol == b'=' {
            padding += 1;
        } else if padding > 0 {
            return None;
        }
        quad[filled] = if symbol == b'=' { 0 } else { sextet(symbol)? };
        filled += 1;
        if filled == 4 {
            filled = 0;
            let bits = quad
                .iter()
                .fold(0u32, |bits, six| bits << 6 | u32::from(*six));
            out.extend_from_slice(&bits.to_be_bytes()[1..]);
        }
    }
    // The bits that the padding covers must be zero.
    let spare = match padding {
        0 => true,
        1 => quad[2] & 0b11 == 0,
        2 => quad[1] & 0b1111 == 0,
        _ => false,
    };
    let length = out.len().checked_sub(padding).filter(|_| spare)?;
    out.truncate(length);
    Some(out)
}

const fn crc_table() -> [u32; 256] {
    let mut table = [0; 256];
    let mut index = 0;
    while index < 256 {
        let mut value = index as u32;
        let mut bit = 0;
        while bit < 8 {
            value = if value & 1 == 1 {
                0xedb8_8320 ^ (value >> 1)
            } else {
                value >> 1
            };
            bit += 1;
        }
        table[index] = value;
        index += 1;
    }
    table
}

static CRC_TABLE: [u32; 256] = crc_table();

/// CRC-32 as gzip uses it, over data that arrives in pieces.
pub(crate) struct Crc(u32);

impl Crc {
    pub(crate) fn new() -> Self {
        Self(!0)
    }

    pub(crate) fn update(&mut self, bytes: &[u8]) {
        let step = |crc: u32, byte: &u8| CRC_TABLE[usize::from((crc as u8) ^ byte)] ^ (crc >> 8);
        self.0 = bytes.iter().fold(self.0, step);
    }

    pub(crate) fn finish(&self) -> u32 {
        !self.0
    }
}

/// Append to text that is erased when dropped. A plain `push_str` would move
/// the text to a larger buffer and leave the old one as it is.
pub(crate) fn push(text: &mut Zeroizing<String>, more: &str) {
    if text.capacity() - text.len() < more.len() {
        let needed = text.len() + more.len();
        // Exactly once for the usual single run of text, doubled after that.
        let room = if text.is_empty() { needed } else { needed * 2 };
        let mut larger = String::with_capacity(room);
        larger.push_str(text);
        drop(Zeroizing::new(std::mem::replace(&mut **text, larger)));
    }
    text.push_str(more);
}

pub(crate) fn push_char(text: &mut Zeroizing<String>, more: char) {
    push(text, more.encode_utf8(&mut [0; 4]));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_is_strict() {
        let decoded = |text| base64(text).map(|bytes| bytes.to_vec());
        assert_eq!(decoded(""), Some(vec![]));
        assert_eq!(decoded("bWFya2Vy"), Some(b"marker".to_vec()));
        assert_eq!(decoded("bWFya2U="), Some(b"marke".to_vec()));
        assert_eq!(decoded("bWFyaw=="), Some(b"mark".to_vec()));
        assert_eq!(decoded(" bWFy\r\n\ta2Vy "), Some(b"marker".to_vec()));
        assert_eq!(decoded("AAAAAAAAAAAAAAAAAAAAAA=="), Some(vec![0; 16]));
        // Padding that is missing, misplaced or too long.
        for text in [
            "bWFyaw", "bWFyaw=", "bWFya2U", "bW=ya2Vy", "bWFy====", "=", "b===",
        ] {
            assert_eq!(decoded(text), None, "{text}");
        }
        // Symbols of other alphabets and bits that belong to no byte.
        for text in [
            "bWFy-2Vy",
            "bWFy_2Vy",
            "bWFy\u{e9}2Vy",
            "bWFyaw=x",
            "bWFyax==",
            "bWFya2V=",
        ] {
            assert_eq!(decoded(text), None, "{text}");
        }
    }

    #[test]
    fn hex_and_crc() {
        let mut out = [0; 2];
        assert!(hex(b"0aFf", &mut out) && out == [10, 255]);
        assert!(!hex(b"0aF", &mut out) && !hex(b"0aFg", &mut out) && !hex(b"0aFf00", &mut out));
        assert!(!hex(b"+aFf", &mut out));
        let mut crc = Crc::new();
        assert_eq!(crc.finish(), 0);
        crc.update(b"1234");
        crc.update(b"56789");
        assert_eq!(crc.finish(), 0xcbf4_3926);
    }

    #[test]
    fn growing_keeps_the_text() {
        let mut text = Zeroizing::new(String::new());
        for part in ["one", "", " two", " three and more"] {
            push(&mut text, part);
        }
        push_char(&mut text, '\u{96ea}');
        assert_eq!(text.as_str(), "one two three and more\u{96ea}");
    }
}
