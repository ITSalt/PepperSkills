//! Another writer at every request of an operation.
use super::*;

type Edit = fn(&Path);

const EDITS: [(&str, Edit); 2] = [
    ("rename over", |file| replace_by_rename(file, &later())),
    ("write in place", |file| fs::write(file, later()).unwrap()),
];

/// Run the operation while `edit` happens before the request `index`.
fn raced(mode: &str, scratch: &Scratch, index: usize, edit: Edit) -> Result<bool, Error> {
    let file = scratch.file();
    let mut count = 0;
    let hook = move |_: &Request| {
        if count == index {
            edit(&file);
        }
        count += 1;
        Reply::Go
    };
    hooked(hook, || attempt(mode, scratch)).1
}

test_each! { raced_anywhere:
    save "save",
    take_theirs "take theirs",
    take_theirs_of_a_conflict "take theirs of a conflict",
    put_ours_of_a_conflict "put ours of a conflict",
    undo_theirs "undo theirs",
    restore "restore",
    new_registry "new registry",
    mend_the_copy "mend the copy",
}

/// A version that arrives during a save or a decision is neither accepted
/// nor lost.
fn raced_anywhere(mode: &str) {
    let requests = requests(mode);
    let counts = [const { AtomicUsize::new(0) }; 3];
    in_lanes(requests.len() * EDITS.len(), |round| {
        let (index, (name, edit)) = (round / EDITS.len(), EDITS[round % EDITS.len()]);
        let scratch = prepared(mode);
        let before = Before::of(mode, &scratch);
        let result = raced(mode, &scratch, index, edit);
        let at = format!("{mode}, {name} at {index} {}: {result:?}", requests[index]);
        assert!(
            scratch.live() == Some(later()) || scratch.has(&later()),
            "{at}: lost their version"
        );
        let now = scratch.accepted();
        let outcome = match result {
            // Between the opening and the reading of the last look, or
            // after it: the next look finds it.
            Ok(_) => {
                assert!(
                    mode == "save" || requests[index..].iter().all(Request::only_looks),
                    "{at}"
                );
                2
            }
            Err(Error::ChangedAfter { accepted, file }) => {
                assert_eq!(accepted.id, id(&wanted(mode)), "{at}");
                assert_eq!(file, holding(&later()), "{at}");
                1
            }
            Err(Error::FileChanged { .. } | Error::Conflict(_) | Error::Blocked(_)) => {
                assert_eq!(now, before.accepted, "{at}");
                0
            }
            Err(_) => panic!("{at}"),
        };
        if outcome > 0 {
            assert_eq!(now.map(|now| now.id), Some(id(&wanted(mode))), "{at}");
        }
        counts[outcome].fetch_add(1, Ordering::Relaxed);
        let blocks = before.assert_kept(mode, &scratch, &at);
        assert!(!blocks.is_empty(), "{at}");
        // The owner looks again and decides. Theirs stays.
        scratch.settle(&at);
        assert!(scratch.has(&later()), "{at}");
    });
    let [nothing, after, unseen] = counts.map(AtomicUsize::into_inner);
    assert!(nothing > 0, "{mode}");
    report(&format!(
        "{mode}: file replaced at each of {} requests, by a rename and in place: \
         {nothing} times nothing accepted, {after} times accepted and said to be \
         blocked again, {unseen} times blocked at the next look",
        requests.len()
    ));
}

/// The remaining race window of a save. A plain rename would lose the edit.
#[test]
fn a_writer_between_comparison_and_exchange_is_found() {
    let scratch = Scratch::adopted();
    let requests = requests("save");
    let at = |name| requests.iter().position(|request| request.name == name);
    let result = raced("save", &scratch, at("exchange").unwrap(), EDITS[0].1);
    let Err(Error::Conflict(conflict)) = result else {
        panic!("{result:?}");
    };
    assert_eq!(conflict.theirs, [id(&later())]);
    // Ours is in place, theirs was displaced. Neither is accepted.
    assert_eq!(scratch.live(), Some(second()));
    assert_eq!(scratch.accepted(), Some(accepted(1, &first())));
    scratch.assert_blocked(&[
        Block::ExternalChange(id(&second())),
        Block::Conflict(conflict),
    ]);
    let decision = put(&later(), holding(&second()));
    assert_eq!(scratch.decide(&decision).unwrap(), accepted(2, &later()));
    assert!(scratch.has(&second()));
    scratch.assert_ready("after the race");
}

/// A removal at any moment of a save is never undone by itself.
#[test]
fn a_removed_file_is_not_brought_back_unasked() {
    let requests = requests("save");
    in_lanes(requests.len(), |index| {
        let scratch = Scratch::adopted();
        let result = raced("save", &scratch, index, |file| {
            // Gone already where Windows has no name for a moment.
            let _ = fs::remove_file(file);
        });
        let at = format!("removed at {index} {}: {result:?}", requests[index]);
        assert_eq!(scratch.live(), None, "{at}");
        assert!(scratch.blocks().contains(&Block::FileMissing), "{at}");
        assert!(scratch.has(&first()), "{at}");
        scratch.settle(&at);
    });
}

/// The loss that remains: a writer still holds the displaced file open and
/// writes after we have read it. See ../README.md.
#[test]
fn a_late_write_through_an_old_handle_is_lost() {
    use std::io::Seek;
    let scratch = Scratch::adopted();
    let mut writer = Some(
        fs::File::options()
            .write(true)
            .open(scratch.file())
            .unwrap(),
    );
    let mut exchanged = false;
    let hook = move |request: &Request| {
        exchanged |= request.name == "exchange";
        // The slot has been read and is about to be removed.
        if exchanged
            && request.name == "remove"
            && let Some(mut writer) =
                writer.take_if(|_| request.path.extension() != Some("tmp".as_ref()))
        {
            writer.rewind().unwrap();
            writer.write_all(&later()).unwrap();
        }
        Reply::Go
    };
    hooked(hook, || attempt("save", &scratch)).1.unwrap();
    assert_eq!(scratch.live(), Some(second()));
    assert!(!scratch.has(&later()));
    assert_eq!(scratch.blocks(), []);
    report("write through an old handle after the check: lost, not detected");
}
