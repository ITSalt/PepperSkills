//! Bytes to text to lines. Wrong bytes are refused, never replaced.
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;
use core::ops::Range;
use zeroize::Zeroizing;

/// The largest file that is read, in bytes.
pub const LIMIT: usize = 1024 * 1024;

const UTF8_MARK: &[u8] = &[0xEF, 0xBB, 0xBF];

/// The encoding of a file. The owner names it: nothing is detected. A byte
/// order mark at the start is left out, and one of another encoding is refused.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Encoding {
    #[default]
    Utf8,
    Utf16Le,
    Utf16Be,
    Windows1251,
}

/// Why a file was not read. Lines are counted from 1.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The file has more than [`LIMIT`] bytes.
    TooLarge,
    /// Bytes that are no text in the named encoding.
    Bytes { line: usize },
    /// A character that a database cannot hold as text: a control character
    /// other than a tab and the ends of lines. It often means that the named
    /// encoding is wrong.
    Character { line: usize },
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLarge => write!(f, "the file is larger than {LIMIT} bytes"),
            Self::Bytes { line } => write!(f, "line {line}: not text in this encoding"),
            Self::Character { line } => write!(f, "line {line}: a control character"),
        }
    }
}

impl core::error::Error for Refusal {}

/// The upper half of Windows-1251 up to 0xBF. After it come the letters from
/// U+0410 to U+044F in order. 0x98 is not assigned.
const UPPER: [char; 64] = [
    'Ђ', 'Ѓ', '‚', 'ѓ', '„', '…', '†', '‡', '€', '‰', 'Љ', '‹', 'Њ', 'Ќ', 'Ћ', 'Џ', //
    'ђ', '‘', '’', '“', '”', '•', '–', '—', '\0', '™', 'љ', '›', 'њ', 'ќ', 'ћ', 'џ', //
    '\u{A0}', 'Ў', 'ў', 'Ј', '¤', 'Ґ', '¦', '§', 'Ё', '©', 'Є', '«', '¬', '\u{AD}', '®',
    'Ї', //
    '°', '±', 'І', 'і', 'ґ', 'µ', '¶', '·', 'ё', '№', 'є', '»', 'ј', 'Ѕ', 'ѕ', 'ї',
];

fn windows_1251(byte: u8) -> Option<char> {
    match byte {
        0..=0x7F => Some(byte.into()),
        0x98 => None,
        0x80..=0xBF => UPPER.get(usize::from(byte - 0x80)).copied(),
        0xC0.. => char::from_u32(0x410 + u32::from(byte - 0xC0)),
    }
}

/// The text of a file and where its lines are, without their ends.
pub(crate) struct Lines {
    text: Zeroizing<String>,
    spans: Vec<Range<usize>>,
}

impl Lines {
    pub fn len(&self) -> usize {
        self.spans.len()
    }

    /// A line by its index from 0. Beyond the last one it is empty.
    pub fn get(&self, at: usize) -> &str {
        let span = self.spans.get(at).cloned();
        span.and_then(|span| self.text.get(span)).unwrap_or("")
    }

    pub fn blank(&self, at: usize) -> bool {
        self.get(at).trim().is_empty()
    }

    fn new(text: Zeroizing<String>) -> Self {
        let spans = spans(&text);
        Self { text, spans }
    }
}

/// A line ends with LF, CR LF or CR. The end of the last one may be missing.
fn spans(text: &str) -> Vec<Range<usize>> {
    let bytes = text.as_bytes();
    let (mut spans, mut start, mut at) = (Vec::new(), 0, 0);
    while let Some(byte) = bytes.get(at) {
        let end = at;
        at += 1;
        if *byte == b'\r' && bytes.get(at) == Some(&b'\n') {
            at += 1;
        } else if *byte != b'\n' && *byte != b'\r' {
            continue;
        }
        spans.push(start..end);
        start = at;
    }
    if start < bytes.len() {
        spans.push(start..bytes.len());
    }
    spans
}

/// The number of the line that comes right after `text`.
fn number(text: &str) -> usize {
    let open = !text.is_empty() && !text.ends_with(['\n', '\r']);
    spans(text).len() + usize::from(!open)
}

pub(crate) fn decode(bytes: &[u8], encoding: Encoding) -> Result<Lines, Refusal> {
    if bytes.len() > LIMIT {
        return Err(Refusal::TooLarge);
    }
    if encoding != Encoding::Utf8 && bytes.starts_with(UTF8_MARK) {
        return Err(Refusal::Bytes { line: 1 });
    }
    // Room for the longest result, so that no copy is left by growing.
    let mut text = Zeroizing::new(String::with_capacity(match encoding {
        Encoding::Utf8 => bytes.len(),
        _ => bytes.len() * 3,
    }));
    match encoding {
        Encoding::Utf8 => {
            let bytes = bytes.strip_prefix(UTF8_MARK).unwrap_or(bytes);
            text.push_str(core::str::from_utf8(bytes).map_err(|error| {
                let good = bytes.get(..error.valid_up_to()).unwrap_or(&[]);
                let good = core::str::from_utf8(good).unwrap_or("");
                Refusal::Bytes { line: number(good) }
            })?);
        }
        Encoding::Windows1251 => {
            for byte in bytes {
                let Some(character) = windows_1251(*byte) else {
                    return Err(Refusal::Bytes {
                        line: number(&text),
                    });
                };
                text.push(character);
            }
        }
        Encoding::Utf16Le | Encoding::Utf16Be => {
            let (pairs, odd) = bytes.as_chunks::<2>();
            let units = pairs.iter().map(|pair| match encoding {
                Encoding::Utf16Le => u16::from_le_bytes(*pair),
                _ => u16::from_be_bytes(*pair),
            });
            for (at, character) in char::decode_utf16(units).enumerate() {
                match character {
                    Ok('\u{FEFF}') if at == 0 => {}
                    // The mark of the other byte order.
                    Ok('\u{FFFE}') if at == 0 => return Err(Refusal::Bytes { line: 1 }),
                    Ok(character) => text.push(character),
                    Err(_) => {
                        return Err(Refusal::Bytes {
                            line: number(&text),
                        });
                    }
                }
            }
            if !odd.is_empty() {
                return Err(Refusal::Bytes {
                    line: number(&text),
                });
            }
        }
    }
    if let Some(at) = text.find(|character| !storable(character)) {
        let good = text.get(..at).unwrap_or("");
        return Err(Refusal::Character { line: number(good) });
    }
    Ok(Lines::new(text))
}

/// Whether XML, and so a database, can hold this character as text.
pub(crate) fn storable(character: char) -> bool {
    matches!(character, '\t' | '\n' | '\r' | ' '..='\u{FFFD}' | '\u{10000}'..)
}
