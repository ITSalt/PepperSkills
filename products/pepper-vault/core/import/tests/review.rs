//! Lines that were once read in one way although there are more, or that went
//! to the wrong draft.
mod support;
use pepper_vault_import::*;
use support::*;

const PRODUCTION: Option<Environment> = Some(Environment::Production);
const STAGE: Option<Environment> = Some(Environment::Stage);

fn mixed(import: &Import) -> bool {
    let issues = import.report().issues;
    let of = |issue: &Issue| matches!(issue, Issue::Environments { .. });
    issues.iter().any(of)
}

fn environments(import: &Import) -> Vec<Option<Environment>> {
    let lines = import.report().lines;
    lines.iter().map(|line| line.environment).collect()
}

/// F-1 and S-1: the field for the login is not hidden, so a password must not
/// get into it unseen.
#[test]
fn two_things_in_one_line_are_a_question() {
    for line in [
        "login: alice;password: invented",
        "login: alice,password=invented",
        "login: alice/pass:invented",
        "login: alice(пароль:invented)",
        "логин: ivan / Qwerty1",
        "логин: ivan/Qwerty1",
        "логин: admin пароль admin1",
        "логин: admin, пароль admin2",
        "login: root | hunter2",
        "login: root|hunter2",
        "login: root; hunter2",
        "login: root:hunter2",
        "login: root hunter2",
        "login: root\thunter2",
        "login: root\u{A0}hunter2",
        "login: root — hunter2",
        "login: root (hunter2)",
        "LOGIN=root hunter2",
        "почта: ivan@example.com / Qwerty1",
        "пароль: Qwerty1 логин ivan",
        "пароль: Qwerty1 (имя пользователя ivan)",
        "сайт: https://example.com ivan Qwerty1",
        "сайт: https://example.com;password: Qwerty1",
        "сайт: https://ivan:Qwerty1@example.com",
        "сервис: Example / ivan / Qwerty1",
        "https://example.com;Qwerty1",
    ] {
        let source = format!("Mail\n{line}\ntoken: x\n");
        let import = txt(&source);
        balanced(&import, &source);
        assert_eq!(doubts(&import), [(Doubt::Unclear, vec![2])], "{line}");
    }
    // A heading is not hidden either.
    let import = txt("Example login ivan пароль Qwerty1\nhttps://example.com\n");
    assert_eq!(doubts(&import), [(Doubt::Unclear, vec![1])]);
    let import = dotenv("URL=postgres://ivan:Qwerty1@example.com/a\nUserName=a b\n");
    assert_eq!(doubts(&import), [(Doubt::Unclear, vec![1, 2])]);
}

/// What people keep for years must not turn into a list of questions.
#[test]
fn ten_ordinary_services_give_no_issue() {
    let services = [
        ("Почта", "ivan@example.com", "Qwerty;1/2|3"),
        (
            "Корпоративная почта Example",
            "EXAMPLE\\ivan",
            "correct horse battery",
        ),
        ("GitHub", "ivan.petrov", "a:b=c"),
        ("Example, личный", "ivan-petrov", "пароль1"),
        (
            "Example - рабочий кабинет",
            "ivan_petrov+home@example.com",
            "x,y",
        ),
        ("Azure", "admin", "password"),
        ("Сервер базы", "root", "login"),
        ("Example 8", "user", "in#vented"),
        ("Example 9", "79990000000", "it's"),
        ("Example 10", "Иван", "(invented)"),
    ];
    let mut source = String::new();
    for (index, (title, login, password)) in services.iter().enumerate() {
        // A dash makes a name and a value of a heading.
        let title = title.replace(" - ", " ");
        let address = ["https://dev.azure.com", "https://test.example.com/a?b=c"][index % 2];
        source += &format!("{title}\nЛогин: {login}\nПароль: {password}\n{address}\n\n");
    }
    let import = txt(&source);
    balanced(&import, &source);
    assert_eq!(import.report().issues, []);
    let drafts = import.finish().unwrap();
    assert_eq!(drafts.len(), 10);
    for (draft, (_, login, password)) in drafts.iter().zip(services) {
        let shown = shown(draft);
        assert_eq!((&*shown[1].1, &*shown[2].1), (login, password));
    }
}

/// F-2: an open line goes with its environment, whichever is decided first.
#[test]
fn an_open_line_follows_its_environment() {
    let source = "# stage\nAPI_KEY=one\n# prod\nAPI_KEY=two\nDB_PASS=\"a\\tb\"\n";
    let resolve = |import: &mut Import| {
        let issues = import.report().issues;
        let draft = issues.iter().find_map(|issue| match issue {
            Issue::Lines { draft, .. } => Some(*draft),
            _ => None,
        });
        let field = Decision::Field {
            lines: vec![5],
            draft,
            name: name("DB_PASS"),
            take: Take::Dotenv { escapes: false },
        };
        import.decide(&field).unwrap();
    };
    let mut first = dotenv(source);
    first.decide(&Decision::Split).unwrap();
    balanced(&first, source);
    resolve(&mut first);
    let mut last = dotenv(source);
    resolve(&mut last);
    last.decide(&Decision::Split).unwrap();
    for import in [first, last] {
        balanced(&import, source);
        let drafts = import.finish().unwrap();
        let found: Vec<_> = drafts.iter().map(|draft| draft.environment).collect();
        assert_eq!(found, [STAGE, PRODUCTION]);
        assert_eq!(shown(&drafts[0]), pairs(&[("API_KEY", "one")]));
        let expected = pairs(&[("API_KEY", "two"), ("DB_PASS", "a\\tb")]);
        assert_eq!(shown(&drafts[1]), expected);
    }
}

/// The same for an environment that only an open line has, and for what is left
/// of a field that was moved.
#[test]
fn open_lines_find_their_draft_after_a_split() {
    let home = |import: &Import, number: usize| match import.report().lines[number - 1].role {
        Role::Open { draft, .. } => draft,
        role => panic!("{role:?}"),
    };
    let source = "# stage\nA=one\n# prod\nB=\"a\\tb\"\n";
    let mut import = dotenv(source);
    import.decide(&Decision::Split).unwrap();
    assert_ne!(home(&import, 4), 0);

    let source = "# stage\nA=one\n# prod\nB=\"two\nthree\"\n";
    let mut import = dotenv(source);
    import.decide(&Decision::Split).unwrap();
    let production = import.drafts()[1].id;
    import.decide(&Decision::Skip { lines: vec![4] }).unwrap();
    balanced(&import, source);
    assert_eq!(home(&import, 5), production);
}

/// F-3: a sign inside quotes or brackets does not begin a comment.
#[test]
fn a_comment_does_not_cut_what_is_in_quotes() {
    for value in [
        "$(printf 'hello # example')",
        "--label=\"release # 1\"",
        "--label=\"a\\\" # b\"",
        "`printf a # b`",
        "$(printf a # b)",
        "{\"a\": \"b # c\"}",
        "--a='b' --c='d # e'",
        "--a=\"b\" --c=\"d # e\" # f",
    ] {
        let source = format!("export OPTIONS={value}\n");
        let mut import = dotenv(&source);
        balanced(&import, &source);
        assert_eq!(doubts(&import), [(Doubt::Comment, vec![1])], "{value}");
        let field = Decision::Field {
            lines: vec![1],
            draft: Some(0),
            name: name("OPTIONS"),
            take: Take::Value,
        };
        import.decide(&field).unwrap();
        assert_eq!(import.value(1), Some(value));
    }
    for (line, value) in [
        ("A=--b=\"c\" # d", "--b=\"c\""),
        ("A=$(b) # c", "$(b)"),
        ("A=b # \"c\"", "b"),
        ("A=b # it's", "b"),
    ] {
        let import = dotenv(line);
        assert!(import.finish().is_ok(), "{line}");
        assert_eq!(import.value(1), Some(value));
        assert!(import.report().lines[0].partial);
    }
}

/// F-4: a comment after a value names an environment as one above it does.
#[test]
fn a_comment_after_a_value_names_an_environment() {
    let source = "API_KEY=one # stage\nDB_PASS=two # prod\nNAME=three\n";
    let mut import = dotenv(source);
    assert!(mixed(&import));
    assert_eq!(environments(&import), [STAGE, PRODUCTION, None]);
    import.decide(&Decision::Split).unwrap();
    balanced(&import, source);
    assert_eq!(import.finish().unwrap().len(), 3);

    for source in [
        "A=\"one\" # stage\nB='two\nthree' # prod\n",
        "A=\"o\\tne\" # stage\nB= # prod\n",
        "A=\"b\"c # stage\nB=two # prod\n",
    ] {
        assert!(mixed(&dotenv(source)), "{source}");
    }
    let import = txt("Example\nпароль: one # stage\nTOKEN_A=two # prod\n");
    assert!(mixed(&import));
    assert_eq!(environments(&import), [None, STAGE, PRODUCTION]);
}

/// S-3: an address says nothing about the environment.
#[test]
fn addresses_and_logins_name_no_environment() {
    let addresses = "Example\nпароль: x\nhttps://dev.azure.com\n\n\
        Example 2\nпароль: x\nhttps://test.example.com\n\n\
        # see https://stage.example.com\n\nqa@example.com\n\nuat.example.com\n\n\
        сайт: https://prod.example.com\n\nлогин: local / sandbox\n";
    let import = txt(addresses);
    assert_eq!(environments(&import), vec![None; line_count(addresses)]);
    assert!(!mixed(&import));
    let import = dotenv("# https://dev.example.com\nA=b\n# prod: https://test.example.com\nC=d\n");
    assert!(!mixed(&import));
    assert_eq!(environments(&import), [None, None, PRODUCTION, PRODUCTION]);
    assert!(mixed(&dotenv("# .env.stage\nA=b\n# .env.prod\nA=c\n")));
    // A title with its name before it is a heading too.
    assert!(mixed(&txt(
        "Сервис: A stage\nпароль: x\n\nСервис: A prod\nпароль: x\n"
    )));
}

/// S-4: a login and a password in one line, with every sign between them.
#[test]
fn one_line_gives_two_fields() {
    let user = "ivan";
    for (line, partial) in [
        ("ivan / Qwerty1", false),
        ("ivan | Qwerty1", false),
        ("ivan, Qwerty1", false),
        ("ivan; Qwerty1", false),
        ("ivan Qwerty1", false),
        ("логин: ivan / Qwerty1", false),
        ("логин: ivan, пароль Qwerty1", false),
        ("логин: ivan;пароль: Qwerty1", false),
        ("пароль Qwerty1 (логин ivan)", false),
        // The name says something that no field keeps.
        ("Gmail: ivan / Qwerty1", true),
        ("ivan / Qwerty1 / old", true),
    ] {
        let source = format!("Example\nhttps://example.com\n{line}\n");
        let mut import = txt(&source);
        assert!(import.finish().is_err(), "{line}");
        let range = |part: &str| {
            let start = line.chars().count();
            let start = start
                - line
                    .split_once(part)
                    .map_or(0, |(_, rest)| rest.chars().count() + part.chars().count());
            start..start + part.chars().count()
        };
        let two = Decision::Two {
            line: 3,
            draft: Some(0),
            fields: [
                (Name::UserName, range(user)),
                (Name::Password, range("Qwerty1")),
            ],
        };
        import.decide(&two).unwrap();
        balanced(&import, &source);
        let info = import.report().lines[2];
        let (draft, kind) = (0, Kind::Two);
        assert_eq!(info.role, Role::Field { draft, kind }, "{line}");
        assert_eq!(info.partial, partial, "{line}");
        assert_eq!(import.value(3), None);
        assert_eq!(import.value_of(3, &Name::Password), Some("Qwerty1"));
        let mut found = shown(&import.finish().unwrap()[0]);
        found.sort();
        let expected = [
            ("Password", "Qwerty1"),
            ("Title", "Example"),
            ("URL", "https://example.com"),
            ("UserName", user),
        ];
        assert_eq!(found, pairs(&expected), "{line}");
    }
}

#[test]
fn two_fields_of_a_line_in_later_decisions() {
    let source = "Example\npassword: x\nivan / Qwerty1\n";
    let two = |fields| Decision::Two {
        line: 3,
        draft: Some(0),
        fields,
    };
    let right = two([(Name::UserName, 0..4), (Name::Password, 7..14)]);
    let mut import = txt(source);
    let before = import.report();
    for wrong in [
        [(Name::UserName, 0..4), (Name::Password, 3..14)],
        [(Name::UserName, 0..4), (Name::UserName, 7..14)],
        [(Name::Title, 0..4), (Name::Password, 7..14)],
        [(Name::UserName, 0..4), (Name::Password, 7..15)],
        [(Name::UserName, 0..0), (Name::Password, 7..14)],
    ] {
        assert_eq!(import.decide(&two(wrong)), Err(Refused::Take));
        assert_eq!(import.report(), before);
    }
    import.decide(&right).unwrap();
    let repeated = Issue::RepeatedName {
        draft: 0,
        lines: vec![2, 3],
    };
    assert_eq!(import.finish().unwrap_err(), [repeated]);
    let rename = Decision::Rename {
        line: 3,
        name: Name::Url,
    };
    assert_eq!(import.decide(&rename), Err(Refused::TwoFields));

    // The login stays when the other password is kept.
    import.decide(&Decision::Choose { line: 2 }).unwrap();
    balanced(&import, source);
    let expected = [
        ("Title", "Example"),
        ("Password", "x"),
        ("UserName", "ivan"),
    ];
    assert_eq!(shown(&import.finish().unwrap()[0]), pairs(&expected));
    assert!(import.report().lines[2].partial);

    let mut import = txt(source);
    import.decide(&right).unwrap();
    import.decide(&Decision::Choose { line: 3 }).unwrap();
    balanced(&import, source);
    assert_eq!(import.report().lines[1].role, Role::Skipped);
    assert!(import.finish().is_ok());
}

/// After a split a line and its draft have one environment.
#[test]
fn a_split_is_completed_by_what_comes_after_it() {
    let source = "Example\n# stage\nA_KEY=a\n# prod\nA_KEY=b\nB_KEY=\"c\nd\"\n";
    let mut import = txt(source);
    let correct = |lines, environment| Decision::Environment { lines, environment };
    import.decide(&Decision::Split).unwrap();
    assert_eq!(import.drafts().len(), 2);
    let once = (import.report(), import.drafts());
    import.decide(&Decision::Split).unwrap();
    assert_eq!((import.report(), import.drafts()), once);

    // A correction moves the line to the part that is there, and the heading
    // goes with the last field.
    import.decide(&correct(vec![3], PRODUCTION)).unwrap();
    balanced(&import, source);
    assert_eq!(import.drafts().len(), 1);
    assert_eq!(import.drafts()[0].environment, PRODUCTION);
    let role = Role::Field {
        draft: import.drafts()[0].id,
        kind: Kind::Title,
    };
    assert_eq!(import.report().lines[0].role, role);
    assert!(!import.drafts()[0].titled);

    // What the owner puts elsewhere gets the environment of that draft.
    let mut import = txt(source);
    import.decide(&Decision::Split).unwrap();
    let stage = import.drafts()[0].id;
    let moved = Decision::Move {
        lines: vec![5],
        draft: Some(stage),
    };
    import.decide(&moved).unwrap();
    assert_eq!(environments(&import)[4], STAGE);
    let once = (import.report(), import.drafts());
    import.decide(&Decision::Split).unwrap();
    assert_eq!((import.report(), import.drafts()), once);
}

/// F-6: what stands inside a value names no environment, only a comment does.
#[test]
fn a_sign_inside_a_value_names_no_environment() {
    let dotenv_source = "# stage\nID_KEY=one\nAPI_KEY=\"a # prod\"\n# prod\nDB_PASS=two\n";
    let txt_source = format!("Example\n{dotenv_source}");
    for (mut import, first) in [(dotenv(dotenv_source), 0), (txt(&txt_source), 1)] {
        let expected = [STAGE, STAGE, STAGE, PRODUCTION, PRODUCTION];
        assert_eq!(environments(&import)[first..], expected);
        import.decide(&Decision::Split).unwrap();
        let drafts = import.finish().unwrap();
        assert_eq!(drafts.len(), 2);
        assert_eq!(drafts[0].environment, STAGE);
        let fields = shown(&drafts[0]);
        assert!(fields.contains(&("API_KEY".into(), "a # prod".into())));
    }
    // The same for values that wait for a decision.
    for value in [
        "$(a 'b # prod')",
        "\"a # prod\"b",
        "\"a\\t # prod\"",
        "'a # prod",
    ] {
        let source = format!("# stage\nA_KEY={value}\n");
        assert_eq!(environments(&dotenv(&source)), [STAGE, STAGE], "{value}");
        let source = format!("Example\n# stage\nA_KEY={value}\n");
        assert_eq!(environments(&txt(&source))[2], STAGE, "{value}");
    }
}

/// F-7: a name with dots is not an address.
#[test]
fn names_with_dots_name_an_environment() {
    for (stage, production) in [
        ("stage.db.key", "prod.db.key"),
        ("db.stage.password", "db.prod.password"),
        ("STAGE.DB.KEY", "PROD.DB.KEY"),
    ] {
        let source = format!("{stage}=one\n{production}=two\n");
        let mut import = dotenv(&source);
        assert!(mixed(&import), "{source}");
        assert_eq!(environments(&import), [STAGE, PRODUCTION]);
        import.decide(&Decision::Split).unwrap();
        assert_eq!(import.finish().unwrap().len(), 2);

        let import = txt(&format!("Example\n{source}"));
        assert!(mixed(&import), "{source}");
        assert_eq!(environments(&import), [None, STAGE, PRODUCTION]);
    }
}

/// F-8: a line without an environment is a part of its own next to one with.
#[test]
fn an_environment_that_is_cleared_stays_cleared() {
    let source = "Mail stage\nAPI_KEY=one\nSHARED_KEY=both\n\nMail prod\nAPI_KEY=two\n";
    let clear = |lines| Decision::Environment {
        lines,
        environment: None,
    };
    let decided = |decisions: [Decision; 2]| {
        let mut import = txt(source);
        for decision in &decisions {
            import.decide(decision).unwrap();
            balanced(&import, source);
        }
        let drafts = import.finish().unwrap();
        let drafts = drafts.iter().map(|draft| (draft.environment, shown(draft)));
        let mut drafts: Vec<_> = drafts.collect();
        drafts.sort();
        drafts
    };
    let part = |environment, title, fields: &[(&str, &str)]| {
        let title = [("Title", title)];
        (environment, pairs(&[&title, fields].concat()))
    };
    for (lines, expected) in [
        (
            vec![3],
            vec![
                part(None, "Mail stage", &[("SHARED_KEY", "both")]),
                part(PRODUCTION, "Mail prod", &[("API_KEY", "two")]),
                part(STAGE, "Mail stage", &[("API_KEY", "one")]),
            ],
        ),
        (
            vec![2],
            vec![
                part(None, "Mail stage", &[("API_KEY", "one")]),
                part(PRODUCTION, "Mail prod", &[("API_KEY", "two")]),
                part(STAGE, "Mail stage", &[("SHARED_KEY", "both")]),
            ],
        ),
        // The whole draft, with its heading and without.
        (
            vec![1, 2, 3],
            vec![
                part(
                    None,
                    "Mail stage",
                    &[("API_KEY", "one"), ("SHARED_KEY", "both")],
                ),
                part(PRODUCTION, "Mail prod", &[("API_KEY", "two")]),
            ],
        ),
        (
            vec![2, 3],
            vec![
                part(
                    None,
                    "Mail stage",
                    &[("API_KEY", "one"), ("SHARED_KEY", "both")],
                ),
                part(PRODUCTION, "Mail prod", &[("API_KEY", "two")]),
            ],
        ),
    ] {
        let before = decided([clear(lines.clone()), Decision::Split]);
        let after = decided([Decision::Split, clear(lines.clone())]);
        assert_eq!(before, expected, "before, {lines:?}");
        assert_eq!(after, expected, "after, {lines:?}");
    }
}
