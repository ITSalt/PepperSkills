//! The KDBX library, and the guard that it is never used without.
//!
//! The library reads a file only after the codec's own reader has checked
//! its limits and its authentication and has read it whole. What the library
//! then holds is compared with that reading, part by part, and a trial save
//! is read back by the own reader. A panic of the library is caught here.
use super::shape::{identity, leaf};
use super::{policy, view};
use ov_kdbx::model::{self, Argon2Type, Cipher, Compression, Database, KdbxVersion, Kdf};
use pepper_vault_kdbx_reader::{Document, Element, PROFILE, Stop, base64, read, reference_index};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::str::FromStr;

/// Seconds from the year 1, where KDBX counts from, to 1970.
const EPOCH: i64 = 62_135_596_800;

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
fn seconds(text: &str) -> Option<i64> {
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
    fn hold(&mut self, verdict: Verdict) {
        self.0 &= verdict != Some(false);
    }

    fn must(&mut self, condition: bool) {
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
        self.hold(reference(entry, "UUID", Some(value.uuid)));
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

        let attachments: Vec<_> = entry.children_named("Binary").collect();
        self.must(attachments.len() == value.binaries.len());
        for (attachment, value) in attachments.into_iter().zip(&value.binaries) {
            let (Some(key), Some(found)) = (pair(attachment, "Key"), pair(attachment, "Value"))
            else {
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

        let lists = entry.children_named("History");
        let history: Vec<_> = lists
            .flat_map(|list| list.children_named("Entry"))
            .collect();
        self.must(history.len() == value.history.len());
        for (old, value) in history.into_iter().zip(&value.history) {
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

/// Save through the library with the profile that the codec writes, read
/// the result with the own reader, and accept it only if it is a new, whole
/// file that holds what the source holds or what a save is foretold to make
/// of it. The result is dropped.
pub(super) fn trial(
    document: &Document,
    mut library: Database,
    key: &Key,
    passphrase: &[u8],
    key_file: Option<&[u8]>,
) -> Result<(), Trial> {
    // The library writes the salt that its model holds.
    let mut salt = vec![0; 32];
    getrandom::fill(&mut salt).map_err(|_| Trial::Failed("entropy"))?;
    let (memory, iterations, parallelism) = PROFILE;
    library.header.version = KdbxVersion { major: 4, minor: 1 };
    library.header.cipher = Cipher::Aes256Cbc;
    library.header.compression = Compression::Gzip;
    library.header.kdf = Kdf::Argon2 {
        kind: Argon2Type::Id,
        salt,
        memory,
        iterations,
        parallelism,
        version: 19,
        secret: None,
        associated_data: None,
    };
    let written = catch_unwind(AssertUnwindSafe(|| ov_kdbx::write(&library, &key.key)));
    drop(library);
    let written = written.map_err(|_| Trial::Failed("panic"))?;
    let written = written.map_err(|_| Trial::ReadOnly("save"))?;
    let saved = read(&written, passphrase, key_file).map_err(|stop| match stop {
        Stop::FileLimit | Stop::InflatedLimit => Trial::ReadOnly("saved-size"),
        _ => Trial::ReadOnly("saved-file"),
    })?;
    drop(written);
    if saved.version != 0x40001 || policy::reason(&saved, true).is_some() {
        return Err(Trial::ReadOnly("saved-file"));
    }
    let reused = |(old, new): (&[u8; 32], &[u8; 32])| old == new;
    if document.randoms.iter().zip(&saved.randoms).any(reused) {
        return Err(Trial::ReadOnly("reused-randomness"));
    }
    let mut foretold = view::view(document);
    view::as_saved(&mut foretold).map_err(Trial::ReadOnly)?;
    let saved = view::view(&saved);
    if saved != foretold && saved != view::view(document) {
        return Err(Trial::ReadOnly("loss"));
    }
    Ok(())
}
