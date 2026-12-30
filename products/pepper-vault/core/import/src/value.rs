//! How a name, a value, quotes and a block with bounds are written.
use crate::decode::Lines;
use crate::report::Doubt;
use alloc::string::String;
use zeroize::Zeroizing;

/// Text of the file. A larger buffer replaces it when it grows, and the old
/// one is erased.
#[derive(Default)]
pub(crate) struct Text(Zeroizing<String>);

impl Text {
    pub fn push(&mut self, more: &str) {
        let needed = self.0.len() + more.len();
        if needed > self.0.capacity() {
            let mut larger = Zeroizing::new(String::with_capacity(needed.max(64) * 2));
            larger.push_str(&self.0);
            self.0 = larger;
        }
        self.0.push_str(more);
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// A copy for the caller, in a buffer of its own that is erased too.
    pub fn secret(&self) -> pepper_vault_codec::Secret {
        String::from(self.as_str()).into()
    }
}

impl From<&str> for Text {
    fn from(text: &str) -> Self {
        Self(Zeroizing::new(text.into()))
    }
}

/// `NAME=value`, also with `export` before it and spaces around the sign.
pub(crate) fn assignment(line: &str) -> Option<(&str, &str)> {
    let plain = |line: &str| -> Option<usize> {
        let first = line.chars().next()?;
        let rest = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-');
        let length = line.find(|c| !rest(c))?;
        (first.is_ascii_alphabetic() || first == '_').then_some(length)
    };
    let of = |line| {
        let (name, rest) = str::split_at_checked(line, plain(line)?)?;
        Some((name, rest.trim_start().strip_prefix('=')?))
    };
    let line = line.trim_start();
    let exported = line.strip_prefix("export");
    let exported = exported.filter(|rest| rest.starts_with(char::is_whitespace));
    let exported = exported.and_then(|rest| of(rest.trim_start()));
    exported.or_else(|| of(line))
}

/// A name and what follows it: an assignment, `name: value` or `name - value`.
pub(crate) fn pair(line: &str) -> Option<(&str, &str)> {
    if let Some(found) = assignment(line) {
        return Some(found);
    }
    let signs = line.char_indices().find_map(|(at, sign)| {
        let after = line.get(at + sign.len_utf8()..)?;
        let apart = || {
            let before = line.get(..at).unwrap_or("");
            before.ends_with(char::is_whitespace) && after.starts_with(char::is_whitespace)
        };
        let splits = match sign {
            ':' => !after.starts_with("//"),
            '=' => true,
            '-' | '–' | '—' => apart(),
            _ => false,
        };
        splits.then_some((line.get(..at)?.trim(), after))
    });
    signs.filter(|(label, _)| !label.is_empty())
}

/// The label of a bound such as `-----BEGIN KEY-----` and what follows it.
fn bound<'a>(line: &'a str, word: &str) -> Option<(&'a str, &'a str)> {
    let line = line.trim_start();
    let inner = line.trim_start_matches('-');
    if line.len() - inner.len() < 4 {
        return None;
    }
    let inner = inner.trim_start().strip_prefix(word)?;
    let (label, after) = inner.strip_prefix(' ')?.split_once("----")?;
    let label = label.trim();
    (!label.is_empty()).then(|| (label, after.trim_start_matches('-')))
}

pub(crate) fn begins(text: &str) -> Option<&str> {
    bound(text, "BEGIN").map(|(label, _)| label)
}

/// The number of lines from `at` that a block takes, which begins with
/// `first` in the line `at`. `Err` holds the number of lines that belong to a
/// block without an end: up to an empty line or the next block.
pub(crate) fn block(lines: &Lines, at: usize, first: &str) -> Result<usize, usize> {
    let Some((label, after)) = bound(first, "BEGIN") else {
        return Err(1);
    };
    let ends = |text: &str| {
        bound(text, "END").is_some_and(|(end, after)| end == label && after.trim().is_empty())
    };
    if after.find("----").is_some_and(|end| {
        let end = after.get(end..).unwrap_or("");
        ends(end)
    }) {
        return Ok(1);
    }
    let mut until = None;
    for next in at + 1..lines.len() {
        let line = lines.get(next);
        if ends(line) {
            return Ok(next + 1 - at);
        }
        if begins(line).is_some() {
            return Err(until.unwrap_or(next - at));
        }
        if until.is_none() && lines.blank(next) {
            until = Some(next - at);
        }
    }
    Err(until.unwrap_or(lines.len() - at))
}

/// Lines `from..to` as they are written, after what is left of the first.
pub(crate) fn join(first: &str, lines: impl Iterator<Item = impl AsRef<str>>) -> Text {
    let mut text = Text::from(first);
    for line in lines {
        if !text.as_str().is_empty() {
            text.push("\n");
        }
        text.push(line.as_ref());
    }
    text
}

pub(crate) struct Read<'a> {
    pub value: Text,
    /// How many lines the value takes.
    pub lines: usize,
    /// The comment that follows the value.
    pub comment: Option<&'a str>,
    /// It can be read this way, but not only this way.
    pub doubt: Option<Doubt>,
}

/// Read a value by the rules of dotenv. `first` is what follows the sign in the
/// line `at`. Nothing is computed: `$NAME`, `$(command)` and backquotes are text.
///
/// `escapes` replaces sequences such as `\n` in double quotes. In a TXT file a
/// value in quotes ends before an empty line, unless a block with bounds is open.
pub(crate) fn read<'a>(
    lines: &'a Lines,
    at: usize,
    first: &'a str,
    escapes: bool,
    txt: bool,
) -> Result<Read<'a>, Doubt> {
    let start = first.trim_start();
    let quote = match start.chars().next() {
        Some(quote @ ('"' | '\'')) => quote,
        _ => return Ok(unquoted(first)),
    };
    let mut value = Text::default();
    let mut doubt = None;
    let mut bounded = false;
    let mut line = start.get(1..).unwrap_or("");
    for next in at.. {
        if next > at {
            if next >= lines.len() || (txt && !bounded && lines.blank(next)) {
                break;
            }
            line = lines.get(next);
            value.push("\n");
            let other =
                assignment(line).is_some_and(|(_, rest)| !rest.trim_matches('=').is_empty());
            if !bounded && (txt || other) {
                doubt = Some(Doubt::Swallowed);
            }
        }
        if line.contains("-----BEGIN ") {
            bounded = true;
        }
        if line.contains("-----END ") {
            bounded = false;
        }
        let mut letters = line.char_indices();
        while let Some((place, letter)) = letters.next() {
            if letter == quote {
                if quote == '\'' && line.get(..place).is_some_and(|text| text.ends_with('\\')) {
                    doubt = doubt.or(Some(Doubt::Escapes));
                }
                let rest = line.get(place + 1..).unwrap_or("");
                let comment = rest.trim_start().starts_with('#');
                if !rest.trim().is_empty() && !(comment && rest.starts_with(char::is_whitespace)) {
                    return Err(Doubt::Quotes);
                }
                return Ok(Read {
                    value,
                    lines: next + 1 - at,
                    comment: comment.then_some(rest),
                    doubt,
                });
            }
            let mut buffer = Zeroizing::new([0; 4]);
            if quote == '\'' || letter != '\\' {
                value.push(letter.encode_utf8(&mut *buffer));
                continue;
            }
            let escaped = letters.next().map(|(_, letter)| letter);
            // Programs agree about this one only.
            if escaped != Some('n') {
                doubt = doubt.or(Some(Doubt::Escapes));
            }
            let replaced = match escaped {
                Some('n') => Some("\n"),
                Some('r') => Some("\r"),
                Some('t') => Some("\t"),
                Some('\\') => Some("\\"),
                Some('"') => Some("\""),
                Some('$') => Some("$"),
                _ => None,
            };
            match replaced.filter(|_| escapes) {
                Some(replaced) => value.push(replaced),
                None => {
                    value.push("\\");
                    if let Some(escaped) = escaped {
                        value.push(escaped.encode_utf8(&mut *buffer));
                    }
                }
            }
        }
    }
    Err(Doubt::Unclosed)
}

/// Where a comment can begin: at a sign with a space before it.
fn signs(text: &str) -> impl Iterator<Item = usize> {
    let mut before = 'x';
    text.char_indices().filter_map(move |(at, letter)| {
        let begins = letter == '#' && before.is_whitespace();
        before = letter;
        begins.then_some(at)
    })
}

/// What may be a comment in a line that was not read.
pub(crate) fn remark(text: &str) -> &str {
    let last = signs(text).last();
    last.and_then(|at| text.get(at..)).unwrap_or("")
}

const QUOTES: [char; 3] = ['"', '\'', '`'];

/// Whether quotes or brackets are open at the end of a text.
#[derive(Default)]
struct Open {
    quotes: [bool; 3],
    brackets: [usize; 3],
    any: bool,
}

impl Open {
    fn read(&mut self, text: &str) {
        for letter in text.chars() {
            if let Some(kind) = QUOTES.iter().position(|quote| *quote == letter) {
                self.quotes[kind] = !self.quotes[kind];
                self.any = true;
            } else if let Some(kind) = "([{".find(letter) {
                self.brackets[kind] += 1;
            } else if let Some(kind) = ")]}".find(letter) {
                self.brackets[kind] = self.brackets[kind].saturating_sub(1);
            }
        }
    }

    fn is_open(&self) -> bool {
        self.quotes.contains(&true) || self.brackets.iter().any(|count| *count > 0)
    }
}

/// Without quotes at its start the value is what is written, up to a comment.
/// A sign inside quotes or brackets begins none, and where that is not certain
/// it is for the owner to say.
fn unquoted(first: &str) -> Read<'_> {
    let (mut open, mut read) = (Open::default(), 0);
    let (mut comment, mut doubt) = (None, None);
    for at in signs(first) {
        open.read(first.get(read..at).unwrap_or(""));
        read = at;
        if open.is_open() {
            doubt = Some(Doubt::Comment);
            continue;
        }
        let rest = first.get(at..).unwrap_or("");
        if open.any && rest.contains(QUOTES) {
            doubt = Some(Doubt::Comment);
        }
        comment = Some(at);
        break;
    }
    let value = first.get(..comment.unwrap_or(first.len())).unwrap_or("");
    if comment.is_some() && value.trim().is_empty() {
        doubt = Some(Doubt::Comment);
    }
    Read {
        value: value.trim().into(),
        lines: 1,
        comment: comment.and_then(|at| first.get(at..)),
        doubt,
    }
}
