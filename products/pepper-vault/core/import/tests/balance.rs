//! Every line is accounted for once, whatever the file and the decisions are.
mod support;
use pepper_vault_import::*;
use std::time::{Duration, Instant};
use support::*;

/// SplitMix64, so that every run makes the same files.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut mixed = self.0;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        mixed ^ (mixed >> 31)
    }

    fn below(&mut self, limit: usize) -> usize {
        (self.next() % limit as u64) as usize
    }

    fn of<T: Clone>(&mut self, all: &[T]) -> T {
        all[self.below(all.len())].clone()
    }
}

const PARTS: &[&str] = &[
    "",
    "",
    "  ",
    "Example",
    "Example prod",
    "# stage",
    "# prod",
    "#x",
    "-----",
    "login: a",
    "пароль: b",
    "пароль - \"b\"",
    "note: c",
    "важно: d",
    "token:",
    "words and words",
    "https://example.com",
    "A_KEY=e",
    "A_KEY='f' # g",
    "export B_KEY=\"h",
    "i\"",
    "C_KEY=\"j\\\"k\"",
    "PROD_KEY=l",
    "-----BEGIN A-----",
    "bQ==",
    "-----END A-----",
    "D_KEY=-----BEGIN A-----",
    "'",
];

fn decision(random: &mut Random, lines: usize) -> Decision {
    let mut some = Vec::new();
    let mut line = random.below(lines) + 1;
    for _ in 0..=random.below(4) {
        if line <= lines {
            some.push(line);
        }
        line += 1 + random.below(2);
    }
    let draft = random.of(&[None, Some(0), Some(1), Some(2)]);
    let name = random.of(&[Name::Title, Name::Password, name("A_KEY"), name("n")]);
    let first = some[0];
    match random.below(13) {
        10 | 11 => Decision::Two {
            line: first,
            draft,
            fields: [
                (name, random.of(&[0..1, 2..4])),
                (
                    random.of(&[Name::UserName, Name::Password]),
                    random.of(&[1..2, 4..5]),
                ),
            ],
        },
        0 | 1 => Decision::Field {
            lines: some,
            draft,
            name,
            take: random.of(&[
                Take::Lines,
                Take::Value,
                Take::Dotenv { escapes: true },
                Take::Part(0..2),
            ]),
        },
        2 => Decision::Note { lines: some, draft },
        3 => Decision::Skip { lines: some },
        4 => Decision::Rename { line: first, name },
        5 => Decision::Choose { line: first },
        6 => Decision::Move { lines: some, draft },
        7 => Decision::Title {
            draft: draft.unwrap_or(0),
            title: Title::new("t").unwrap(),
        },
        8 => Decision::Environment {
            lines: some,
            environment: random.of(&[None, Some(Environment::Qa)]),
        },
        9 => Decision::Split,
        _ => Decision::Confirm { draft: first },
    }
}

/// Settle what is left, as an owner would who keeps everything.
fn settle(import: &mut Import, source: &str) {
    for step in 0.. {
        assert!(step < 1000, "no end in {source:?}");
        let Err(issues) = import.finish() else { return };
        let decision = match issues[0].clone() {
            Issue::Lines { lines, draft, .. } => Decision::Note {
                lines,
                draft: Some(draft),
            },
            Issue::RepeatedName { lines, .. } if step % 2 == 0 || lines.len() == 1 => {
                Decision::Choose { line: lines[0] }
            }
            Issue::RepeatedName { lines, .. } if import.value(lines[0]).is_none() => {
                Decision::Choose { line: lines[1] }
            }
            Issue::RepeatedName { lines, .. } => Decision::Rename {
                line: lines[0],
                name: name(&format!("name {step}")),
            },
            Issue::NoTitle { draft } => Decision::Confirm { draft },
            Issue::RepeatedTitle { drafts } => Decision::Confirm { draft: drafts[0] },
            Issue::Environments { .. } => Decision::Split,
        };
        import.decide(&decision).unwrap();
        balanced(import, source);
    }
}

/// Nothing but blank lines, comments and what was skipped is missing from the
/// drafts, and a line of a note comes back as it is written.
fn kept(import: &Import, source: &str) {
    let drafts: Vec<_> = import.finish().unwrap().iter().map(shown).collect();
    let infos = import.drafts();
    assert_eq!(drafts.len(), infos.len());
    for (draft, info) in drafts.iter().zip(&infos) {
        let notes: Vec<_> = info
            .notes
            .iter()
            .map(|line| import.text(*line).unwrap())
            .collect();
        let found = draft.iter().find(|(name, _)| name == "Notes");
        assert_eq!(found.is_some(), !notes.is_empty(), "{source:?}");
        if let Some((_, found)) = found {
            assert_eq!(*found, notes.join("\n"));
        }
        for field in &info.fields {
            let value = import.value_of(field.lines[0], &field.name).unwrap();
            let pair = (field.name.as_str().to_string(), value.to_string());
            assert!(draft.contains(&pair), "{source:?}");
        }
    }
}

#[test]
fn generated_files_with_decisions() {
    let mut random = Random(7319);
    let (mut decided, mut refused) = (0, 0);
    for round in 0..4000 {
        let count = 1 + random.below(14);
        let parts: Vec<_> = (0..count).map(|_| random.of(PARTS)).collect();
        let source = parts.join(random.of(&["\n", "\r\n"]));
        let mut import = match round % 2 {
            0 => txt(&source),
            _ => dotenv(&source),
        };
        balanced(&import, &source);
        let lines = import.report().lines.len();
        for _ in 0..random.below(8) {
            if lines == 0 {
                break;
            }
            let before = (import.report(), import.drafts());
            let decision = decision(&mut random, lines);
            match import.decide(&decision) {
                Ok(()) => decided += 1,
                Err(_) => {
                    refused += 1;
                    assert_eq!((import.report(), import.drafts()), before);
                }
            }
            balanced(&import, &source);
        }
        settle(&mut import, &source);
        kept(&import, &source);
    }
    // The control: both ways were taken often.
    assert!(decided > 1000 && refused > 1000, "{decided} {refused}");
}

#[test]
fn samples_with_every_line_skipped_or_kept() {
    for source in [MIXED, "", "\n\n", "A=b # c\nd\n"] {
        let mut import = txt(source);
        settle(&mut import, source);
        kept(&import, source);
        let mut import = txt(source);
        let lines: Vec<_> = (1..=line_count(source)).collect();
        if !lines.is_empty() {
            import.decide(&Decision::Skip { lines }).unwrap();
        }
        balanced(&import, source);
        assert!(import.drafts().is_empty());
    }
}

/// Files made to be slow. A quarter of the limit takes about a second in a
/// debug build if each line is looked at a fixed number of times, and far more
/// than the bound if a line costs as much as all lines before it.
#[test]
fn large_files_are_read_in_one_pass() {
    let parts = [
        "-----BEGIN A-----\n",
        "-----BEGIN A-----\n\n",
        "A_B=\"\n",
        "A_B='x\nC_D=\"y\n",
        "A_B=\"x\\\n",
        "login: a\n\n",
        "# stage\nA_B=c\n# prod\nA_B=c\n\n",
        "login: a;b;c;d;e;f;g;h\n",
        "A_B=a 'b # c' # d\n",
        "x\n",
        "# x\n",
        "token: a a a a a a\n",
    ];
    let read = |part: &str| {
        let source = part.repeat(LIMIT / 4 / part.len());
        for import in [txt, dotenv] {
            let start = Instant::now();
            let mut import = import(&source);
            import.decide(&Decision::Split).unwrap();
            let lines = import.report().lines.len();
            assert!(start.elapsed() < Duration::from_secs(15), "{part:?}");
            assert_eq!(lines, source.lines().count());
        }
    };
    std::thread::scope(|scope| {
        for part in parts {
            scope.spawn(move || read(part));
        }
    });
}
