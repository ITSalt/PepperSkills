//! How a line that the import has left open is written: where its name ends,
//! and where it can be cut. These are offers for the owner and decide nothing.
use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Label {
    None,
    /// A name that people use for a field, or any name in a dotenv file.
    Usual,
    Unknown,
}

/// The parts of a line, in characters from 0.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cut {
    pub parts: Vec<Range<usize>>,
    /// There is a sign between the parts, not only a space.
    pub strong: bool,
}

/// `NAME=value`, `name: value` or `name - value`, as the import reads them.
pub fn pair(line: &str) -> Option<(&str, &str)> {
    let line = line.trim_start();
    let plain = line.strip_prefix("export").map(str::trim_start);
    for line in [plain, Some(line)].into_iter().flatten() {
        let name = |c: char| c.is_ascii_alphanumeric() || "_.-".contains(c);
        let end = line.find(|c| !name(c)).unwrap_or(line.len());
        let (label, rest) = line.split_at(end);
        let begins = label.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_');
        if let Some(value) = rest.trim_start().strip_prefix('=')
            && begins
        {
            return Some((label, value));
        }
    }
    let mut before = 'x';
    for (at, sign) in line.char_indices() {
        let after = &line[at + sign.len_utf8()..];
        let apart = before.is_whitespace() && after.starts_with(char::is_whitespace);
        before = sign;
        let splits = match sign {
            ':' => !after.starts_with("//"),
            '=' => true,
            '-' | '–' | '—' => apart,
            _ => false,
        };
        if splits {
            let label = line[..at].trim();
            return (!label.is_empty()).then_some((label, after));
        }
    }
    None
}

/// How many of these lines a block such as a PEM key takes, with a line for its
/// name before it. `None` if none begins here.
pub fn block(lines: &[&str]) -> Option<usize> {
    let begins = |line: &&str| line.contains("-----BEGIN ");
    let start = match lines {
        [first, ..] if begins(first) => 0,
        [first, second, ..] if first.trim_end().ends_with([':', '=']) && begins(second) => 1,
        _ => return None,
    };
    let more = lines.iter().enumerate().skip(start);
    for (at, line) in more {
        if line.contains("-----END ") {
            return Some(at + 1);
        }
        if at > start && begins(line) {
            return Some(at);
        }
    }
    Some(lines.len())
}

/// How many of these lines a value in quotes takes, and whether it can be read
/// without them: they are closed, and at most a comment follows.
pub fn quoted(lines: &[&str]) -> (usize, bool) {
    let value = lines.first().and_then(|line| pair(line));
    let value = value.map_or("", |(_, value)| value.trim_start());
    let Some(quote) = value.chars().next().filter(|c| matches!(c, '"' | '\'')) else {
        return (1, true);
    };
    let first = &value[1..];
    let all = std::iter::once(first).chain(lines.iter().skip(1).copied());
    for (at, line) in all.enumerate() {
        let mut escaped = false;
        for (place, letter) in line.char_indices() {
            if letter == quote && !escaped {
                let rest = &line[place + 1..];
                let comment =
                    rest.starts_with(char::is_whitespace) && rest.trim_start().starts_with('#');
                return (at + 1, rest.trim().is_empty() || comment);
            }
            escaped = letter == '\\' && !escaped && quote == '"';
        }
    }
    (1, false)
}

/// An address of mail and nothing else.
pub fn mail(text: &str) -> bool {
    let Some((name, host)) = text.trim().split_once('@') else {
        return false;
    };
    let usual = |c: char| c.is_alphanumeric() || "._-+".contains(c);
    let end = host.rsplit_once('.').map_or("", |(_, end)| end);
    let word = end.chars().count() > 1 && end.chars().all(char::is_alphabetic);
    !name.is_empty() && word && name.chars().all(usual) && host.chars().all(usual)
}

/// A heading without the signs around it, in characters. `None` if there are
/// none.
pub fn heading(line: &str) -> Option<Range<usize>> {
    let text = line.trim();
    let inner = text.trim_start_matches('#').trim_end_matches(':').trim();
    if inner.is_empty() || inner == text {
        return None;
    }
    let start = line.find(inner)?;
    Some(characters(line, &(start..start + inner.len())))
}

fn characters(line: &str, bytes: &Range<usize>) -> Range<usize> {
    let count = |end: usize| line[..end].chars().count();
    count(bytes.start)..count(bytes.end)
}

/// A range without the spaces at its ends. `None` if nothing is left.
fn trimmed(line: &str, range: Range<usize>) -> Option<Range<usize>> {
    let text = &line[range.clone()];
    let start = range.start + (text.len() - text.trim_start().len());
    let text = text.trim();
    (!text.is_empty()).then(|| start..start + text.len())
}

/// The place of the first sign between two parts: one with spaces around it
/// goes before one without.
fn sign(text: &str) -> Option<Range<usize>> {
    // In an address the usual signs mean something else.
    let address = text.contains("://");
    let mut tight = None;
    let mut before = 'x';
    for (at, letter) in text.char_indices() {
        let range = at..at + letter.len_utf8();
        let after = &text[range.end..];
        let spaced = before.is_whitespace() && after.starts_with(char::is_whitespace);
        before = letter;
        if spaced && "/|;,:=-–—".contains(letter) {
            return Some(range);
        }
        let divides = |letter| !address && "/|;,".contains(letter);
        if tight.is_some() {
            continue;
        }
        if letter.is_whitespace() {
            // `a ;b`: the sign divides, not the space before it.
            let next = range.end + (after.len() - after.trim_start().len());
            let sign = after.trim_start().starts_with(divides);
            tight = Some(if sign { next..next + 1 } else { range });
        } else if divides(letter) {
            tight = Some(range);
        }
    }
    tight
}

/// Whether a text is divided by a sign. Then it is no name of a field.
pub fn divided(text: &str) -> bool {
    sign(text).is_some_and(|at| text[at].trim() != "" || text.contains('\t'))
}

/// Cut a line into this many parts. A name that is not usual is the first of
/// them, and a usual one is none. The last part takes all that is left.
pub fn cut(line: &str, label: Label, parts: usize) -> Option<Cut> {
    let mut found = Vec::new();
    let mut strong = true;
    let mut rest = trimmed(line, 0..line.len())?;
    if let (Label::Usual | Label::Unknown, Some((name, value))) = (label, pair(line)) {
        if label == Label::Unknown {
            let start = line.find(name)?;
            found.push(start..start + name.len());
        }
        rest = trimmed(line, line.len() - value.len()..line.len())?;
    }
    let mut last: Option<String> = None;
    while found.len() + 1 < parts {
        let text = &line[rest.clone()];
        let sign = match &last {
            // The same sign again, or it is a part of the value.
            Some(last) => text.find(&**last).map(|at| at..at + last.len()),
            None => sign(text),
        }?;
        let word = &text[sign.clone()];
        if word.trim().is_empty() && word != "\t" {
            strong = false;
            // More words than parts: a sentence, not a list.
            if text.split_whitespace().count() > parts - found.len() {
                return None;
            }
        }
        last = Some(word.to_owned());
        found.push(trimmed(line, rest.start..rest.start + sign.start)?);
        rest = trimmed(line, rest.start + sign.end..rest.end)?;
    }
    found.push(rest);
    let parts = found.iter().map(|part| characters(line, part));
    Some(Cut {
        parts: parts.collect(),
        strong,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parts(line: &str, label: Label, count: usize) -> Vec<String> {
        let cut = cut(line, label, count).map(|cut| cut.parts);
        let of = |part: Range<usize>| line.chars().skip(part.start).take(part.len()).collect();
        cut.unwrap_or_default().into_iter().map(of).collect()
    }

    #[test]
    fn a_line_is_cut_where_people_divide_it() {
        for line in [
            "ivan / Qw/er;1",
            "ivan/Qw/er;1",
            "ivan | Qw/er;1",
            "ivan;Qw/er;1",
            "ivan, Qw/er;1",
            "ivan\tQw/er;1",
            "ivan ;Qw/er;1",
            "  ivan — Qw/er;1 ",
            "ivan Qw/er;1",
        ] {
            assert_eq!(parts(line, Label::None, 2), ["ivan", "Qw/er;1"], "{line}");
        }
        for (line, label) in [
            ("Почта: ivan / Qw er", Label::Unknown),
            ("Почта - ivan;Qw er", Label::Unknown),
            ("Почта / ivan / Qw er", Label::None),
        ] {
            let expected = ["Почта", "ivan", "Qw er"];
            assert_eq!(parts(line, label, 3), expected, "{line}");
        }
        assert_eq!(parts("логин: ivan Qw", Label::Usual, 2), ["ivan", "Qw"]);
        assert_eq!(parts("root: Qw er", Label::Unknown, 2), ["root", "Qw er"]);
        for line in ["ivan", "a few words more", "ivan /", " ", ""] {
            assert_eq!(cut(line, Label::None, 2), None, "{line}");
        }
    }

    #[test]
    fn names_quotes_and_blocks_end_where_the_import_says() {
        assert_eq!(pair("export A_B = 'c'"), Some(("A_B", " 'c'")));
        assert_eq!(pair("ключ api - c:d"), Some(("ключ api", " c:d")));
        assert_eq!(pair("https://example.com"), None);
        assert_eq!(quoted(&["A=\"b\\\"c", "D=e\" # f", "G=h"]), (2, true));
        assert_eq!(quoted(&["A='b\\' # c"]), (1, true));
        assert_eq!(quoted(&["A=\"b\"c"]), (1, false));
        assert_eq!(quoted(&["A='b", "c"]), (1, false));
        let key = ["ключ:", "-----BEGIN A-----", "b", "-----END A-----", "c"];
        assert_eq!(block(&key), Some(4));
        assert_eq!(block(&key[1..3]), Some(2));
        assert_eq!(block(&key[..1]), None);
        assert_eq!(heading("## Почта: "), Some(3..8));
        assert_eq!(heading("Почта"), None);
        assert!(mail("ivan@example.com") && !mail("P@ss1") && !mail("a b@example.com"));
    }
}
