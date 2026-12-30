//! What dotenv files mean.
mod support;
use pepper_vault_import::*;
use support::*;

#[test]
fn values_as_they_are_written() {
    let block = "-----BEGIN A-----\nAbC=\n-----END A-----";
    let quoted = format!("A=\"{block}\"");
    let cases: &[(&str, &[(&str, &str)])] = &[
        ("A=b", &[("A", "b")]),
        ("A=", &[("A", "")]),
        ("A=\"\"", &[("A", "")]),
        (" A = b c ", &[("A", "b c")]),
        ("export A=b", &[("A", "b")]),
        ("export\tA='b'", &[("A", "b")]),
        ("export=b", &[("export", "b")]),
        ("a.b-c=d", &[("a.b-c", "d")]),
        ("A=b=c==", &[("A", "b=c==")]),
        ("A=b#c", &[("A", "b#c")]),
        ("A=#b", &[("A", "#b")]),
        ("A=b # c", &[("A", "b")]),
        ("A=\"b # c\" # d", &[("A", "b # c")]),
        ("A='b # c'", &[("A", "b # c")]),
        ("A='b\\nc'", &[("A", "b\\nc")]),
        ("A=\"b\\nc\"", &[("A", "b\nc")]),
        ("A=b\\nc", &[("A", "b\\nc")]),
        ("A=\"b'c\"", &[("A", "b'c")]),
        ("A=b\"c\"", &[("A", "b\"c\"")]),
        ("A=\"b\n\n c \"\nD=e", &[("A", "b\n\n c "), ("D", "e")]),
        ("A='b\nc' # d\nD=e", &[("A", "b\nc"), ("D", "e")]),
        (&quoted, &[("A", block)]),
        // Nothing is computed.
        ("A=${B}", &[("A", "${B}")]),
        ("A=\"$B ${C:-d}\"", &[("A", "$B ${C:-d}")]),
        ("A=$(touch b)", &[("A", "$(touch b)")]),
        ("A=`touch b`", &[("A", "`touch b`")]),
        ("A=~/b", &[("A", "~/b")]),
        // The standard fields only where the name is spelled the same.
        ("URL=b\nPASSWORD=c", &[("URL", "b"), ("PASSWORD", "c")]),
        ("# a\n\n  # b\nA=b", &[("A", "b")]),
    ];
    for (source, expected) in cases {
        let import = dotenv(source);
        balanced(&import, source);
        let drafts = import.finish().expect(source);
        assert_eq!(shown(&drafts[0]), pairs(expected), "{source}");
        assert_eq!(drafts.len(), 1);
    }
}

#[test]
fn what_is_not_clear_is_left_to_the_owner() {
    let cases: &[(&str, Doubt, &[usize])] = &[
        ("A", Doubt::Unclear, &[1]),
        ("A: b", Doubt::Unclear, &[1]),
        ("export A", Doubt::Unclear, &[1]),
        ("source other.env", Doubt::Unclear, &[1]),
        ("1A=b", Doubt::Unclear, &[1]),
        ("[a]", Doubt::Unclear, &[1]),
        ("Notes=b", Doubt::UnknownName, &[1]),
        ("A= # b", Doubt::Comment, &[1]),
        ("A=\"b\"c", Doubt::Quotes, &[1]),
        ("A=\"b\"#c", Doubt::Quotes, &[1]),
        ("A='it\\'s'", Doubt::Quotes, &[1]),
        ("A='b\\'", Doubt::Escapes, &[1]),
        ("A=\"b\\\"c\"", Doubt::Escapes, &[1]),
        ("A=\"b\\\\c\"", Doubt::Escapes, &[1]),
        ("A=\"b\\$c\"", Doubt::Escapes, &[1]),
        ("A=\"b\\\nc\"", Doubt::Escapes, &[1, 2]),
        ("A=\"b\nC=d\nE=f\"", Doubt::Swallowed, &[1, 2, 3]),
        ("A=\"b\nC=d", Doubt::Unclosed, &[1]),
        (
            "A=-----BEGIN A-----\nb\n-----END A-----",
            Doubt::Quotes,
            &[1, 2, 3],
        ),
        ("A=-----BEGIN A-----\nb\n\nC=d", Doubt::Unclosed, &[1, 2]),
    ];
    for (source, doubt, lines) in cases {
        let import = dotenv(source);
        balanced(&import, source);
        assert_eq!(doubts(&import), [(*doubt, lines.to_vec())], "{source}");
    }
}

#[test]
fn a_comment_after_a_value_is_reported() {
    let import = dotenv("A=b # c\nD=\"e\nf\" # g\nH=i\n");
    let lines = import.report().lines;
    let partial: Vec<_> = lines.iter().map(|line| line.partial).collect();
    assert_eq!(partial, [true, false, true, false]);
}

#[test]
fn environments_are_divided() {
    let source = "\
NAME=shared
# stage
NODE_ENV=production
KEY_A=one
# prod
KEY_A=two
KEY_B=three # rotate
STAGE_KEY_B=four
";
    let mut import = dotenv(source);
    balanced(&import, source);
    let repeated = Issue::RepeatedName {
        draft: 0,
        lines: vec![4, 6],
    };
    let found = vec![Environment::Production, Environment::Stage];
    let mixed = Issue::Environments { found };
    assert_eq!(import.finish().unwrap_err(), [repeated.clone(), mixed]);

    let mut together = dotenv(source);
    together.decide(&Decision::Together).unwrap();
    assert_eq!(together.finish().unwrap_err(), [repeated]);
    let rename = Decision::Rename {
        line: 6,
        name: name("KEY_A of prod"),
    };
    together.decide(&rename).unwrap();
    assert_eq!(together.finish().unwrap()[0].fields.len(), 6);

    import.decide(&Decision::Split).unwrap();
    balanced(&import, source);
    let drafts = import.finish().unwrap();
    let found: Vec<_> = drafts.iter().map(|draft| draft.environment).collect();
    let (production, stage) = (Some(Environment::Production), Some(Environment::Stage));
    assert_eq!(found, [None, stage, production]);
    let expected = [
        pairs(&[("NAME", "shared")]),
        pairs(&[
            ("NODE_ENV", "production"),
            ("KEY_A", "one"),
            ("STAGE_KEY_B", "four"),
        ]),
        pairs(&[("KEY_A", "two"), ("KEY_B", "three")]),
    ];
    assert_eq!(drafts.iter().map(shown).collect::<Vec<_>>(), expected);
}

#[test]
fn values_that_waited_are_read_as_the_owner_says() {
    let source = "A=\"b\nC=d\"\nE=\"f\\\\g\"\n";
    let mut import = dotenv(source);
    for (lines, escapes) in [(vec![1, 2], true), (vec![3], false)] {
        let decision = Decision::Field {
            lines,
            draft: Some(0),
            name: name(if escapes { "A" } else { "E" }),
            take: Take::Dotenv { escapes },
        };
        assert!(import.finish().is_err());
        import.decide(&decision).unwrap();
        balanced(&import, source);
    }
    let drafts = import.finish().unwrap();
    let expected = pairs(&[("A", "b\nC=d"), ("E", "f\\\\g")]);
    assert_eq!(shown(&drafts[0]), expected);
}
