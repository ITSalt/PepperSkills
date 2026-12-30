//! What the owner decides, as data. A decision is made as a whole or refused.
use crate::environment::Environment;
use crate::import::{Field, Import, Name, Place};
use crate::labels;
use crate::report::Doubt;
use crate::value::{self, Text};
use alloc::collections::BTreeSet;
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
    /// Make two fields of one line, such as the login and the password in
    /// `a / b`. The ranges are characters from 0 and do not overlap. The names
    /// differ, and none is the title. Both fields stay in one draft.
    Two {
        line: usize,
        draft: Option<usize>,
        fields: [(Name, Range<usize>); 2],
    },
    /// Put these lines into the note of a draft as they are written.
    Note {
        lines: Vec<usize>,
        draft: Option<usize>,
    },
    /// Leave these lines out of all drafts.
    Skip { lines: Vec<usize> },
    /// Give the field that this line belongs to another name. For a line with
    /// two fields decide `Two` again.
    Rename { line: usize, name: Name },
    /// Keep the field that this line belongs to, and skip the others of its
    /// name in its draft. If one of them shares its line with another field,
    /// that one stays. A line with two fields keeps both.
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
    /// Correct the environment that is proposed for these lines. After `Split`
    /// they also move to the part of their draft for it.
    Environment {
        lines: Vec<usize>,
        environment: Option<Environment>,
    },
    /// Make of every draft with several environments one for each. Lines
    /// without an environment go into one more, also next to a single one. The parts share the title. Open
    /// lines go along. What is put into a draft later gets its environment.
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
    /// The line has two fields.
    TwoFields,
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
            Self::TwoFields => "the line has two fields",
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
                let field = Field::new(0, name.clone(), value);
                self.set(&lines, *draft, field, partial);
            }
            Decision::Two {
                line,
                draft,
                fields,
            } => {
                let lines = self.indices(&[*line])?;
                self.exists(*draft)?;
                let (field, partial) = self.two(lines.first().copied(), fields)?;
                self.set(&lines, *draft, field, partial);
            }
            Decision::Note { lines, draft } => {
                let lines = self.indices(lines)?;
                self.exists(*draft)?;
                self.release(&lines);
                let draft = self.target(*draft, &lines);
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
                    if field.second.is_some() {
                        return Err(Refused::TwoFields);
                    }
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
                let lines = self.indices(lines)?;
                self.correct(&lines, *environment);
            }
            Decision::Split => {
                self.settled = true;
                self.split = true;
                self.divide(|_| true);
            }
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

    /// The draft that these lines are put into. After a split a line and its
    /// draft have one environment: an old draft gives its own, a new one gets
    /// that of the first line.
    fn target(&mut self, draft: Option<usize>, lines: &[usize]) -> usize {
        let first = lines.first().and_then(|at| self.lines.get(*at));
        let first = first.and_then(|line| line.environment);
        let target = draft.unwrap_or_else(|| self.draft());
        if self.split {
            let Some(state) = self.drafts.get_mut(target) else {
                return target;
            };
            if draft.is_none() {
                state.environment = first;
            }
            let environment = state.environment;
            for at in lines {
                if let Some(line) = self.lines.get_mut(*at) {
                    line.environment = environment;
                }
            }
        }
        target
    }

    /// Make this field of lines, wherever they are.
    fn set(&mut self, lines: &[usize], draft: Option<usize>, mut field: Field, partial: bool) {
        self.release(lines);
        field.draft = self.target(draft, lines);
        self.put(lines, field);
        if let Some(line) = lines.first().and_then(|at| self.lines.get_mut(*at)) {
            line.partial = partial;
        }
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
    /// other lines are open in its draft.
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
            let field = match self.lines.get(at).map(|line| line.place) {
                Some(Place::Field(first)) => self.fields.get(&first),
                _ => None,
            };
            let draft = field.map(|field| field.draft);
            if let Some(line) = self.lines.get_mut(at) {
                line.place = place;
                line.home = draft.unwrap_or(line.home);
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
        let lost = |label: &str| lost(label, name);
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
                Ok((read.value, lost(label) || read.comment.is_some()))
            }
            Take::Part(range) => {
                let part = bytes(line, range).filter(|_| lines.len() == 1);
                let Range { start, end } = part.ok_or(Refused::Take)?;
                let of = |range: Range<usize>| line.get(range).unwrap_or("");
                let lost = lost(of(0..start)) || !of(end..line.len()).trim().is_empty();
                Ok((of(start..end).into(), lost))
            }
        }
    }

    /// Two fields of one line, and whether some of its text is lost.
    fn two(
        &self,
        at: Option<usize>,
        fields: &[(Name, Range<usize>); 2],
    ) -> Result<(Field, bool), Refused> {
        let line = self.source.get(at.ok_or(Refused::Lines)?);
        let [mut one, mut two] = fields.each_ref();
        if one.1.start > two.1.start {
            core::mem::swap(&mut one, &mut two);
        }
        let ranges = bytes(line, &one.1).zip(bytes(line, &two.1));
        let (first, second) = ranges.ok_or(Refused::Take)?;
        let title = one.0 == Name::Title || two.0 == Name::Title;
        if title || one.0 == two.0 || first.end > second.start {
            return Err(Refused::Take);
        }
        let of = |range: Range<usize>| line.get(range).unwrap_or("");
        let partial = lost(of(0..first.start), &one.0)
            || lost(of(first.end..second.start), &two.0)
            || !trim(of(second.end..line.len())).is_empty();
        let mut field = Field::new(0, one.0.clone(), of(first).into());
        field.second = Some((two.0.clone(), of(second).into()));
        Ok((field, partial))
    }

    fn choose(&mut self, line: usize) -> Result<(), Refused> {
        let chosen = self.field_of(line)?;
        let field = self.fields.get(&chosen).ok_or(Refused::NotAField)?;
        let draft = field.draft;
        let names: Vec<Name> = field.parts().map(|(name, _)| name.clone()).collect();
        // Those that go, and those that lose one of their two fields.
        let (mut whole, mut part) = (BTreeSet::new(), Vec::new());
        for (at, field) in &self.fields {
            if *at == chosen || field.draft != draft {
                continue;
            }
            let left = field.parts().filter(|(name, _)| !names.contains(name));
            match (left.count(), field.second.is_some()) {
                (0, _) => {
                    whole.insert(*at);
                }
                (1, true) => part.push(*at),
                _ => {}
            }
        }
        let entered = match self.drafts.get_mut(draft) {
            Some(state) if names.contains(&Name::Title) => state.title.take().is_some(),
            _ => false,
        };
        if whole.is_empty() && part.is_empty() && !entered {
            return Err(Refused::NotRepeated);
        }
        self.skip(&self.lines_of(&whole));
        for at in part {
            if let Some(field) = self.fields.get_mut(&at)
                && let Some(second) = field.second.take()
                && names.contains(&field.name)
            {
                (field.name, field.value) = second;
            }
            if let Some(line) = self.lines.get_mut(at) {
                line.partial = true;
            }
        }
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
        let draft = self.target(draft, lines);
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

    /// Correct the environment of lines, and of a field as a whole.
    fn correct(&mut self, lines: &[usize], environment: Option<Environment>) {
        let mut lines: BTreeSet<usize> = lines.iter().copied().collect();
        let places = lines.iter().filter_map(|at| self.lines.get(*at));
        let fields = places.filter_map(|line| match line.place {
            Place::Field(first) => Some(first),
            _ => None,
        });
        lines.extend(self.lines_of(&fields.collect()));
        let mut drafts = BTreeSet::new();
        for at in lines {
            drafts.extend(self.draft_of(at));
            if let Some(line) = self.lines.get_mut(at) {
                line.environment = environment;
            }
        }
        if self.split {
            self.divide(|draft| drafts.contains(&draft));
        }
    }

    /// The draft that a line is in, or in which it waits for a decision.
    fn draft_of(&self, at: usize) -> Option<usize> {
        let line = self.lines.get(at)?;
        match line.place {
            Place::Field(first) => self.fields.get(&first).map(|field| field.draft),
            Place::Note(draft) => Some(draft),
            Place::Open(_) => Some(line.home),
            Place::Blank | Place::Comment | Place::Skipped => None,
        }
    }

    /// Give each environment of these drafts a draft of its own.
    fn divide(&mut self, which: impl Fn(usize) -> bool) {
        let mut contents: Vec<Mixed> = Vec::new();
        contents.resize_with(self.drafts.len(), Mixed::default);
        // The parts in the order of their first lines, fields and notes first:
        // the line of the title stays in the first one.
        for waiting in [false, true] {
            for (at, line) in self.lines.iter().enumerate() {
                let title = match line.place {
                    Place::Field(first) if first == at => {
                        let field = self.fields.get(&at);
                        field.is_some_and(|field| field.name == Name::Title)
                    }
                    Place::Note(_) | Place::Open(_) => false,
                    _ => continue,
                };
                if matches!(line.place, Place::Open(_)) != waiting {
                    continue;
                }
                let draft = self.draft_of(at);
                let Some(content) = draft.and_then(|draft| contents.get_mut(draft)) else {
                    continue;
                };
                let mut parts = content.parts.iter_mut();
                if title {
                    content.titles.push(at);
                } else if let Some((_, lines)) = parts.find(|(own, _)| *own == line.environment) {
                    lines.push(at);
                } else {
                    content.parts.push((line.environment, Vec::from([at])));
                    content.filled += usize::from(!waiting);
                }
            }
        }
        for (draft, content) in contents.into_iter().enumerate() {
            if which(draft) {
                self.divide_one(draft, content);
            }
        }
    }

    /// What was divided before is completed: a line goes to the part that is
    /// there already.
    fn divide_one(&mut self, draft: usize, content: Mixed) {
        let Mixed {
            titles,
            parts,
            filled,
        } = content;
        let Some(state) = self.drafts.get(draft) else {
            return;
        };
        let divided = state.origin.is_some();
        let mut environment = state.environment;
        let origin = state.origin.unwrap_or(draft);
        if !divided {
            if parts.len() < 2 {
                let title = titles.first().and_then(|at| self.lines.get(*at));
                let title = title.and_then(|line| line.environment);
                // Also none, if the lines have none: the owner may have said so.
                let one = match parts.first() {
                    Some((own, _)) => *own,
                    None => title.or(environment),
                };
                if let Some(state) = self.drafts.get_mut(draft) {
                    state.environment = one;
                }
                return;
            }
            environment = parts.first().and_then(|(own, _)| *own);
        }
        if let Some(state) = self.drafts.get_mut(draft) {
            state.origin = Some(origin);
            state.environment = environment;
        }
        let mut full = parts.iter().take(filled);
        let stays = filled == 0 || full.any(|(own, _)| *own == environment);
        let shared = titles.first().and_then(|at| self.fields.get(at));
        let shared = shared.map(|field| Text::from(field.value.as_str()));
        for (index, (own, lines)) in parts.into_iter().enumerate() {
            if own == environment {
                continue;
            }
            let part = self.part(origin, draft, own, &titles);
            // No field or note is left below the heading: it goes along.
            // Lines that wait keep a copy.
            if let (false, 0, Some(title)) = (stays, index, &shared) {
                if let Some(state) = self.drafts.get_mut(part)
                    && state.title.as_ref().map(Text::as_str) == Some(title.as_str())
                {
                    state.title = None;
                }
                for at in &titles {
                    if let Some(field) = self.fields.get_mut(at) {
                        field.draft = part;
                    }
                }
                if let Some(state) = self.drafts.get_mut(draft) {
                    state.title = Some(title.as_str().into());
                }
            }
            for at in lines {
                if let Some(field) = self.fields.get_mut(&at) {
                    field.draft = part;
                } else if let Some(line) = self.lines.get_mut(at) {
                    match line.place {
                        Place::Note(_) => line.place = Place::Note(part),
                        _ => line.home = part,
                    }
                }
            }
        }
    }

    /// The part of a divided draft for an environment, a new one if there is
    /// none. It gets the title of the draft `from`, the first if it has several.
    fn part(
        &mut self,
        origin: usize,
        from: usize,
        environment: Option<Environment>,
        titles: &[usize],
    ) -> usize {
        let known = self.drafts.get(origin).map(|state| &state.parts);
        let known = known.into_iter().flatten().chain([&origin]);
        for part in known {
            let state = self.drafts.get(*part);
            if state.is_some_and(|state| state.environment == environment) {
                return *part;
            }
        }
        let line = titles.first().and_then(|at| self.fields.get(at));
        let entered = self.drafts.get(from).and_then(|state| state.title.as_ref());
        let title = line.map(|field| &field.value).or(entered);
        let title = title.map(|title| Text::from(title.as_str()));
        let part = self.draft();
        if let Some(state) = self.drafts.get_mut(part) {
            state.title = title;
            state.environment = environment;
            state.origin = Some(origin);
        }
        if let Some(state) = self.drafts.get_mut(origin) {
            state.parts.push(part);
        }
        part
    }
}

/// The lines of one draft by environment. A field counts by its first line.
#[derive(Default)]
struct Mixed {
    titles: Vec<usize>,
    parts: Vec<(Option<Environment>, Vec<usize>)>,
    /// How many of the parts have a field or a note. They come first.
    filled: usize,
}

/// Text around a value without the signs that only divide.
fn trim(text: &str) -> &str {
    text.trim_matches(|c: char| c.is_whitespace() || ":=-–—\"'/|,;()".contains(c))
}

/// Whether text before a value is lost. It is not if it only divides, or says
/// the same as the name.
fn lost(label: &str, name: &Name) -> bool {
    let label = trim(label);
    let same = labels::known(label).and_then(|known| labels::name(known, label));
    !label.is_empty() && label != name.as_str() && same.as_ref() != Some(name)
}

/// A range of characters in bytes. `None` if it is empty or not in the line.
fn bytes(line: &str, range: &Range<usize>) -> Option<Range<usize>> {
    let byte = |place: usize| {
        let ends = line.char_indices().map(|(at, _)| at).chain([line.len()]);
        ends.into_iter().nth(place)
    };
    let (start, end) = byte(range.start).zip(byte(range.end))?;
    (start < end).then_some(start..end)
}
