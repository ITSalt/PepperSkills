//! The system refuses a request.
use super::*;

#[derive(Clone, Copy, Debug)]
enum Style {
    /// Only this one.
    Once,
    /// This one and every later one, as on a full or lost volume.
    FromHere,
    /// Only this one, and it was carried out all the same.
    Late,
    /// This one and every later one of its kind for the same file. The rest
    /// of the system works.
    Same,
}

const KINDS: [ErrorKind; 3] = [
    ErrorKind::StorageFull,
    ErrorKind::PermissionDenied,
    ErrorKind::Other,
];

/// Each with one of the kinds above, and then "not found": where a file may be
/// missing it looks like an answer, for a moment or for good.
const ROUNDS: [(Style, bool); 6] = [
    (Style::Once, false),
    (Style::FromHere, false),
    (Style::Late, false),
    (Style::Same, false),
    (Style::Once, true),
    (Style::Same, true),
];

test_each! { refused_anywhere:
    set_up "set up",
    save "save",
    change_key "change key",
    back_up "back up",
    take_theirs "take theirs",
    take_theirs_of_a_conflict "take theirs of a conflict",
    put_ours_of_a_conflict "put ours of a conflict",
    undo_theirs "undo theirs",
    restore "restore",
    new_registry "new registry",
    mend_the_copy "mend the copy",
    compare "compare",
    recover "recover",
}

/// Refuse every request in turn. The operation must fail, or say what it
/// left unfinished, and lose nothing. The next look must confirm its answer.
fn refused_anywhere(mode: &str) {
    let requests = requests(mode);
    let passed = Mutex::new(BTreeSet::new());
    in_lanes(requests.len() * ROUNDS.len(), |round| {
        let index = round / ROUNDS.len();
        let (style, missing) = ROUNDS[round % ROUNDS.len()];
        let text = requests[index].to_string();
        let again = |later: &Request| later.to_string() == text;
        if matches!(style, Style::Same) && !requests[index + 1..].iter().any(again) {
            // The same as once.
            return;
        }
        let kind = match missing {
            true => ErrorKind::NotFound,
            false => KINDS[round % (ROUNDS.len() + 1) % KINDS.len()],
        };
        let scratch = prepared(mode);
        let before = Before::of(mode, &scratch);
        let mut count = 0;
        let same = text.clone();
        let hook = move |request: &Request| {
            count += 1;
            match style {
                Style::Once if count == index + 1 => Reply::Refuse(kind),
                Style::FromHere if count > index => Reply::Refuse(kind),
                Style::Late if count == index + 1 => Reply::Late(kind),
                Style::Same if count > index && request.to_string() == same => Reply::Refuse(kind),
                _ => Reply::Go,
            }
        };
        let (vault, result) = hooked(hook, || attempt(mode, &scratch));
        if mode == "back up" && result.is_ok() {
            backups::assert_there(&scratch);
        }
        let request = &requests[index];
        let at = format!("{mode}, {style:?} {kind} at {index} {request}: {result:?}");
        // The same writer goes on as soon as the system works again.
        if let Some(mut vault) = vault {
            let status = vault.status();
            assert_agrees(mode, &result, &before, &status, &scratch, &at);
            scratch.assert_clean(&at);
        }
        if let Ok(unfinished) = result
            && mode != "recover"
        {
            // A change of the disk that was refused is never passed over. The
            // lock file is there already.
            assert!(
                unfinished || request.only_looks() || text == "create lock",
                "{at}"
            );
            passed.lock().unwrap().insert(request.to_string());
        }
        before.assert_kept(mode, &scratch, &at);
        if mode == "back up" {
            backups::assert_whole_or_nothing(&scratch, &at);
        }
        scratch.settle(&at);
    });
    let passed = passed.into_inner().unwrap();
    report(&format!(
        "{mode}: each of {} requests refused once, from there on, always and late, and \
         missing once and always. \
         Went through all the same: {}",
        requests.len(),
        Vec::from_iter(passed).join(", ")
    ));
}
