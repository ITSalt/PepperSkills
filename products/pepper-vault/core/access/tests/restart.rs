//! The application ends in the middle, and who may open its file.
#![cfg(unix)]
mod support;

use pepper_vault_access::wire::{Call, Code};
use pepper_vault_access::*;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::Command;
use support::*;

const WHERE: &str = "PEPPER_VAULT_TEST_DIRECTORY";
const WHEN: &str = "PEPPER_VAULT_TEST_MOMENT";

/// Not a test of its own: the other ones start it as a process that dies.
#[test]
fn dies() {
    let Some(path) = std::env::var_os(WHERE) else {
        return;
    };
    let directory = std::mem::ManuallyDrop::new(Directory(path.into()));
    let around = Around::new();
    let controller = open(&directory, &around);
    controller.start().unwrap();
    controller
        .save_profile(&profile("vault://demo/stage/smoke"))
        .unwrap();
    for number in [1, 2] {
        let call = Call::Request(request(number));
        controller.answer(&caller(), &call).unwrap();
    }
    let grant = controller.approve(&id(1)).unwrap();
    if std::env::var(WHEN).unwrap() == "after" {
        *around.on_run.lock().unwrap() = Some(|| {
            fs::write(
                std::env::var_os(WHERE)
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .to_owned()
                    + "/ran",
                "",
            )
            .unwrap();
            std::process::abort()
        });
        let _ = controller.run(grant);
    }
    std::process::abort();
}

fn after_death(moment: &str) -> World {
    let directory = Directory::new();
    let status = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "dies"])
        .env(WHERE, &directory.0)
        .env(WHEN, moment)
        .output()
        .unwrap()
        .status;
    assert_eq!(
        std::os::unix::process::ExitStatusExt::signal(&status),
        Some(6)
    );
    assert_eq!(directory.0.join("ran").exists(), moment == "after");
    let around = Around::new();
    let controller = open(&directory, &around);
    controller.start().unwrap();
    World {
        around,
        controller,
        directory,
    }
}

#[test]
fn an_approval_that_was_not_spent_is_gone_after_a_restart() {
    let world = after_death("before");
    assert_eq!(world.status(1), Ok(State::Revoked));
    assert_eq!(world.status(2), Ok(State::Revoked));
    assert_eq!(world.ask(request(1)), Ok(State::Revoked));
    assert!(world.controller.approve(&id(1)).is_err());
    assert_eq!(world.around.runs(), 0);
    // Nothing has happened, so a new request is fine.
    assert_eq!(world.ask(request(3)), Ok(State::Pending));
}

#[test]
fn an_action_that_has_begun_is_unknown_after_a_restart() {
    let world = after_death("after");
    assert_eq!(world.status(1), Ok(State::Unknown));
    assert_eq!(world.status(2), Ok(State::Revoked));
    assert_eq!(world.ask(request(1)), Ok(State::Unknown));
    assert!(world.controller.approve(&id(1)).is_err());
    assert_eq!(world.ask(request(3)), Err(Code::Busy));
    assert_eq!(world.around.runs(), 0);
}

#[test]
fn only_one_process_and_only_the_owner_open_the_file() {
    let world = World::new();
    let file = world.directory.0.join("access.sqlite");
    let mode = fs::metadata(&file).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    let again = || Controller::open(&world.directory.0, world.around.parts()).err();
    assert!(matches!(again(), Some(Error::Unavailable(_))));

    let World {
        around,
        controller,
        directory,
    } = world;
    drop(controller);
    let again = || Controller::open(&directory.0, around.parts()).err();
    assert_eq!(again(), None);
    fs::set_permissions(&file, fs::Permissions::from_mode(0o640)).unwrap();
    assert_eq!(again(), Some(Error::Exposed));
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    fs::set_permissions(&directory.0, fs::Permissions::from_mode(0o777)).unwrap();
    assert_eq!(again(), Some(Error::Exposed));
    fs::set_permissions(&directory.0, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(&file, "not a registry, but long enough to be read as one").unwrap();
    assert_eq!(again(), Some(Error::Damaged));
}

/// `former.sqlite` was written by the version before there were calls of an API: one
/// action that is asked about, one that is denied, a request that has succeeded and one
/// that waited.
#[test]
fn the_file_of_the_former_version_opens_and_its_actions_run() {
    let directory = Directory::new();
    let file = directory.0.join("access.sqlite");
    fs::write(&file, include_bytes!("former.sqlite")).unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    let mut denied = profile("vault://demo/dev/smoke");
    denied.rule = Rule::Deny;
    if let Action::Run { fields, .. } = &mut denied.action {
        fields[0].to = Delivery::Stdin;
    }
    let mut around = Around::new();
    // The second time it is a file of this version.
    for number in [3, 4] {
        let controller = open(&directory, &around);
        controller.start().unwrap();
        let world = World {
            around: around.clone(),
            controller,
            directory: Directory(directory.0.clone()),
        };
        let known = world.controller.profiles().unwrap();
        assert_eq!(known, [denied.clone(), profile("vault://demo/stage/smoke")]);
        assert_eq!(world.ask(request(1)), Ok(State::Succeeded));
        assert_eq!(world.ask(request(2)), Ok(State::Revoked));
        assert_eq!(world.ask(request(number)), Ok(State::Pending));
        let grant = world.controller.approve(&id(number)).unwrap();
        assert_eq!(world.controller.run(grant), Ok(State::Succeeded));
        assert_eq!(world.around.runs(), 1);
        // Only the last one takes the directory away.
        let World { directory, .. } = world;
        std::mem::forget(directory);
        around = Around::new();
    }
}

/// `calls.sqlite` was written by the version before there were deliveries of settings: a
/// program and a call of an API, a call that was accepted and one that waited.
#[test]
fn the_file_of_the_version_with_calls_opens_and_its_actions_run() {
    let directory = Directory::new();
    let file = directory.0.join("access.sqlite");
    fs::write(&file, include_bytes!("calls.sqlite")).unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    let call = |number| wire::Request {
        operation: Operation::Call,
        ..request(number)
    };
    // The second time it is a file of this version.
    for (number, entries) in [(3, None), (5, Some(()))] {
        let around = Around::new();
        let controller = open(&directory, &around);
        controller.start().unwrap();
        let world = World {
            around,
            controller,
            directory: Directory(directory.0.clone()),
        };
        let mut known = vec![
            profile("vault://demo/dev/smoke"),
            api("vault://demo/stage/smoke"),
        ];
        if entries.is_some() {
            known.insert(1, delivery("vault://demo/prod/smoke"));
        }
        assert_eq!(world.controller.profiles().unwrap(), known);
        assert_eq!(world.ask(call(1)), Ok(State::Succeeded));
        assert_eq!(world.ask(call(2)), Ok(State::Revoked));
        let program = wire::Request {
            address: address("vault://demo/dev/smoke"),
            ..request(number)
        };
        for request in [program, call(number + 1)] {
            let id = request.id.clone();
            assert_eq!(world.ask(request), Ok(State::Pending));
            let grant = world.controller.approve(&id).unwrap();
            assert_eq!(world.controller.run(grant), Ok(State::Succeeded));
        }
        assert_eq!(world.around.runs(), 2);
        let journal = world.controller.journal(&Filter::default(), 99).unwrap();
        let accepted = |event: &&Event| event.reason == "the server accepted the request";
        assert_eq!(
            journal.iter().filter(accepted).count() as u32,
            number / 2 + 1
        );
        let new = delivery("vault://demo/prod/smoke");
        world.controller.save_profile(&new).unwrap();
        // Only the last one takes the directory away.
        let World { directory, .. } = world;
        std::mem::forget(directory);
    }
}
