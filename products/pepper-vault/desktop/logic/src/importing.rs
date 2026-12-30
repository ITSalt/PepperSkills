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
    fn of(name: &Name) -> Self {
        match name {
            Name::Title => Self::Title,
            Name::UserName => Self::Login,
            Name::Password => Self::Password,
            Name::Url => Self::Url,
            Name::Custom(_) => Self::Own,
        }
    }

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

/// An answer that is not given yet, to see what it would do.
#[derive(Deserialize)]
pub struct Trying {
    #[serde(flatten)]
    reply: Reply,
    /// The places that the owner has asked to show.
    #[serde(default)]
    shown: Vec<usize>,
}

/// A correction in the table.
#[derive(Deserialize)]
pub struct Correction {
    step: usize,
    draft: usize,
    title: Option<String>,
    /// The empty text says that there is none.
    environment: Option<String>,
    /// A line of a field, the name that it has now, and what it is.
    #[serde(default)]
    parts: Vec<(usize, String, Part)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ask {
    Lines,
    /// Lines with two names in them, such as `login: a password: b`.
    Labels,
    Value(Doubt),
    Environments,
    Repeated,
    Untitled {
        above: bool,
    },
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
    /// The parts of a line that is an entry of its own.
    entry: Option<Vec<Part>>,
    /// The line names its parts, and these are the names.
    names: Vec<Option<Name>>,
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
#[derive(Clone, Default)]
struct Answer {
    decisions: Vec<Decision>,
    /// Whether a line that is cut loses nothing, since its first part is the
    /// title. The last word counts.
    clean: Vec<(usize, bool)>,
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
    /// The groups of the attempts to save it.
    tried: Vec<Uuid>,
}

/// These fields are not hidden in an entry.
fn public(name: &Name) -> bool {
    matches!(name, Name::Title | Name::UserName | Name::Url)
}

/// The protected field for what must not stand in such a one.
fn hidden(name: &Name) -> Result<Name> {
    let name = Name::new(&format!("{} (hidden)", name.as_str()));
    name.ok_or(refused("no name for a field"))
}

/// Whether the import itself would take a value for this field without asking.
/// It asks if there is more than one thing in a field that is not hidden.
fn fits(name: &Name, value: &str) -> bool {
    let (label, wanted) = match name {
        Name::Title => ("title", Kind::Title),
        Name::UserName => ("login", Kind::UserName),
        Name::Url => ("url", Kind::Url),
        _ => return true,
    };
    if *name == Name::UserName && shape::phone(value) {
        return true;
    }
    let probe = Zeroizing::new(format!("{label}: {value}"));
    let probe = Import::new(probe.as_bytes(), Format::Txt, Encoding::Utf8);
    probe.is_ok_and(|probe| match &probe.report().lines[..] {
        [line] => matches!(line.role, Role::Field { kind, .. } if kind == wanted),
        _ => false,
    })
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
            tried: Vec::new(),
        })
    }

    /// Read the bytes as the owner says. Every answer from before is dropped,
    /// unless they cannot be read so.
    pub fn read(&mut self, kind: Kinds, letters: Letters) -> Result<()> {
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

    /// What an answer would make of each of its places. Nothing is decided.
    pub fn preview(&self, trying: &Trying) -> Result<Value> {
        let table = self.table.as_ref().ok_or(Code::Internal)?;
        table.preview(&self.bytes, trying)
    }

    /// This group is about to be saved.
    pub fn attempt(&mut self, group: Uuid) {
        self.tried.push(group);
    }

    /// Whether one of them is in this database.
    pub fn saved_in(&self, groups: &[GroupInfo]) -> bool {
        groups.iter().any(|group| self.tried.contains(&group.id))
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

/// Characters of a line.
fn part(line: &str, range: &Range<usize>) -> Zeroizing<String> {
    Zeroizing::new(line.chars().skip(range.start).take(range.len()).collect())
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

    /// Every decision goes through here. An address with a login in it never
    /// gets into a field that is not hidden, whoever says so.
    fn decide(&mut self, answer: &mut Answer, mut decision: Decision) -> Result<()> {
        if let Decision::Two { line, fields, .. } = &mut decision {
            for (name, range) in fields {
                let text = part(self.import.text(*line).unwrap_or(""), range);
                if public(name) && shape::credentials(&text) {
                    *name = hidden(name)?;
                }
            }
        }
        self.import.decide(&decision).map_err(refused)?;
        let one = match &decision {
            Decision::Field { lines, name, .. } => lines.iter().min().zip(Some(name)),
            Decision::Rename { line, name } => Some((line, name)),
            _ => None,
        };
        let open = one.filter(|(line, name)| {
            let value = self.import.value_of(**line, name);
            public(name) && value.is_some_and(shape::credentials)
        });
        let after = open.map(|(line, name)| Ok::<_, Failure>((*line, hidden(name)?)));
        answer.decisions.push(decision);
        match after.transpose()? {
            Some((line, name)) => self.decide(answer, Decision::Rename { line, name }),
            None => Ok(()),
        }
    }

    /// The name of a field comes from the file, not from the owner. So a value
    /// that holds more than it should goes to a hidden field.
    fn decide_named(&mut self, answer: &mut Answer, decision: Decision) -> Result<()> {
        let named = match &decision {
            Decision::Field { lines, name, .. } if public(name) => {
                lines.iter().min().map(|line| (*line, name.clone()))
            }
            _ => None,
        };
        self.decide(answer, decision)?;
        let Some((line, name)) = named else {
            return Ok(());
        };
        let value = self.import.value_of(line, &name);
        match value.is_none_or(|value| fits(&name, value)) {
            true => Ok(()),
            false => {
                let name = hidden(&name)?;
                self.decide(answer, Decision::Rename { line, name })
            }
        }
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
        let clean: BTreeMap<usize, bool> = clean.copied().collect();
        let clean = clean.into_iter().filter(|(_, clean)| *clean);
        clean.map(|(line, _)| line).collect()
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
            json!({
                "lines": item.lines,
                "title": title(&item.draft),
                "name": item.name.as_ref().map(Name::as_str),
            })
        });
        let (ask, doubt) = match question.ask {
            Ask::Lines => ("lines", None),
            Ask::Labels => ("labels", None),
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
            let units = question.items.iter().filter_map(|item| item.units.get(at));
            let units: Vec<&Unit> = units.collect();
            json!({
                "options": options(&units),
                "proposed": proposed,
                "wide": units.iter().all(|unit| unit.lines.len() > 1),
                // Its parts can keep the names that the line gives them.
                "named": units.iter().all(|unit| !unit.names.is_empty()),
            })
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
        // Two lines with two fields each can repeat both names.
        let mut asked: BTreeSet<(usize, Name)> = BTreeSet::new();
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
                    let name = fields.find(|field| {
                        repeated(&field.name) && asked.insert((id, field.name.clone()))
                    });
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
                url: has(&Name::Url),
                password: has(&Name::Password),
                first: first.get(&draft).copied().unwrap_or(0),
                single: count.get(&draft) == Some(&1),
            };
            let mut units = self.units(&run);
            self.list(&home, &mut units);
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
                    false if !unit.names.is_empty() => (Ask::Labels, vec![named(&unit)]),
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

    /// Find the lines that are entries of their own, such as `Почта: ivan / Qw`
    /// in a list, also if people use the name for a field.
    fn list(&self, home: &Home, units: &mut [Unit]) {
        if self.kind == Kinds::Dotenv {
            return;
        }
        for unit in units.iter_mut() {
            let main = unit.name.as_ref().is_none_or(public) || unit.name == Some(Name::Password);
            if unit.label == Label::Usual && !main && unit.names.is_empty() {
                let text = self.text(unit.lines.first().copied().unwrap_or(0));
                let cut = shape::cut(text, Label::Unknown, 3).filter(|_| unit.lines.len() == 1);
                unit.entry = self.entry(unit, cut.as_ref());
                if unit.entry.is_some() {
                    unit.cuts[1] = cut;
                }
            } else if unit.label != Label::Usual {
                unit.entry = self.entry(unit, unit.cuts[1].as_ref());
            }
        }
        let first = units.first();
        let heading = first.is_some_and(|unit| {
            let open = unit.lines.first() == Some(&home.first);
            open && unit.label == Label::None && unit.entry.is_none()
        });
        let count = units.iter().filter(|unit| unit.entry.is_some()).count();
        if (home.titled || heading) && count < 2 {
            units.iter_mut().for_each(|unit| unit.entry = None);
        }
    }

    /// A title, a login and a password in one line.
    fn entry(&self, unit: &Unit, cut: Option<&Cut>) -> Option<Vec<Part>> {
        let cut = cut?;
        let line = self.text(unit.lines.first().copied().unwrap_or(0));
        let title = part(line, cut.parts.first()?);
        let clear = !shape::credentials(&title) && self.clear(unit, cut, 1);
        let pair = self.pair(unit, cut, 1).filter(|_| clear)?;
        Some([&[Part::Title][..], &pair].concat())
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
            let named = unit.label == Label::Usual || !unit.names.is_empty();
            let entry = unit.entry.is_some();
            self.kind == Kinds::Dotenv || table || foreign || below || named || entry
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
            let mut cuts = match single {
                true => [2, 3].map(|parts| shape::cut(text, label, parts)),
                false => [None, None],
            };
            let mut names = Vec::new();
            if single && matches!(doubt, Doubt::Unclear | Doubt::UnknownName) {
                let (parts, own, left) = self.labels(text);
                if !parts.is_empty() {
                    names = own;
                    // More than the import can take from one line fits no cut.
                    let cut = Cut {
                        parts,
                        strong: true,
                        more: false,
                        left,
                    };
                    let count = names.iter().flatten().count();
                    cuts = match (names.len(), count == names.len()) {
                        (2, true) => [Some(cut), None],
                        (3, true) if names.contains(&Some(Name::Title)) => [None, Some(cut)],
                        _ => [None, None],
                    };
                }
            }
            units.push(Unit {
                entry: None,
                cuts,
                names,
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

    /// The parts of a line with several names in it, such as `login: a, password:
    /// b`, and what they are called. What stands before the first name is the
    /// title. Nothing, if there are not at least two names. If it is not certain
    /// where a value ends, no part has a name, and the line stays whole. The
    /// signs that are in no part come last.
    fn labels(&self, text: &str) -> (Vec<Range<usize>>, Vec<Option<Name>>, Vec<String>) {
        const SIGNS: &str = ",;|/()";
        const OPENING: &str = "([{<«\"'";
        let none = (Vec::new(), Vec::new(), Vec::new());
        if self.kind == Kinds::Dotenv {
            return none;
        }
        // Where a name begins, where its value does, and the field.
        let mut found: Vec<(usize, usize, Option<Name>)> = Vec::new();
        let blank = |at: usize| {
            text[..at]
                .chars()
                .next_back()
                .is_none_or(char::is_whitespace)
        };
        let starts = text.char_indices().filter(|(at, letter)| {
            let apart =
                blank(*at) || text[..*at].ends_with(|c| SIGNS.contains(c) || OPENING.contains(c));
            apart && letter.is_alphanumeric()
        });
        // Enough for any line that a person has written.
        for (at, _) in starts.take(BLOCK * 8) {
            if found.last().is_some_and(|(_, value, _)| at < *value) {
                continue;
            }
            let rest = &text[at..];
            let signed = shape::pair(rest).filter(|(label, _)| {
                label.split_whitespace().count() < 4 && !label.contains(|c| SIGNS.contains(c))
            });
            if let Some((label, value)) = signed
                && let (Label::Usual, name) = self.name(label)
            {
                found.push((at, text.len() - value.len(), name));
                continue;
            }
            // Without a sign only `login` and `password` count, and not in a
            // password, which can have such a word in it.
            let word = rest.split_whitespace().next().unwrap_or("");
            let password = |(_, _, name): &(_, _, Option<Name>)| *name == Some(Name::Password);
            if rest.trim() != word
                && (blank(at) || text[..at].ends_with(|c| OPENING.contains(c)))
                && !found.iter().any(password)
                && let (Label::Usual, Some(name @ (Name::UserName | Name::Password))) =
                    self.name(word)
            {
                found.push((at, at + word.len(), Some(name)));
            }
        }
        // One name can stand in brackets as well: `Shop (password: a)`.
        let mut certain = found.iter().all(|(at, ..)| blank(*at));
        if found.len() < 2 && certain {
            return none;
        }
        let mut parts = Vec::new();
        let mut names = Vec::new();
        let mut left = Vec::new();
        let mut add = |from: usize, to: usize, name: Option<Name>| {
            let own = &text[from..to];
            // Nothing follows the last value: all of it counts.
            let (length, sign) = match to == text.len() {
                true => (own.trim_end().len(), None),
                false => shape::end(own).unwrap_or_else(|| {
                    certain = false;
                    (own.len(), None)
                }),
            };
            let mut value = &own[..length];
            if name == Some(Name::Title) {
                // `Shop: login ...`. The owner sees a title as it is.
                value = value.trim_end_matches([':', '=']).trim_end();
            } else {
                left.extend(sign.map(String::from));
            }
            let from = from + (value.len() - value.trim_start().len());
            let count = |end: usize| text[..end].chars().count();
            parts.push(count(from)..count(from + value.trim_start().len()));
            // An empty value cannot be cut out.
            names.push(name.filter(|_| !value.trim().is_empty()));
        };
        let first = found.first().map_or(0, |(at, ..)| *at);
        if !text[..first].trim().is_empty() {
            add(0, first, Some(Name::Title));
        }
        let ends = found.iter().skip(1).map(|(at, ..)| *at);
        let ends: Vec<usize> = ends.chain([text.len()]).collect();
        for ((_, value, name), end) in found.into_iter().zip(ends) {
            add(value, end, name);
        }
        // Two fields of one line cannot have the same name.
        let unique: BTreeSet<&Name> = names.iter().flatten().collect();
        if !certain || unique.len() < names.iter().flatten().count() {
            names.iter_mut().for_each(|name| *name = None);
        }
        (parts, names, left)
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

    /// The login and the password of a cut from this part on, in their order. An
    /// address takes the place of the login. `None` if nothing tells the
    /// password from what is not hidden: then it is no offer.
    fn pair(&self, unit: &Unit, cut: &Cut, first: usize) -> Option<[Part; 2]> {
        use Part::{Login, Password, Url};
        let line = self.text(unit.lines.first().copied().unwrap_or(0));
        let one = part(line, cut.parts.get(first)?);
        let two = part(line, cut.parts.get(first + 1)?);
        let login = |text: &str| fits(&Name::UserName, text);
        if cut.more {
            return None;
        }
        Some(match () {
            () if shape::address(&one) => [Url, Password],
            () if two.contains("://") && login(&one) => [Login, Url],
            // The address of mail is the login, wherever it stands.
            () if shape::mail(&two) && !shape::mail(&one) => [Password, Login],
            () if login(&one) => [Login, Password],
            () if login(&two) => [Password, Login],
            () => return None,
        })
    }

    /// Whether the parts from this one on are two values for certain: by a sign
    /// with a space, or by an address of mail.
    fn clear(&self, unit: &Unit, cut: &Cut, first: usize) -> bool {
        let line = self.text(unit.lines.first().copied().unwrap_or(0));
        let mut parts = cut.parts.iter().skip(first);
        cut.strong || parts.any(|range| shape::mail(&part(line, range)))
    }

    /// What a line on its own probably is. A title, a login or an address is
    /// offered only for a text that can be one.
    fn offer(&self, home: &Home, unit: &Unit) -> Reading {
        use Part::{Login, Note, Own, Password, Title};
        if let Some(entry) = &unit.entry {
            return Reading::Cut(entry.clone());
        }
        let [two, three] = &unit.cuts;
        let line = self.text(unit.lines.first().copied().unwrap_or(0));
        let text = |cut: &Cut, at: usize| cut.parts.get(at).map(|range| part(line, range));
        let titled = |cut: &Cut| text(cut, 0).is_some_and(|text| !shape::credentials(&text));
        let entry = || self.entry(unit, three.as_ref()).map(Reading::Cut);
        let whole = Reading::Whole;
        // The value stands alone below its name.
        if let (Label::Usual, Some(name), [_, below]) = (unit.label, &unit.name, &unit.lines[..])
            && public(name)
            && fits(name, self.text(*below))
        {
            return whole(Part::of(name));
        }
        match (unit.label, &unit.name) {
            (Label::Usual, Some(Name::UserName)) => {
                let pair = two.as_ref().and_then(|cut| self.pair(unit, cut, 0));
                pair.map_or(whole(Note), |pair| Reading::Cut(pair.into()))
            }
            (Label::Usual, Some(Name::Title)) => {
                let cut = two.as_ref().filter(|cut| cut.strong && titled(cut));
                let more = three.as_ref().is_some_and(|cut| cut.strong);
                let rest = cut.filter(|_| !more).map(|_| vec![Title, Password]);
                entry().unwrap_or(rest.map_or(whole(Note), Reading::Cut))
            }
            // This field is not hidden, and the line holds more than it should.
            (Label::Usual, Some(Name::Url) | None) => whole(Note),
            (Label::Usual, Some(_)) => whole(Own),
            (Label::Unknown, _) if !home.bare => whole(Own),
            _ => {
                if !home.titled
                    && let Some(entry) = entry()
                {
                    return entry;
                }
                let Some(cut) = two else {
                    return whole(Note);
                };
                if unit.label == Label::Unknown {
                    // More than two values: the import takes two from a line.
                    let more = three.as_ref().is_some_and(|cut| cut.strong);
                    return match text(cut, 0) {
                        _ if more => whole(Note),
                        Some(name) if shape::mail(&name) => Reading::Cut(vec![Login, Password]),
                        _ => Reading::Cut(vec![Title, Password]),
                    };
                }
                match self.pair(unit, cut, 0).filter(|_| self.clear(unit, cut, 0)) {
                    Some(pair) => Reading::Cut(pair.into()),
                    // `Xk9;mP2qLr` is one word.
                    None if line.split_whitespace().count() == 1 => whole(Password),
                    None => whole(Note),
                }
            }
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
                entry: None,
                names: Vec::new(),
                readable: false,
                each: false,
            }];
            return (Ask::Lines, vec![Reading::Whole(Part::Note)], item);
        }
        let units = &item.units;
        let text = |unit: &Unit| self.text(unit.lines.first().copied().unwrap_or(0));
        let long =
            |unit: &Unit| unit.lines.len() > 1 || text(unit).split_whitespace().count() > BLOCK / 2;
        if let [unit] = &units[..]
            && home.single
        {
            let offer = self.offer(home, unit);
            return (Ask::Lines, vec![offer], item);
        }
        let mut proposed = vec![Reading::Whole(Part::Note); units.len()];
        let mut rest: Vec<usize> = (0..units.len()).collect();
        let heading = units.first().is_some_and(|unit| {
            let text = text(unit);
            // One word with signs in it can be a password.
            let title = fits(&Name::Title, text) || text.trim().contains(char::is_whitespace);
            let first = !home.titled && unit.lines.first() == Some(&home.first);
            first && title && !shape::mail(text) && !text.contains("://")
        });
        if heading {
            proposed[0] = Reading::Whole(Part::Title);
            rest.remove(0);
        }
        // An address would shift the login and the password.
        let address = |at: &usize| shape::address(text(&units[*at]));
        if !home.url
            && let Some(at) = rest.iter().position(address)
        {
            proposed[rest.remove(at)] = Reading::Whole(Part::Url);
        }
        if let [at] = rest[..]
            && !home.login
            && !home.password
            && self.clear_cut(&units[at])
        {
            let home = Home {
                titled: true,
                ..*home
            };
            proposed[at] = self.offer(&home, &units[at]);
            return (Ask::Lines, proposed, item);
        }
        rest.retain(|at| home.bare || !long(&units[*at]));
        let login = |at: usize| fits(&Name::UserName, text(&units[at]));
        let mail = |at: usize| shape::mail(text(&units[at]));
        let (name, password) = match (home.login, home.password, &rest[..]) {
            (true, true, _) | (_, _, []) => (None, None),
            (true, false, [one, ..]) | (false, false, [one]) => (None, Some(*one)),
            (false, true, [one, ..]) => (Some(*one).filter(|at| login(*at)), None),
            (false, false, [one, two, ..]) => match () {
                () if mail(*two) && !mail(*one) => (Some(*two), Some(*one)),
                () if login(*one) => (Some(*one), Some(*two)),
                () if login(*two) => (Some(*two), Some(*one)),
                () => (None, Some(*two)),
            },
        };
        for (at, part) in [(name, Part::Login), (password, Part::Password)] {
            if let Some(at) = at {
                proposed[at] = Reading::Whole(part);
            }
        }
        (Ask::Lines, proposed, item)
    }

    fn clear_cut(&self, unit: &Unit) -> bool {
        let mut cuts = unit.cuts.iter().flatten();
        cuts.any(|cut| self.clear(unit, cut, 0))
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
        if matches!(question.ask, Ask::Lines | Ask::Labels) {
            return self.settle_lines(bytes, &items, &reply.readings, answer);
        }
        let choice = reply.choice.ok_or(refused("no choice"))?;
        if !question.choices.contains(&choice) {
            return Err(refused("no such choice"));
        }
        match question.ask {
            Ask::Lines | Ask::Labels => Ok(()),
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
                for (at, (one, range)) in parts.iter().zip(&cut.parts).enumerate() {
                    let own = unit.names.get(at).cloned().flatten();
                    let own = own.filter(|name| *one == Part::Own && !public(name));
                    match one.name().or(own) {
                        Some(Name::Title) if title.is_none() => {
                            let text = part(self.text(line), range);
                            if shape::credentials(&text) {
                                return Err(refused("a login in a title"));
                            }
                            title = Some(text.to_string());
                        }
                        Some(name) if name != Name::Title => fields.push((name, range.clone())),
                        None if *one == Part::Skip => (),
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
                    answer.clean.push((line, true));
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
            Part::Own => {
                let decision = Decision::Field {
                    lines,
                    draft,
                    name: unit.name.clone().ok_or(refused("no name for a field"))?,
                    take: Take::Value,
                };
                return self.decide_named(answer, decision);
            }
            // The name is only a name.
            _ if unit.label == Label::Usual => (part.name(), Take::Value),
            Part::Title if lines.len() == 1 => {
                answer.clean.push((line, true));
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
                    self.decide_named(answer, decision)?;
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
        self.decide_named(answer, decision)
    }

    fn settle_name(&mut self, item: &Item, choice: Choice, answer: &mut Answer) -> Result<()> {
        let name = item.name.as_ref().ok_or(refused("which name?"))?;
        let drafts = self.import.drafts();
        let own = drafts.iter().filter(|draft| draft.id == item.draft);
        let own: Vec<_> = own.flat_map(|draft| &draft.fields).collect();
        let ends = match choice {
            Choice::First => item.lines.first(),
            Choice::Last => item.lines.last(),
            _ => None,
        };
        if let Some(line) = ends {
            // The choice for the other field of the same lines has settled it.
            return match own.iter().filter(|field| field.name == *name).count() {
                1 => Ok(()),
                _ => self.decide(answer, Decision::Choose { line: *line }),
            };
        }
        let mut names: BTreeSet<String> = own.iter().map(|one| one.name.as_str().into()).collect();
        let two = |line: &&usize| {
            let on = own.iter().filter(|field| field.lines.contains(line));
            on.count() > 1
        };
        // If there is one line only, the title was entered.
        let kept = item.lines.first().filter(|_| item.lines.len() > 1);
        let halves: Vec<usize> = item.lines.iter().filter(two).copied().collect();
        for line in item.lines.iter().filter(|line| Some(*line) != kept) {
            let numbers = (2..).map(|number| format!("{} {number}", name.as_str()));
            let free = numbers.into_iter().find(|name| !names.contains(name));
            let free = free.unwrap_or_default();
            let new = Name::new(&free).ok_or(refused("no name for a field"))?;
            names.insert(free);
            if halves.contains(line) {
                let other = |own: &Name| Ok(Some(if own == name { &new } else { own }.clone()));
                self.cut_again(item.draft, *line, other, answer)?;
                continue;
            }
            let decision = Decision::Rename {
                line: *line,
                name: new,
            };
            self.decide(answer, decision)?;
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
        let mut halves: BTreeMap<usize, Vec<(&str, Part)>> = BTreeMap::new();
        for (line, name, part) in &wanted.parts {
            let mut fields = before
                .fields
                .iter()
                .filter(|field| field.name.as_str() == name);
            let field = fields.find(|field| field.lines.first() == Some(line));
            let lines = field.ok_or(Code::NotFound)?.lines.clone();
            let on = before.fields.iter().filter(|field| field.lines == lines);
            if on.count() > 1 {
                halves.entry(*line).or_default().push((name, *part));
                continue;
            }
            let draft = Some(id);
            let decision = match (part, part.name()) {
                (_, Some(name)) => Decision::Rename { line: *line, name },
                (Part::Note, _) => Decision::Note { lines, draft },
                (Part::Skip, _) => Decision::Skip { lines },
                _ => return Err(refused("a field cannot be that")),
            };
            self.decide(answer, decision)?;
        }
        for (line, parts) in halves {
            let change = |name: &Name| {
                let part = parts.iter().find(|(own, _)| *own == name.as_str());
                match part.map(|(_, part)| (part.name(), *part)) {
                    None => Ok(Some(name.clone())),
                    Some((Some(new), _)) if new != Name::Title => Ok(Some(new)),
                    Some((None, Part::Skip)) => Ok(None),
                    Some(_) => Err(refused("a half of a line cannot be that")),
                }
            };
            self.cut_again(id, line, change, answer)?;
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

impl Table {
    /// The two fields of one line get other names, or one of them goes.
    fn cut_again(
        &mut self,
        draft: usize,
        line: usize,
        change: impl Fn(&Name) -> Result<Option<Name>>,
        answer: &mut Answer,
    ) -> Result<()> {
        // The last cut of this line says where its parts are.
        let answers = self.answers.iter().chain([&*answer]);
        let cuts = answers.flat_map(|answer| &answer.decisions);
        let mut cuts = cuts.filter_map(|decision| match decision {
            Decision::Two {
                line: own, fields, ..
            } if *own == line => Some(fields.clone()),
            _ => None,
        });
        let found = cuts.next_back();
        drop(cuts);
        let mut left = Vec::new();
        for (name, range) in found.ok_or(Code::NotFound)? {
            match change(&name)? {
                Some(name) => left.push((name, range)),
                None => answer.clean.push((line, false)),
            }
        }
        let draft = Some(draft);
        let decision = match <[_; 2]>::try_from(left) {
            Ok(fields) => Decision::Two {
                line,
                draft,
                fields,
            },
            Err(mut left) => match left.pop() {
                Some((name, range)) => Decision::Field {
                    lines: vec![line],
                    draft,
                    name,
                    take: Take::Part(range),
                },
                None => Decision::Skip { lines: vec![line] },
            },
        };
        self.decide(answer, decision)
    }

    /// What an answer would do, by giving it to a copy. The title, the login and
    /// the address are told, as an entry shows them. Everything else is `null`
    /// unless the owner has asked for it.
    fn preview(&self, bytes: &Secret, trying: &Trying) -> Result<Value> {
        let Trying { reply, shown } = trying;
        if reply.step != self.answers.len() {
            return Err(refused("an answer to an older question"));
        }
        let mut copy = Self {
            kind: self.kind,
            letters: self.letters,
            import: self.fresh(bytes)?,
            offered: self.offered.clone(),
            answers: self.answers.clone(),
        };
        let questions = copy.questions();
        let items = &questions.first().ok_or(refused("no question"))?.items;
        let mut answer = Answer::default();
        copy.reply(bytes, reply, &mut answer)?;
        copy.answers.push(answer);
        let titles = copy.titles(bytes);
        let report = copy.import.report();
        let drafts = copy.import.drafts();
        let drafts: BTreeMap<usize, &DraftInfo> =
            drafts.iter().map(|draft| (draft.id, draft)).collect();
        let mut places = BTreeMap::new();
        for at in &reply.items {
            let item = items.get(*at).ok_or(refused("which places?"))?;
            let open = shown.contains(at);
            let (mut title, mut parts) = (None, Vec::new());
            for line in &item.lines {
                let text = || open.then(|| copy.text(*line));
                let home = match report.lines.get(line - 1).map(|line| line.role) {
                    Some(Role::Field { draft, .. }) => {
                        let info = drafts.get(&draft).into_iter();
                        let fields = info.flat_map(|draft| &draft.fields);
                        for field in fields.filter(|field| field.lines.first() == Some(line)) {
                            // The title is told apart.
                            if field.name == Name::Title {
                                continue;
                            }
                            let value = copy.import.value_of(*line, &field.name);
                            let value = value.filter(|_| open || public(&field.name));
                            parts.push(json!({ "name": field.name.as_str(), "text": value }));
                        }
                        draft
                    }
                    Some(Role::Note { draft }) => {
                        parts.push(json!({ "name": "Notes", "text": text() }));
                        draft
                    }
                    Some(Role::Skipped) => {
                        parts.push(json!({ "name": null, "text": text() }));
                        continue;
                    }
                    _ => continue,
                };
                title = title.or(titles.get(&home));
            }
            let title = title.map(|title| String::from_utf8_lossy(title.expose()));
            let cuts = item.units.iter().zip(&reply.readings);
            let left = cuts.filter_map(|(unit, reading)| match reading {
                Reading::Cut(parts) => unit.cuts.get(parts.len().checked_sub(2)?)?.as_ref(),
                Reading::Whole(_) => None,
            });
            let left: Vec<&String> = left.flat_map(|cut| &cut.left).collect();
            let place = json!({ "title": title, "parts": parts, "left": left });
            places.insert(at.to_string(), place);
        }
        Ok(json!(places))
    }
}

/// What is known about the draft that open lines stand in.
struct Home {
    /// It has no field and no note yet.
    bare: bool,
    titled: bool,
    login: bool,
    url: bool,
    password: bool,
    /// Its first line.
    first: usize,
    /// It has no other line.
    single: bool,
}

/// The names that a line gives its parts. If one of them has no place, the
/// whole line is a note, where nothing of it is seen or lost.
fn named(unit: &Unit) -> Reading {
    if unit.cuts.iter().all(Option::is_none) {
        return Reading::Whole(Part::Note);
    }
    let names = unit.names.iter().flatten();
    Reading::Cut(names.map(Part::of).collect())
}

/// The entry that ends before this line.
fn above(homes: &BTreeMap<usize, usize>, line: usize, own: usize) -> Option<usize> {
    let mut before = homes.range(..line).rev();
    before
        .find(|(_, draft)| **draft != own)
        .map(|(_, draft)| *draft)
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
fn options(units: &[&Unit]) -> Vec<&'static str> {
    let all = |test: fn(&Unit) -> bool| units.iter().all(|unit| test(unit));
    let single = all(|unit| unit.lines.len() == 1 || unit.label == Label::Usual);
    [
        ("title", single),
        ("login", single),
        ("password", true),
        ("url", single),
        // A login or an address with more in it is not hidden there. The owner
        // has to say what it is.
        (
            "own",
            all(|unit| unit.name.as_ref().is_some_and(|name| !public(name))),
        ),
        ("two", all(|unit| unit.cuts[0].is_some())),
        ("three", all(|unit| unit.cuts[1].is_some())),
        ("note", true),
        ("skip", true),
    ]
    .into_iter()
    .filter_map(|(option, fits)| fits.then_some(option))
    .collect()
}
