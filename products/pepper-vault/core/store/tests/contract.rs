//! The whole contract with the stand-in codec.
mod standin;

use pepper_vault_codec::{
    Change, Codec, Difference, Edit, Key, Parent, Place, ReadOnly, Reason, Refusal, Uuid,
};
use pepper_vault_store::{Failure, Step, prepare};
use standin::*;
use std::error::Error;

/// Compare in both directions. The order of a list means nothing.
fn assert_differences(before: &Database, after: &Database, expected: &[(Change, Place)]) {
    let codec = Toy::default();
    let turned: Vec<_> = expected
        .iter()
        .map(|(change, place)| {
            let change = match change {
                Change::Added => Change::Removed,
                Change::Removed => Change::Added,
                Change::Changed => Change::Changed,
            };
            let place = match place.clone() {
                Place::Entry { entry, from, to } => whole(entry, to, from),
                other => other,
            };
            (change, place)
        })
        .collect();
    for (found, expected) in [
        (codec.compare(before, after).unwrap(), expected),
        (codec.compare(after, before).unwrap(), &turned),
    ] {
        assert_eq!(found.len(), expected.len(), "{found:?}");
        for (change, place) in expected.iter().cloned() {
            let difference = Difference { change, place };
            assert!(found.contains(&difference), "{difference:?} in {found:?}");
        }
        assert!(!format!("{found:?}").contains(MARKER));
    }
}

#[test]
fn open_change_check_and_get_the_bytes() {
    let (codec, key) = (Toy::default(), key(MARKER));
    let base = base(&key, "", &[("Title", "demo"), ("Password", "old")]);
    let new = format!("new {MARKER}");
    let prepared = prepare(&codec, &key, &base, &[set(ENTRY, new.clone())], 0)
        .unwrap_or_else(|e| panic!("{e}"));

    // The new bytes alone hold the change and what was there before.
    let reread = open(prepared.file(), &key);
    let value = |name| codec.read(&reread, ENTRY, name).unwrap();
    assert_eq!(value("Password").expose(), new.as_bytes());
    assert_eq!(value("Title").expose(), b"demo");

    // What the store asks after rereading a file from disk.
    let expected = prepared.snapshot();
    assert_eq!(codec.check(prepared.file(), &key, expected), Ok(()));
    let foreign = codec.check(&base, &key, expected).unwrap_err();
    assert_eq!(foreign.reason, Reason::Mismatch);
}

#[test]
fn a_new_entry_is_addressed_by_the_identity_the_caller_chose() {
    let (codec, key) = (Toy::default(), key(MARKER));
    let base = base(&key, "", &[("Title", "demo")]);
    // In the same list of edits, and in the file that comes out.
    let edits = [add(NEW, ROOT), set(NEW, "second".into())];
    let prepared = prepare(&codec, &key, &base, &edits, 0).unwrap_or_else(|e| panic!("{e}"));
    let reread = open(prepared.file(), &key);
    let entry = reread.entry(NEW).unwrap();
    let fields: Vec<_> = entry
        .fields
        .iter()
        .map(|field| {
            let value = codec.read(&reread, NEW, &field.name).unwrap();
            let value = String::from_utf8(value.expose().to_vec()).unwrap();
            (field.name.as_str(), field.protected, value)
        })
        .collect();
    let given = |name: &str| format!("{name} {MARKER}");
    assert_eq!(
        fields,
        [
            ("Title", false, given("Title")),
            ("UserName", false, given("UserName")),
            ("Password", true, "second".into()),
            ("URL", false, given("URL")),
            ("Notes", false, given("Notes")),
        ]
    );

    // Not before it is there, not twice, not without an identity.
    for (edits, reason, detail) in [
        (
            vec![set(NEW, "early".into()), add(NEW, ROOT)],
            Reason::NotFound,
            "entry",
        ),
        (
            vec![add(NEW, ROOT), add(NEW, ROOT)],
            Reason::InvalidEdit,
            "identity in use",
        ),
        (
            vec![add(ENTRY, ROOT)],
            Reason::InvalidEdit,
            "identity in use",
        ),
        (
            vec![add(Uuid([0; 16]), ROOT)],
            Reason::InvalidEdit,
            "identity in use",
        ),
        (
            vec![add(ROOT, ROOT)],
            Reason::InvalidEdit,
            "identity in use",
        ),
        (vec![add(BIN, ROOT)], Reason::InvalidEdit, "identity in use"),
        (vec![add(NEW, ABSENT)], Reason::NotFound, "group"),
    ] {
        let failure = prepare(&codec, &key, &base, &edits, 0).err().unwrap();
        let refusal = Refusal::new(reason, detail);
        assert_eq!((failure.step, failure.refusal), (Step::Edit, refusal));
    }
}

#[test]
fn read_only_is_known_after_open_with_its_cause() {
    let (codec, key) = (Toy::default(), key(MARKER));
    let fields = [("Title", "demo")];
    let plain = open(&base(&key, "", &fields), &key);
    assert_eq!(codec.read_only(&plain), None);

    let newer = base(&key, MARKER, &fields);
    let opened = open(&newer, &key);
    let cause = codec.read_only(&opened).unwrap();
    assert_eq!(cause, ReadOnly::UnknownContent);
    assert_eq!(cause.to_string(), "unknown content");
    // It can be read and compared, but neither edited nor encoded.
    assert_eq!(
        codec.read(&opened, ENTRY, "Title").unwrap().expose(),
        b"demo"
    );
    assert_eq!(codec.compare(&opened, &opened), Ok(vec![]));
    let edited = codec.edit(&opened, &[set(ENTRY, "x".into())], 0);
    assert_eq!(edited.err(), Some(cause.into()));
    assert_eq!(codec.encode(&opened, &key), Err(cause.into()));
    // The store stops before the edit: this one alone would be refused too.
    let failure = prepare(&codec, &key, &newer, &[], 0).err().unwrap();
    assert_eq!(failure.step, Step::Open);
    assert_eq!(failure.to_string(), "open: read-only: unknown content");

    let causes = [
        ReadOnly::PublicData,
        ReadOnly::UnknownContent,
        ReadOnly::Profile,
        ReadOnly::Loss,
    ];
    let details: Vec<_> = causes
        .map(|cause| {
            let refusal = Refusal::from(cause);
            assert_eq!(refusal.reason, Reason::ReadOnly);
            refusal.detail
        })
        .into();
    for (index, detail) in details.iter().enumerate() {
        assert!(!details[..index].contains(detail));
    }
}

#[test]
fn differences_name_places_and_no_values() {
    let (codec, key) = (Toy::default(), key(MARKER));
    let fields = [("Title", "demo"), ("Password", MARKER)];
    let read = |note, fields: &[(&str, &str)]| open(&base(&key, note, fields), &key);
    let old = read("", &fields);
    let edited = |edits: &[Edit]| {
        let result = codec.edit(&old, edits, 1000);
        result.unwrap_or_else(|e| panic!("{e}"))
    };
    let [history, times] = touched(ENTRY);
    assert_differences(
        &old,
        &edited(&[set(ENTRY, format!("new {MARKER}")), add(NEW, OTHER)]),
        &[
            (Change::Changed, value(ENTRY, "Password")),
            history.clone(),
            times.clone(),
            (Change::Added, whole(NEW, None, parent(OTHER))),
        ],
    );
    // Protection alone, and together with the value.
    let open_password = |value: &str| Edit::SetField {
        entry: ENTRY,
        name: "Password".into(),
        value: value.to_owned().into(),
        protected: false,
    };
    let unprotected = (Change::Changed, protection(ENTRY, "Password"));
    assert_differences(
        &old,
        &edited(&[open_password(MARKER)]),
        &[unprotected.clone(), history.clone(), times.clone()],
    );
    assert_differences(
        &old,
        &edited(&[open_password("x")]),
        &[
            unprotected,
            (Change::Changed, value(ENTRY, "Password")),
            history,
            times,
        ],
    );
    // A missing field, and the order of the fields.
    assert_differences(
        &old,
        &read("", &fields[..1]),
        &[(Change::Removed, value(ENTRY, "Password"))],
    );
    assert_differences(
        &old,
        &read("", &[fields[1], fields[0]]),
        &[(Change::Changed, Place::Metadata(ENTRY))],
    );
    // Content that the codec does not understand, but can tell apart.
    for note in ["", "another note"] {
        let place = (Change::Changed, Place::Database);
        assert_differences(&read(note, &fields), &read(MARKER, &fields), &[place]);
    }
    // No difference is an empty list, for the same content read twice.
    let again = open(&codec.encode(&old, &key).unwrap(), &key);
    assert_differences(&old, &again, &[]);
}

/// The contract promises this for every change of an existing entry, also
/// when the value ends as it began.
#[test]
fn a_change_keeps_the_former_state_and_sets_the_times() {
    let (codec, key) = (Toy::default(), key(MARKER));
    let base = base(&key, "", &[("Title", "demo"), ("Password", "old")]);
    let edits = [set(ENTRY, "new".into()), set(ENTRY, "old".into())];
    let prepared = prepare(&codec, &key, &base, &edits, 1000).unwrap_or_else(|e| panic!("{e}"));
    assert_ne!(prepared.file(), base);
    let reread = open(prepared.file(), &key);
    let entry = reread.entry(ENTRY).unwrap();
    assert_eq!(entry.times, [1000; 2]);
    let passwords: Vec<_> = entry
        .history
        .iter()
        .chain([&entry.fields])
        .map(|fields| fields[1].value.expose())
        .collect();
    assert_eq!(passwords, [&b"old"[..], b"new", b"old"]);
    // Both are differences, and the check of the store sees them.
    let before = open(&base, &key);
    assert_differences(&before, &reread, &touched(ENTRY));
    let refusal = codec.check(&base, &key, &reread).unwrap_err();
    assert_eq!(refusal.reason, Reason::Mismatch);
}

#[test]
fn a_malformed_protection_is_damage() {
    let key = key(MARKER);
    let good = base(&key, "", &[("Title", "demo")]);
    // The name, then the sized protection, then the value.
    let at = good.windows(5).position(|part| part == b"Title").unwrap() + 5;
    assert_eq!(good[at..at + 2], [1, 0]);
    for flag in [&[1, 2][..], &[1, 255], &[0], &[2, 0, 0], &[2, 1, 1]] {
        let file = [&good[..at], flag, &good[at + 2..]].concat();
        let refusal = Toy::default().open(&file, &key).err().unwrap();
        assert_eq!(refusal, Refusal::new(Reason::Damaged, "protection"));
    }
}

#[test]
fn a_moved_entry_names_both_groups_and_the_recycle_bin() {
    let key = key(MARKER);
    let fields = [("Title", "demo")];
    let read = |group| open(&within(group, &key, "", &fields), &key);
    let at = |group, recycled| Some(Parent { group, recycled });
    // Between two groups, into the bin and, turned around, out of it.
    for (from, to) in [
        (at(ROOT, false), at(OTHER, false)),
        (at(OTHER, false), at(BIN, true)),
        (at(BIN, true), at(ROOT, false)),
    ] {
        let moved = (Change::Changed, whole(ENTRY, from, to));
        let (from, to) = (from.unwrap().group, to.unwrap().group);
        assert_differences(&read(from), &read(to), &[moved]);
        // What `compare` lists, `check` refuses, in both directions.
        let file = |group| within(group, &key, "", &fields);
        for (file, expected) in [(file(from), read(to)), (file(to), read(from))] {
            let refusal = Toy::default().check(&file, &key, &expected);
            assert_eq!(refusal.unwrap_err().reason, Reason::Mismatch);
        }
        assert_eq!(Toy::default().check(&file(to), &key, &read(to)), Ok(()));
    }
    // Moved here and edited there: the other places are listed next to it.
    let edited = open(&within(BIN, &key, "", &[("Title", "new")]), &key);
    assert_differences(
        &read(ROOT),
        &edited,
        &[
            (
                Change::Changed,
                whole(ENTRY, at(ROOT, false), at(BIN, true)),
            ),
            (Change::Changed, value(ENTRY, "Title")),
        ],
    );
    // An entry that is gone names the group that it was in.
    let mut empty = read(BIN);
    empty.entries.clear();
    let gone = (Change::Removed, whole(ENTRY, at(BIN, true), None));
    assert_differences(&read(BIN), &empty, &[gone]);
}

#[test]
fn a_value_that_the_format_cannot_hold_is_refused() {
    let (codec, key) = (Toy::default(), key(MARKER));
    let base = base(&key, "", &[("Title", "demo")]);
    let save = |length| {
        let edits = [set(ENTRY, "x".repeat(length))];
        prepare(&codec, &key, &base, &edits, 0).map(|_| ())
    };
    assert_eq!(save(255), Ok(()));
    let failure = save(256).unwrap_err();
    assert_eq!(failure.to_string(), "encode: limit: longer than 255 bytes");
}

#[test]
fn every_step_refuses_with_its_reason_and_without_secrets() {
    let good = key(MARKER);
    let fields = [("Title", MARKER), ("Password", MARKER)];
    let plain = base(&good, "", &fields);
    let newer = base(&good, MARKER, &fields);
    let (toy, forgetful) = (Toy::default(), Toy { forgetful: true });
    let wrong = key("synthetic-marker-7319 mistyped");
    let cut = &plain[..plain.len() - 1];
    let change = || vec![set(ENTRY, MARKER.into())];

    let refused = |codec: &Toy, key: &Key, base: &[u8], edits: Vec<Edit>| {
        prepare(codec, key, base, &edits, 0).err().unwrap()
    };
    let cases = [
        (
            refused(&toy, &wrong, &plain, change()),
            Step::Open,
            Reason::Authentication,
            "open: authentication: key",
        ),
        (
            refused(&toy, &good, cut, change()),
            Step::Open,
            Reason::Damaged,
            "open: damaged: truncated",
        ),
        (
            refused(&toy, &good, &plain, vec![set(ABSENT, MARKER.into())]),
            Step::Edit,
            Reason::NotFound,
            "edit: not found: entry",
        ),
        (
            refused(&toy, &good, &plain, vec![]),
            Step::Edit,
            Reason::InvalidEdit,
            "edit: invalid edit: nothing to change",
        ),
        (
            refused(&toy, &good, &newer, change()),
            Step::Open,
            Reason::ReadOnly,
            "open: read-only: unknown content",
        ),
        (
            refused(&toy, &good, &plain, vec![set(ENTRY, MARKER.repeat(20))]),
            Step::Encode,
            Reason::Limit,
            "encode: limit: longer than 255 bytes",
        ),
        (
            refused(
                &toy,
                &good,
                &base(&good, "", &[fields[1], fields[1]]),
                change(),
            ),
            Step::Open,
            Reason::Unsupported,
            "open: unsupported: duplicate field",
        ),
        (
            refused(&forgetful, &good, &plain, change()),
            Step::Check,
            Reason::Mismatch,
            "check: mismatch: content",
        ),
    ];
    for (failure, step, reason, text) in cases {
        let Failure { step: at, refusal } = failure;
        assert_eq!((at, refusal.reason), (step, reason));
        assert_eq!(failure.to_string(), text);
        assert!(!format!("{failure:?} {failure:#?}").contains(MARKER));
        assert!(failure.source().is_none());
    }

    // Reading refuses on its own: it is not a step of a save.
    let opened = open(&newer, &good);
    let missing = toy.read(&opened, ENTRY, MARKER).unwrap_err();
    assert_eq!(missing, Refusal::new(Reason::NotFound, "field"));
    assert!(!format!("{missing} {missing:?}").contains(MARKER));
}
