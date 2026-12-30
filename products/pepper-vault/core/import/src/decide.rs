//! What the owner decides, as data. A decision is made as a whole or refused.
use crate::environment::Environment;
use crate::import::{Field, Import, Name, Place};
use crate::labels;
use crate::report::Doubt;
use crate::value::{self, Text};
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;
use core::ops::Range;

/// Lines are counted from 1. A draft is named by its `id`.
///
/// `Field`, `Note` and `Skip` take any lines, those that were read too. If
/// they take only some lines of a field, the others wait for a decision.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    /// Make one field of these lines. `None` is a new draft.
    Field {
        lines: Vec<usize>,
        draft: Option<usize>,
        name: Name,
        take: Take,
    },
    /// Put these lines into the note of a draft as they are written.
    Note {
        lines: Vec<usize>,
        draft: Option<usize>,
    },
    /// Leave these lines out of all drafts.
    Skip { lines: Vec<usize> },
    /// Give the field that this line belongs to another name.
    Rename { line: usize, name: Name },
    /// Keep the field that this line belongs to, and skip the others of its
    /// name in its draft.
    Choose { line: usize },
    /// Move fields and lines of notes as they are. All lines of a field must
    /// be named. This also joins two drafts.
    Move {
        lines: Vec<usize>,
        draft: Option<usize>,
    },
    /// Enter a title.
    Title { draft: usize, title: Title },
    /// The draft is right as it is, without a title or with one that another
    /// draft has too. It holds as long as the title stays.
    Confirm { draft: usize },
    /// Correct the environment that is proposed for these lines.
    Environment {
        lines: Vec<usize>,
        environment: Option<Environment>,
    },
    /// Make of every draft with several environments one for each. Lines
    /// without an environment go into one more. The parts share the title.
    Split,
    /// Leave the drafts as they are, although the file names several
    /// environments.
    Together,
}

/// What of the lines becomes the value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Take {
    /// Everything, without the spaces around it.
    Lines,
    /// What follows the name and the sign, as it is written.
    Value,
    /// The same, read by the rules of dotenv: without the quotes and without a
    /// comment. `escapes` replaces sequences such as `\n` in double quotes.
    Dotenv { escapes: bool },
    /// A part of a single line, in characters from 0.
    Part(Range<usize>),
}

/// A title that the owner enters. `Debug` hides it.
#[derive(Clone, PartialEq, Eq)]
pub struct Title(String);

impl Title {
    /// `None` if it is empty or holds a control character.
    pub fn new(title: &str) -> Option<Self> {
        let title = title.trim();
        let wrong = title.is_empty() || title.contains(char::is_control);
        (!wrong).then(|| Self(title.into()))
    }
}

impl fmt::Debug for Title {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Title(..)")
    }
}

/// Why a decision was not made. Nothing has changed then.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// No lines, one of them twice, or one that the file does not have.
    Lines,
    /// There is no such draft.
    Draft,
    /// The lines cannot be read in this way.
    Take,
    /// The line does not belong to a field.
    NotAField,
    /// The name occurs once in the draft.
    NotRepeated,
    /// A line that is in no draft, or a field without all of its lines.
    NotMovable,
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Lines => "no such lines",
            Self::Draft => "no such draft",
            Self::Take => "the lines cannot be read in this way",
            Self::NotAField => "the line does not belong to a field",
            Self::NotRepeated => "the name is not repeated",
            Self::NotMovable => "not a whole field and not a line of a note",
        })
    }
}

impl core::error::Error for Refused {}

impl Import {
    /// Make one decision. Undo is made by reading the file anew and repeating
    /// the others.
    pub fn decide(&mut self, decision: &Decision) -> Result<(), Refused> {
        match decision {
            Decision::Field {
                lines,
                draft,
                name,
                take,
            } => {
                let lines = self.indices(lines)?;
                self.exists(*draft)?;
                let (value, partial) = self.take(&lines, name, take)?;
                self.release(&lines);
                let draft = self.target(*draft);
                let name = name.clone();
                self.put(&lines, Field { draft, name, value });
                if let Some(line) = lines.first().and_then(|at| self.lines.get_mut(*at)) {
                    line.partial = partial;
                }
            }
            Decision::Note { lines, draft } => {
                let lines = self.indices(lines)?;
                self.exists(*draft)?;
                self.release(&lines);
                let draft = self.target(*draft);
                for at in lines {
                    self.place(at, Place::Note(draft));
                }
            }
            Decision::Skip { lines } => {
                let lines = self.indices(lines)?;
                self.skip(&lines);
            }
            Decision::Rename { line, name } => {
                let at = self.field_of(*line)?;
                if let Some(field) = self.fields.get_mut(&at) {
                    field.name = name.clone();
                }
            }
            Decision::Choose { line } => self.choose(*line)?,
            Decision::Move { lines, draft } => self.shift(&self.indices(lines)?, *draft)?,
            Decision::Title { draft, title } => {
                let state = self.drafts.get_mut(*draft).ok_or(Refused::Draft)?;
                state.title = Some(title.0.as_str().into());
            }
            Decision::Confirm { draft } => {
                let contents = self.contents();
                let content = contents.get(*draft).ok_or(Refused::Draft)?;
                let title = self.title(*draft, &content.fields);
                let state = self.drafts.get_mut(*draft).ok_or(Refused::Draft)?;
                state.confirmed = Some(title);
            }
            Decision::Environment { lines, environment } => {
                for at in self.indices(lines)? {
                    if let Some(line) = self.lines.get_mut(at) {
                        line.environment = *environment;
                    }
                }
            }
            Decision::Split => self.split(),
            Decision::Together => self.settled = true,
        }
        Ok(())
    }

    /// The indices of lines in the order of the file.
    fn indices(&self, lines: &[usize]) -> Result<Vec<usize>, Refused> {
        let unique: BTreeSet<usize> = lines.iter().copied().collect();
        let known = 1..=self.lines.len();
        let right = unique.len() == lines.len() && unique.iter().all(|line| known.contains(line));
        if lines.is_empty() || !right {
            return Err(Refused::Lines);
        }
        Ok(unique.into_iter().map(|line| line - 1).collect())
    }

    fn exists(&self, draft: Option<usize>) -> Result<(), Refused> {
        let known = draft.is_none_or(|draft| draft < self.drafts.len());
        known.then_some(()).ok_or(Refused::Draft)
    }

    fn target(&mut self, draft: Option<usize>) -> usize {
        draft.unwrap_or_else(|| self.draft())
    }

    fn field_of(&self, line: usize) -> Result<usize, Refused> {
        let at = *self.indices(&[line])?.first().ok_or(Refused::Lines)?;
        match self.lines.get(at).map(|line| line.place) {
            Some(Place::Field(first)) => Ok(first),
            _ => Err(Refused::NotAField),
        }
    }

    fn lines_of(&self, fields: &BTreeSet<usize>) -> Vec<usize> {
        let lines = self.lines.iter().enumerate();
        let of = lines.filter(|(_, line)| match line.place {
            Place::Field(first) => fields.contains(&first),
            _ => false,
        });
        of.map(|(at, _)| at).collect()
    }

    /// Take lines from where they are. A field that loses one is gone, and its
    /// other lines are open.
    fn release(&mut self, lines: &[usize]) {
        let places = lines.iter().filter_map(|at| self.lines.get(*at));
        let fields = places.filter_map(|line| match line.place {
            Place::Field(first) => Some(first),
            _ => None,
        });
        let fields: BTreeSet<usize> = fields.collect();
        for at in self.lines_of(&fields) {
            let place = match self.source.blank(at) {
                true => Place::Blank,
                false => Place::Open(Doubt::Remainder),
            };
            self.place(at, place);
            if let Some(line) = self.lines.get_mut(at) {
                line.partial = false;
            }
        }
        for first in fields {
            self.fields.remove(&first);
        }
        for at in lines {
            if let Some(line) = self.lines.get_mut(*at) {
                line.partial = false;
            }
        }
    }

    fn skip(&mut self, lines: &[usize]) {
        self.release(lines);
        for at in lines {
            self.place(*at, Place::Skipped);
        }
    }

    /// The value that lines give, and whether some of their text is lost.
    fn take(&self, lines: &[usize], name: &Name, take: &Take) -> Result<(Text, bool), Refused> {
        let first = *lines.first().ok_or(Refused::Lines)?;
        let line = self.source.get(first);
        let more = || lines.iter().skip(1).map(|at| self.source.get(*at));
        // The label is not lost if it says the same as the name.
        let lost = |label: &str| {
            let label = label.trim_matches(|c: char| {
                c.is_whitespace() || matches!(c, ':' | '=' | '-' | '–' | '—' | '"' | '\'')
            });
            let same = labels::known(label).and_then(|known| labels::name(known, label));
            !label.is_empty() && label != name.as_str() && same.as_ref() != Some(name)
        };
        match take {
            Take::Lines => {
                let text = value::join(line, more());
                Ok((text.as_str().trim().into(), false))
            }
            Take::Value => {
                let (label, after) = value::pair(line).ok_or(Refused::Take)?;
                let text = value::join(after.trim(), more());
                Ok((text, lost(label)))
            }
            Take::Dotenv { escapes } => {
                let (label, after) = value::pair(line).ok_or(Refused::Take)?;
                let read = value::read(&self.source, first, after, *escapes, false);
                let read = read.map_err(|_| Refused::Take)?;
                if !lines.iter().copied().eq(first..first + read.lines) {
                    return Err(Refused::Take);
                }
                Ok((read.value, lost(label) || read.comment))
            }
            Take::Part(range) => {
                let byte = |place: usize| {
                    let ends = line.char_indices().map(|(at, _)| at).chain([line.len()]);
                    ends.into_iter().nth(place)
                };
                let part = byte(range.start).zip(byte(range.end));
                let (start, end) = part
                    .filter(|(start, end)| start < end)
                    .ok_or(Refused::Take)?;
                if lines.len() > 1 {
                    return Err(Refused::Take);
                }
                let of = |range: Range<usize>| line.get(range).unwrap_or("");
                let lost = lost(of(0..start)) || !of(end..line.len()).trim().is_empty();
                Ok((of(start..end).into(), lost))
            }
        }
    }

    fn choose(&mut self, line: usize) -> Result<(), Refused> {
        let chosen = self.field_of(line)?;
        let field = self.fields.get(&chosen).ok_or(Refused::NotAField)?;
        let (draft, name) = (field.draft, field.name.clone());
        let same = self
            .fields
            .iter()
            .filter(|(at, field)| **at != chosen && field.draft == draft && field.name == name);
        let others: BTreeSet<usize> = same.map(|(at, _)| *at).collect();
        let entered = match self.drafts.get_mut(draft) {
            Some(state) if name == Name::Title => state.title.take().is_some(),
            _ => false,
        };
        if others.is_empty() && !entered {
            return Err(Refused::NotRepeated);
        }
        self.skip(&self.lines_of(&others));
        Ok(())
    }

    fn shift(&mut self, lines: &[usize], draft: Option<usize>) -> Result<(), Refused> {
        self.exists(draft)?;
        let mut fields = BTreeSet::new();
        let mut notes = Vec::new();
        for at in lines {
            match self.lines.get(*at).map(|line| line.place) {
                Some(Place::Field(first)) => {
                    fields.insert(first);
                }
                Some(Place::Note(_)) => notes.push(*at),
                _ => return Err(Refused::NotMovable),
            }
        }
        if self.lines_of(&fields).len() + notes.len() != lines.len() {
            return Err(Refused::NotMovable);
        }
        let draft = self.target(draft);
        for at in notes {
            self.place(at, Place::Note(draft));
        }
        for first in fields {
            if let Some(field) = self.fields.get_mut(&first) {
                field.draft = draft;
            }
        }
        Ok(())
    }

    fn split(&mut self) {
        self.settled = true;
        for (draft, content) in self.contents().into_iter().enumerate() {
            let of = |at: usize| self.lines.get(at).and_then(|line| line.environment);
            let title = |at: &usize| {
                let field = self.fields.get(at);
                field.is_some_and(|field| field.name == Name::Title)
            };
            let content_lines = content.fields.iter().filter(|at| !title(at));
            let content_lines = content_lines.chain(&content.notes);
            let content_lines: BTreeSet<usize> = content_lines.copied().collect();
            // The parts in the order in which their first lines come.
            let mut parts: Vec<(Option<Environment>, Vec<usize>)> = Vec::new();
            for at in content_lines {
                match parts.iter_mut().find(|(known, _)| *known == of(at)) {
                    Some((_, lines)) => lines.push(at),
                    None => parts.push((of(at), Vec::from([at]))),
                }
            }
            let mut named = parts.iter().filter_map(|(environment, _)| *environment);
            let (one, several) = (named.next(), named.next().is_some());
            if !several {
                let heading = content.fields.iter().find(|at| title(at));
                let one = one.or_else(|| of(*heading?));
                if let Some(state) = self.drafts.get_mut(draft) {
                    state.environment = one.or(state.environment);
                }
                continue;
            }
            // Of several titles each part gets the first. The line of a title
            // stays in the first part.
            let shared = content.fields.iter().find(|at| title(at));
            let shared = shared.and_then(|at| self.fields.get(at));
            let shared: Option<String> = match shared {
                Some(field) => Some(field.value.as_str().into()),
                None => {
                    let state = self.drafts.get(draft);
                    let entered = state.and_then(|state| state.title.as_ref());
                    entered.map(|title| title.as_str().into())
                }
            };
            let mut moved: BTreeMap<usize, usize> = BTreeMap::new();
            for (index, (environment, lines)) in parts.into_iter().enumerate() {
                let part = match index {
                    0 => draft,
                    _ => self.draft(),
                };
                if let Some(state) = self.drafts.get_mut(part) {
                    state.environment = environment;
                    if index > 0 {
                        state.title = shared.as_deref().map(Text::from);
                    }
                }
                moved.extend(lines.into_iter().map(|at| (at, part)));
            }
            for (at, part) in moved {
                match self.fields.get_mut(&at) {
                    Some(field) => field.draft = part,
                    None => self.place(at, Place::Note(part)),
                }
            }
        }
    }
}
