//! The table of lines, and the drafts that are made from it.
use crate::decode::{Encoding, Lines, Refusal, decode, storable};
use crate::environment::Environment;
use crate::report::{Doubt, Issue};
use crate::value::Text;
use crate::{dotenv, text};
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::fmt;
use pepper_vault_codec::Secret;

/// What the owner says the file is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    /// Blocks of lines with a heading, names, values and remarks.
    Txt,
    Dotenv,
}

/// The name of a field in a draft. `Debug` hides one that is not standard,
/// since it can come from the file.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Name {
    Title,
    UserName,
    Password,
    Url,
    Custom(Custom),
}

/// Made by [`Name::new`] only.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Custom(String);

impl fmt::Debug for Custom {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("..")
    }
}

impl Name {
    /// A name as a database spells it: `Title`, `UserName`, `Password` and
    /// `URL` are the standard fields. `None` if it is empty, holds a control
    /// character, or is `Notes`, which a draft makes of the lines of a note.
    pub fn new(name: &str) -> Option<Self> {
        let name = name.trim();
        match name {
            "Title" => Some(Self::Title),
            "UserName" => Some(Self::UserName),
            "Password" => Some(Self::Password),
            "URL" => Some(Self::Url),
            "" | "Notes" => None,
            _ if name.contains(|c: char| c.is_control() || !storable(c)) => None,
            _ => Some(Self::Custom(Custom(name.into()))),
        }
    }

    pub fn as_str(&self) -> &str {
        match self {
            Self::Title => "Title",
            Self::UserName => "UserName",
            Self::Password => "Password",
            Self::Url => "URL",
            Self::Custom(Custom(name)) => name,
        }
    }
}

/// One entry to be made. Nothing here is printed by `Debug`.
#[derive(Debug)]
pub struct Draft {
    /// `None` in a dotenv file, or where the owner accepted that.
    pub title: Option<Secret>,
    pub environment: Option<Environment>,
    /// Every other field in the order of the file, each name once.
    pub fields: Vec<(Name, Secret)>,
    pub notes: Option<Secret>,
}

/// Where a line went. Every line has exactly one place at any time, which is
/// what makes the balance of lines hold.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Place {
    Blank,
    Comment,
    Skipped,
    Note(usize),
    /// The field that begins with this line.
    Field(usize),
    Open(Doubt),
}

pub(crate) struct Line {
    pub place: Place,
    /// The draft of the block that the line stands in.
    pub home: usize,
    pub environment: Option<Environment>,
    /// Some of its text is in no draft.
    pub partial: bool,
}

pub(crate) struct Field {
    pub draft: usize,
    pub name: Name,
    pub value: Text,
    /// A second field that the owner made of the same line. Both stay together
    /// in one draft.
    pub second: Option<(Name, Text)>,
}

impl Field {
    pub fn new(draft: usize, name: Name, value: Text) -> Self {
        Self {
            draft,
            name,
            value,
            second: None,
        }
    }

    /// The names with their values, in the order of the line.
    pub fn parts(&self) -> impl Iterator<Item = (&Name, &Text)> {
        let second = self.second.iter().map(|(name, value)| (name, value));
        core::iter::once((&self.name, &self.value)).chain(second)
    }
}

#[derive(Default)]
pub(crate) struct State {
    /// A title without a line of its own.
    pub title: Option<Text>,
    pub environment: Option<Environment>,
    /// The title, folded, with which the owner accepted this draft.
    pub confirmed: Option<Option<Text>>,
    /// It is one of the parts that a split made of this draft.
    pub origin: Option<usize>,
    /// The parts that were made of this draft, without itself.
    pub parts: Vec<usize>,
}

/// A file that was read, with everything the owner has decided so far.
///
/// `Debug` prints the number of lines only. The text and all values are erased
/// when it is dropped.
pub struct Import {
    pub(crate) format: Format,
    pub(crate) source: Lines,
    pub(crate) lines: Vec<Line>,
    /// By the index of their first line.
    pub(crate) fields: BTreeMap<usize, Field>,
    pub(crate) drafts: Vec<State>,
    pub(crate) seen: Vec<Environment>,
    /// The owner has said what to do with several environments.
    pub(crate) settled: bool,
    /// The drafts were split: a line and its draft have one environment.
    pub(crate) split: bool,
}

impl fmt::Debug for Import {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut debug = f.debug_struct("Import");
        debug.field("lines", &self.lines.len());
        debug.finish_non_exhaustive()
    }
}

impl Import {
    /// Read a file. The bytes stay with the caller, who also erases them.
    pub fn new(bytes: &[u8], format: Format, encoding: Encoding) -> Result<Self, Refusal> {
        let source = decode(bytes, encoding)?;
        let lines = (0..source.len()).map(|_| Line {
            place: Place::Blank,
            home: 0,
            environment: None,
            partial: false,
        });
        let mut import = Self {
            format,
            lines: lines.collect(),
            source,
            fields: BTreeMap::new(),
            drafts: Vec::new(),
            seen: Vec::new(),
            settled: false,
            split: false,
        };
        match format {
            Format::Txt => text::read(&mut import),
            Format::Dotenv => dotenv::read(&mut import),
        }
        Ok(import)
    }

    /// The drafts, once nothing is left to decide. Otherwise what is left.
    pub fn finish(&self) -> Result<Vec<Draft>, Vec<Issue>> {
        let issues = self.issues();
        if !issues.is_empty() {
            return Err(issues);
        }
        let mut drafts: Vec<Draft> = Vec::new();
        for (state, content) in self.drafts.iter().zip(self.contents()) {
            if content.fields.is_empty() && content.notes.is_empty() {
                continue;
            }
            let mut title = state.title.as_ref().map(Text::secret);
            let mut fields = Vec::new();
            let parts = content.fields.iter().filter_map(|at| self.fields.get(at));
            for (name, value) in parts.flat_map(Field::parts) {
                match name {
                    Name::Title => title = Some(value.secret()),
                    _ => fields.push((name.clone(), value.secret())),
                }
            }
            let notes = content.notes.iter().map(|at| self.source.get(*at));
            let mut text = Text::default();
            for (index, line) in notes.enumerate() {
                if index > 0 {
                    text.push("\n");
                }
                text.push(line);
            }
            drafts.push(Draft {
                title,
                environment: state.environment,
                fields,
                notes: (!content.notes.is_empty()).then(|| text.secret()),
            });
        }
        Ok(drafts)
    }

    /// The text of a line, for the owner to look at. It can hold a secret.
    pub fn text(&self, line: usize) -> Option<&str> {
        let at = line.checked_sub(1)?;
        (at < self.lines.len()).then(|| self.source.get(at))
    }

    /// The value of the field that a line belongs to. It can hold a secret.
    /// `None` also for a line with two fields: ask [`Import::value_of`].
    pub fn value(&self, line: usize) -> Option<&str> {
        let field = self.field(line)?;
        let one = field.second.is_none();
        one.then(|| field.value.as_str())
    }

    /// The value of the field of this name that a line belongs to.
    pub fn value_of(&self, line: usize, name: &Name) -> Option<&str> {
        let mut parts = self.field(line)?.parts();
        let (_, value) = parts.find(|(own, _)| *own == name)?;
        Some(value.as_str())
    }

    fn field(&self, line: usize) -> Option<&Field> {
        match self.lines.get(line.checked_sub(1)?)?.place {
            Place::Field(at) => self.fields.get(&at),
            _ => None,
        }
    }

    pub(crate) fn contents(&self) -> Vec<Content> {
        let mut contents = vec![];
        contents.resize_with(self.drafts.len(), Content::default);
        for (at, field) in &self.fields {
            if let Some(content) = contents.get_mut(field.draft) {
                content.fields.push(*at);
            }
        }
        for (at, line) in self.lines.iter().enumerate() {
            if let Place::Note(draft) = line.place
                && let Some(content) = contents.get_mut(draft)
            {
                content.notes.push(at);
            }
        }
        contents
    }

    pub(crate) fn draft(&mut self) -> usize {
        self.drafts.push(State::default());
        self.drafts.len() - 1
    }

    /// Make a field of these lines. They must not belong to another one.
    pub(crate) fn put(&mut self, lines: &[usize], field: Field) {
        let Some(first) = lines.first() else { return };
        for at in lines {
            self.place(*at, Place::Field(*first));
        }
        self.fields.insert(*first, field);
    }

    pub(crate) fn place(&mut self, at: usize, place: Place) {
        if let Some(line) = self.lines.get_mut(at) {
            line.place = place;
        }
    }
}

/// The fields and the lines of the note of one draft, by index.
#[derive(Default)]
pub(crate) struct Content {
    pub fields: Vec<usize>,
    pub notes: Vec<usize>,
}
