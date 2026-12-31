//! Common subset of EnvironmentFile, Docker env-file and dotenv.
use crate::{Error, MAX_FRAME, Result, Values, frame};

// Leave room for the delimiter in Docker's line scanner.
const LINE_LIMIT: usize = 65_535;

fn valid_value(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_./:@%+=,-".contains(&b))
}

pub(crate) fn validate(values: &Values) -> Result<()> {
    for (name, value) in values {
        if name.len() + 1 + value.len() > LINE_LIMIT || !valid_value(value) {
            return Err(Error::InvalidValue(name.clone()));
        }
    }
    Ok(())
}

pub(crate) fn parse(bytes: &[u8]) -> Result<Values> {
    if bytes.len() > MAX_FRAME || (!bytes.is_empty() && !bytes.ends_with(b"\n")) {
        return Err(Error::Invalid);
    }
    let mut values = Values::new();
    for line in std::str::from_utf8(bytes)
        .map_err(|_| Error::Invalid)?
        .split_terminator('\n')
    {
        let (name, value) = line.split_once('=').ok_or(Error::Invalid)?;
        if line.len() > LINE_LIMIT
            || values.len() == frame::MAX_NAMES
            || !frame::valid_name(name)
            || !valid_value(value)
            || values.insert(name.into(), value.into()).is_some()
        {
            return Err(Error::Invalid);
        }
    }
    Ok(values)
}

pub(crate) fn encode(values: &Values) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    for (name, value) in values {
        bytes.extend(name.as_bytes());
        bytes.push(b'=');
        bytes.extend(value.as_bytes());
        bytes.push(b'\n');
    }
    // Also catches line injection which would parse as extra assignments.
    if &parse(&bytes)? != values {
        return Err(Error::Invalid);
    }
    Ok(bytes)
}

/// A line that this format does not allow. The text of the line stays here:
/// even what stands before `=` can be a piece of a secret.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Problem {
    /// From one.
    pub line: usize,
    /// Only if it is a name that this format allows.
    pub name: Option<String>,
    pub what: &'static str,
}

/// Every reason why `parse` refuses these bytes. None if it accepts them.
pub(crate) fn problems(bytes: &[u8]) -> Vec<Problem> {
    let mut found = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    let mut number = 0;
    for line in bytes.split_inclusive(|byte| *byte == b'\n') {
        number += 1;
        let (line, ended) = match line.strip_suffix(b"\n") {
            Some(line) => (line, true),
            None => (line, false),
        };
        let (name, what) = inspect(line);
        let twice = name.as_ref().is_some_and(|name| !seen.insert(name.clone()));
        let what = what
            .or(twice.then_some("the name is there twice"))
            .or((!ended).then_some("the last line has no line end"));
        if let Some(what) = what {
            found.push(Problem {
                line: number,
                name,
                what,
            });
        }
    }
    if bytes.len() > MAX_FRAME || seen.len() > frame::MAX_NAMES {
        found.push(Problem {
            line: number,
            name: None,
            what: "the file is too large",
        });
    }
    found
}

fn inspect(line: &[u8]) -> (Option<String>, Option<&'static str>) {
    let Ok(text) = std::str::from_utf8(line) else {
        return (None, Some("not UTF-8"));
    };
    if text.trim().is_empty() {
        return (None, Some("an empty line"));
    }
    if text.trim_start().starts_with('#') {
        return (None, Some("a comment"));
    }
    let Some((left, value)) = text.split_once('=') else {
        return (None, Some("no NAME=VALUE"));
    };
    let (name, exported) = match left.strip_prefix("export ") {
        Some(name) => (name, true),
        None => (left, false),
    };
    if !frame::valid_name(name) {
        let what = "the name may have only A-Z, 0-9 and _";
        return (None, Some(what));
    }
    let what = if exported {
        Some("export is not allowed")
    } else if value.is_empty() {
        Some("no value")
    } else if value.ends_with('\r') {
        Some("a Windows line end")
    } else if !valid_value(value) {
        Some("the value may have only A-Z, a-z, 0-9 and _./:@%+=,-")
    } else if text.len() > LINE_LIMIT {
        Some("the line is too long")
    } else {
        None
    };
    (Some(name.into()), what)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_refused_line_is_told_without_its_text() {
        let file = b"GOOD=1\n# note\n\nQUOTED=\"synthetic\"\nexport SHELL_ONE=synthetic\n\
            synthetic\nsYnthetic=synthetic\nEMPTY=\nGOOD=2\nWINDOWS=1\r\nBAD=\xff\nLAST=1";
        let found = problems(file);
        let places: Vec<_> = found
            .iter()
            .map(|p| (p.line, p.name.as_deref().unwrap_or("-")))
            .collect();
        assert_eq!(
            places,
            [
                (2, "-"),
                (3, "-"),
                (4, "QUOTED"),
                (5, "SHELL_ONE"),
                (6, "-"),
                (7, "-"),
                (8, "EMPTY"),
                (9, "GOOD"),
                (10, "WINDOWS"),
                (11, "-"),
                (12, "LAST")
            ]
        );
        assert!(!format!("{found:?}").contains("ynthetic"));
    }

    #[test]
    fn a_file_has_a_problem_exactly_when_it_is_refused() {
        let long = format!("X={}\n", "x".repeat(65_534));
        let many: String = (0..=frame::MAX_NAMES)
            .map(|i| format!("N{i}=1\n"))
            .collect();
        let large: String = (0..5)
            .map(|i| format!("N{i}={}\n", "x".repeat(60_000)))
            .collect();
        for text in [
            "",
            "\n",
            "A=1\n",
            "A=1",
            "A=1\nB=2\n",
            "A=1\n\n",
            "A=1\nA=1\n",
            "a=1\n",
            "1=1\n",
            "=1\n",
            "A=\n",
            "A= 1\n",
            "A=1 \n",
            " A=1\n",
            "A=1\r\n",
            "A=$B\n",
            "A==\n",
            "A\n",
            "#A=1\n",
            "export A=1\n",
            "A='1'\n",
            &long,
            &long[1..],
            &many,
            &large,
        ] {
            let short = &text[..text.len().min(20)];
            let refused = parse(text.as_bytes()).is_err();
            assert_eq!(refused, !problems(text.as_bytes()).is_empty(), "{short:?}");
        }
    }
}
