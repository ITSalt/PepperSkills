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
    /// There is a sign between the parts with a space next to it. A sign alone,
    /// as in `Xk9;mP2`, can belong to a password as well.
    pub strong: bool,
    /// The last part is divided in the same way: there are more values.
    pub more: bool,
    /// Signs that touch a value and are in none. The owner has to see them: one
    /// of them can be the end of a password.
    pub left: Vec<String>,
}

/// `NAME=value`, `name: value` or `name - value`, as the import reads them.
pub fn pair(line: &str) -> Option<(&str, &str)> {
    let line = line.trim_start();
    let plain = line.strip_prefix("export");
    let plain = plain.filter(|rest| rest.starts_with(char::is_whitespace));
    let plain = plain.map(str::trim_start);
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
            // `https://ivan:secret@example.org` has no name.
            let name = !label.is_empty() && !label.contains("://");
            return name.then_some((label, after));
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

/// Endings of the names of hosts that are written without `https://`. A login
/// such as `ivan.petrov` has none of them.
const ENDINGS: &[&str] = &[
    "ru", "su", "рф", "com", "net", "org", "info", "biz", "io", "app", "dev", "pro", "online",
    "shop", "store", "site", "cloud", "tech", "club", "xyz", "ai", "me", "tv", "cc", "co", "eu",
    "de", "uk", "fr", "us", "by", "kz", "ua", "edu", "gov",
];

/// A web address and nothing else, also one without `https://`: `www.ozon.ru`.
pub fn address(text: &str) -> bool {
    let text = text.trim().to_lowercase();
    if text.contains(char::is_whitespace) {
        return false;
    }
    if text.contains("://") {
        return true;
    }
    let host = text.split(['/', '?', '#']).next().unwrap_or("");
    let (host, port) = host.split_once(':').unwrap_or((host, "0"));
    let usual =
        |part: &str| !part.is_empty() && part.chars().all(|c| c.is_alphanumeric() || c == '-');
    let end = host.rsplit_once('.').map_or("", |(_, end)| end);
    host.contains('.')
        && host.split('.').all(usual)
        && port.chars().all(|c| c.is_ascii_digit())
        && (ENDINGS.contains(&end) || host.starts_with("www."))
}

/// Whether an address in this text holds a login or a password, such as
/// `https://ivan:secret@example.org`.
pub fn credentials(text: &str) -> bool {
    text.match_indices("://").any(|(at, sign)| {
        let rest = text[at + sign.len()..].split(char::is_whitespace);
        let rest = rest.into_iter().next().unwrap_or("");
        let host = rest.split(['/', '?', '#']).next().unwrap_or("");
        // What follows the colon of a host is a number. Otherwise it is a
        // password with one of these signs in it.
        let port = host.rsplit_once(':').filter(|_| !host.ends_with(']'));
        host.contains('@')
            || rest.contains('@')
                && port.is_some_and(|(_, port)| !port.chars().all(|c| c.is_ascii_digit()))
    })
}

/// The number of a telephone, which is a usual login.
pub fn phone(text: &str) -> bool {
    let digits = text.chars().filter(char::is_ascii_digit).count();
    let usual = |c: char| c.is_ascii_digit() || " +-()".contains(c);
    (10..=15).contains(&digits) && text.trim().chars().all(usual)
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

/// A tab, or a sign with a space next to it.
fn beside(text: &str, sign: &Range<usize>) -> bool {
    let blank = text[sign.clone()].trim().is_empty();
    let before = text[..sign.start].ends_with(char::is_whitespace);
    let after = text[sign.end..].starts_with(char::is_whitespace);
    &text[sign.clone()] == "\t" || !blank && (before || after)
}

/// A sign with no space on one of its sides, at least. A blank is none.
fn touches(text: &str, sign: &Range<usize>) -> bool {
    let before = text[..sign.start].ends_with(char::is_whitespace);
    let after = text[sign.end..].starts_with(char::is_whitespace);
    !text[sign.clone()].trim().is_empty() && !(before && after)
}

/// The end of a value before the next name in its line: how long the value is,
/// and the sign after it that is left out. A sign is left out only if it stands
/// alone between blanks, or if it is a comma or a semicolon before a blank.
/// Everything else belongs to the value. `None` if no blank stands before the
/// name, as in `(login: a)`: then nobody can tell where the value ends.
pub fn end(text: &str) -> Option<(usize, Option<char>)> {
    let value = text.trim_end();
    if value.len() == text.len() && !text.is_empty() {
        return None;
    }
    let Some(sign) = value.chars().next_back() else {
        return Some((value.len(), None));
    };
    let before = &value[..value.len() - sign.len_utf8()];
    let alone = before.ends_with(char::is_whitespace) && "/|,;-–—".contains(sign);
    if alone || !before.is_empty() && ",;".contains(sign) {
        return Some((before.trim_end().len(), Some(sign)));
    }
    Some((value.len(), None))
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
    let mut left = Vec::new();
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
        strong &= beside(text, &sign);
        if word.trim().is_empty() && word != "\t" {
            // More words than parts: a sentence, not a list.
            if text.split_whitespace().count() > parts - found.len() {
                return None;
            }
        }
        if touches(text, &sign) {
            left.push(word.to_owned());
        }
        last = Some(word.to_owned());
        found.push(trimmed(line, rest.start..rest.start + sign.start)?);
        rest = trimmed(line, rest.start + sign.end..rest.end)?;
    }
    let text = &line[rest.clone()];
    let more = last.is_some_and(|sign| {
        let mut again = text.match_indices(&*sign);
        again.any(|(at, _)| beside(text, &(at..at + sign.len())))
    });
    found.push(rest);
    let parts = found.iter().map(|part| characters(line, part));
    Some(Cut {
        parts: parts.collect(),
        strong,
        more,
        left,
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
    fn a_sign_that_touches_a_value_is_told_if_it_is_left_out() {
        let left = |line| cut(line, Label::None, 2).map(|cut| cut.left);
        let none: [&str; 0] = [];
        for line in ["Qw / ivan", "Qw ivan", "Qw\tivan"] {
            assert_eq!(left(line).unwrap(), none, "{line}");
        }
        for (line, sign) in [("Qw, ivan", ","), ("Qw ;ivan", ";"), ("Qw/ivan", "/")] {
            assert_eq!(left(line).unwrap(), [sign], "{line}");
        }
    }

    #[test]
    fn a_sign_without_a_space_does_not_say_that_there_are_two_values() {
        let of = |line| cut(line, Label::None, 2).map(|cut| (cut.strong, cut.more));
        for line in [
            "ivan / Qw",
            "ivan, Qw",
            "ivan; Q/w",
            "ivan\tQw",
            "ivan | Q;w",
        ] {
            assert_eq!(of(line), Some((true, false)), "{line}");
        }
        for line in ["Xk9;mP2qLr", "a/b", "a,b", "a|b", "ivan Qw"] {
            assert_eq!(of(line), Some((false, false)), "{line}");
        }
        assert_eq!(of("example.com / ivan / Qw"), Some((true, true)));
        assert_eq!(of("example.com\tivan\tQw"), Some((true, true)));
    }

    #[test]
    fn an_address_is_known_with_and_without_its_beginning() {
        for text in [
            "www.ozon.ru",
            "ozon.ru",
            "Ozon.ru/my",
            "a.b.com:8080",
            "почта.рф",
            "https://a",
        ] {
            assert!(address(text), "{text}");
        }
        for text in [
            "ivan.petrov",
            "ivan@mail.ru",
            "Qwerty.1",
            "ozon",
            "a b.ru",
            ".ru",
            "a.ru:x",
        ] {
            assert!(!address(text), "{text}");
        }
        for text in [
            "https://ivan:Q1@example.org",
            "\"https://ivan@example.org\"",
            "see postgres://ivan:Q1@db/x",
            "https://ivan:Q/1@example.org",
        ] {
            assert!(credentials(text), "{text}");
        }
        for text in [
            "https://example.org:80/@ivan",
            "https://example.org/a?b=c@d",
            "ivan@a.ru",
            "[::1]",
        ] {
            assert!(!credentials(text), "{text}");
        }
        assert!(phone("+7 (900) 123-45-67") && !phone("12345") && !phone("Qw 9001234567"));
    }

    #[test]
    fn names_quotes_and_blocks_end_where_the_import_says() {
        assert_eq!(pair("export A_B = 'c'"), Some(("A_B", " 'c'")));
        assert_eq!(pair("exporter=1"), Some(("exporter", "1")));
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
