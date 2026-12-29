use super::*;

/// Install the interruption and run one save. In a race, another program
/// replaces the file after the comparison.
pub fn child(mode: &str, scratch: &Scratch, mut cut: impl FnMut(&str) + 'static) {
    let target = scratch.target();
    let race = mode == "race";
    hook(move |step| {
        if race && step == "compared" {
            foreign_rename(&target);
        }
        cut(step);
    });
    let store = scratch.open();
    if mode != "recover" {
        let _ = store.save(&store.read().unwrap(), &new(), &whole);
    }
}

fn steps(mode: &str) -> Vec<String> {
    let scratch = Scratch::with_old();
    let (sender, receiver) = std::sync::mpsc::channel();
    child(mode, &scratch, move |step| {
        sender.send(step.to_owned()).unwrap();
    });
    HOOK.take();
    receiver.try_iter().collect()
}

/// Kill one child per step and collect one row for each.
fn each_step(mode: &str, row: impl Fn(usize, &str) -> String + Sync) {
    let steps = steps(mode);
    let rows = Mutex::new(Vec::new());
    in_lanes(steps.len(), |index| {
        let line = row(index + 1, &steps[index]);
        rows.lock().unwrap().push((index, line));
    });
    let mut rows = rows.into_inner().unwrap();
    assert_eq!(rows.len(), steps.len());
    rows.sort();
    let lines: Vec<_> = rows.into_iter().map(|(_, line)| line).collect();
    report(&format!(
        "{mode}: killed at each of {} steps\n\
         | step | file | copy of old | temporary names | file after reopening |\n\
         |---|---|---|---|---|\n{}",
        lines.len(),
        lines.join("\n")
    ));
}

/// Replace the random part of the names to keep the table readable.
fn shape(names: &[String]) -> String {
    let mut shapes: Vec<_> = names
        .iter()
        .map(|name| {
            let hidden = name.trim_start_matches(|c: char| c != '-');
            let end = name.rsplit_once('.').map_or("", |(_, end)| end);
            if name.starts_with(".pv-") {
                format!(".pv-*.{end}")
            } else if name.starts_with("save-") && hidden.len() == 17 {
                "save-*".into()
            } else {
                format!("private *.{end}")
            }
        })
        .collect();
    shapes.dedup();
    shapes.join(", ")
}

#[test]
fn a_kill_at_any_step_keeps_the_old_or_the_new_file() {
    each_step("plain", |index, step| {
        let scratch = Scratch::with_old();
        let mut running = Running::new("plain", &scratch, index);
        assert_eq!(running.wait("AT"), step);
        running.kill();

        let live = scratch.live();
        assert!(["old", "new"].contains(&live), "{step}: {live}");
        let copy = scratch.has_copy(&old());
        let unchanged = step.starts_with("target-") || step.starts_with("copy-");
        assert!(copy || (unchanged && live == "old"), "{step}: no copy");
        let left = shape(&scratch.leftovers());

        let store = scratch.open();
        let after = scratch.live();
        assert_eq!(after, live, "{step}: recovery changed the file");
        assert_eq!(store.conflicts().unwrap(), [], "{step}");
        scratch.assert_clean();
        let next = content("next", 50_000);
        store.save(&store.read().unwrap(), &next, &whole).unwrap();
        assert_eq!(fs::read(scratch.target()).unwrap(), next);
        scratch.assert_clean();
        format!("| {step} | {live} | {copy} | {left} | {after} |")
    });
}

#[test]
fn a_kill_during_a_race_keeps_every_version() {
    let edited = steps("race").iter().position(|step| step == "compared");
    let edited = edited.unwrap() + 1;
    each_step("race", |index, step| {
        let scratch = Scratch::with_old();
        let mut running = Running::new("race", &scratch, index);
        assert_eq!(running.wait("AT"), step);
        running.kill();
        let live = scratch.live();
        let copy = scratch.has_copy(&old());
        let left = shape(&scratch.leftovers());
        let store = scratch.open();
        scratch.assert_clean();
        let after = scratch.live();
        if index >= edited {
            assert!(["foreign", "new"].contains(&after), "{step}: {after}");
            for version in [old(), new(), foreign()] {
                assert!(scratch.has_copy(&version), "{step}: lost a version");
            }
            let conflicts = store.conflicts().unwrap();
            assert_eq!(conflicts.len(), 1, "{step}");
            assert_eq!(conflicts[0].theirs, [digest(&foreign())], "{step}");
            let base = store.read().unwrap();
            let blocked = store.save(&base, &old(), &whole);
            assert!(matches!(blocked, Err(Error::Unsettled)), "{step}");
        } else {
            assert_eq!(after, "old", "{step}");
        }
        format!("| {step} | {live} | {copy} | {left} | {after} |")
    });
}

/// Kill the recovery itself at each of its steps, then recover again.
#[test]
fn an_interrupted_recovery_can_be_repeated() {
    let cut = steps("race").iter().position(|step| step == "exchanged");
    let cut = cut.unwrap() + 1;
    let mut index = 0;
    loop {
        index += 1;
        let scratch = Scratch::with_old();
        let mut running = Running::new("race", &scratch, cut);
        running.wait("AT");
        running.kill();
        let mut running = Running::new("recover", &scratch, index);
        let mut line = String::new();
        let step = loop {
            line.clear();
            if running.1.read_line(&mut line).unwrap() == 0 {
                break None;
            }
            if let Some(step) = line.trim_end().strip_prefix("AT ") {
                break Some(step.to_owned());
            }
        };
        running.kill();
        let store = scratch.open();
        scratch.assert_clean();
        assert_eq!(scratch.live(), "new");
        assert!(scratch.has_copy(&foreign()), "{step:?}");
        let conflicts = store.conflicts().unwrap();
        assert_eq!(conflicts.len(), 1, "{step:?}");
        assert_eq!(conflicts[0].theirs, [digest(&foreign())], "{step:?}");
        if step.is_none() {
            break;
        }
    }
    assert!(index > 10, "recovery was not interrupted");
}

pub fn save_loop(scratch: &Scratch) {
    let store = scratch.open();
    say("READY");
    loop {
        for next in [new(), old()] {
            store.save(&store.read().unwrap(), &next, &whole).unwrap();
            say("SAVED");
        }
    }
}

/// Reaches points inside system calls that the steps above cannot.
#[test]
fn kills_at_arbitrary_moments_keep_a_whole_file() {
    let (absent, during) = (AtomicUsize::new(0), AtomicUsize::new(0));
    in_lanes(40, |round| {
        let scratch = Scratch::with_old();
        let mut running = Running::new("save-loop", &scratch, 0);
        running.wait("READY");
        // Spread the kills over two saves, whatever the speed of the disk.
        let start = Instant::now();
        running.wait("SAVED");
        pause(round, 2 * start.elapsed());
        running.kill();
        let live = scratch.live();
        if live == "missing" {
            absent.fetch_add(1, Ordering::Relaxed);
        } else {
            assert!(["old", "new"].contains(&live), "{live}");
        }
        during.fetch_add(
            usize::from(!scratch.leftovers().is_empty()),
            Ordering::Relaxed,
        );
        let store = scratch.open();
        assert!(["old", "new"].contains(&scratch.live()));
        assert_eq!(store.conflicts().unwrap(), []);
        scratch.assert_clean();
    });
    let absent = absent.into_inner();
    // Possible only inside ReplaceFile.
    assert!(absent == 0 || cfg!(windows));
    report(&format!(
        "saving, 40 kills at arbitrary moments, {} with temporary names present: \
         file absent {absent} times before reopening",
        during.into_inner()
    ));
}

/// The state inside ReplaceFile, built by hand so that every system checks
/// the recovery.
#[test]
fn recovery_restores_the_name_after_half_a_replacement() {
    for removed_later in [false, true] {
        let scratch = Scratch::with_old();
        drop(scratch.open());
        let slot = |end| scratch.shared().join(format!(".pv-0123456789abcdef.{end}"));
        let marker = [digest(&old()), digest(&new())].concat();
        fs::write(scratch.private().join("save-0123456789abcdef"), marker).unwrap();
        fs::rename(scratch.target(), slot("old")).unwrap();
        if !removed_later {
            fs::write(slot("new"), new()).unwrap();
        }
        let store = scratch.open();
        scratch.assert_clean();
        if removed_later {
            // The replacement had finished. Do not undo the removal.
            assert_eq!(scratch.live(), "missing");
            assert_eq!(store.conflicts().unwrap()[0].theirs, [[0; 32]; 0]);
            assert!(scratch.has_copy(&old()));
        } else {
            assert_eq!(scratch.live(), "old");
            assert_eq!(store.conflicts().unwrap(), []);
        }
    }
}

#[test]
fn one_writer_at_a_time() {
    let scratch = Scratch::with_old();
    let mut running = Running::new("hold", &scratch, 0);
    running.wait("HELD");
    let second = Store::open(&scratch.target(), &scratch.private());
    assert!(matches!(second, Err(Error::Busy)));
    running.kill();
    // The dead process no longer holds the lock.
    let store = scratch.open();
    let second = Store::open(&scratch.target(), &scratch.private());
    assert!(matches!(second, Err(Error::Busy)));
    drop(store);
    scratch.open();
    let other = scratch.shared().join("other.kdbx");
    // A child that another test is starting holds a copy of the released lock
    // until it runs its own program.
    let deadline = Instant::now() + Duration::from_secs(10);
    let second = loop {
        match Store::open(&other, &scratch.private()) {
            Err(Error::Busy) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10));
            }
            result => break result,
        }
    };
    assert!(matches!(second, Err(Error::WrongTarget)));
}
