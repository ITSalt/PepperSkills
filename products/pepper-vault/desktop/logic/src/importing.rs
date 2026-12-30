//! The import of a TXT or dotenv file: what the owner sees of it, the
//! questions, and the entries that come of it. The lines are read by
//! ../../../core/import. This finds the places that are alike, so that one
//! answer settles all of them, and offers a reading without deciding anything.
use crate::desk::random;
use crate::failure::{Code, Failure, Result};
use crate::shape::{self, Cut, Label};
use pepper_vault_codec::{Browse, Edit, GroupInfo, Secret, Uuid};
use pepper_vault_import::{
    Decision, Doubt, Draft, DraftInfo, Encoding, Environment, Format, Import, Issue, Kind, LIMIT,
    Name, Refusal, Role, Take, Title,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::ops::Range;
use std::path::Path;
use zeroize::Zeroizing;

/// A block of more lines than this is one place, not a place for each line.
const BLOCK: usize = 8;

/// The names that the page and the titles of the entries use.
const ENVIRONMENTS: [(&str, Environment); 9] = [
    ("prod", Environment::Production),
    ("preprod", Environment::Preproduction),
    ("stage", Environment::Stage),
    ("test", Environment::Test),
    ("qa", Environment::Qa),
    ("uat", Environment::Uat),
    ("sandbox", Environment::Sandbox),
    ("dev", Environment::Development),
    ("local", Environment::Local),
];

fn code(environment: Environment) -> &'static str {
    let mut known = ENVIRONMENTS.iter();
    known
        .find(|(_, one)| *one == environment)
        .map_or("", |(code, _)| code)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kinds {
    Txt,
    Dotenv,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Letters {
    Utf8,
    Utf16le,
    Utf16be,
    Windows1251,
}

/// What a line, or a part of one, is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Part {
    Title,
    Login,
    Password,
    Url,
    /// A field with the name that the file gives it.
    Own,
    Note,
    Skip,
}

impl Part {
    fn name(self) -> Option<Name> {
        match self {
            Self::Title => Some(Name::Title),
            Self::Login => Some(Name::UserName),
            Self::Password => Some(Name::Password),
            Self::Url => Some(Name::Url),
            Self::Own | Self::Note | Self::Skip => None,
        }
    }
}

/// How a place is read: as a whole, or cut into two or three parts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Reading {
    Whole(Part),
    Cut(Vec<Part>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Choice {
    /// The value as it stands in the file.
    Written,
    /// The value by the rules of dotenv.
    Read,
    /// The same, but a backslash stays.
    Kept,
    /// The same, and `\t` and the like are replaced.
    Replaced,
    /// Each line has a value of its own.
    Each,
    Note,
    Skip,
    Split,
    Together,
    /// Keep all, with numbers in the names.
    Number,
    First,
    Last,
    /// Leave the drafts as they are.
    Keep,
    Named,
    /// Join it to the entry above.
    Above,
    Join,
}

/// The answer of the owner to the first question.
#[derive(Deserialize)]
pub struct Reply {
    /// How many answers the page has seen: one to an older question is refused.
    step: usize,
    /// The places that it is for.
    items: Vec<usize>,
    #[serde(default)]
    readings: Vec<Reading>,
    choice: Option<Choice>,
    #[serde(default)]
    titles: Vec<String>,
}

/// A correction in the table.
#[derive(Deserialize)]
pub struct Correction {
    step: usize,
    draft: usize,
    title: Option<String>,
    /// The empty text says that there is none.
    environment: Option<String>,
    /// A line of a field and what it is.
    #[serde(default)]
    parts: Vec<(usize, Part)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ask {
    Lines,
    Value(Doubt),
    Environments,
    Repeated,
    Untitled { above: bool },
    Same,
}

/// One or more lines that are read together.
#[derive(Clone)]
struct Unit {
    lines: Vec<usize>,
    doubt: Doubt,
    label: Label,
    name: Option<Name>,
    /// Into two and into three parts.
    cuts: [Option<Cut>; 2],
    /// The rules of dotenv can read the value.
    readable: bool,
    /// Each of its lines has a name and a value.
    each: bool,
}

#[derive(Clone, Default)]
struct Item {
    draft: usize,
    lines: Vec<usize>,
    units: Vec<Unit>,
    name: Option<Name>,
    drafts: Vec<usize>,
}

struct Question {
    ask: Ask,
    proposed: Vec<Reading>,
    choices: Vec<Choice>,
    items: Vec<Item>,
}

/// What one answer has decided. Undo repeats all the others.
#[derive(Default)]
struct Answer {
    decisions: Vec<Decision>,
    /// Lines that are cut, but lose nothing: their first part is the title.
    clean: Vec<usize>,
}

struct Table {
    kind: Kinds,
    letters: Letters,
    import: Import,
    /// What this program has offered by itself.
    offered: Answer,
    answers: Vec<Answer>,
}

/// A file that the owner has chosen. Its bytes are erased with it, and so is
/// everything that was read from them.
pub struct Importing {
    file: String,
    stem: String,
    bytes: Secret,
    table: Option<Table>,
}

fn refused(refused: impl std::fmt::Display) -> Failure {
    Failure::new(Code::ImportAnswer, refused)
}

impl Importing {
    /// Only reads the file.
    pub fn open(path: &Path) -> Result<Self> {
        let unreadable = |error| Failure::new(Code::ImportUnreadable, error);
        // To open something else, such as a pipe, could wait for ever.
        if !fs::metadata(path).map_err(unreadable)?.is_file() {
            return Err(Code::ImportUnreadable.into());
        }
        // Room for everything, so that no copy is left by growing.
        let mut bytes = Zeroizing::new(Vec::with_capacity(LIMIT + 64));
        let file = fs::File::open(path).map_err(unreadable)?;
        let mut file = file.take(LIMIT as u64 + 1);
        file.read_to_end(&mut bytes).map_err(unreadable)?;
        if bytes.len() > LIMIT {
            return Err(Code::ImportTooLarge.into());
        }
        let text = |part: Option<&std::ffi::OsStr>| {
            let part = part.unwrap_or_default().to_string_lossy();
            part.replace(char::is_control, " ")
        };
        Ok(Self {
            file: text(path.file_name()),
            stem: text(path.file_stem()),
            bytes: std::mem::take(&mut *bytes).into(),
            table: None,
        })
    }

    /// Read the bytes as the owner says. Every answer from before is dropped.
    pub fn read(&mut self, kind: Kinds, letters: Letters) -> Result<()> {
        self.table = None;
        let mut table = Table {
            kind,
            letters,
            import: parse(&self.bytes, kind, letters)?,
            offered: Answer::default(),
            answers: Vec::new(),
        };
        // A dotenv file names no entry: offer its own name.
        let named = table.import.drafts().iter().any(|draft| {
            let mut fields = draft.fields.iter();
            fields.any(|field| field.name == Name::Title)
        });
        if kind == Kinds::Dotenv
            && !named
            && let Some(title) = Title::new(&self.file)
        {
            let title = Decision::Title { draft: 0, title };
            table.import.decide(&title).map_err(refused)?;
            table.offered.decisions.push(title);
        }
        self.table = Some(table);
        Ok(())
    }

    fn table(&mut self) -> Result<(&mut Table, &Secret)> {
        let table = self.table.as_mut().ok_or(Code::Internal)?;
        Ok((table, &self.bytes))
    }

    pub fn reply(&mut self, reply: &Reply) -> Result<()> {
        let (table, bytes) = self.table()?;
        table.attempt(bytes, reply.step, |table, answer| {
            table.reply(bytes, reply, answer)
        })
    }

    pub fn correct(&mut self, correction: &Correction) -> Result<()> {
        let (table, bytes) = self.table()?;
        table.attempt(bytes, correction.step, |table, answer| {
            table.correct(correction, answer)
        })
    }

    pub fn undo(&mut self) -> Result<()> {
        let (table, bytes) = self.table()?;
        table.answers.pop();
        table.again(bytes)
    }

    /// The value of a field, or lines as they are written.
    pub fn reveal(&self, lines: &[usize], name: Option<&str>) -> Result<Value> {
        let table = self.table.as_ref().ok_or(Code::Internal)?;
        let texts = lines.iter().map(|line| match name {
            None => table.import.text(*line),
            Some(name) => Name::new(name).and_then(|name| table.import.value_of(*line, &name)),
        });
        let texts: Option<Vec<_>> = texts.collect();
        Ok(json!(texts.ok_or(Code::NotFound)?))
    }

    /// What the page shows. A value is never in here. Titles, names of fields
    /// and numbers are.
    pub fn look(&self, groups: &[GroupInfo], root: Uuid) -> Value {
        let dotenv = self.file.to_lowercase().contains(".env");
        let mut look = json!({
            "file": self.file,
            "group": self.group(groups, root),
            "kind": if dotenv { Kinds::Dotenv } else { Kinds::Txt },
            "letters": Letters::Utf8,
            "table": null,
        });
        if let Some(table) = &self.table {
            look["kind"] = json!(table.kind);
            look["letters"] = json!(table.letters);
            look["table"] = table.look(&self.bytes);
        }
        look
    }

    /// The new group has the name of the file, with a number if there is one.
    fn group(&self, groups: &[GroupInfo], root: Uuid) -> String {
        let name = match self.stem.trim() {
            "" => "import",
            name => name,
        };
        let taken = |name: &str| {
            let mut inside = groups.iter().filter(|group| group.parent == Some(root));
            inside.any(|group| group.name.expose() == name.as_bytes())
        };
        let numbers = (2..).map(|number| format!("{name} {number}"));
        let mut names = std::iter::once(name.to_owned()).chain(numbers);
        names.find(|name| !taken(name)).unwrap_or_default()
    }

    /// The whole import as one list of changes: a group and its entries.
    pub fn edits(&self, groups: &[GroupInfo], root: Uuid) -> Result<(Uuid, Vec<Edit>)> {
        let table = self.table.as_ref().ok_or(Code::Internal)?;
        let drafts = table.import.finish();
        let drafts = drafts.map_err(|_| refused("a question is left"))?;
        if drafts.is_empty() {
            return Err(refused("no entry"));
        }
        let group = random()?;
        let mut edits = vec![Edit::AddGroup {
            group,
            parent: root,
            name: self.group(groups, root).into(),
        }];
        let environments = table.environments();
        for (info, draft) in table.import.drafts().iter().zip(drafts) {
            let own = environments.get(&info.id).map_or(&[][..], Vec::as_slice);
            add(&mut edits, group, draft, own)?;
        }
        Ok((group, edits))
    }

    /// What became of the lines, for the owner to read at the end.
    pub fn counts(&self) -> Value {
        let table = self.table.as_ref();
        table.map_or(Value::Null, |table| table.counts())
    }
}

/// An entry with its fields. Everything but the title, the login and the
/// address is protected: the import does not judge what is a secret.
fn add(
    edits: &mut Vec<Edit>,
    group: Uuid,
    draft: Draft,
    environments: &[Option<Environment>],
) -> Result<()> {
    let entry = random()?;
    let (mut username, mut password, mut url) = (None, None, None);
    let mut more = Vec::new();
    for (name, value) in draft.fields {
        match name {
            Name::UserName => username = Some(value),
            Name::Password => password = Some(value),
            Name::Url => url = Some(value),
            // `finish` gives the title apart.
            Name::Title => (),
            Name::Custom(_) => more.push((name.as_str().to_owned(), value)),
        }
    }
    more.extend(draft.notes.map(|notes| ("Notes".to_owned(), notes)));
    let empty = || String::new().into();
    edits.push(Edit::AddEntry {
        entry,
        group,
        title: full_title(draft.title.as_ref(), environments).into(),
        username: username.unwrap_or_else(empty),
        password: password.unwrap_or_else(empty),
        url: url.unwrap_or_else(empty),
        notes: empty(),
    });
    let more = more.into_iter().map(|(name, value)| Edit::SetField {
        entry,
        name,
        value,
        protected: true,
    });
    edits.extend(more);
    Ok(())
}

/// Whether a database that was opened anew holds what these edits have added:
/// the group with exactly these entries, and each value as it was in the table.
pub fn holds<C: Browse>(codec: &C, snapshot: &C::Snapshot, edits: &[Edit]) -> Result<bool> {
    let outline = codec.outline(snapshot)?;
    let mut wanted: BTreeMap<[u8; 16], BTreeMap<&str, (&Secret, bool)>> = BTreeMap::new();
    let mut inside = None;
    for edit in edits {
        match edit {
            Edit::AddGroup { group, name, .. } => {
                inside = Some(*group);
                let mut groups = outline.groups.iter();
                if !groups.any(|one| one.id == *group && one.name.expose() == name.expose()) {
                    return Ok(false);
                }
            }
            Edit::AddEntry {
                entry,
                title,
                username,
                password,
                url,
                notes,
                ..
            } => {
                let fields = [
                    ("Title", (title, false)),
                    ("UserName", (username, false)),
                    ("Password", (password, true)),
                    ("URL", (url, false)),
                    ("Notes", (notes, false)),
                ];
                wanted.insert(entry.0, fields.into());
            }
            Edit::SetField {
                entry,
                name,
                value,
                protected,
            } => {
                let fields = wanted.entry(entry.0).or_default();
                fields.insert(name, (value, *protected));
            }
            _ => return Ok(false),
        }
    }
    let entries = outline.entries.iter();
    let entries: Vec<_> = entries
        .filter(|entry| Some(entry.group) == inside)
        .collect();
    if entries.len() != wanted.len() {
        return Ok(false);
    }
    for entry in entries {
        let Some(fields) = wanted.get(&entry.id.0) else {
            return Ok(false);
        };
        if entry.fields.len() != fields.len() {
            return Ok(false);
        }
        for field in &entry.fields {
            let found = codec.read(snapshot, entry.id, &field.name)?;
            let same = fields.get(&*field.name).is_some_and(|(value, protected)| {
                value.expose() == found.expose() && *protected == field.protected
            });
            if !same {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

fn parse(bytes: &Secret, kind: Kinds, letters: Letters) -> Result<Import> {
    let format = match kind {
        Kinds::Txt => Format::Txt,
        Kinds::Dotenv => Format::Dotenv,
    };
    let encoding = match letters {
        Letters::Utf8 => Encoding::Utf8,
        Letters::Utf16le => Encoding::Utf16Le,
        Letters::Utf16be => Encoding::Utf16Be,
        Letters::Windows1251 => Encoding::Windows1251,
    };
    let read = Import::new(bytes.expose(), format, encoding);
    read.map_err(|refusal| match refusal {
        Refusal::TooLarge => Failure::new(Code::ImportTooLarge, refusal),
        _ => Failure::new(Code::ImportEncoding, refusal),
    })
}

/// The title with the environment, unless the title names it already. Nothing
/// else tells the parts of a split draft apart.
fn full_title(title: Option<&Secret>, environments: &[Option<Environment>]) -> String {
    let title = title.map_or_else(String::new, |title| {
        String::from_utf8_lossy(title.expose()).into_owned()
    });
    let [Some(environment)] = environments else {
        return title;
    };
    if title.is_empty() {
        return code(*environment).to_owned();
    }
    // The import knows the words for it.
    let probe = format!("{title}\nlogin: x");
    let probe = Import::new(probe.as_bytes(), Format::Txt, Encoding::Utf8);
    let named = probe.is_ok_and(|probe| {
        let lines = probe.report().lines;
        lines.first().and_then(|line| line.environment) == Some(*environment)
    });
    match named {
        true => title,
        false => format!("{title} ({})", code(*environment)),
    }
}

fn lines_of(draft: &DraftInfo) -> Vec<usize> {
    let fields = draft.fields.iter().flat_map(|field| field.lines.iter());
    let lines: BTreeSet<usize> = fields.chain(&draft.notes).copied().collect();
    lines.into_iter().collect()
}

impl Table {
    /// The file with every answer so far. Repeating them gives the same drafts.
    fn fresh(&self, bytes: &Secret) -> Result<Import> {
        let mut import = parse(bytes, self.kind, self.letters)?;
        for answer in std::iter::once(&self.offered).chain(&self.answers) {
            for decision in &answer.decisions {
                import.decide(decision).map_err(refused)?;
            }
        }
        Ok(import)
    }

    fn again(&mut self, bytes: &Secret) -> Result<()> {
        self.import = self.fresh(bytes)?;
        Ok(())
    }

    /// An answer is made as a whole or not at all.
    fn attempt(
        &mut self,
        bytes: &Secret,
        step: usize,
        make: impl FnOnce(&mut Self, &mut Answer) -> Result<()>,
    ) -> Result<()> {
        if step != self.answers.len() {
            return Err(refused("an answer to an older question"));
        }
        let mut answer = Answer::default();
        match make(self, &mut answer) {
            Ok(()) => {
                self.answers.push(answer);
                Ok(())
            }
            Err(failure) => {
                self.again(bytes)?;
                Err(failure)
            }
        }
    }

    fn decide(&mut self, answer: &mut Answer, decision: Decision) -> Result<()> {
        self.import.decide(&decision).map_err(refused)?;
        answer.decisions.push(decision);
        Ok(())
    }

    // ------------------------------------------------------------ the table

    /// The environments of the lines of each draft. The line of the title
    /// often stands before the mark, so it does not count.
    fn environments(&self) -> BTreeMap<usize, Vec<Option<Environment>>> {
        let lines = self.import.report().lines;
        let of = |draft: &DraftInfo| {
            if draft.environment.is_some() {
                return vec![draft.environment];
            }
            let fields = draft.fields.iter();
            let fields = fields.filter(|field| field.name != Name::Title);
            let own = fields.flat_map(|field| field.lines.first());
            let mut own: Vec<usize> = own.chain(&draft.notes).copied().collect();
            if own.is_empty() {
                own = lines_of(draft);
            }
            let own = own.iter().filter_map(|line| lines.get(line - 1));
            let mut found: Vec<_> = own.map(|line| line.environment).collect();
            found.sort();
            found.dedup();
            found
        };
        let drafts = self.import.drafts();
        drafts.iter().map(|draft| (draft.id, of(draft))).collect()
    }

    /// The title of each draft. The import tells a title without a line of its
    /// own only at the end, so this goes there in a copy: every line that is
    /// open becomes a note, and nothing else is changed.
    fn titles(&self, bytes: &Secret) -> BTreeMap<usize, Secret> {
        let Ok(mut copy) = self.fresh(bytes) else {
            return BTreeMap::new();
        };
        for _ in 0..BLOCK {
            let Err(issues) = copy.finish() else { break };
            for issue in issues {
                let confirm = |draft| Decision::Confirm { draft };
                let decisions = match issue {
                    Issue::Lines { lines, draft, .. } => vec![Decision::Note {
                        lines,
                        draft: Some(draft),
                    }],
                    Issue::RepeatedName { lines, .. } => {
                        let first = lines.first();
                        let first = first.map(|line| Decision::Choose { line: *line });
                        first.into_iter().collect()
                    }
                    Issue::RepeatedTitle { drafts } => drafts.into_iter().map(confirm).collect(),
                    Issue::NoTitle { draft } => vec![confirm(draft)],
                    Issue::Environments { .. } => vec![Decision::Together],
                };
                for decision in decisions {
                    // An earlier one of this round may have settled it.
                    let _ = copy.decide(&decision);
                }
            }
        }
        let drafts = copy.finish().unwrap_or_default();
        let titled = copy.drafts().into_iter().zip(drafts);
        titled
            .filter_map(|(info, draft)| Some((info.id, draft.title?)))
            .collect()
    }

    fn clean(&self) -> BTreeSet<usize> {
        let clean = self.answers.iter().flat_map(|answer| &answer.clean);
        clean.copied().collect()
    }

    fn counts(&self) -> Value {
        let (mut fields, mut notes, mut comments) = (0, 0, 0);
        let (mut skipped, mut blank, mut open) = (0, 0, 0);
        let clean = self.clean();
        let mut partial = Vec::new();
        let report = self.import.report();
        for line in &report.lines {
            *match line.role {
                Role::Field { .. } => &mut fields,
                Role::Note { .. } => &mut notes,
                Role::Comment => &mut comments,
                Role::Skipped => &mut skipped,
                Role::Blank => &mut blank,
                Role::Open { .. } => &mut open,
            } += 1;
            if line.partial && !clean.contains(&line.number) {
                partial.push(line.number);
            }
        }
        json!({
            "lines": report.lines.len(), "fields": fields, "notes": notes, "comments": comments,
            "skipped": skipped, "blank": blank, "open": open, "partial": partial,
            "entries": self.import.drafts().len(),
        })
    }

    fn look(&self, bytes: &Secret) -> Value {
        let titles = self.titles(bytes);
        let environments = self.environments();
        let report = self.import.report();
        let role = |line: &usize| report.lines.get(line - 1).map(|line| line.role);
        let two = |line: &usize| {
            let kind = Kind::Two;
            matches!(role(line), Some(Role::Field { kind: found, .. }) if found == kind)
        };
        let drafts = self.import.drafts();
        let drafts = drafts.iter().map(|draft| {
            let own = environments.get(&draft.id).map_or(&[][..], Vec::as_slice);
            let codes = own.iter().map(|one| one.map(code));
            let title = titles.get(&draft.id);
            let fields = draft.fields.iter().map(|field| {
                json!({
                    "name": field.name.as_str(),
                    "lines": field.lines,
                    "two": field.lines.iter().any(two),
                })
            });
            json!({
                "id": draft.id,
                "title": full_title(title, own),
                "entered": title.map(|title| String::from_utf8_lossy(title.expose())),
                "environments": codes.collect::<Vec<_>>(),
                "fields": fields.collect::<Vec<_>>(),
                "notes": draft.notes,
            })
        });
        let drafts: Vec<_> = drafts.collect();
        let of = |wanted: fn(&Role) -> bool| -> Vec<usize> {
            let lines = report.lines.iter().filter(|line| wanted(&line.role));
            lines.map(|line| line.number).collect()
        };
        let questions = self.questions();
        json!({
            "step": self.answers.len(),
            "counts": self.counts(),
            "drafts": drafts,
            "open": of(|role| matches!(role, Role::Open { .. })),
            "comments": of(|role| *role == Role::Comment),
            "skipped": of(|role| *role == Role::Skipped),
            "questions": questions.len(),
            "question": questions.first().map(|question| self.show(question, &titles)),
        })
    }

    fn show(&self, question: &Question, titles: &BTreeMap<usize, Secret>) -> Value {
        let title = |draft: &usize| {
            let title = titles.get(draft);
            title.map(|title| String::from_utf8_lossy(title.expose()).into_owned())
        };
        let items = question.items.iter().map(|item| {
            let units = item.units.iter().map(|unit| {
                let cuts = unit.cuts.iter();
                let cuts = cuts.map(|cut| cut.as_ref().map(|cut| pairs(&cut.parts)));
                json!({ "lines": unit.lines, "cuts": cuts.collect::<Vec<_>>() })
            });
            json!({
                "lines": item.lines,
                "units": units.collect::<Vec<_>>(),
                "title": title(&item.draft),
                "name": item.name.as_ref().map(Name::as_str),
            })
        });
        let (ask, doubt) = match question.ask {
            Ask::Lines => ("lines", None),
            Ask::Value(doubt) => ("value", Some(doubt)),
            Ask::Environments => ("environments", None),
            Ask::Repeated => ("repeated", None),
            Ask::Untitled { .. } => ("untitled", None),
            Ask::Same => ("same", None),
        };
        let doubt = doubt.map(|doubt| match doubt {
            Doubt::Comment => "comment",
            Doubt::Quotes => "quotes",
            Doubt::Escapes => "escapes",
            Doubt::Swallowed => "swallowed",
            _ => "unclosed",
        });
        let places = question.proposed.iter().enumerate();
        let places = places.map(|(at, proposed)| {
            json!({ "options": options(&question.items, at), "proposed": proposed })
        });
        let mut shown = json!({
            "ask": ask,
            "doubt": doubt,
            "places": places.collect::<Vec<_>>(),
            "choices": question.choices,
            "items": items.collect::<Vec<_>>(),
        });
        if question.ask == Ask::Environments {
            let mut found: BTreeMap<Option<Environment>, Vec<usize>> = BTreeMap::new();
            for line in self.import.report().lines {
                if matches!(
                    line.role,
                    Role::Field { .. } | Role::Note { .. } | Role::Open { .. }
                ) {
                    found.entry(line.environment).or_default().push(line.number);
                }
            }
            let found = found
                .into_iter()
                .map(|(one, lines)| json!({ "environment": one.map(code), "lines": lines }));
            shown["environments"] = found.collect();
        }
        shown
    }

    // -------------------------------------------------------- the questions

    /// Each question once, with every place that it is asked about. The lines
    /// come first: what they become decides about the rest.
    fn questions(&self) -> Vec<Question> {
        let mut questions: Vec<Question> = Vec::new();
        let mut put = |ask, proposed: Vec<Reading>, choices: Vec<Choice>, item: Item| {
            let mut known = questions.iter_mut();
            let known = known.find(|known| known.ask == ask && known.proposed == proposed);
            match known {
                Some(known) => {
                    known.choices.retain(|choice| choices.contains(choice));
                    known.items.push(item);
                }
                None => questions.push(Question {
                    ask,
                    proposed,
                    choices,
                    items: vec![item],
                }),
            }
        };
        let report = self.import.report();
        let drafts = self.import.drafts();
        let draft = |id: usize| drafts.iter().find(|draft| draft.id == id);
        for (ask, proposed, item) in self.places(&report.lines, &drafts) {
            let choices = match (ask, item.units.first()) {
                (Ask::Value(doubt), Some(unit)) => choices(doubt, unit),
                _ => Vec::new(),
            };
            put(ask, proposed, choices, item);
        }
        let mut homes: BTreeMap<usize, usize> = BTreeMap::new();
        for line in &report.lines {
            if let Role::Field { draft, .. } | Role::Note { draft } = line.role {
                homes.insert(line.number, draft);
            }
        }
        // The import lists them in another order.
        let rank = |issue: &Issue| match issue {
            Issue::Lines { .. } => 0,
            Issue::Environments { .. } => 1,
            Issue::RepeatedName { .. } => 2,
            Issue::NoTitle { .. } => 3,
            Issue::RepeatedTitle { .. } => 4,
        };
        let mut issues = report.issues;
        issues.sort_by_key(rank);
        for issue in issues {
            match issue {
                Issue::Lines { .. } => (),
                Issue::Environments { .. } => put(
                    Ask::Environments,
                    Vec::new(),
                    vec![Choice::Split, Choice::Together],
                    Item::default(),
                ),
                Issue::RepeatedName { draft: id, lines } => {
                    let first = lines.first();
                    let fields = draft(id).into_iter().flat_map(|draft| &draft.fields);
                    let mut fields = fields.filter(|field| field.lines.first() == first);
                    let repeated = |name: &Name| {
                        let own = draft(id).into_iter().flat_map(|draft| &draft.fields);
                        let own = own.filter(|field| field.name == *name);
                        let own = own.filter_map(|field| field.lines.first());
                        own.eq(lines.iter())
                    };
                    let name = fields.find(|field| repeated(&field.name));
                    let item = Item {
                        draft: id,
                        name: name.map(|field| field.name.clone()),
                        lines,
                        ..Item::default()
                    };
                    let choices = vec![Choice::Number, Choice::First, Choice::Last];
                    put(Ask::Repeated, Vec::new(), choices, item);
                }
                Issue::NoTitle { draft: id } => {
                    let lines = draft(id).map(lines_of).unwrap_or_default();
                    let above = lines
                        .first()
                        .is_some_and(|first| above(&homes, *first, id).is_some());
                    let mut choices = vec![Choice::Named, Choice::Keep];
                    choices.extend(above.then_some(Choice::Above));
                    let item = Item {
                        draft: id,
                        lines,
                        ..Item::default()
                    };
                    put(Ask::Untitled { above }, Vec::new(), choices, item);
                }
                Issue::RepeatedTitle { drafts: same } => {
                    let lines = same.iter().filter_map(|id| draft(*id)).flat_map(lines_of);
                    let item = Item {
                        draft: same.first().copied().unwrap_or(0),
                        lines: lines.collect(),
                        drafts: same,
                        ..Item::default()
                    };
                    let choices = vec![Choice::Keep, Choice::Join];
                    put(Ask::Same, Vec::new(), choices, item);
                }
            }
        }
        questions
    }

    /// The open lines, divided into places, each with a reading to offer.
    fn places(
        &self,
        lines: &[pepper_vault_import::LineInfo],
        drafts: &[DraftInfo],
    ) -> Vec<(Ask, Vec<Reading>, Item)> {
        let mut runs: Vec<(usize, Vec<(usize, Doubt)>)> = Vec::new();
        let mut first: BTreeMap<usize, usize> = BTreeMap::new();
        let mut count: BTreeMap<usize, usize> = BTreeMap::new();
        for line in lines {
            let (Role::Open { draft, .. } | Role::Field { draft, .. } | Role::Note { draft }) =
                line.role
            else {
                continue;
            };
            first.entry(draft).or_insert(line.number);
            *count.entry(draft).or_default() += 1;
            let Role::Open { doubt, .. } = line.role else {
                continue;
            };
            match runs.last_mut() {
                Some((own, run))
                    if *own == draft
                        && run.last().is_some_and(|(last, _)| last + 1 == line.number) =>
                {
                    run.push((line.number, doubt));
                }
                _ => runs.push((draft, vec![(line.number, doubt)])),
            }
        }
        let mut places = Vec::new();
        for (draft, run) in runs {
            let info = drafts.iter().find(|info| info.id == draft);
            let has = |name: &Name| {
                info.is_some_and(|info| info.fields.iter().any(|field| field.name == *name))
            };
            let home = Home {
                bare: info.is_none(),
                titled: info.is_some_and(|info| info.titled) || has(&Name::Title),
                login: has(&Name::UserName),
                password: has(&Name::Password),
                first: first.get(&draft).copied().unwrap_or(0),
                single: count.get(&draft) == Some(&1),
            };
            let units = self.units(&run);
            let alone = self.apart(&home, &units);
            let mut block: Vec<Unit> = Vec::new();
            let end = |block: &mut Vec<Unit>, places: &mut Vec<_>| {
                if !block.is_empty() {
                    let units = std::mem::take(block);
                    places.push(self.block(&home, draft, units));
                }
            };
            for (unit, alone) in units.into_iter().zip(alone) {
                if !alone {
                    block.push(unit);
                    continue;
                }
                end(&mut block, &mut places);
                let value = matches!(
                    unit.doubt,
                    Doubt::Comment
                        | Doubt::Quotes
                        | Doubt::Escapes
                        | Doubt::Unclosed
                        | Doubt::Swallowed
                );
                let (ask, proposed) = match value && unit.name.is_some() {
                    true => (Ask::Value(unit.doubt), Vec::new()),
                    false => (Ask::Lines, vec![self.offer(&home, &unit)]),
                };
                let item = Item {
                    draft,
                    lines: unit.lines.clone(),
                    units: vec![unit],
                    ..Item::default()
                };
                places.push((ask, proposed, item));
            }
            end(&mut block, &mut places);
        }
        places
    }

    /// Lines that follow each other without a name are one place: only
    /// together do they say what each of them is. This tells which are not.
    fn apart(&self, home: &Home, units: &[Unit]) -> Vec<bool> {
        let foreign = |unit: &&Unit| unit.label == Label::Unknown;
        let many = units.iter().filter(foreign).count() > 1;
        let strong = |unit: &Unit| unit.cuts.iter().flatten().any(|cut| cut.strong);
        let any = |unit: &Unit| unit.cuts.iter().any(Option::is_some);
        // Every line is an entry of its own.
        let table = units.len() > 1 && units.iter().all(strong)
            || units.len() > BLOCK / 2 && units.iter().all(any);
        let of = |unit: &Unit| {
            let foreign = unit.label == Label::Unknown && (many || !home.bare || units.len() == 1);
            let below = unit.doubt == Doubt::NoValue && unit.lines.len() > 1;
            self.kind == Kinds::Dotenv || table || foreign || below || unit.label == Label::Usual
        };
        units.iter().map(of).collect()
    }

    fn text(&self, line: usize) -> &str {
        self.import.text(line).unwrap_or("")
    }

    fn units(&self, run: &[(usize, Doubt)]) -> Vec<Unit> {
        let mut units = Vec::new();
        let mut rest = run;
        while let Some((line, doubt)) = rest.first().copied() {
            let same = rest.iter().take_while(|(_, other)| *other == doubt);
            let same: Vec<&str> = same.map(|(line, _)| self.text(*line)).collect();
            let text = self.text(line);
            let next = rest.get(1).map(|(_, doubt)| *doubt);
            let mut readable = false;
            let taken = match doubt {
                // The value stands in the next line.
                Doubt::NoValue if matches!(next, Some(Doubt::Unclear | Doubt::UnknownName)) => 2,
                _ => match shape::block(&same) {
                    Some(lines) => lines,
                    None => {
                        let (lines, whole) = shape::quoted(&same);
                        readable = whole;
                        lines
                    }
                },
            };
            let (own, more) = rest.split_at(taken.min(rest.len()));
            rest = more;
            let lines: Vec<usize> = own.iter().map(|(line, _)| *line).collect();
            // A heading can end with a colon, and `a / b / c: d` has no name.
            let pair = shape::pair(text).filter(|(label, value)| {
                let empty = value.trim().is_empty() && doubt != Doubt::NoValue && taken == 1;
                !empty && !shape::divided(label)
            });
            let (label, name) = pair.map_or((Label::None, None), |(label, _)| self.name(label));
            let single = lines.len() == 1;
            let named = |line: &usize| {
                let pair = shape::pair(self.text(*line));
                pair.is_some_and(|(label, _)| self.name(label).1.is_some())
            };
            units.push(Unit {
                cuts: match single {
                    true => [2, 3].map(|parts| shape::cut(text, label, parts)),
                    false => [None, None],
                },
                each: lines.iter().all(named),
                lines,
                doubt,
                label,
                name,
                readable,
            });
        }
        units
    }

    /// Whether a name is one that people use, and the field for it. The import
    /// knows the names, so ask it with a value that nobody can misread.
    fn name(&self, label: &str) -> (Label, Option<Name>) {
        if self.kind == Kinds::Dotenv {
            return (Label::Usual, Name::new(label));
        }
        let probe = Zeroizing::new(format!("{label}: x"));
        let probe = Import::new(probe.as_bytes(), Format::Txt, Encoding::Utf8);
        let role = probe
            .ok()
            .and_then(|probe| Some(probe.report().lines.first()?.role));
        match role {
            Some(Role::Field { kind, .. }) => {
                let name = match kind {
                    Kind::Title => Some(Name::Title),
                    Kind::UserName => Some(Name::UserName),
                    Kind::Password => Some(Name::Password),
                    Kind::Url => Some(Name::Url),
                    Kind::Custom | Kind::Two => Name::new(label),
                };
                (Label::Usual, name)
            }
            Some(Role::Note { .. }) => (Label::Usual, None),
            _ => (Label::Unknown, Name::new(label)),
        }
    }

    /// What a line on its own probably is.
    fn offer(&self, home: &Home, unit: &Unit) -> Reading {
        use Part::{Login, Note, Own, Password, Title};
        let [two, three] = &unit.cuts;
        let text = |cut: &Cut, at: usize| {
            let line = self.text(unit.lines.first().copied().unwrap_or(0));
            let part = cut.parts.get(at).cloned().unwrap_or_default();
            let part = line.chars().skip(part.start).take(part.len());
            Zeroizing::new(part.collect::<String>())
        };
        // The address of mail is the login, wherever it stands.
        let pair = |cut: &Cut, first: usize| match !shape::mail(&text(cut, first))
            && shape::mail(&text(cut, first + 1))
        {
            true => [Password, Login],
            false => [Login, Password],
        };
        match (unit.label, &unit.name) {
            (Label::Usual, Some(Name::UserName)) => match two {
                Some(cut) => Reading::Cut(pair(cut, 0).into()),
                None => Reading::Whole(Own),
            },
            (Label::Usual, Some(Name::Title)) => match (three, two) {
                (Some(cut), _) if cut.strong => {
                    Reading::Cut([&[Title][..], &pair(cut, 1)].concat())
                }
                (_, Some(_)) => Reading::Cut(vec![Title, Password]),
                _ => Reading::Whole(Own),
            },
            // This field is not hidden, and the line holds more than it should.
            (Label::Usual, Some(Name::Url) | None) => Reading::Whole(Note),
            (Label::Usual, Some(_)) => Reading::Whole(Own),
            (Label::Unknown, _) if !home.bare => Reading::Whole(Own),
            _ => match (three, two) {
                (Some(cut), _) if cut.strong && !home.titled => {
                    Reading::Cut([&[Title][..], &pair(cut, 1)].concat())
                }
                (_, Some(cut)) if unit.label == Label::Unknown => {
                    let first = match shape::mail(&text(cut, 0)) {
                        true => Login,
                        false => Title,
                    };
                    Reading::Cut(vec![first, Password])
                }
                (_, Some(cut)) if cut.strong => Reading::Cut(pair(cut, 0).into()),
                _ => Reading::Whole(Note),
            },
        }
    }

    /// Lines without names, by the order in which people write them.
    fn block(&self, home: &Home, draft: usize, units: Vec<Unit>) -> (Ask, Vec<Reading>, Item) {
        let lines: Vec<usize> = units.iter().flat_map(|unit| unit.lines.clone()).collect();
        let mut item = Item {
            draft,
            lines,
            units,
            ..Item::default()
        };
        if item.units.len() > BLOCK {
            item.units = vec![Unit {
                lines: item.lines.clone(),
                doubt: Doubt::Unclear,
                label: Label::None,
                name: None,
                cuts: [None, None],
                readable: false,
                each: false,
            }];
            return (Ask::Lines, vec![Reading::Whole(Part::Note)], item);
        }
        let units = &item.units;
        let text = |unit: &Unit| self.text(unit.lines.first().copied().unwrap_or(0));
        let long =
            |unit: &Unit| unit.lines.len() > 1 || text(unit).split_whitespace().count() > BLOCK / 2;
        let mut proposed: Vec<Reading> = Vec::new();
        let mut rest = &units[..];
        if let [unit] = rest
            && home.single
        {
            let offer = self.offer(home, unit);
            return (Ask::Lines, vec![offer], item);
        }
        let heading = rest.first().is_some_and(|unit| {
            !home.titled && unit.lines.first() == Some(&home.first) && !shape::mail(text(unit))
        });
        if heading {
            proposed.push(Reading::Whole(Part::Title));
            rest = &rest[1..];
        }
        let free: Vec<Part> = match (home.login, home.password) {
            (false, false) => match rest {
                [unit] if unit.cuts.iter().flatten().any(|cut| cut.strong) => {
                    proposed.push(self.offer(
                        &Home {
                            titled: true,
                            ..*home
                        },
                        unit,
                    ));
                    rest = &[];
                    Vec::new()
                }
                [_] => vec![Part::Password],
                [one, two, ..] if !shape::mail(text(one)) && shape::mail(text(two)) => {
                    vec![Part::Password, Part::Login]
                }
                _ => vec![Part::Login, Part::Password],
            },
            (true, false) => vec![Part::Password],
            (false, true) => vec![Part::Login],
            (true, true) => Vec::new(),
        };
        let mut free = free.into_iter();
        for unit in rest {
            let part = match home.bare || !long(unit) {
                true => free.next(),
                false => None,
            };
            proposed.push(Reading::Whole(part.unwrap_or(Part::Note)));
        }
        (Ask::Lines, proposed, item)
    }

    // ---------------------------------------------------------- the answers

    fn reply(&mut self, bytes: &Secret, reply: &Reply, answer: &mut Answer) -> Result<()> {
        let mut questions = self.questions();
        if questions.is_empty() {
            return Err(refused("no question"));
        }
        let question = questions.swap_remove(0);
        let chosen: BTreeSet<usize> = reply.items.iter().copied().collect();
        let known = chosen.iter().all(|at| *at < question.items.len());
        if chosen.is_empty() || !known || chosen.len() != reply.items.len() {
            return Err(refused("which places?"));
        }
        let items = question.items.into_iter().enumerate();
        let items = items.filter(|(at, _)| chosen.contains(at));
        let items: Vec<Item> = items.map(|(_, item)| item).collect();
        if question.ask == Ask::Lines {
            return self.settle_lines(bytes, &items, &reply.readings, answer);
        }
        let choice = reply.choice.ok_or(refused("no choice"))?;
        if !question.choices.contains(&choice) {
            return Err(refused("no such choice"));
        }
        match question.ask {
            Ask::Lines => Ok(()),
            Ask::Value(_) => {
                let units = items.iter().flat_map(|item| {
                    let units = item.units.iter();
                    units.map(|unit| (item.draft, unit))
                });
                for (draft, unit) in units {
                    self.settle_value(draft, unit, choice, answer)?;
                }
                Ok(())
            }
            Ask::Environments => {
                let decision = match choice {
                    Choice::Split => Decision::Split,
                    _ => Decision::Together,
                };
                self.decide(answer, decision)
            }
            Ask::Repeated => {
                let mut items = items.iter();
                items.try_for_each(|item| self.settle_name(item, choice, answer))
            }
            Ask::Untitled { .. } => self.settle_untitled(&items, choice, &reply.titles, answer),
            Ask::Same => {
                let mut items = items.iter();
                items.try_for_each(|item| self.settle_same(item, choice, answer))
            }
        }
    }

    fn settle_lines(
        &mut self,
        bytes: &Secret,
        items: &[Item],
        readings: &[Reading],
        answer: &mut Answer,
    ) -> Result<()> {
        let titles = self.titles(bytes);
        let mut taken: BTreeSet<(usize, Name)> = BTreeSet::new();
        for draft in self.import.drafts() {
            let names = draft.fields.into_iter().map(|field| field.name);
            taken.extend(names.map(|name| (draft.id, name)));
        }
        // Titles for the drafts that this answer makes, by one of their lines.
        let mut named: Vec<(usize, String)> = Vec::new();
        for item in items {
            if readings.len() != item.units.len() {
                return Err(refused("another number of lines"));
            }
            for (unit, reading) in item.units.iter().zip(readings) {
                let line = unit.lines.first().copied().unwrap_or(0);
                let parts = match reading {
                    Reading::Whole(part) => {
                        let field = part.name().map(|name| (item.draft, name));
                        taken.extend(field);
                        self.settle_whole(item.draft, unit, *part, answer)?;
                        continue;
                    }
                    Reading::Cut(parts) => parts,
                };
                let cut = parts.len().checked_sub(2).and_then(|at| unit.cuts.get(at));
                let cut = cut.and_then(Option::as_ref);
                let cut = cut.ok_or(refused("the line has no such parts"))?;
                let mut title = None;
                let mut fields: Vec<(Name, Range<usize>)> = Vec::new();
                for (part, range) in parts.iter().zip(&cut.parts) {
                    match part.name() {
                        Some(Name::Title) if title.is_none() => {
                            let text = self.text(line).chars();
                            let text = text.skip(range.start).take(range.len());
                            title = Some(text.collect::<String>());
                        }
                        Some(name) if name != Name::Title => fields.push((name, range.clone())),
                        None if *part == Part::Skip => (),
                        _ => return Err(refused("a part cannot be that")),
                    }
                }
                let whole = !parts.contains(&Part::Skip);
                // An entry of its own: it has a title, or the draft has such a
                // field already.
                let known = |(name, _): &(Name, _)| taken.contains(&(item.draft, name.clone()));
                let own = title.is_some() || fields.iter().any(known);
                let draft = (!own).then_some(item.draft);
                if title.is_some() && whole {
                    answer.clean.push(line);
                }
                let title = title.or_else(|| {
                    let title = titles.get(&item.draft).filter(|_| own)?;
                    Some(String::from_utf8_lossy(title.expose()).into_owned())
                });
                named.extend(title.map(|title| (line, title)));
                if !own {
                    let names = fields.iter().map(|(name, _)| (item.draft, name.clone()));
                    taken.extend(names);
                }
                let decision = match <[_; 2]>::try_from(fields) {
                    Ok(fields) => Decision::Two {
                        line,
                        draft,
                        fields,
                    },
                    Err(mut fields) => match (fields.pop(), fields.pop()) {
                        (Some((name, range)), None) => Decision::Field {
                            lines: vec![line],
                            draft,
                            name,
                            take: Take::Part(range),
                        },
                        _ => return Err(refused("one or two fields from a line")),
                    },
                };
                self.decide(answer, decision)?;
            }
        }
        let lines = self.import.report().lines;
        for (line, title) in named {
            let role = lines.get(line - 1).map(|line| line.role);
            let Some(Role::Field { draft, .. }) = role else {
                return Err(refused("no entry for a title"));
            };
            let title = title.replace(char::is_control, " ");
            let title = Title::new(&title).ok_or(refused("an empty title"))?;
            self.decide(answer, Decision::Title { draft, title })?;
        }
        Ok(())
    }

    /// Nothing of the text is lost here, whatever it looks like.
    fn settle_whole(
        &mut self,
        draft: usize,
        unit: &Unit,
        part: Part,
        answer: &mut Answer,
    ) -> Result<()> {
        let lines = unit.lines.clone();
        let line = lines.first().copied().unwrap_or(0);
        let draft = Some(draft);
        let (name, take) = match part {
            Part::Note => return self.decide(answer, Decision::Note { lines, draft }),
            Part::Skip => return self.decide(answer, Decision::Skip { lines }),
            Part::Own => (unit.name.clone(), Take::Value),
            // The name is only a name.
            _ if unit.label == Label::Usual => (part.name(), Take::Value),
            Part::Title if lines.len() == 1 => {
                answer.clean.push(line);
                let heading = shape::heading(self.text(line));
                (part.name(), heading.map_or(Take::Lines, Take::Part))
            }
            _ => (part.name(), Take::Lines),
        };
        let name = name.ok_or(refused("no name for a field"))?;
        let decision = Decision::Field {
            lines,
            draft,
            name,
            take,
        };
        self.decide(answer, decision)
    }

    fn settle_value(
        &mut self,
        draft: usize,
        unit: &Unit,
        choice: Choice,
        answer: &mut Answer,
    ) -> Result<()> {
        let take = match choice {
            Choice::Note => return self.settle_whole(draft, unit, Part::Note, answer),
            Choice::Skip => return self.settle_whole(draft, unit, Part::Skip, answer),
            Choice::Each => {
                for line in &unit.lines {
                    let pair = shape::pair(self.text(*line));
                    let name = pair.and_then(|(label, _)| self.name(label).1);
                    let decision = Decision::Field {
                        lines: vec![*line],
                        draft: Some(draft),
                        name: name.ok_or(refused("no name for a field"))?,
                        take: Take::Value,
                    };
                    self.decide(answer, decision)?;
                }
                return Ok(());
            }
            Choice::Kept => Take::Dotenv { escapes: false },
            Choice::Read | Choice::Replaced => Take::Dotenv { escapes: true },
            _ => Take::Value,
        };
        let decision = Decision::Field {
            lines: unit.lines.clone(),
            draft: Some(draft),
            name: unit.name.clone().ok_or(refused("no name for a field"))?,
            take,
        };
        self.decide(answer, decision)
    }

    fn settle_name(&mut self, item: &Item, choice: Choice, answer: &mut Answer) -> Result<()> {
        let ends = match choice {
            Choice::First => item.lines.first(),
            Choice::Last => item.lines.last(),
            _ => None,
        };
        if let Some(line) = ends {
            return self.decide(answer, Decision::Choose { line: *line });
        }
        let name = item.name.as_ref().ok_or(refused("which name?"))?;
        let drafts = self.import.drafts();
        let own = drafts.iter().filter(|draft| draft.id == item.draft);
        let own: Vec<_> = own.flat_map(|draft| &draft.fields).collect();
        let mut names: BTreeSet<String> = own.iter().map(|one| one.name.as_str().into()).collect();
        // A line with two fields cannot be renamed, so it keeps the name. If
        // there is one line only, the title was entered.
        let two = |line: &&usize| {
            let on = own.iter().filter(|field| field.lines.contains(line));
            on.count() > 1
        };
        let kept = item.lines.iter().find(two).or(item.lines.first());
        let kept = kept.filter(|_| item.lines.len() > 1);
        for line in item.lines.iter().filter(|line| Some(*line) != kept) {
            let numbers = (2..).map(|number| format!("{} {number}", name.as_str()));
            let free = numbers.into_iter().find(|name| !names.contains(name));
            let free = free.unwrap_or_default();
            let name = Name::new(&free).ok_or(refused("no name for a field"))?;
            names.insert(free);
            self.decide(answer, Decision::Rename { line: *line, name })?;
        }
        Ok(())
    }

    fn settle_untitled(
        &mut self,
        items: &[Item],
        choice: Choice,
        titles: &[String],
        answer: &mut Answer,
    ) -> Result<()> {
        let mut homes: BTreeMap<usize, usize> = BTreeMap::new();
        for line in self.import.report().lines {
            if let Role::Field { draft, .. } | Role::Note { draft } = line.role {
                homes.insert(line.number, draft);
            }
        }
        for (at, item) in items.iter().enumerate() {
            let draft = item.draft;
            let title = titles.get(at).filter(|_| choice == Choice::Named);
            let title = title.filter(|title| !title.trim().is_empty());
            let decision = match (choice, title) {
                (Choice::Above, _) => {
                    let first = item.lines.first().copied().unwrap_or(0);
                    let above = above(&homes, first, draft).ok_or(refused("no entry above"))?;
                    // The next one can stand below this one.
                    homes.extend(item.lines.iter().map(|line| (*line, above)));
                    Decision::Move {
                        lines: item.lines.clone(),
                        draft: Some(above),
                    }
                }
                (_, Some(title)) => Decision::Title {
                    draft,
                    title: Title::new(title).ok_or(refused("no title"))?,
                },
                _ => Decision::Confirm { draft },
            };
            self.decide(answer, decision)?;
        }
        Ok(())
    }

    fn settle_same(&mut self, item: &Item, choice: Choice, answer: &mut Answer) -> Result<()> {
        if choice != Choice::Join {
            let mut drafts = item.drafts.iter();
            return drafts
                .try_for_each(|draft| self.decide(answer, Decision::Confirm { draft: *draft }));
        }
        let into = item.drafts.first().copied();
        for draft in self.import.drafts() {
            if Some(draft.id) == into || !item.drafts.contains(&draft.id) {
                continue;
            }
            // The title is the same: one is enough.
            let fields = draft.fields.iter();
            let titles = fields.filter(|field| field.name == Name::Title);
            let titles: Vec<usize> = titles.flat_map(|field| field.lines.clone()).collect();
            let mut lines = lines_of(&draft);
            lines.retain(|line| !titles.contains(line));
            if !titles.is_empty() {
                self.decide(answer, Decision::Skip { lines: titles })?;
            }
            if !lines.is_empty() {
                self.decide(answer, Decision::Move { lines, draft: into })?;
            }
        }
        Ok(())
    }

    fn correct(&mut self, wanted: &Correction, answer: &mut Answer) -> Result<()> {
        let id = wanted.draft;
        let find = |table: &Self| {
            let mut drafts = table.import.drafts().into_iter();
            drafts.find(|draft| draft.id == id).ok_or(Code::NotFound)
        };
        let before = find(self)?;
        for (line, part) in &wanted.parts {
            let mut fields = before.fields.iter();
            let field = fields.find(|field| field.lines.first() == Some(line));
            let lines = field.ok_or(Code::NotFound)?.lines.clone();
            let draft = Some(id);
            let decision = match (part, part.name()) {
                (_, Some(name)) => Decision::Rename { line: *line, name },
                (Part::Note, _) => Decision::Note { lines, draft },
                (Part::Skip, _) => Decision::Skip { lines },
                _ => return Err(refused("a field cannot be that")),
            };
            self.decide(answer, decision)?;
        }
        if let Some(title) = &wanted.title {
            let title = Title::new(title).ok_or(refused("an empty title"))?;
            // It takes the place of the one in the file.
            let fields = find(self).map(|draft| draft.fields).unwrap_or_default();
            let old = fields.iter().filter(|field| field.name == Name::Title);
            let old: Vec<usize> = old.flat_map(|field| field.lines.clone()).collect();
            if !old.is_empty() {
                self.decide(answer, Decision::Skip { lines: old })?;
            }
            self.decide(answer, Decision::Title { draft: id, title })?;
        }
        if let Some(wanted) = &wanted.environment {
            let mut known = ENVIRONMENTS.iter();
            let known = known.find(|(code, _)| code == wanted);
            if known.is_none() && !wanted.is_empty() {
                return Err(refused("no such environment"));
            }
            let decision = Decision::Environment {
                lines: lines_of(&before),
                environment: known.map(|(_, environment)| *environment),
            };
            self.decide(answer, decision)?;
        }
        Ok(())
    }
}

/// What is known about the draft that open lines stand in.
struct Home {
    /// It has no field and no note yet.
    bare: bool,
    titled: bool,
    login: bool,
    password: bool,
    /// Its first line.
    first: usize,
    /// It has no other line.
    single: bool,
}

/// The entry that ends before this line.
fn above(homes: &BTreeMap<usize, usize>, line: usize, own: usize) -> Option<usize> {
    let mut before = homes.range(..line).rev();
    before
        .find(|(_, draft)| **draft != own)
        .map(|(_, draft)| *draft)
}

fn pairs(parts: &[Range<usize>]) -> Vec<[usize; 2]> {
    parts.iter().map(|part| [part.start, part.end]).collect()
}

/// What can be answered about a value, the offer first.
fn choices(doubt: Doubt, unit: &Unit) -> Vec<Choice> {
    use Choice::{Each, Kept, Note, Read, Replaced, Skip, Written};
    let mut choices = match (doubt, unit.readable) {
        (Doubt::Comment, true) => vec![Written, Read],
        (Doubt::Escapes, true) => vec![Kept, Replaced, Written],
        (Doubt::Quotes | Doubt::Swallowed, true) => vec![Read, Written],
        _ => vec![Written],
    };
    choices.extend((doubt == Doubt::Swallowed && unit.each).then_some(Each));
    choices.extend([Note, Skip]);
    choices
}

/// What the lines at this place can be, for every item alike.
fn options(items: &[Item], at: usize) -> Vec<&'static str> {
    let units: Vec<&Unit> = items.iter().filter_map(|item| item.units.get(at)).collect();
    let all = |test: fn(&Unit) -> bool| units.iter().all(|unit| test(unit));
    let single = all(|unit| unit.lines.len() == 1 || unit.label == Label::Usual);
    [
        ("title", single),
        ("login", single),
        ("password", true),
        ("url", single),
        ("own", all(|unit| unit.name.is_some())),
        ("two", all(|unit| unit.cuts[0].is_some())),
        ("three", all(|unit| unit.cuts[1].is_some())),
        ("note", true),
        ("skip", true),
    ]
    .into_iter()
    .filter_map(|(option, fits)| fits.then_some(option))
    .collect()
}
