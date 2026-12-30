//! The KDBX library, and the guard that it is never used without.
//!
//! The library reads a file only after the codec's own reader has checked
//! its limits and its authentication and has read it whole. What the library
//! then holds is compared with that reading, part by part, and a trial save
//! is read back by the own reader. A panic of the library is caught here.
use super::shape::{identity, leaf};
use super::{compare, policy};
pub(super) use ov_kdbx::model::Database;
use ov_kdbx::model::{self, Argon2Type, Cipher, Compression, KdbxVersion, Kdf};
use pepper_vault_kdbx_reader::{
    Document, Element, PROFILE, Place, Stop, base64, read, reference_index,
};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::str::FromStr;
use zeroize::Zeroizing;

/// Seconds from the year 1, where KDBX counts from, to 1970.
pub(super) const EPOCH: i64 = 62_135_596_800;

/// The elements that hold a time, wherever they stand.
const TIMES: &[&str] = &[
    "DatabaseNameChanged",
    "DatabaseDescriptionChanged",
    "DefaultUserNameChanged",
    "MasterKeyChanged",
    "RecycleBinChanged",
    "EntryTemplatesGroupChanged",
    "SettingsChanged",
    "LastModificationTime",
    "CreationTime",
    "LastAccessTime",
    "ExpiryTime",
    "LocationChanged",
    "DeletionTime",
];

/// The seconds in a time element, if it is written as KDBX 4 writes it.
pub(super) fn seconds(text: &str) -> Option<i64> {
    let bytes = base64(text)?;
    Some(i64::from_le_bytes(<[u8; 8]>::try_from(&bytes[..]).ok()?))
}

/// Whether a time lies so early that the library cannot count it from 1970:
/// it subtracts without a check, which stops a build that checks arithmetic
/// and gives a wrong time in one that does not.
pub(super) fn early(element: &Element) -> bool {
    let time = TIMES.contains(&element.name.as_str());
    let before = |raw: i64| raw.checked_sub(EPOCH).is_none();
    (time && seconds(element.text.trim()).is_some_and(before)) || element.children.iter().any(early)
}

pub(super) struct Key {
    key: ov_kdbx::CompositeKey,
}

impl Key {
    pub(super) fn new(passphrase: &str, key_file: Option<&[u8]>) -> Self {
        let key = ov_kdbx::CompositeKey::new().with_password(passphrase);
        let key = match key_file {
            Some(file) => key.with_key_file(file),
            None => key,
        };
        Self { key }
    }
}

/// Read with the library. `open` if it refuses, `panic` if it stops.
pub(super) fn open(file: &[u8], key: &Key) -> Result<Database, &'static str> {
    let read = catch_unwind(AssertUnwindSafe(|| ov_kdbx::read(file, &key.key)));
    read.map_err(|_| "panic")?.map_err(|_| "open")
}

/// One value of the library next to the element that the own reader found.
/// `Some(false)` is a disagreement. `None` means that the document does not
/// say it in the one plain way, so there is nothing to hold the library to:
/// the element is absent, repeated, has children or is not written as the
/// format writes it. A save that changes such a value is found by the trial
/// save.
type Verdict = Option<bool>;

fn text(parent: &Element, name: &str, value: &str) -> Verdict {
    Some(*leaf(parent, name)?.text == *value)
}

fn flag(parent: &Element, name: &str, value: bool) -> Verdict {
    match leaf(parent, name)?.text.as_str() {
        "True" => Some(value),
        "False" => Some(!value),
        _ => None,
    }
}

fn choice(parent: &Element, name: &str, value: Option<bool>) -> Verdict {
    match leaf(parent, name)?.text.as_str() {
        "null" => Some(value.is_none()),
        "true" | "True" => Some(value == Some(true)),
        "false" | "False" => Some(value == Some(false)),
        _ => None,
    }
}

fn number<T: FromStr + PartialEq>(parent: &Element, name: &str, value: T) -> Verdict {
    let text = leaf(parent, name)?.text.as_str();
    let digits = text.strip_prefix('-').unwrap_or(text);
    let plain = !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit());
    let canonical = plain && (digits == "0" || !digits.starts_with('0')) && text != "-0";
    // A number that the library's type cannot hold becomes its default.
    Some(text.parse::<T>().ok().filter(|_| canonical)? == value)
}

fn time(parent: &Element, name: &str, value: Option<i64>) -> Verdict {
    let text = leaf(parent, name)?.text.as_str();
    let raw = seconds(text).filter(|_| !text.contains(char::is_whitespace))?;
    Some(Some(raw.checked_sub(EPOCH)?) == value)
}

fn reference(parent: &Element, name: &str, value: Option<model::Uuid>) -> Verdict {
    let found = identity(&leaf(parent, name)?.text)?;
    let value = value.map_or([0; 16], |value| *value.as_bytes());
    Some(found.0 == value)
}

fn labels(parent: &Element, value: &[String]) -> Verdict {
    let text = leaf(parent, "Tags")?.text.as_str();
    let parts = text
        .split([';', ','])
        .map(str::trim)
        .filter(|part| !part.is_empty());
    Some(parts.eq(value.iter().map(String::as_str)))
}

/// Collects verdicts: one disagreement is enough.
struct Agreement(bool);

impl Agreement {
    #[track_caller]
    fn hold(&mut self, verdict: Verdict) {
        self.keep(verdict != Some(false));
    }

    #[track_caller]
    fn must(&mut self, condition: bool) {
        self.keep(condition);
    }

    /// In a test, one check can be switched off by the line it stands in, to
    /// show that an altered value then gets through: see the tests below.
    #[track_caller]
    fn keep(&mut self, condition: bool) {
        #[cfg(test)]
        let condition = condition || tests::off(std::panic::Location::caller().line());
        self.0 &= condition;
    }

    fn times(&mut self, parent: &Element, value: &model::Times) {
        let Some(times) = only(parent, "Times") else {
            return;
        };
        self.hold(time(times, "CreationTime", Some(value.creation)));
        self.hold(time(
            times,
            "LastModificationTime",
            Some(value.last_modification),
        ));
        self.hold(time(times, "LastAccessTime", Some(value.last_access)));
        self.hold(time(times, "ExpiryTime", Some(value.expiry)));
        self.hold(flag(times, "Expires", value.expires));
        self.hold(number(times, "UsageCount", value.usage_count));
        self.hold(time(times, "LocationChanged", Some(value.location_changed)));
    }

    fn custom(&mut self, parent: &Element, value: &[model::CustomDataItem]) {
        let Some(custom) = only(parent, "CustomData") else {
            return;
        };
        let items: Vec<_> = custom.children_named("Item").collect();
        self.must(items.len() == value.len());
        for (item, value) in items.into_iter().zip(value) {
            self.hold(text(item, "Key", &value.key));
            self.hold(text(item, "Value", &value.value));
            self.hold(time(item, "LastModificationTime", value.last_modification));
        }
    }

    fn meta(&mut self, meta: &Element, value: &model::Meta) {
        self.hold(text(meta, "Generator", &value.generator));
        self.hold(text(meta, "DatabaseName", &value.database_name));
        self.hold(time(
            meta,
            "DatabaseNameChanged",
            value.database_name_changed,
        ));
        self.hold(text(
            meta,
            "DatabaseDescription",
            &value.database_description,
        ));
        self.hold(time(
            meta,
            "DatabaseDescriptionChanged",
            value.database_description_changed,
        ));
        self.hold(text(meta, "DefaultUserName", &value.default_user_name));
        self.hold(time(
            meta,
            "DefaultUserNameChanged",
            value.default_user_name_changed,
        ));
        self.hold(number(
            meta,
            "MaintenanceHistoryDays",
            value.maintenance_history_days,
        ));
        self.hold(text(meta, "Color", &value.color));
        self.hold(time(meta, "MasterKeyChanged", value.master_key_changed));
        self.hold(number(
            meta,
            "MasterKeyChangeRec",
            value.master_key_change_rec,
        ));
        self.hold(number(
            meta,
            "MasterKeyChangeForce",
            value.master_key_change_force,
        ));
        if let Some(protection) = only(meta, "MemoryProtection") {
            let memory = value.memory_protection;
            self.hold(flag(protection, "ProtectTitle", memory.title));
            self.hold(flag(protection, "ProtectUserName", memory.user_name));
            self.hold(flag(protection, "ProtectPassword", memory.password));
            self.hold(flag(protection, "ProtectURL", memory.url));
            self.hold(flag(protection, "ProtectNotes", memory.notes));
        }
        if let Some(icons) = only(meta, "CustomIcons") {
            let icons: Vec<_> = icons.children_named("Icon").collect();
            self.must(icons.len() == value.custom_icons.len());
            for (icon, value) in icons.into_iter().zip(&value.custom_icons) {
                self.hold(reference(icon, "UUID", Some(value.uuid)));
                let data = leaf(icon, "Data").and_then(|data| base64(&data.text));
                self.hold(data.map(|data| data[..] == value.data[..]));
                self.hold(
                    value
                        .name
                        .as_ref()
                        .and_then(|name| text(icon, "Name", name)),
                );
                self.must(icon.child("Name").is_some() == value.name.is_some());
                self.hold(time(icon, "LastModificationTime", value.last_modification));
            }
        }
        self.hold(flag(meta, "RecycleBinEnabled", value.recycle_bin_enabled));
        self.hold(reference(meta, "RecycleBinUUID", value.recycle_bin_uuid));
        self.hold(time(meta, "RecycleBinChanged", value.recycle_bin_changed));
        self.hold(reference(
            meta,
            "EntryTemplatesGroup",
            value.entry_templates_group,
        ));
        self.hold(time(
            meta,
            "EntryTemplatesGroupChanged",
            value.entry_templates_group_changed,
        ));
        self.hold(reference(
            meta,
            "LastSelectedGroup",
            value.last_selected_group,
        ));
        self.hold(reference(
            meta,
            "LastTopVisibleGroup",
            value.last_top_visible_group,
        ));
        self.hold(number(meta, "HistoryMaxItems", value.history_max_items));
        self.hold(number(meta, "HistoryMaxSize", value.history_max_size));
        self.hold(time(meta, "SettingsChanged", value.settings_changed));
        self.custom(meta, &value.custom_data);
    }

    fn group(&mut self, group: &Element, value: &model::Group) {
        // `shape` has found exactly one identity in every group and entry of
        // the tree, so here the library must have the same one.
        self.must(reference(group, "UUID", Some(value.uuid)) == Some(true));
        self.hold(text(group, "Name", &value.name));
        self.hold(text(group, "Notes", &value.notes));
        self.hold(number(group, "IconID", value.icon_id));
        self.hold(reference(group, "CustomIconUUID", value.custom_icon));
        self.times(group, &value.times);
        self.hold(flag(group, "IsExpanded", value.is_expanded));
        self.hold(text(
            group,
            "DefaultAutoTypeSequence",
            &value.default_auto_type_sequence,
        ));
        self.hold(choice(group, "EnableAutoType", value.enable_auto_type));
        self.hold(choice(group, "EnableSearching", value.enable_searching));
        self.hold(reference(
            group,
            "LastTopVisibleEntry",
            value.last_top_visible_entry,
        ));
        self.hold(labels(group, &value.tags));
        self.hold(reference(
            group,
            "PreviousParentGroup",
            value.previous_parent_group,
        ));
        self.custom(group, &value.custom_data);
        let entries: Vec<_> = group.children_named("Entry").collect();
        self.must(entries.len() == value.entries.len());
        for (entry, value) in entries.into_iter().zip(&value.entries) {
            self.must(reference(entry, "UUID", Some(value.uuid)) == Some(true));
            self.entry(entry, value);
        }
        let groups: Vec<_> = group.children_named("Group").collect();
        self.must(groups.len() == value.groups.len());
        for (child, value) in groups.into_iter().zip(&value.groups) {
            self.group(child, value);
        }
    }

    /// An entry or an earlier version of one. Its fields and attachments
    /// are what `read` and `compare` release, so each of them must be there
    /// in exactly one way and must be the same in both readings.
    fn entry(&mut self, entry: &Element, value: &model::Entry) {
        self.hold(number(entry, "IconID", value.icon_id));
        self.hold(reference(entry, "CustomIconUUID", value.custom_icon));
        self.hold(text(entry, "ForegroundColor", &value.foreground_color));
        self.hold(text(entry, "BackgroundColor", &value.background_color));
        self.hold(text(entry, "OverrideURL", &value.override_url));
        self.hold(labels(entry, &value.tags));
        self.times(entry, &value.times);
        self.hold(
            value
                .quality_check
                .and_then(|quality| flag(entry, "QualityCheck", quality)),
        );
        self.hold(reference(
            entry,
            "PreviousParentGroup",
            value.previous_parent_group,
        ));
        self.custom(entry, &value.custom_data);

        let fields: Vec<_> = entry.children_named("String").collect();
        self.must(fields.len() == value.strings.len());
        for (field, value) in fields.into_iter().zip(&value.strings) {
            let (Some(key), Some(found)) = (pair(field, "Key"), pair(field, "Value")) else {
                self.must(false);
                continue;
            };
            self.must(key.children.is_empty() && *key.text == value.key);
            self.must(found.children.is_empty() && *found.text == *value.value);
            self.must(found.protected() == value.protected);
        }

        // What an attachment is and where its value stands, by the rule
        // that the reader and the comparison go by.
        let attachments: Vec<_> = entry.placed(Place::Entry, Place::Attachment).collect();
        self.must(attachments.len() == value.binaries.len());
        for (attachment, value) in attachments.into_iter().zip(&value.binaries) {
            let mut values = attachment.placed(Place::Attachment, Place::Content);
            let found = values.next().filter(|_| values.next().is_none());
            let (Some(key), Some(found)) = (pair(attachment, "Key"), found) else {
                self.must(false);
                continue;
            };
            self.must(key.children.is_empty() && *key.text == value.name);
            // `agree` has compared the attachments themselves.
            let own = found.attribute("Ref").and_then(reference_index);
            self.must(own == Some(value.index as usize));
        }

        if let Some(auto) = only(entry, "AutoType") {
            let Some(value) = &value.auto_type else {
                return self.must(false);
            };
            self.hold(flag(auto, "Enabled", value.enabled));
            self.hold(number(
                auto,
                "DataTransferObfuscation",
                value.data_transfer_obfuscation,
            ));
            self.hold(text(auto, "DefaultSequence", &value.default_sequence));
            let windows: Vec<_> = auto.children_named("Association").collect();
            self.must(windows.len() == value.associations.len());
            for (window, value) in windows.into_iter().zip(&value.associations) {
                self.hold(text(window, "Window", &value.window));
                self.hold(text(window, "KeystrokeSequence", &value.keystroke_sequence));
            }
        }

        let lists = entry.placed(Place::Entry, Place::History);
        let history: Vec<_> = lists
            .flat_map(|list| list.placed(Place::History, Place::Entry))
            .collect();
        self.must(history.len() == value.history.len());
        for (old, value) in history.into_iter().zip(&value.history) {
            // An earlier version may stand without an identity.
            self.hold(reference(old, "UUID", Some(value.uuid)));
            self.entry(old, value);
        }
    }
}

/// The only child of this name, with children of its own or without.
fn only<'a>(parent: &'a Element, name: &'a str) -> Option<&'a Element> {
    let mut found = parent.children_named(name);
    let first = found.next()?;
    found.next().is_none().then_some(first)
}

/// The `Key` or the `Value` of a field or an attachment: exactly one.
fn pair<'a>(parent: &'a Element, name: &'a str) -> Option<&'a Element> {
    only(parent, name)
}

/// Whether the library holds what the own reader read: the tree of groups
/// and entries with their identities, every attachment, every field of every
/// entry and of its earlier versions, and every value that the library keeps
/// under a name. The header is not compared: the codec takes it from the own
/// reader alone.
pub(super) fn agree(document: &Document, library: &Database) -> bool {
    let mut agreement = Agreement(true);
    let version =
        (u32::from(library.header.version.major) << 16) | u32::from(library.header.version.minor);
    agreement.must(version == document.version);
    agreement.must(library.binaries.len() == document.pool.len());
    for (own, theirs) in document.pool.iter().zip(&library.binaries) {
        agreement.must(own.content[..] == theirs.data[..]);
        agreement.must((own.flags & 1 != 0) == theirs.protected);
    }
    let file = &document.root;
    let (Some(meta), Some(root)) = (only(file, "Meta"), only(file, "Root")) else {
        return false;
    };
    let Some(group) = only(root, "Group") else {
        return false;
    };
    agreement.meta(meta, &library.meta);
    agreement.group(group, &library.root);
    let lists = root.children_named("DeletedObjects");
    let marks: Vec<_> = lists
        .flat_map(|list| list.children_named("DeletedObject"))
        .collect();
    agreement.must(marks.len() == library.deleted_objects.len());
    for (mark, value) in marks.into_iter().zip(&library.deleted_objects) {
        agreement.hold(reference(mark, "UUID", Some(value.uuid)));
        agreement.hold(time(mark, "DeletionTime", Some(value.deletion_time)));
    }
    agreement.0
}

/// The outcome of a trial save that did not go through.
pub(super) enum Trial {
    /// The database must not be saved: the code of the cause.
    ReadOnly(&'static str),
    /// The codec itself failed: the code of the cause.
    Failed(&'static str),
}

/// Why a save through the library gave no file.
pub(super) enum Stopped {
    /// The system gave no random numbers.
    Entropy,
    /// The library stopped.
    Panic,
    /// The library refused to write.
    Write,
    /// The own reader finds the result larger than a file may be.
    Size,
    /// The own reader finds more fields, elements or nesting than it reads.
    Count,
    /// The system gave no memory for reading the result.
    Memory,
    /// The own reader does not read the result, or it is not what the codec
    /// writes.
    File,
}

impl Stopped {
    /// As the outcome of a trial save.
    fn trial(self) -> Trial {
        match self {
            Self::Entropy => Trial::Failed("entropy"),
            Self::Panic => Trial::Failed("panic"),
            Self::Write => Trial::ReadOnly("save"),
            Self::Size => Trial::ReadOnly("saved-size"),
            Self::Count | Self::Memory | Self::File => Trial::ReadOnly("saved-file"),
        }
    }

    /// As the cause of a refused edit.
    pub(super) fn edited(self) -> &'static str {
        match self {
            Self::Entropy => "entropy",
            Self::Panic => "panic",
            Self::Write => "edit-write",
            Self::Size | Self::Count => "edit-limit",
            Self::Memory => "memory",
            Self::File => "edit-unreadable",
        }
    }

    /// As the cause of a save that was asked for.
    pub(super) fn written(self) -> &'static str {
        match self {
            Self::Entropy => "entropy",
            Self::Panic => "panic",
            Self::Write => "write",
            Self::Size | Self::Count => "written-size",
            Self::Memory => "memory",
            Self::File => "written-file",
        }
    }
}

/// Set what a file is written with: KDBX 4.1, AES-256, GZip and Argon2id at
/// these costs with a new salt. The library writes the salt that its model
/// holds, so it is drawn here, for every file anew.
fn settle(header: &mut model::Header, costs: (u64, u64, u32)) -> Result<(), Stopped> {
    let mut salt = vec![0; 32];
    getrandom::fill(&mut salt).map_err(|_| Stopped::Entropy)?;
    let (memory, iterations, parallelism) = costs;
    header.version = KdbxVersion { major: 4, minor: 1 };
    header.cipher = Cipher::Aes256Cbc;
    header.compression = Compression::Gzip;
    header.kdf = Kdf::Argon2 {
        kind: Argon2Type::Id,
        salt,
        memory,
        iterations,
        parallelism,
        version: 19,
        secret: None,
        associated_data: None,
    };
    Ok(())
}

fn write(library: &Database, key: &Key) -> Result<Vec<u8>, Stopped> {
    let written = catch_unwind(AssertUnwindSafe(|| ov_kdbx::write(library, &key.key)));
    written
        .map_err(|_| Stopped::Panic)?
        .map_err(|_| Stopped::Write)
}

fn reread(written: &[u8], passphrase: &[u8], key_file: Option<&[u8]>) -> Result<Document, Stopped> {
    read(written, passphrase, key_file).map_err(|stop| match stop {
        Stop::FileLimit | Stop::InflatedLimit => Stopped::Size,
        Stop::FieldLimit | Stop::NodeLimit | Stop::DepthLimit => Stopped::Count,
        Stop::Memory => Stopped::Memory,
        _ => Stopped::File,
    })
}

/// The one way to a file for the owner: save the model through the library
/// with the profile that the codec writes and a new salt, and read the
/// result with the own reader under the owner's key. Only a whole KDBX 4.1
/// file within the limits and the profile comes back, with what the own
/// reader read in it. `encode` and `create` go this way. What the file has
/// to hold is the caller's to check.
pub(super) fn save(
    library: &mut Database,
    key: &Key,
    passphrase: &[u8],
    key_file: Option<&[u8]>,
) -> Result<(Vec<u8>, Document), Stopped> {
    settle(&mut library.header, PROFILE)?;
    let written = write(library, key)?;
    let saved = reread(&written, passphrase, key_file)?;
    if saved.version != 0x40001 || policy::reason(&saved, true).is_some() {
        return Err(Stopped::File);
    }
    Ok((written, saved))
}

/// Whether a file that was written has a salt, a seed, an IV or an inner
/// key of the file that its database came from.
pub(super) fn reused(source: &[[u8; 32]; 4], saved: &Document) -> bool {
    let same = |(old, new): (&[u8; 32], &[u8; 32])| old == new;
    source.iter().zip(&saved.randoms).any(same)
}

/// The least cost of the key derivation, for a file that never leaves
/// memory.
const SCRATCH: (u64, u64, u32) = (64 << 10, 1, 1);

/// What the own reader reads of a model. The library writes the model into
/// a file in memory, exactly as it writes a file for the owner but for the
/// key and the cost of its derivation: the key is drawn here and dropped
/// here, and the cost is the least. The own reader reads that file. So what
/// a save makes of a database is seen without the owner's key and without
/// the second or more that its derivation takes. The trial save of `open`
/// and every `edit` go this way. Only a whole KDBX 4.1 file within the
/// limits that holds nothing but what the codec writes comes back.
pub(super) fn render(library: &mut Database) -> Result<Document, Stopped> {
    let mut drawn = Zeroizing::new([0u8; 32]);
    getrandom::fill(&mut drawn[..]).map_err(|_| Stopped::Entropy)?;
    let mut passphrase = Zeroizing::new(String::with_capacity(64));
    for byte in drawn.iter() {
        for digit in [byte >> 4, byte & 15] {
            passphrase.push(char::from(b"0123456789abcdef"[usize::from(digit)]));
        }
    }
    let key = Key::new(&passphrase, None);
    settle(&mut library.header, SCRATCH)?;
    let written = write(library, &key)?;
    let saved = reread(&written, passphrase.as_bytes(), None)?;
    if saved.version != 0x40001 || policy::scratch(&saved).is_some() {
        return Err(Stopped::File);
    }
    Ok(saved)
}

/// Save through the library as the codec saves, read the result with the
/// own reader, and accept it only if it is a new, whole file that holds what
/// the source holds or what a save is foretold to make of it. The result is
/// dropped. The model comes back as it was written: `edit` and `encode` go
/// on from it.
///
/// The trial file is written under a key of its own at the least cost. That
/// a file for the owner is in the profile, has a new salt and opens with
/// the owner's key is not shown here: `encode` shows it of every file that
/// it gives out.
pub(super) fn trial(document: &Document, mut library: Database) -> Result<Database, Trial> {
    let saved = render(&mut library).map_err(Stopped::trial)?;
    if reused(&document.randoms, &saved) {
        return Err(Trial::ReadOnly("reused-randomness"));
    }
    // Part by part, as `compare` does it: no whole view of either document.
    match compare::kept_by_save(document, &saved).map_err(Trial::ReadOnly)? {
        true => Ok(library),
        false => Err(Trial::ReadOnly("loss")),
    }
}

#[cfg(test)]
mod tests {
    //! The agreement of the two readings, tested with a library that reads
    //! wrongly. The reference file holds every kind of data that the library
    //! keeps under a name. The model that the library made of it is altered,
    //! one value at a time, and each time the agreement must fail. Then every
    //! check of the agreement is switched off in turn, and each time one of
    //! the altered values must get through: no check stands there unused, and
    //! none can be taken out without this test failing.
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::collections::BTreeSet;

    thread_local! {
        static OFF: Cell<u32> = const { Cell::new(0) };
        static SEEN: RefCell<BTreeSet<u32>> = const { RefCell::new(BTreeSet::new()) };
    }

    /// Whether the check in this line is switched off. Notes the line.
    pub(super) fn off(line: u32) -> bool {
        SEEN.with(|seen| seen.borrow_mut().insert(line));
        OFF.get() == line
    }

    const FILE: &[u8] = include_bytes!("../../tests/corpus/ref-keepassxc.kdbx");
    const PASSPHRASE: &str = "synthetic-marker-passphrase-keepassxc";

    fn other() -> Option<model::Uuid> {
        Some(model::Uuid::from_bytes([0xA5; 16]))
    }

    fn later(time: &mut Option<i64>) {
        *time = Some(time.expect("the reference holds this time") + 1);
    }

    /// One item less. The reference holds at least one of each.
    fn less<T>(list: &mut Vec<T>) {
        list.pop().expect("the reference holds one");
    }

    fn entry(library: &mut Database) -> &mut model::Entry {
        &mut library.root.entries[0]
    }

    fn earlier(library: &mut Database) -> &mut model::Entry {
        &mut library.root.entries[0].history[0]
    }

    fn inner(library: &mut Database) -> &mut model::Group {
        &mut library.root.groups[0]
    }

    fn automatic(library: &mut Database) -> &mut model::AutoType {
        entry(library).auto_type.as_mut().expect("auto-type")
    }

    type Library = fn(&mut Database);

    /// One altered value for each kind of data that the library holds.
    const LIBRARY: &[(&str, Library)] = &[
        ("the version of the format", |l| l.header.version.minor ^= 1),
        ("the number of attachments", |l| less(&mut l.binaries)),
        ("the content of an attachment", |l| {
            l.binaries[0].data[0] ^= 1
        }),
        ("the flag of an attachment", |l| {
            l.binaries[0].protected ^= true
        }),
        ("the number of deletion marks", |l| {
            less(&mut l.deleted_objects)
        }),
        ("the identity of a deletion mark", |l| {
            l.deleted_objects[0].uuid = other().unwrap()
        }),
        ("the time of a deletion mark", |l| {
            l.deleted_objects[0].deletion_time += 1
        }),
        ("the generator", |l| l.meta.generator.push('x')),
        ("the name of the database", |l| {
            l.meta.database_name.push('x')
        }),
        ("the time of the name", |l| {
            later(&mut l.meta.database_name_changed)
        }),
        ("the description", |l| l.meta.database_description.push('x')),
        ("the time of the description", |l| {
            later(&mut l.meta.database_description_changed)
        }),
        ("the default user name", |l| {
            l.meta.default_user_name.push('x')
        }),
        ("the time of the default user name", |l| {
            later(&mut l.meta.default_user_name_changed)
        }),
        ("the days of maintenance history", |l| {
            l.meta.maintenance_history_days += 1
        }),
        ("the colour of the database", |l| l.meta.color.push('0')),
        ("the time of the master key", |l| {
            later(&mut l.meta.master_key_changed)
        }),
        ("the recommended change of the key", |l| {
            l.meta.master_key_change_rec += 1
        }),
        ("the forced change of the key", |l| {
            l.meta.master_key_change_force += 1
        }),
        ("the protection of titles", |l| {
            l.meta.memory_protection.title ^= true
        }),
        ("the protection of user names", |l| {
            l.meta.memory_protection.user_name ^= true
        }),
        ("the protection of passwords", |l| {
            l.meta.memory_protection.password ^= true
        }),
        ("the protection of addresses", |l| {
            l.meta.memory_protection.url ^= true
        }),
        ("the protection of notes", |l| {
            l.meta.memory_protection.notes ^= true
        }),
        ("the number of icons", |l| less(&mut l.meta.custom_icons)),
        ("the identity of an icon", |l| {
            l.meta.custom_icons[0].uuid = other().unwrap()
        }),
        ("the picture of an icon", |l| {
            l.meta.custom_icons[0].data[0] ^= 1
        }),
        ("the name of an icon", |l| {
            l.meta.custom_icons[0].name.as_mut().unwrap().push('x')
        }),
        ("an icon without its name", |l| {
            l.meta.custom_icons[0].name = None
        }),
        ("the time of an icon", |l| {
            later(&mut l.meta.custom_icons[0].last_modification)
        }),
        ("the recycle bin switched", |l| {
            l.meta.recycle_bin_enabled ^= true
        }),
        ("the recycle bin", |l| l.meta.recycle_bin_uuid = other()),
        ("the time of the recycle bin", |l| {
            later(&mut l.meta.recycle_bin_changed)
        }),
        ("the group of templates", |l| {
            l.meta.entry_templates_group = other()
        }),
        ("the time of the group of templates", |l| {
            later(&mut l.meta.entry_templates_group_changed)
        }),
        ("the group selected last", |l| {
            l.meta.last_selected_group = other()
        }),
        ("the group shown at the top", |l| {
            l.meta.last_top_visible_group = other()
        }),
        ("the versions kept of an entry", |l| {
            l.meta.history_max_items += 1
        }),
        ("the size kept of earlier versions", |l| {
            l.meta.history_max_size += 1
        }),
        ("the time of the settings", |l| {
            later(&mut l.meta.settings_changed)
        }),
        ("the number of custom data of the database", |l| {
            less(&mut l.meta.custom_data)
        }),
        ("the key of custom data of the database", |l| {
            l.meta.custom_data[0].key.push('x')
        }),
        ("the value of custom data of the database", |l| {
            l.meta.custom_data[0].value.push('x')
        }),
        ("the time of custom data of the database", |l| {
            later(&mut l.meta.custom_data[0].last_modification)
        }),
        ("the identity of a group", |l| {
            l.root.uuid = other().unwrap()
        }),
        ("the name of a group", |l| l.root.name.push('x')),
        ("the notes of a group", |l| l.root.notes.push('x')),
        ("the icon of a group", |l| l.root.icon_id += 1),
        ("the custom icon of a group", |l| {
            l.root.custom_icon = other()
        }),
        ("the creation of a group", |l| l.root.times.creation += 1),
        ("the last change of a group", |l| {
            l.root.times.last_modification += 1
        }),
        ("the last access of a group", |l| {
            l.root.times.last_access += 1
        }),
        ("the expiry of a group", |l| l.root.times.expiry += 1),
        ("whether a group expires", |l| l.root.times.expires ^= true),
        ("the uses of a group", |l| l.root.times.usage_count += 1),
        ("the move of a group", |l| {
            l.root.times.location_changed += 1
        }),
        ("whether a group is unfolded", |l| {
            l.root.is_expanded ^= true
        }),
        ("the typing sequence of a group", |l| {
            l.root.default_auto_type_sequence.push('x')
        }),
        ("the typing switch of a group", |l| {
            l.root.enable_auto_type = Some(false)
        }),
        ("the search switch of a group", |l| {
            l.root.enable_searching = None
        }),
        ("the entry at the top of a group", |l| {
            l.root.last_top_visible_entry = other()
        }),
        ("the labels of a group", |l| l.root.tags.push("x".into())),
        ("the earlier parent of a group", |l| {
            inner(l).previous_parent_group = other()
        }),
        ("the number of custom data of a group", |l| {
            less(&mut l.root.custom_data)
        }),
        ("the value of custom data of a group", |l| {
            l.root.custom_data[0].value.push('x')
        }),
        ("the number of entries of a group", |l| {
            less(&mut inner(l).entries)
        }),
        ("the number of groups of a group", |l| {
            less(&mut l.root.groups)
        }),
        ("the name of an inner group", |l| inner(l).name.push('x')),
        ("the identity of an entry", |l| {
            entry(l).uuid = other().unwrap()
        }),
        ("the icon of an entry", |l| entry(l).icon_id += 1),
        ("the custom icon of an entry", |l| {
            entry(l).custom_icon = other()
        }),
        ("the foreground of an entry", |l| {
            entry(l).foreground_color.push('0')
        }),
        ("the background of an entry", |l| {
            entry(l).background_color.push('0')
        }),
        ("the override address of an entry", |l| {
            entry(l).override_url.push('x')
        }),
        ("the labels of an entry", |l| less(&mut entry(l).tags)),
        ("the creation of an entry", |l| entry(l).times.creation += 1),
        ("the expiry of an entry", |l| entry(l).times.expiry += 1),
        ("the quality check of an entry", |l| {
            entry(l).quality_check = Some(true)
        }),
        ("the earlier parent of an entry", |l| {
            entry(l).previous_parent_group = other()
        }),
        ("the key of custom data of an entry", |l| {
            entry(l).custom_data[0].key.push('x')
        }),
        ("the number of fields", |l| less(&mut entry(l).strings)),
        ("one more field", |l| {
            entry(l)
                .strings
                .push(model::StringField::new("More", "x", false))
        }),
        ("the name of a field", |l| entry(l).strings[0].key.push('x')),
        ("the value of a field", |l| {
            entry(l).strings[0].value.push('x')
        }),
        ("the value of a protected field", |l| {
            let fields = &mut entry(l).strings;
            let secret = fields.iter_mut().find(|field| field.key == "Password");
            secret.expect("password").value.push('x')
        }),
        ("the protection of a field", |l| {
            entry(l).strings[0].protected ^= true
        }),
        ("two fields exchanged", |l| entry(l).strings.swap(0, 1)),
        ("the number of attachments of an entry", |l| {
            less(&mut entry(l).binaries)
        }),
        ("the name of an attachment", |l| {
            entry(l).binaries[0].name.push('x')
        }),
        ("the content that an attachment points to", |l| {
            entry(l).binaries[0].index += 1
        }),
        ("an entry without its typing", |l| entry(l).auto_type = None),
        ("the typing switch of an entry", |l| {
            automatic(l).enabled ^= true
        }),
        ("the obfuscation of the typing", |l| {
            automatic(l).data_transfer_obfuscation += 1
        }),
        ("the typing sequence of an entry", |l| {
            automatic(l).default_sequence.push('x')
        }),
        ("the number of windows", |l| {
            less(&mut automatic(l).associations)
        }),
        ("the title of a window", |l| {
            automatic(l).associations[0].window.push('x')
        }),
        ("the sequence of a window", |l| {
            automatic(l).associations[0].keystroke_sequence.push('x')
        }),
        ("the number of earlier versions", |l| {
            less(&mut entry(l).history)
        }),
        ("the identity of an earlier version", |l| {
            earlier(l).uuid = other().unwrap()
        }),
        ("the value of a field of an earlier version", |l| {
            earlier(l).strings[0].value.push('x')
        }),
        ("the protection of a field of an earlier version", |l| {
            earlier(l).strings[0].protected ^= true
        }),
        ("the attachment of an earlier version", |l| {
            earlier(l).binaries[0].name.push('x')
        }),
        ("the last change of an earlier version", |l| {
            earlier(l).times.last_modification += 1
        }),
        ("the labels of an earlier version", |l| {
            earlier(l).tags.push("x".into())
        }),
    ];

    fn part<'a>(element: &'a mut Element, path: &[&str]) -> &'a mut Element {
        path.iter().fold(element, |element, name| {
            let mut children = element.children.iter_mut();
            children.find(|child| child.name == **name).expect(name)
        })
    }

    type Own = fn(&mut Document);

    /// What the library holds where the document has no one key or value:
    /// the check that stands for that case is reached only this way.
    const DOCUMENT: &[(&str, Own)] = &[
        ("a field without a key", |d| {
            let field = part(&mut d.root, &["Root", "Group", "Entry", "String"]);
            field.children.retain(|child| child.name != "Key")
        }),
        ("an attachment without a value", |d| {
            let binary = part(&mut d.root, &["Root", "Group", "Entry", "Binary"]);
            binary.children.retain(|child| child.name != "Value")
        }),
    ];

    /// The lines of this file in which a check of the agreement stands.
    fn written() -> BTreeSet<u32> {
        let source = include_str!("library.rs");
        let own = source.split("mod tests {").next().unwrap();
        let lines = (1..).zip(own.lines());
        let checks = lines.filter(|(_, line)| line.contains(".hold(") || line.contains(".must("));
        checks.map(|(number, _)| number).collect()
    }

    #[test]
    fn every_kind_of_data_is_held_to_the_own_reading_and_no_check_is_idle() {
        let document = read(FILE, PASSPHRASE.as_bytes(), None).ok().unwrap();
        let library = open(FILE, &Key::new(PASSPHRASE, None)).unwrap();
        assert!(agree(&document, &library));

        let mut altered = Vec::new();
        for (name, alter) in LIBRARY {
            let mut library = library.clone();
            alter(&mut library);
            altered.push((*name, document.clone(), library));
        }
        for (name, alter) in DOCUMENT {
            let mut document = document.clone();
            alter(&mut document);
            altered.push((*name, document, library.clone()));
        }
        let mut names = BTreeSet::new();
        for (name, document, library) in &altered {
            assert!(names.insert(*name), "{name} stands twice");
            assert!(!agree(document, library), "not noticed: {name}");
        }

        // Every check that is written was reached, and no other line.
        let reached = SEEN.take();
        assert_eq!(reached, written());

        // Without any one of them an altered value gets through.
        for line in reached {
            OFF.set(line);
            let through =
                |(_, document, library): &(&str, Document, Database)| agree(document, library);
            assert!(
                altered.iter().any(through),
                "the check in line {line} can be taken out and this test still passes"
            );
            assert!(agree(&document, &library));
        }
        OFF.set(0);
    }

    #[test]
    fn a_value_that_the_document_does_not_say_plainly_holds_the_library_to_nothing() {
        let child = Element {
            name: "Name".into(),
            text: String::from("one").into(),
            ..Element::default()
        };
        let mut parent = Element {
            children: vec![child.clone()],
            ..Element::default()
        };
        assert_eq!(text(&parent, "Name", "one"), Some(true));
        assert_eq!(text(&parent, "Name", "two"), Some(false));
        assert_eq!(text(&parent, "Other", "one"), None);
        parent.children.push(child);
        assert_eq!(text(&parent, "Name", "two"), None);
    }
}
