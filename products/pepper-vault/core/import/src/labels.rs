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

/// Whether a value goes on with another known label, as in
/// `login: a password: b`.
pub(crate) fn inside(value: &str) -> bool {
    let trim = |c: char| matches!(c, ',' | ';' | '(' | '/' | '|');
    let mut before = "";
    let mut words = value.split_whitespace().peekable();
    while let Some(word) = words.next() {
        let word = word.trim_start_matches(trim);
        let apart = words.peek().is_some_and(|next| {
            matches!(next.chars().next(), Some(':' | '=')) || matches!(*next, "-" | "–" | "—")
        });
        let label = match word.split_once([':', '=']) {
            Some((label, _)) => Some(label),
            None => apart.then_some(word),
        };
        if let Some(label) = label {
            let mut both = Zeroizing::new(String::with_capacity(before.len() + 1 + label.len()));
            both.push_str(before);
            both.push(' ');
            both.push_str(label);
            if known(label).is_some() || known(&both).is_some() {
                return true;
            }
        }
        before = word;
    }
    false
}
