//! TXT files, and the decisions of the owner.
mod support;
use pepper_vault_import::*;
use support::*;

#[test]
fn a_mixed_file_gives_drafts_and_marks_then_the_whole_set() {
    let mut import = txt(MIXED);
    balanced(&import, MIXED);
    let environments = vec![Environment::Production, Environment::Stage];
    assert_eq!(
        import.finish().unwrap_err(),
        [
            Issue::Lines {
                doubt: Doubt::Unclear,
                draft: 2,
                lines: vec![27],
            },
            Issue::RepeatedName {
                draft: 1,
                lines: vec![10, 13],
            },
            Issue::RepeatedName {
                draft: 1,
                lines: vec![9, 12],
            },
            Issue::RepeatedName {
                draft: 2,
                lines: vec![19, 20],
            },
            Issue::Environments {
                found: environments.clone(),
            },
        ]
    );
    let decisions = [
        Decision::Split,
        Decision::Choose { line: 20 },
        Decision::Note {
            lines: vec![27],
            draft: Some(2),
        },
    ];
    for decision in &decisions {
        assert!(import.finish().is_err());
        import.decide(decision).unwrap();
        balanced(&import, MIXED);
    }
    let drafts = import.finish().unwrap();
    let found: Vec<_> = drafts.iter().map(|draft| draft.environment).collect();
    let [production, stage] = [environments[0], environments[1]];
    assert_eq!(found, [None, Some(stage), None, Some(production)]);
    let expected = [
        pairs(&[
            ("Title", "Example shop"),
            ("UserName", "shop-admin"),
            ("Password", "invented-one"),
            ("URL", "https://shop.example.com"),
            ("Notes", "заметка: ask the invented owner first"),
        ]),
        pairs(&[
            ("Title", "Example database"),
            ("DB_USER", "stage_user"),
            ("DB_PASSWORD", "invented stage"),
        ]),
        pairs(&[
            ("Title", "Example server"),
            ("UserName", "root"),
            ("Password", "invented-three"),
            (
                "ключ",
                "-----BEGIN INVENTED KEY-----\naW52ZW50ZWQga2V5IG9mIG5vdGhpbmc=\n\n\
                 c2Vjb25kIHBhcnQ=\n-----END INVENTED KEY-----",
            ),
            ("Notes", "invented words without a name"),
        ]),
        pairs(&[
            ("Title", "Example database"),
            ("DB_USER", "prod_user"),
            ("DB_PASSWORD", "invented#prod"),
        ]),
    ];
    assert_eq!(drafts.iter().map(shown).collect::<Vec<_>>(), expected);
    assert_eq!(import.report().lines[18].role, Role::Skipped);
}

/// A field with its value, or why there is none.
type Expected = Result<(&'static str, &'static str), Doubt>;

/// One line below a heading and a password, and what becomes of it.
#[test]
fn a_line_is_read_only_if_there_is_one_way() {
    let cases: &[(&str, Expected)] = &[
        ("login: a.b", Ok(("UserName", "a.b"))),
        ("Имя пользователя - a", Ok(("UserName", "a"))),
        ("Учётка: a", Ok(("UserName", "a"))),
        ("LOGIN=a", Ok(("UserName", "a"))),
        ("e-mail: a@example.com", Ok(("e-mail", "a@example.com"))),
        ("API key = a:b=c", Ok(("API key", "a:b=c"))),
        (
            "сайт: https://example.com/?a=b",
            Ok(("URL", "https://example.com/?a=b")),
        ),
        (
            "https://example.com/?a=b",
            Ok(("URL", "https://example.com/?a=b")),
        ),
        ("DB_HOST=a", Ok(("DB_HOST", "a"))),
        ("db_host=a", Ok(("db_host", "a"))),
        ("DB_HOST=\"a\\nb\"", Ok(("DB_HOST", "a\nb"))),
        ("токен: $(a) ${B} `c`", Ok(("токен", "$(a) ${B} `c`"))),
        ("токен: a#b", Ok(("токен", "a#b"))),
        ("токен: a #b", Err(Doubt::Comment)),
        ("DB_HOST=a #b", Err(Doubt::Comment)),
        ("токен: \"a\"", Err(Doubt::Quotes)),
        ("токен: \"a", Err(Doubt::Unclosed)),
        ("DB_HOST=\"a\\tb\"", Err(Doubt::Escapes)),
        ("login: a token: b", Err(Doubt::Unclear)),
        ("login: a, api key = b", Err(Doubt::Unclear)),
        ("login a", Err(Doubt::Unclear)),
        ("just words", Err(Doubt::Unclear)),
        ("a / b", Err(Doubt::Unclear)),
        ("https://a:b@example.com", Err(Doubt::UnknownName)),
        ("https://a@example.com", Err(Doubt::Unclear)),
        ("#a", Err(Doubt::Unclear)),
        ("# a", Err(Doubt::Unclear)),
        ("aW52ZW50ZWQ==", Err(Doubt::Unclear)),
        ("important: a", Err(Doubt::UnknownName)),
        ("token:", Err(Doubt::NoValue)),
        ("-----BEGIN A-----", Err(Doubt::Unclosed)),
    ];
    for (line, expected) in cases {
        let source = format!("Example\npassword: x\n{line}\n");
        let import = txt(&source);
        balanced(&import, &source);
        match expected {
            Err(doubt) => assert_eq!(doubts(&import), [(*doubt, vec![3])], "{line}"),
            Ok(pair) => {
                let drafts = import.finish().expect(line);
                let expected = pairs(&[("Title", "Example"), ("Password", "x"), *pair]);
                let mut found = shown(&drafts[0]);
                found.sort_by_key(|(name, _)| match name.as_str() {
                    "Title" => 0,
                    "Password" => 1,
                    _ => 2,
                });
                assert_eq!(found, expected, "{line}");
            }
        }
    }
}

#[test]
fn a_heading_needs_fields_below_it() {
    // Without them it can be anything, a password too.
    let import = txt("Example\ninvented-login\ninvented-password\n");
    assert_eq!(doubts(&import), [(Doubt::Unclear, vec![1, 2, 3])]);
    assert!(import.drafts().is_empty());

    // An empty line may only divide one entry.
    let mut import = txt("Example:\nlogin: a\n\npassword: b\n");
    assert_eq!(import.finish().unwrap_err(), [Issue::NoTitle { draft: 1 }]);
    let lines = import.drafts()[1].fields[0].lines.clone();
    let draft = Some(0);
    import.decide(&Decision::Move { lines, draft }).unwrap();
    let expected = [("Title", "Example"), ("UserName", "a"), ("Password", "b")];
    assert_eq!(shown(&import.finish().unwrap()[0]), pairs(&expected));
}

#[test]
fn drafts_with_one_title_are_confirmed_or_renamed() {
    let source = "Example\nlogin: a\n\nexample\nlogin: b\n\nlogin: c\n";
    let mut import = txt(source);
    let repeated = Issue::RepeatedTitle { drafts: vec![0, 1] };
    let untitled = Issue::NoTitle { draft: 2 };
    assert_eq!(import.finish().unwrap_err(), [untitled, repeated.clone()]);
    import.decide(&Decision::Confirm { draft: 2 }).unwrap();
    assert_eq!(import.finish().unwrap_err(), [repeated]);
    import.decide(&Decision::Confirm { draft: 1 }).unwrap();
    assert_eq!(import.finish().unwrap().len(), 3);
    // A title that comes later is not covered by what was confirmed.
    let title = Title::new("EXAMPLE").unwrap();
    import.decide(&Decision::Title { draft: 2, title }).unwrap();
    let repeated = Issue::RepeatedTitle { drafts: vec![0, 2] };
    assert_eq!(import.finish().unwrap_err(), [repeated]);
}

#[test]
fn a_title_that_is_entered_does_not_push_out_the_heading() {
    let mut import = txt("Example\nlogin: a\n");
    let title = Title::new("Other").unwrap();
    import.decide(&Decision::Title { draft: 0, title }).unwrap();
    let repeated = Issue::RepeatedName {
        draft: 0,
        lines: vec![1],
    };
    assert_eq!(import.finish().unwrap_err(), [repeated]);
    let mut other = txt("Example\nlogin: a\n");
    let title = Title::new("Other").unwrap();
    other.decide(&Decision::Title { draft: 0, title }).unwrap();
    import.decide(&Decision::Choose { line: 1 }).unwrap();
    let skip = Decision::Skip { lines: vec![1] };
    other.decide(&skip).unwrap();
    let title = |import: &Import| shown(&import.finish().unwrap()[0])[0].1.clone();
    assert_eq!(
        (title(&import), title(&other)),
        ("Example".into(), "Other".into())
    );
}

#[test]
fn the_owner_says_what_of_a_line_is_the_value() {
    let source = "Example\npassword: x\nпин \"a # b\" c\nTOKEN_A=\"a\\\"b\" # c\n";
    let field = |line, take| Decision::Field {
        lines: vec![line],
        draft: Some(0),
        name: name("given"),
        take,
    };
    let cases = [
        (3, Take::Lines, Some(("пин \"a # b\" c", false))),
        (3, Take::Value, None),
        (3, Take::Dotenv { escapes: true }, None),
        (3, Take::Part(5..10), Some(("a # b", true))),
        (3, Take::Part(5..5), None),
        (3, Take::Part(5..99), None),
        (4, Take::Value, Some(("\"a\\\"b\" # c", true))),
        (4, Take::Dotenv { escapes: true }, Some(("a\"b", true))),
        (4, Take::Dotenv { escapes: false }, Some(("a\\\"b", true))),
    ];
    for (line, take, expected) in cases {
        let mut import = txt(source);
        let before = import.report();
        let decided = import.decide(&field(line, take.clone()));
        balanced(&import, source);
        match expected {
            None => {
                assert_eq!(decided, Err(Refused::Take), "{line} {take:?}");
                assert_eq!(import.report(), before);
            }
            Some((value, partial)) => {
                assert_eq!(decided, Ok(()));
                assert_eq!(import.value(line), Some(value), "{line} {take:?}");
                assert_eq!(import.report().lines[line - 1].partial, partial);
            }
        }
    }
    // The usual word before the value says nothing that is lost.
    let mut import = txt("Example\nhttps://example.com\npassword a b\n");
    let decision = Decision::Field {
        lines: vec![3],
        draft: Some(0),
        name: Name::Password,
        take: Take::Part(9..12),
    };
    import.decide(&decision).unwrap();
    assert_eq!(import.value(3), Some("a b"));
    assert!(!import.report().lines[2].partial);
}

#[test]
fn what_is_left_of_a_field_waits_for_a_decision() {
    let source = "Example\n-----BEGIN A-----\na\n\nb\n-----END A-----\n";
    let mut import = txt(source);
    assert!(import.finish().is_ok());
    import.decide(&Decision::Skip { lines: vec![3] }).unwrap();
    balanced(&import, source);
    assert_eq!(doubts(&import).len(), 2);
    assert_eq!(doubts(&import)[0], (Doubt::Remainder, vec![2]));
    assert_eq!(doubts(&import)[1], (Doubt::Remainder, vec![5, 6]));
    assert_eq!(import.report().lines[3].role, Role::Blank);
}

#[test]
fn a_decision_that_does_not_fit_changes_nothing() {
    let source = "Example\npassword: x\nwords\nключ: -----BEGIN A-----\na\n-----END A-----\n";
    let mut import = txt(source);
    let before = import.report();
    let (draft, take) = (Some(0), Take::Lines);
    let cases = [
        (Decision::Skip { lines: vec![] }, Refused::Lines),
        (Decision::Skip { lines: vec![0] }, Refused::Lines),
        (Decision::Skip { lines: vec![7] }, Refused::Lines),
        (Decision::Skip { lines: vec![2, 2] }, Refused::Lines),
        (
            Decision::Note {
                lines: vec![3],
                draft: Some(1),
            },
            Refused::Draft,
        ),
        (
            Decision::Field {
                lines: vec![3],
                draft: Some(1),
                name: Name::Url,
                take,
            },
            Refused::Draft,
        ),
        (Decision::Confirm { draft: 1 }, Refused::Draft),
        (Decision::Choose { line: 2 }, Refused::NotRepeated),
        (Decision::Choose { line: 3 }, Refused::NotAField),
        (
            Decision::Rename {
                line: 3,
                name: Name::Url,
            },
            Refused::NotAField,
        ),
        (
            Decision::Move {
                lines: vec![3],
                draft,
            },
            Refused::NotMovable,
        ),
        (
            Decision::Move {
                lines: vec![4, 5],
                draft: None,
            },
            Refused::NotMovable,
        ),
    ];
    for (decision, expected) in cases {
        assert_eq!(import.decide(&decision), Err(expected), "{decision:?}");
        assert_eq!(import.report(), before, "{decision:?}");
    }
    assert_eq!(import.drafts().len(), 1);
}

#[test]
fn environments_are_found_and_corrected() {
    let source = "=== PROD ===\n\nExample\nlogin: a\n\nExample two, стейдж\nlogin: b\n";
    let mut import = txt(source);
    let found = import.report().lines;
    let found: Vec<_> = found.iter().map(|line| line.environment).collect();
    let (production, stage) = (Some(Environment::Production), Some(Environment::Stage));
    assert_eq!(
        found,
        [production, None, production, production, None, stage, stage]
    );
    let skip = Decision::Skip { lines: vec![1] };
    import.decide(&skip).unwrap();
    let mut together = txt(source);
    together.decide(&skip).unwrap();
    together.decide(&Decision::Together).unwrap();
    let environments = |import: &Import| {
        let drafts = import.finish().unwrap();
        drafts
            .iter()
            .map(|draft| draft.environment)
            .collect::<Vec<_>>()
    };
    assert_eq!(environments(&together), [None, None]);
    let correct = Decision::Environment {
        lines: vec![3, 4],
        environment: Some(Environment::Qa),
    };
    import.decide(&correct).unwrap();
    assert!(import.finish().is_err());
    import.decide(&Decision::Split).unwrap();
    assert_eq!(environments(&import), [Some(Environment::Qa), stage]);
}
