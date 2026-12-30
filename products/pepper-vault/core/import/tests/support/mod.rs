//! What the tests share. All data here is invented.
#![allow(dead_code)]
use pepper_vault_import::{Doubt, Draft, Encoding, Format, Import, Issue, Kind, Name, Role};

/// Marks for stage and production, a repeated name, a block of several lines
/// and a line that cannot be read.
pub const MIXED: &str = "\
Example shop
логин: shop-admin
пароль: invented-one
https://shop.example.com
заметка: ask the invented owner first

Example database
# stage
DB_USER=stage_user
DB_PASSWORD='invented stage'
# prod
DB_USER=prod_user
DB_PASSWORD=invented#prod

-----

Example server
login: root
password: invented-two
password: invented-three
ключ:
-----BEGIN INVENTED KEY-----
aW52ZW50ZWQga2V5IG9mIG5vdGhpbmc=

c2Vjb25kIHBhcnQ=
-----END INVENTED KEY-----
invented words without a name
";

pub fn txt(text: &str) -> Import {
    Import::new(text.as_bytes(), Format::Txt, Encoding::Utf8).unwrap()
}

pub fn dotenv(text: &str) -> Import {
    Import::new(text.as_bytes(), Format::Dotenv, Encoding::Utf8).unwrap()
}

pub fn name(name: &str) -> Name {
    Name::new(name).unwrap()
}

pub fn text(secret: &pepper_vault_codec::Secret) -> &str {
    std::str::from_utf8(secret.expose()).unwrap()
}

/// The fields of a draft with their values, the title and the note too.
pub fn shown(draft: &Draft) -> Vec<(String, String)> {
    let title = draft.title.iter().map(|value| ("Title", value));
    let fields = draft.fields.iter();
    let fields = fields.map(|(name, value)| (name.as_str(), value));
    let notes = draft.notes.iter().map(|value| ("Notes", value));
    let all = title.chain(fields).chain(notes);
    all.map(|(name, value)| (name.into(), text(value).into()))
        .collect()
}

pub fn pairs(expected: &[(&str, &str)]) -> Vec<(String, String)> {
    let expected = expected.iter();
    expected
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .collect()
}

pub fn doubts(import: &Import) -> Vec<(Doubt, Vec<usize>)> {
    let issues = import.report().issues.into_iter();
    issues
        .filter_map(|issue| match issue {
            Issue::Lines { doubt, lines, .. } => Some((doubt, lines)),
            _ => None,
        })
        .collect()
}

pub fn line_count(text: &str) -> usize {
    text.replace("\r\n", "\n")
        .replace('\r', "\n")
        .lines()
        .count()
}

/// Every line of the source has one role, and the drafts hold exactly the
/// lines whose role says so.
pub fn balanced(import: &Import, source: &str) {
    let report = import.report();
    let numbers: Vec<_> = report.lines.iter().map(|line| line.number).collect();
    assert_eq!(numbers, (1..=line_count(source)).collect::<Vec<_>>());

    let mut held = Vec::new();
    for draft in import.drafts() {
        for field in &draft.fields {
            for line in &field.lines {
                held.push((*line, draft.id, true));
            }
        }
        held.extend(draft.notes.iter().map(|line| (*line, draft.id, false)));
    }
    held.sort();
    // Two fields of one line are one place.
    let two = report.lines.iter().filter(|line| {
        matches!(
            line.role,
            Role::Field {
                kind: Kind::Two,
                ..
            }
        )
    });
    let before = held.len();
    held.dedup();
    assert_eq!(before - held.len(), two.count());
    let roles = report.lines.iter().filter_map(|line| match line.role {
        Role::Field { draft, .. } => Some((line.number, draft, true)),
        Role::Note { draft } => Some((line.number, draft, false)),
        _ => None,
    });
    assert_eq!(held, roles.collect::<Vec<_>>());

    let mut open: Vec<usize> = doubts(import)
        .into_iter()
        .flat_map(|doubt| doubt.1)
        .collect();
    open.sort();
    let roles = report.lines.iter();
    let roles = roles.filter(|line| matches!(line.role, Role::Open { .. }));
    assert_eq!(open, roles.map(|line| line.number).collect::<Vec<_>>());

    for line in &report.lines {
        let empty = import.text(line.number).unwrap().trim().is_empty();
        if line.role == Role::Blank {
            assert!(empty, "line {} is not empty", line.number);
        }
    }
    // Nothing is given out while something is open, and nothing is kept back.
    assert_eq!(import.finish().is_ok(), report.issues.is_empty());
}
