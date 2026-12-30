//! What became of every line, and what the owner has to decide. Numbers and
//! kinds only: nothing that is read from the file fits into a [`Report`].
use crate::environment::Environment;
use crate::import::{Field, Format, Import, Name, Place};
use crate::value::Text;
use alloc::collections::BTreeMap;
use alloc::vec::Vec;

/// Why lines were not read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Doubt {
    /// Not a field, or more than one thing in a line.
    Unclear,
    /// It looks like a name and a value, but the name is not a usual one, or a
    /// draft cannot have a field of this name.
    UnknownName,
    /// A name without a value.
    NoValue,
    /// The quotes may be a part of the value, or something follows them.
    Quotes,
    /// `#` may begin a comment or belong to the value.
    Comment,
    /// A backslash that programs read in different ways.
    Escapes,
    /// Quotes or a block such as a PEM key without an end.
    Unclosed,
    /// A value in quotes that may have taken in lines after it.
    Swallowed,
    /// The rest of a field after the owner took some of its lines.
    Remainder,
}

/// Something the owner has to decide. Lines are counted from 1.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Issue {
    /// Lines in a row that were not read. `draft` is that of their block.
    Lines {
        doubt: Doubt,
        draft: usize,
        lines: Vec<usize>,
    },
    /// A draft has several fields of one name. `lines` are their first lines.
    RepeatedName { draft: usize, lines: Vec<usize> },
    /// Several drafts have one title.
    RepeatedTitle { drafts: Vec<usize> },
    /// A block without a heading. It may belong to the block before it.
    NoTitle { draft: usize },
    /// The file names several environments. The report proposes one for each
    /// line.
    Environments { found: Vec<Environment> },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Title,
    UserName,
    Password,
    Url,
    Custom,
    /// The owner made two fields of the line.
    Two,
}

impl From<&Name> for Kind {
    fn from(name: &Name) -> Self {
        match name {
            Name::Title => Self::Title,
            Name::UserName => Self::UserName,
            Name::Password => Self::Password,
            Name::Url => Self::Url,
            Name::Custom(_) => Self::Custom,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Blank,
    Comment,
    Skipped,
    Note { draft: usize },
    Field { draft: usize, kind: Kind },
    Open { draft: usize, doubt: Doubt },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LineInfo {
    pub number: usize,
    pub role: Role,
    pub environment: Option<Environment>,
    /// Some of the text is in no draft: a comment after a value, or what the
    /// owner left out of it.
    pub partial: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    /// Every line of the file, once and in order.
    pub lines: Vec<LineInfo>,
    pub issues: Vec<Issue>,
}

/// A field of a draft. Its value is `Import::value_of` one of its lines and its
/// name. Two fields can have one line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldInfo {
    pub name: Name,
    pub lines: Vec<usize>,
}

/// A draft as it stands, for the owner to look at before all is decided.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DraftInfo {
    /// By this number decisions and issues name the draft. It never changes.
    pub id: usize,
    pub environment: Option<Environment>,
    /// It has a title without a line of its own: one that the owner entered or
    /// that it shares since the environments were split.
    pub titled: bool,
    pub fields: Vec<FieldInfo>,
    /// The lines of its note.
    pub notes: Vec<usize>,
}

impl Import {
    pub fn report(&self) -> Report {
        let role = |line: &crate::import::Line| match line.place {
            Place::Blank => Role::Blank,
            Place::Comment => Role::Comment,
            Place::Skipped => Role::Skipped,
            Place::Note(draft) => Role::Note { draft },
            Place::Open(doubt) => Role::Open {
                draft: line.home,
                doubt,
            },
            Place::Field(at) => match self.fields.get(&at) {
                Some(field) => Role::Field {
                    draft: field.draft,
                    kind: match field.second {
                        Some(_) => Kind::Two,
                        None => (&field.name).into(),
                    },
                },
                None => Role::Open {
                    draft: line.home,
                    doubt: Doubt::Unclear,
                },
            },
        };
        let lines = self.lines.iter().enumerate().map(|(at, line)| LineInfo {
            number: at + 1,
            role: role(line),
            environment: line.environment,
            partial: line.partial,
        });
        Report {
            lines: lines.collect(),
            issues: self.issues(),
        }
    }

    /// The drafts that have a field or a note.
    pub fn drafts(&self) -> Vec<DraftInfo> {
        let mut lines: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for (at, line) in self.lines.iter().enumerate() {
            if let Place::Field(first) = line.place {
                lines.entry(first).or_default().push(at + 1);
            }
        }
        let states = self.drafts.iter().zip(self.contents()).enumerate();
        let filled =
            states.filter(|(_, (_, content))| content.fields.len() + content.notes.len() > 0);
        filled
            .map(|(id, (state, content))| {
                let fields = content.fields.iter().flat_map(|at| {
                    let parts = self.fields.get(at).into_iter().flat_map(Field::parts);
                    parts.map(|(name, _)| FieldInfo {
                        name: name.clone(),
                        lines: lines.get(at).cloned().unwrap_or_default(),
                    })
                });
                DraftInfo {
                    id,
                    environment: state.environment,
                    titled: state.title.is_some(),
                    fields: fields.collect(),
                    notes: content.notes.iter().map(|at| at + 1).collect(),
                }
            })
            .collect()
    }

    /// The titles of a draft, folded for a comparison.
    pub(crate) fn title(&self, draft: usize, fields: &[usize]) -> Option<Text> {
        let own = fields.iter().filter_map(|at| self.fields.get(at));
        let own = own.filter(|field| field.name == Name::Title);
        let entered = self
            .drafts
            .get(draft)
            .and_then(|state| state.title.as_ref());
        let title = own.map(|field| &field.value).next().or(entered)?;
        let mut folded = Text::default();
        for letter in title.as_str().trim().chars().flat_map(char::to_lowercase) {
            folded.push(letter.encode_utf8(&mut [0; 4]));
        }
        Some(folded)
    }

    pub(crate) fn issues(&self) -> Vec<Issue> {
        let mut issues: Vec<Issue> = Vec::new();
        for (at, line) in self.lines.iter().enumerate() {
            let Place::Open(open) = line.place else {
                continue;
            };
            match issues.last_mut() {
                Some(Issue::Lines {
                    doubt,
                    draft,
                    lines,
                }) if *doubt == open && *draft == line.home && lines.last() == Some(&at) => {
                    lines.push(at + 1);
                }
                _ => issues.push(Issue::Lines {
                    doubt: open,
                    draft: line.home,
                    lines: Vec::from([at + 1]),
                }),
            }
        }
        let mut titles: Vec<(Text, Option<Environment>, usize)> = Vec::new();
        for (draft, content) in self.contents().iter().enumerate() {
            if content.fields.is_empty() && content.notes.is_empty() {
                continue;
            }
            let mut names: BTreeMap<&Name, Vec<usize>> = BTreeMap::new();
            for at in &content.fields {
                let parts = self.fields.get(at).into_iter().flat_map(Field::parts);
                for (name, _) in parts {
                    names.entry(name).or_default().push(at + 1);
                }
            }
            let state = self.drafts.get(draft);
            let entered = state.is_some_and(|state| state.title.is_some());
            for (name, lines) in names {
                if lines.len() > 1 || (*name == Name::Title && entered) {
                    issues.push(Issue::RepeatedName { draft, lines });
                }
            }
            let title = self.title(draft, &content.fields);
            let confirmed = state.and_then(|state| state.confirmed.as_ref());
            let plain = title.as_ref().map(Text::as_str);
            if confirmed.is_some_and(|known| known.as_ref().map(Text::as_str) == plain) {
                continue;
            }
            match title {
                Some(title) => {
                    let environment = state.and_then(|state| state.environment);
                    titles.push((title, environment, draft));
                }
                None if self.format == Format::Txt => issues.push(Issue::NoTitle { draft }),
                None => {}
            }
        }
        let mut same: BTreeMap<_, Vec<usize>> = BTreeMap::new();
        for (title, environment, draft) in &titles {
            let key = (title.as_str(), *environment);
            same.entry(key).or_default().push(*draft);
        }
        let repeated = same.into_values().filter(|drafts| drafts.len() > 1);
        issues.extend(repeated.map(|drafts| Issue::RepeatedTitle { drafts }));
        if self.seen.len() > 1 && !self.settled {
            let mut found = self.seen.clone();
            found.sort();
            issues.push(Issue::Environments { found });
        }
        issues
    }
}
