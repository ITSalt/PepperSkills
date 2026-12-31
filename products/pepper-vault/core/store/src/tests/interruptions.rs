//! A kill before every request that changes the disk, and after the last.
use super::*;

test_each! { killed_anywhere:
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

/// Leaves it usable or blocked, whatever the step was.
fn killed_anywhere(mode: &str) {
    let requests = requests(mode);
    let mut stops: Vec<_> = requests
        .iter()
        .enumerate()
        .filter(|(_, request)| !request.only_looks())
        .map(|(index, request)| (index + 1, request.to_string()))
        .collect();
    assert!(!stops.is_empty(), "{mode}");
    stops.push((usize::MAX, "end".into()));
    let rows = Mutex::new(Vec::new());
    in_lanes(stops.len(), |round| {
        let (step, request) = &stops[round];
        let scratch = prepared(mode);
        let before = Before::of(mode, &scratch);
        let mut running = Running::new(mode, &scratch, *step);
        assert_eq!(&running.wait("AT"), request, "{mode}");
        running.kill();
        let at = format!("{mode}, killed at {round} {request}");
        let blocks = before.assert_kept(mode, &scratch, &at);
        if mode == "change key" {
            backups::assert_one_phrase(&scratch, &at);
        }
        if mode == "back up" {
            backups::assert_whole_or_nothing(&scratch, &at);
        }
        if mode == "recover" {
            // Every version of the interrupted race, each time.
            for version in [first(), second(), foreign()] {
                assert!(scratch.has(&version), "{at}");
            }
            let open = |block: &Block| matches!(block, Block::Conflict(_));
            assert!(blocks.iter().any(open), "{at}: {blocks:?}");
        }
        let file = match scratch.live() {
            None => "missing",
            Some(live) if live == first() => "first",
            Some(live) if live == second() => "second",
            Some(live) if live == rekeyed() => "new phrase",
            Some(live) if live == foreign() => "foreign",
            Some(_) => panic!("{at}: torn"),
        };
        let revision = scratch.accepted().map_or(0, |accepted| accepted.revision);
        let state = match &blocks[..] {
            [] => "ready".to_owned(),
            blocks => blocks.iter().map(short).collect::<Vec<_>>().join(", "),
        };
        scratch.settle(&at);
        let row = format!("| {request} | {file} | {revision} | {state} |");
        rows.lock().unwrap().push((round, row));
    });
    let mut rows = rows.into_inner().unwrap();
    rows.sort();
    let rows: Vec<_> = rows.into_iter().map(|(_, row)| row).collect();
    report(&format!(
        "{mode}: killed before each of {} changes of the disk and at the end\n\
         | before | file | revision | state |\n|---|---|---|---|\n{}",
        rows.len() - 1,
        rows.join("\n")
    ));
}

fn short(block: &Block) -> String {
    let text = format!("{block:?}");
    let end = text.find(['(', '{', ' ']).unwrap_or(text.len());
    text[..end].to_owned()
}

/// The state inside ReplaceFile, built by hand so that every system checks
/// the recovery.
#[test]
fn half_a_replacement_is_undone() {
    for removed_later in [false, true] {
        let scratch = Scratch::adopted();
        let slot = |end| {
            let name = format!(".pv-0123456789abcdef.{end}");
            scratch.file().with_file_name(name)
        };
        let marker = [id(&first()).0, id(&second()).0].concat();
        fs::write(scratch.state().join("store/save-0123456789abcdef"), marker).unwrap();
        fs::rename(scratch.file(), slot("old")).unwrap();
        if !removed_later {
            fs::write(slot("new"), second()).unwrap();
        }
        let blocks = scratch.blocks();
        if removed_later {
            // The replacement had finished. Do not undo the removal.
            assert_eq!(scratch.live(), None);
            assert!(
                matches!(&blocks[..], [Block::FileMissing, Block::Conflict(_)]),
                "{blocks:?}"
            );
        } else {
            assert_eq!(scratch.live(), Some(first()));
            assert_eq!(blocks, []);
        }
        scratch.assert_clean("half");
        scratch.settle("half");
    }
}

/// The second writer is refused while the first lives, whatever the first
/// was doing, and takes over what a killed one left.
#[test]
fn one_writer_at_a_time() {
    let scratch = Scratch::adopted();
    let mut running = Running::new("hold", &scratch, 0);
    running.wait("HELD");
    let before = scratch.everything();
    let refused = |scratch: &Scratch| match scratch.try_open() {
        Err(Error::Blocked(blocks)) => assert_eq!(blocks, [Block::Busy]),
        Err(error) => panic!("{error}"),
        Ok(_) => panic!("a second writer"),
    };
    refused(&scratch);
    assert!(matches!(scratch.set_up(), Err(Error::AlreadySetUp)));
    assert_eq!(scratch.everything(), before);
    running.kill();

    // The first one dies in the middle of a save: its files are there, and
    // its lock is not.
    let step = requests("save")
        .iter()
        .position(|request| request.name == "exchange");
    let mut running = Running::new("save", &scratch, step.unwrap() + 1);
    running.wait("AT exchange");
    let during = scratch.everything();
    assert_ne!(during, before);
    refused(&scratch);
    assert_eq!(scratch.everything(), during);
    running.kill();
    let vault = scratch.open();
    let recovered = scratch.everything();
    refused(&scratch);
    assert_eq!(scratch.everything(), recovered);
    drop(vault);
    assert_eq!(scratch.live(), Some(first()));
    scratch.assert_ready("after the first writer");
}

/// A process died while it wrote the new version. Recovery cannot tell a part
/// of it from another version, so it keeps what is there, whatever that is.
#[test]
fn an_unfinished_draft_is_kept_before_it_goes() {
    for draft in [vec![], second(), later()] {
        let scratch = Scratch::adopted();
        let marker = [id(&first()).0, id(&second()).0].concat();
        fs::write(scratch.state().join("store/save-0123456789abcdef"), marker).unwrap();
        let slot = scratch.file().with_file_name(".pv-0123456789abcdef.tmp");
        fs::write(slot, &draft).unwrap();
        // Nobody has to decide about it.
        assert_eq!(scratch.blocks(), []);
        assert!(scratch.has(&draft));
        scratch.assert_ready("a draft");
    }
}
