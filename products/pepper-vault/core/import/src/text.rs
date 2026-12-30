//! A TXT file: blocks between empty lines, a draft for each.
use crate::decode::Lines;
use crate::environment::{Named, Tracker, named};
use crate::import::{Field, Import, Name, Place};
use crate::labels::{self, Known};
use crate::report::Doubt;
use crate::value::{self, Text};
use alloc::vec::Vec;

/// What one or more lines of a block are.
enum Unit {
    Field {
        name: Name,
        value: Text,
        /// Written as a variable is: `NAME=value`.
        variable: bool,
    },
    Note,
    /// `# text`: a comment among variables, elsewhere perhaps a heading.
    Hash,
    /// A heading, if it is the first line of a block that has fields.
    Heading(Text),
    Open(Doubt),
}

struct Found {
    at: usize,
    lines: usize,
    unit: Unit,
    /// What the comment after a value names.
    comment: Named,
}

pub(crate) fn read(import: &mut Import) {
    let mut tracker = Tracker::default();
    let mut at = 0;
    while at < import.source.len() {
        if import.source.blank(at) {
            at += 1;
        } else if rule(import.source.get(at)) {
            import.place(at, Place::Comment);
            at += 1;
        } else {
            at = block(import, &mut tracker, at);
        }
    }
    import.seen = tracker.seen;
}

/// A line drawn between blocks, such as `-----`.
fn rule(line: &str) -> bool {
    let line = line.trim();
    let mut letters = line.chars();
    let first = letters.next();
    line.len() >= 3
        && first.is_some_and(|first| "-=_*~#".contains(first))
        && letters.all(|letter| Some(letter) == first)
}

fn block(import: &mut Import, tracker: &mut Tracker, start: usize) -> usize {
    let draft = import.draft();
    tracker.end_block();
    let mut units: Vec<Found> = Vec::new();
    let mut at = start;
    // Only lines with `#` so far.
    let mut first = true;
    while at < import.source.len() && !import.source.blank(at) && !rule(import.source.get(at)) {
        let mut comment = Named::default();
        let (lines, unit) = unit(&import.source, at, first, &mut comment);
        first &= matches!(unit, Unit::Hash);
        units.push(Found {
            at,
            lines,
            unit,
            comment,
        });
        at += lines;
    }
    let field = |found: &Found| matches!(found.unit, Unit::Field { .. });
    let fields = units.iter().any(field);
    let variables = fields
        && units.iter().all(|found| match found.unit {
            Unit::Field { variable, .. } => variable,
            Unit::Hash | Unit::Heading(_) => true,
            Unit::Note | Unit::Open(_) => false,
        });
    let alone = at == start + 1;
    for found in units {
        let line = import.source.get(found.at);
        // Values name no environment, a heading does, also one with a name.
        let pair = match &found.unit {
            Unit::Hash | Unit::Heading(_) => None,
            Unit::Field { name, .. } if *name == Name::Title => None,
            Unit::Open(Doubt::Unclear) => {
                value::pair(line).filter(|(label, _)| labels::known(label).is_some())
            }
            _ => value::pair(line),
        };
        let environment = match pair {
            Some((name, value)) => tracker.pair(name, value, &found.comment),
            None => tracker.mark(line, alone),
        };
        let lines: Vec<_> = (found.at..found.at + found.lines).collect();
        let (place, field) = match found.unit {
            Unit::Field { name, value, .. } => (None, Some((name, value))),
            Unit::Heading(value) if fields => (None, Some((Name::Title, value))),
            Unit::Heading(_) => (Some(Place::Open(Doubt::Unclear)), None),
            Unit::Hash if variables => (Some(Place::Comment), None),
            Unit::Hash => (Some(Place::Open(Doubt::Unclear)), None),
            Unit::Note => (Some(Place::Note(draft)), None),
            Unit::Open(doubt) => (Some(Place::Open(doubt)), None),
        };
        for at in &lines {
            if let Some(line) = import.lines.get_mut(*at) {
                line.home = draft;
                line.environment = environment;
                line.place = place.unwrap_or(line.place);
            }
        }
        if let Some((name, value)) = field {
            import.put(&lines, Field::new(draft, name, value));
        }
    }
    at
}

/// What stands in the line `at`, and how many lines it takes. `first` says
/// that only lines with `#` come before it in the block. `comment` gets what a
/// comment after a value names.
fn unit(source: &Lines, at: usize, first: bool, comment: &mut Named) -> (usize, Unit) {
    let line = source.get(at).trim();
    if let Some(label) = value::begins(line) {
        return match value::block(source, at, source.get(at)) {
            Err(open) => (open, Unit::Open(Doubt::Unclosed)),
            Ok(lines) => (lines, field(Name::new(label), rest(source, at, "", lines))),
        };
    }
    if let Some(after) = line.strip_prefix('#') {
        // Without a space it can be a value that begins with this sign.
        let hash = after.starts_with(char::is_whitespace) || after.starts_with('#');
        return (1, if hash { Unit::Hash } else { UNCLEAR });
    }
    if address(line) {
        return (1, field(Some(Name::Url), line.into()));
    }
    let Some((label, after)) = value::pair(line) else {
        let heading = first && labels::single(&Name::Title, line);
        return (
            1,
            if heading {
                Unit::Heading(line.into())
            } else {
                UNCLEAR
            },
        );
    };
    let known = labels::known(label);
    let variable = value::assignment(line).is_some() && is_variable(label);
    if known == Some(Known::Notes) {
        return (1, Unit::Note);
    }
    let name = match known {
        Some(known) => labels::name(known, label),
        None if variable => Name::new(label),
        None => None,
    };
    if after.trim().is_empty() {
        // The value may be the block that begins in the next line.
        if value::begins(source.get(at + 1)).is_some() {
            return match value::block(source, at + 1, source.get(at + 1)) {
                Err(open) => (open + 1, Unit::Open(Doubt::Unclosed)),
                Ok(lines) => (lines + 1, field(name, rest(source, at + 1, "", lines))),
            };
        }
        if first && known.is_none() && line.ends_with(':') {
            return (1, Unit::Heading(label.into()));
        }
        return (1, Unit::Open(Doubt::NoValue));
    }
    if value::begins(after).is_some() {
        return match value::block(source, at, after) {
            Err(open) => (open, Unit::Open(Doubt::Unclosed)),
            Ok(lines) => (
                lines,
                field(name, rest(source, at + 1, after.trim_start(), lines - 1)),
            ),
        };
    }
    // The tail of a value in base64 looks like a variable.
    if after.trim_matches('=').is_empty() {
        return (1, UNCLEAR);
    }
    let read = match value::read(source, at, after, true, true) {
        Ok(read) => read,
        Err(doubt) => {
            *comment = named(value::remark(after));
            return (1, Unit::Open(doubt));
        }
    };
    *comment = named(read.comment.unwrap_or_else(|| value::remark(after)));
    let quoted = after.trim_start().starts_with(['"', '\'']);
    let doubt = if name.is_none() {
        Some(Doubt::UnknownName)
    } else if read.doubt.is_some() {
        read.doubt
    } else if quoted && !variable {
        // The quotes may belong to the value.
        Some(Doubt::Quotes)
    } else if read.comment.is_some() {
        Some(Doubt::Comment)
    } else if !quoted && labels::inside(after, false) {
        Some(Doubt::Unclear)
    } else {
        // Two things in the value of a field that takes one.
        let one = |name| labels::single(name, read.value.as_str());
        name.as_ref()
            .is_some_and(|name| !one(name))
            .then_some(Doubt::Unclear)
    };
    let unit = match (doubt, name) {
        (None, Some(name)) => Unit::Field {
            name,
            value: read.value,
            variable,
        },
        (doubt, _) => Unit::Open(doubt.unwrap_or(Doubt::UnknownName)),
    };
    (read.lines, unit)
}

const UNCLEAR: Unit = Unit::Open(Doubt::Unclear);

fn field(name: Option<Name>, value: Text) -> Unit {
    match name {
        None => Unit::Open(Doubt::UnknownName),
        Some(name) => Unit::Field {
            name,
            value,
            variable: false,
        },
    }
}

/// `count` lines from `at` after `first`, as they are written.
fn rest(source: &Lines, at: usize, first: &str, count: usize) -> Text {
    value::join(first, (at..at + count).map(|at| source.get(at)))
}

/// A web address alone in its line. One with a login in it is left to the
/// owner: the field for addresses is not hidden.
fn address(line: &str) -> bool {
    let web = ["https://", "http://"].iter().any(|scheme| {
        let start = line.get(..scheme.len());
        start.is_some_and(|start| start.eq_ignore_ascii_case(scheme)) && line.len() > scheme.len()
    });
    web && labels::single(&Name::Url, line)
}

/// Capital letters or an underscore: the name of a variable, not a word.
fn is_variable(name: &str) -> bool {
    let capitals = !name.contains(|c: char| c.is_ascii_lowercase());
    name.len() >= 2 && (capitals || name.contains('_'))
}
