//! Names of fields as people write them, in Russian and English.
use crate::import::Name;
use alloc::string::String;
use zeroize::Zeroizing;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Known {
    Title,
    UserName,
    Password,
    Url,
    Notes,
    /// A usual name without a standard field. It is kept as it is written.
    Other,
}

const LABELS: &[(Known, &[&str])] = &[
    (Known::Title, &["title", "service", "название", "сервис"]),
    (
        Known::UserName,
        &[
            "login",
            "user",
            "username",
            "user name",
            "логин",
            "пользователь",
            "имя пользователя",
            "учетная запись",
            "учетка",
        ],
    ),
    (
        Known::Password,
        &["password", "pass", "passwd", "pwd", "пароль"],
    ),
    (
        Known::Url,
        &["url", "link", "site", "website", "ссылка", "сайт"],
    ),
    (
        Known::Notes,
        &[
            "note",
            "notes",
            "comment",
            "заметка",
            "заметки",
            "пометка",
            "примечание",
            "комментарий",
        ],
    ),
    (
        Known::Other,
        &[
            "email",
            "e mail",
            "mail",
            "почта",
            "phone",
            "телефон",
            "token",
            "токен",
            "api key",
            "apikey",
            "api token",
            "api ключ",
            "key",
            "ключ",
            "access key",
            "secret key",
            "client id",
            "client secret",
            "secret",
            "секрет",
            "private key",
            "public key",
            "приватный ключ",
            "закрытый ключ",
            "публичный ключ",
            "открытый ключ",
            "ssh key",
            "ssh ключ",
            "certificate",
            "сертификат",
            "pin",
            "пин",
            "пин код",
            "host",
            "хост",
            "server",
            "сервер",
            "port",
            "порт",
            "ip",
            "database",
            "db",
            "база",
            "база данных",
        ],
    ),
];

pub(crate) fn known(label: &str) -> Option<Known> {
    // Longer than any label. It also keeps this quick for long lines.
    if label.len() > 100 {
        return None;
    }
    let mut plain = Zeroizing::new(String::with_capacity(label.len() * 3));
    let words = label.split(|c: char| c.is_whitespace() || matches!(c, '_' | '-'));
    for word in words.filter(|word| !word.is_empty()) {
        if !plain.is_empty() {
            plain.push(' ');
        }
        for letter in word.chars().flat_map(char::to_lowercase) {
            plain.push(if letter == 'ё' { 'е' } else { letter });
        }
    }
    let of = |(known, labels): &(Known, &[&str])| labels.contains(&&**plain).then_some(*known);
    LABELS.iter().find_map(of)
}

/// The field that a known label stands for. A note has none.
pub(crate) fn name(known: Known, label: &str) -> Option<Name> {
    match known {
        Known::Title => Some(Name::Title),
        Known::UserName => Some(Name::UserName),
        Known::Password => Some(Name::Password),
        Known::Url => Some(Name::Url),
        Known::Notes => None,
        Known::Other => Name::new(label),
    }
}

/// Whether a text goes on with another known label, as in `a; password: b` or
/// `a password b`. Without a sign after it the label counts between two other
/// things only: alone, or at an end, it can be the value.
///
/// In a heading such words are usual, so only those for a login and a password
/// count there without a sign.
pub(crate) fn inside(text: &str, heading: bool) -> bool {
    let mut before = "";
    let mut any = false;
    let mut words = text.split_whitespace().peekable();
    while let Some(word) = words.next() {
        // An address has signs of its own. What is joined to it is not one.
        let address = word.contains("://");
        let ends: &[char] = match address {
            true => &[',', ';', '|'],
            false => &[',', ';', '|', '/', '(', ')', ':', '='],
        };
        let mut parts = word.split_inclusive(ends).peekable();
        while let Some(part) = parts.next() {
            let label = part.trim_end_matches(ends);
            if label.is_empty() {
                continue;
            }
            let next = match parts.peek() {
                Some(_) => None,
                None => words.peek(),
            };
            let sign = match address {
                true => label.contains([':', '=']) && !label.contains("://"),
                false => {
                    part.ends_with([':', '='])
                        || next.is_some_and(|next| {
                            next.starts_with([':', '=']) || matches!(*next, "-" | "–" | "—")
                        })
                }
            };
            let label = label.split([':', '=']).next().unwrap_or(label);
            let mut both = Zeroizing::new(String::with_capacity(before.len() + 1 + label.len()));
            both.push_str(before);
            both.push(' ');
            both.push_str(label);
            let more = parts.peek().is_some() || next.is_some();
            let counts = |known: Known| {
                let login = matches!(known, Known::UserName | Known::Password);
                sign || (any && more && (login || !heading))
            };
            if known(label).or_else(|| known(&both)).is_some_and(counts) {
                return true;
            }
            before = label;
            any = true;
        }
    }
    false
}

/// Whether a value is one thing, as far as its field tells. The fields for the
/// title, the login and the address are not hidden, so a password must not get
/// into them unseen. Every other value can be anything.
pub(crate) fn single(name: &Name, value: &str) -> bool {
    let value = value.trim();
    let login = |value: &str| {
        let usual = |c: char| c.is_alphanumeric() || "._-+@\\$".contains(c);
        value.chars().all(usual) && value.matches('\\').count() < 2
    };
    match name {
        Name::Title => !value.contains(['@', '\t', '|', ';', '/', '\\']) && !inside(value, true),
        Name::UserName => login(value),
        Name::Url => address(value),
        Name::Custom(_) if MAIL.contains(&&*name.as_str().to_lowercase()) => login(value),
        Name::Custom(_) | Name::Password => true,
    }
}

/// Names of a field that holds an address of mail, and so a login.
const MAIL: &[&str] = &["email", "e-mail", "mail", "почта"];

/// One address without a login in it.
fn address(value: &str) -> bool {
    let rest = value.split_once("://").map_or(value, |(_, rest)| rest);
    let host = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    !host.contains('@') && !value.contains(|c: char| c.is_whitespace() || ",;|".contains(c))
}
