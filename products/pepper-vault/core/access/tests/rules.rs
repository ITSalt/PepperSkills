//! What leads to an action, and what does not.
#![cfg(unix)]
mod support;

use pepper_vault_access::wire::{Call, Code, Request};
use pepper_vault_access::*;
use std::sync::atomic::Ordering;
use support::*;

/// After an approval, `spoil` must stop the action before any value is taken.
fn stopped_after_approval(spoil: impl Fn(&World), expected: State) {
    let world = World::new();
    assert_eq!(world.ask(request(1)), Ok(State::Pending));
    let grant = world.controller.approve(&id(1)).unwrap();
    assert_eq!(world.status(1), Ok(State::Approved));
    spoil(&world);
    assert_eq!(world.controller.run(grant), Ok(expected));
    assert_eq!(world.status(1), Ok(expected));
    assert_eq!(world.around.runs(), 0);
    assert!(world.around.received.lock().unwrap().is_empty());
}

/// Before an approval, `spoil` must end the request.
fn stopped_while_waiting(spoil: impl Fn(&World), expected: State) {
    let world = World::new();
    assert_eq!(world.ask(request(1)), Ok(State::Pending));
    spoil(&world);
    assert_eq!(world.status(1), Ok(expected));
    assert!(world.controller.waiting().unwrap().is_empty());
    let refused = world.controller.approve(&id(1)).unwrap_err();
    assert_eq!(refused, Error::State(expected));
    // The same request again brings nothing back.
    assert_eq!(world.ask(request(1)), Ok(expected));
    assert_eq!(world.around.runs(), 0);
}

fn cancel(world: &World) {
    let cancelled = world.call(&Call::Cancel(id(1)));
    assert_eq!(cancelled, Ok(State::Revoked));
}

fn program(profile: &mut Profile) -> &mut Program {
    match &mut profile.action {
        Action::Run { program, .. } => program,
        _ => panic!("no program"),
    }
}

fn fields(profile: &mut Profile) -> &mut Vec<Field> {
    match &mut profile.action {
        Action::Run { fields, .. } => fields,
        _ => panic!("no list of fields"),
    }
}

fn change_profile(world: &World) {
    let mut changed = profile("vault://demo/stage/smoke");
    program(&mut changed).arguments.push("--slow".into());
    world.controller.save_profile(&changed).unwrap();
}

#[test]
fn a_waiting_request_ends_without_an_action() {
    let deny = |world: &World| world.controller.deny(&id(1)).unwrap();
    stopped_while_waiting(deny, State::Denied);
    stopped_while_waiting(|world| world.around.pass(300), State::Expired);
    stopped_while_waiting(cancel, State::Revoked);
    stopped_while_waiting(change_profile, State::Revoked);
    let address = address("vault://demo/stage/smoke");
    let remove = |world: &World| world.controller.remove_profile(&address).unwrap();
    stopped_while_waiting(remove, State::Revoked);
    let close = |world: &World| world.controller.base_changed("work").unwrap();
    stopped_while_waiting(close, State::Revoked);
    let end = |world: &World| world.controller.attempt_ended(ATTEMPT).unwrap();
    stopped_while_waiting(end, State::Revoked);
    stopped_while_waiting(|world| world.controller.stop_all().unwrap(), State::Revoked);
}

#[test]
fn an_approval_is_checked_once_more() {
    stopped_after_approval(|world| world.around.pass(60), State::Expired);
    // The computer slept, and the clock was set back.
    let slept = |world: &World| {
        world.around.wall.fetch_add(60, Ordering::SeqCst);
    };
    stopped_after_approval(slept, State::Expired);
    let set_back = |world: &World| {
        world.around.running.fetch_add(60, Ordering::SeqCst);
        world.around.wall.fetch_sub(3600, Ordering::SeqCst);
    };
    stopped_after_approval(set_back, State::Expired);
    stopped_after_approval(cancel, State::Revoked);
    stopped_after_approval(change_profile, State::Revoked);
    stopped_after_approval(|world| world.controller.stop_all().unwrap(), State::Revoked);
    // Nobody told the controller about these three.
    let closed = |world: &World| *world.around.revision.lock().unwrap() = None;
    stopped_after_approval(closed, State::Revoked);
    let saved = |world: &World| *world.around.revision.lock().unwrap() = Some("2".into());
    stopped_after_approval(saved, State::Revoked);
    let ended = |world: &World| world.around.ended.store(true, Ordering::SeqCst);
    stopped_after_approval(ended, State::Revoked);
    // It closed in the instant after the last look.
    let late = |world: &World| world.around.gives.store(false, Ordering::SeqCst);
    stopped_after_approval(late, State::Failed);
}

#[test]
fn just_in_time_is_in_time() {
    let world = World::new();
    world.ask(request(1)).unwrap();
    world.around.pass(299);
    let grant = world.controller.approve(&id(1)).unwrap();
    world.around.pass(59);
    assert_eq!(world.controller.run(grant), Ok(State::Succeeded));
}

#[test]
fn what_cannot_be_asked_now() {
    let world = World::new();
    *world.around.revision.lock().unwrap() = None;
    assert_eq!(world.ask(request(1)), Err(Code::Locked));
    *world.around.revision.lock().unwrap() = Some("1".into());
    // The refusal has left nothing behind.
    assert_eq!(world.ask(request(1)), Ok(State::Pending));

    let mut denied = profile("vault://demo/dev/smoke");
    denied.rule = Rule::Deny;
    world.controller.save_profile(&denied).unwrap();
    let mut other = request(2);
    other.address = denied.address;
    assert_eq!(world.ask(other), Ok(State::Denied));

    world.controller.stop_all().unwrap();
    assert_eq!(world.ask(request(3)), Err(Code::Unavailable));
    world.controller.start().unwrap();
    for number in 10..26 {
        assert_eq!(world.ask(request(number)), Ok(State::Pending));
    }
    assert_eq!(world.ask(request(26)), Err(Code::Busy));
}

#[test]
fn a_session_that_ends_during_its_request_leaves_nothing_in_the_queue() {
    // The application says so, or only knows it when asked.
    for told in [true, false] {
        let world = World::new();
        let (controller, around) = (world.controller.clone(), world.around.clone());
        let end = move || match told {
            true => controller.attempt_ended(ATTEMPT).unwrap(),
            false => around.ended.store(true, Ordering::SeqCst),
        };
        *world.around.on_revision.lock().unwrap() = Some(Box::new(end));
        assert_eq!(world.ask(request(1)), Err(Code::Forbidden), "{told}");
        assert!(world.controller.waiting().unwrap().is_empty());
        assert_eq!(world.status(1), Err(Code::NotFound));
    }
}

#[test]
fn ten_copies_at_once_run_once() {
    let world = World::new();
    let approved = std::thread::scope(|scope| {
        let copies: Vec<_> = (0..10)
            .map(|_| {
                scope.spawn(|| {
                    world.ask(request(1)).unwrap();
                    // Every copy also finds an owner who confirms.
                    let grant = world.controller.approve(&id(1));
                    grant.is_ok_and(|grant| world.controller.run(grant) == Ok(State::Succeeded))
                })
            })
            .collect();
        let done = copies.into_iter().map(|copy| copy.join().unwrap());
        done.filter(|done| *done).count()
    });
    assert_eq!((approved, world.around.runs()), (1, 1));
    assert_eq!(world.ask(request(1)), Ok(State::Succeeded));
}

#[test]
fn one_number_is_one_request() {
    let world = World::new();
    world.ask(request(1)).unwrap();
    let mut other = request(1);
    other.address = address("vault://demo/dev/smoke");
    assert_eq!(world.ask(other), Err(Code::Conflict));
    let mut other = request(2);
    other.attempt = OTHER_ATTEMPT.into();
    assert_eq!(world.ask(other), Err(Code::Forbidden));
    let mut other = request(2);
    other.task = "WP-APP-02".into();
    assert_eq!(world.ask(other), Err(Code::Forbidden));
}

#[test]
fn an_unknown_result_blocks_the_address_until_the_owner_settles_it() {
    let world = World::new();
    *world.around.outcome.lock().unwrap() = Outcome::Unknown;
    world.ask(request(1)).unwrap();
    world.ask(request(2)).unwrap();
    let grant = world.controller.approve(&id(1)).unwrap();
    assert_eq!(world.controller.run(grant), Ok(State::Unknown));
    // Neither a new request nor one that waited already.
    assert_eq!(world.ask(request(3)), Err(Code::Busy));
    let grant = world.controller.approve(&id(2)).unwrap();
    assert_eq!(world.controller.run(grant), Ok(State::Revoked));
    assert_eq!(world.around.runs(), 1);

    let unsettled = world.controller.unsettled().unwrap();
    assert_eq!(unsettled.len(), 1);
    world
        .controller
        .settle(&unsettled[0].request, true)
        .unwrap();
    assert_eq!(world.status(1), Ok(State::Succeeded));
    assert_eq!(world.ask(request(3)), Ok(State::Pending));
    let again = world.controller.settle(&id(1), false);
    assert_eq!(again, Err(Error::State(State::Succeeded)));
}

#[test]
fn a_panic_of_the_executor_is_an_unknown_result() {
    let world = World::new();
    *world.around.on_run.lock().unwrap() = Some(|| panic!("invented"));
    world.ask(request(1)).unwrap();
    let grant = world.controller.approve(&id(1)).unwrap();
    assert_eq!(world.controller.run(grant), Ok(State::Unknown));
}

#[test]
fn the_owner_sees_the_whole_action_and_the_journal() {
    let world = World::new();
    world.ask(request(1)).unwrap();
    world.around.pass(20);
    let waiting = world.controller.waiting().unwrap();
    assert_eq!(waiting.len(), 1);
    assert_eq!(waiting[0].profile, profile("vault://demo/stage/smoke"));
    assert_eq!(waiting[0].seconds_left, 280);
    let asked = &waiting[0].asked;
    assert_eq!((&*asked.account, asked.at), ("agent", 1_800_000_000));
    let grant = world.controller.approve(&id(1)).unwrap();
    world.controller.run(grant).unwrap();

    let all = world.controller.journal(&Filter::default(), 100).unwrap();
    let states: Vec<_> = all.iter().rev().map(|event| event.state).collect();
    let expected = [
        None,
        Some(State::Pending),
        Some(State::Approved),
        Some(State::Executing),
        Some(State::Succeeded),
    ];
    assert_eq!(states, expected);
    let given = all[1].given.as_ref().unwrap();
    assert_eq!(
        (&*given.base, &given.fields[..]),
        ("work", &["Password".into()][..])
    );

    let count = |filter: Filter| world.controller.journal(&filter, 100).unwrap().len();
    let project = |name: &str| Filter {
        project: Some(name.into()),
        ..Filter::default()
    };
    assert_eq!((count(project("demo")), count(project("dem"))), (5, 0));
    let attempt = |attempt: &str| Filter {
        attempt: Some(attempt.into()),
        ..Filter::default()
    };
    assert_eq!(
        (count(attempt(ATTEMPT)), count(attempt(OTHER_ATTEMPT))),
        (4, 0)
    );
    let later = Filter {
        from: Some(1_800_000_001),
        ..Filter::default()
    };
    let earlier = Filter {
        to: Some(1_800_000_000),
        ..Filter::default()
    };
    assert_eq!((count(later), count(earlier)), (3, 2));
    let state = Filter {
        state: Some(State::Executing),
        ..Filter::default()
    };
    assert_eq!(count(state), 1);
}

#[test]
fn a_profile_that_cannot_work_is_refused() {
    let world = World::new();
    let refused = |change: fn(&mut Profile)| {
        let mut profile = profile("vault://demo/dev/smoke");
        change(&mut profile);
        let result = world.controller.save_profile(&profile);
        assert!(matches!(result, Err(Error::Invalid(_))), "{result:?}");
    };
    refused(|profile| profile.address.name = "Smoke".into());
    refused(|profile| fields(profile).clear());
    refused(|profile| program(profile).path = "check".into());
    refused(|profile| program(profile).arguments = vec!["a\0b".into()]);
    refused(|profile| fields(profile)[0].to = Delivery::Variable("LD_PRELOAD".into()));
    refused(|profile| fields(profile)[0].to = Delivery::Variable("lower".into()));
    refused(|profile| {
        let twice = fields(profile)[0].clone();
        fields(profile).push(twice);
    });
    // The address is one of dev.
    refused(|profile| profile.action = api("vault://demo/dev/smoke").action);
    assert_eq!(world.controller.profiles().unwrap().len(), 1);
}

fn call(number: u32) -> Request {
    Request {
        operation: Operation::Call,
        ..request(number)
    }
}

/// With a call of an API in place of the program.
fn with_api() -> World {
    let world = World::new();
    let profile = api("vault://demo/stage/smoke");
    world.controller.save_profile(&profile).unwrap();
    world
}

#[test]
fn a_call_gets_the_key_once_and_its_end_is_told_in_words() {
    for (reply, state, reason) in [
        (
            Reply::Accepted,
            State::Succeeded,
            "the server accepted the request",
        ),
        (
            Reply::Rejected,
            State::Failed,
            "the server refused the request",
        ),
        (Reply::NotSent, State::Failed, "the key was not sent"),
        (Reply::NoAnswer, State::Unknown, "no answer from the server"),
    ] {
        let world = with_api();
        *world.around.reply.lock().unwrap() = reply;
        assert_eq!(world.ask(call(1)), Ok(State::Pending));
        let shown = world.controller.waiting().unwrap()[0].profile.clone();
        let grant = world.controller.approve(&id(1)).unwrap();
        assert_eq!(world.controller.run(grant), Ok(state));
        assert_eq!(world.ask(call(1)), Ok(state));
        assert_eq!(world.around.runs(), 1);
        let called = world.around.called.lock().unwrap().clone();
        let [call] = &called[..] else {
            panic!("{called:?}")
        };
        assert_eq!(shown.action, Action::Call { call: call.clone() });
        let received = world.around.received.lock().unwrap().clone();
        assert_eq!(received, [MARKER.as_bytes()]);
        let journal = world.controller.journal(&Filter::default(), 9).unwrap();
        assert_eq!(journal[0].reason, reason);
        assert_eq!(journal[1].given.as_ref().unwrap().fields, ["Password"]);
        assert!(!format!("{journal:?}").contains(MARKER));
    }
}

#[test]
fn a_request_for_the_other_kind_of_action_finds_nothing() {
    let world = World::new();
    assert_eq!(world.ask(call(1)), Err(Code::NotFound));
    assert_eq!(world.ask(request(2)), Ok(State::Pending));
    // The same number for another operation is another request.
    assert_eq!(world.ask(call(2)), Err(Code::Conflict));

    let world = with_api();
    assert_eq!(world.ask(request(1)), Err(Code::NotFound));
    assert_eq!(world.ask(call(2)), Ok(State::Pending));
    assert_eq!(world.ask(request(2)), Err(Code::Conflict));
    // What waits for the call does not run the program that takes its place.
    let grant = world.controller.approve(&id(2)).unwrap();
    let program = profile("vault://demo/stage/smoke");
    world.controller.save_profile(&program).unwrap();
    assert_eq!(world.controller.run(grant), Ok(State::Revoked));
    // Nor does a changed call go anywhere.
    let mut changed = api("vault://demo/stage/smoke");
    world.controller.save_profile(&changed).unwrap();
    assert_eq!(world.ask(call(3)), Ok(State::Pending));
    let grant = world.controller.approve(&id(3)).unwrap();
    if let Action::Call { call } = &mut changed.action {
        call.url = "https://other.example.com/".into();
    }
    world.controller.save_profile(&changed).unwrap();
    assert_eq!(world.controller.run(grant), Ok(State::Revoked));
    assert_eq!(world.around.runs(), 0);
}

fn deploy(number: u32) -> Request {
    Request {
        operation: Operation::Deploy,
        ..request(number)
    }
}

#[test]
fn a_delivery_gets_every_setting_with_its_name_once() {
    for (outcome, state) in [
        (Outcome::Succeeded, State::Succeeded),
        (Outcome::Failed, State::Failed),
        (Outcome::Unknown, State::Unknown),
    ] {
        let world = World::new();
        let profile = delivery("vault://demo/stage/smoke");
        world.controller.save_profile(&profile).unwrap();
        *world.around.outcome.lock().unwrap() = outcome;
        assert_eq!(world.ask(request(1)), Err(Code::NotFound));
        assert_eq!(world.ask(deploy(1)), Ok(State::Pending));
        let waiting = world.controller.waiting().unwrap();
        assert_eq!(waiting[0].asked.operation, Operation::Deploy);
        assert_eq!(waiting[0].profile, profile);
        let grant = world.controller.approve(&id(1)).unwrap();
        assert_eq!(world.controller.run(grant), Ok(state));
        assert_eq!(world.ask(deploy(1)), Ok(state));
        assert_eq!(world.around.runs(), 1);
        let names = vec!["DEMO_TOKEN".to_owned(), "DEMO_URL".into()];
        let target = Deployment {
            target: "invented-target".into(),
        };
        let delivered = world.around.delivered.lock().unwrap().clone();
        assert_eq!(delivered, [(id(1), target, names.clone())]);
        let received = world.around.received.lock().unwrap().clone();
        assert_eq!(received, [MARKER.as_bytes(), MARKER.as_bytes()]);
        let journal = world.controller.journal(&Filter::default(), 9).unwrap();
        assert_eq!(journal[0].reason, "an invented reason");
        assert_eq!(journal[1].given.as_ref().unwrap().fields, names);
        assert!(!format!("{journal:?}").contains(MARKER));

        // What the server says later closes only what is unknown.
        let told = world.controller.settle_as(&id(1), true, "told later");
        assert_eq!(told.is_ok(), state == State::Unknown);
        if told.is_ok() {
            assert_eq!(world.status(1), Ok(State::Succeeded));
            let journal = world.controller.journal(&Filter::default(), 1).unwrap();
            assert_eq!(journal[0].reason, "told later");
            assert_eq!(world.ask(deploy(2)), Ok(State::Pending));
        }
        assert_eq!(world.around.runs(), 1);
    }
}

#[test]
fn an_entry_without_settings_or_of_another_revision_sends_nothing() {
    for (spoil, expected) in [
        (
            &(|world: &World| world.around.settings.lock().unwrap().clear()) as &dyn Fn(&World),
            State::Failed,
        ),
        (
            &|world: &World| *world.around.revision.lock().unwrap() = Some("2".into()),
            State::Revoked,
        ),
    ] {
        let world = World::new();
        let profile = delivery("vault://demo/stage/smoke");
        world.controller.save_profile(&profile).unwrap();
        assert_eq!(world.ask(deploy(1)), Ok(State::Pending));
        let grant = world.controller.approve(&id(1)).unwrap();
        spoil(&world);
        assert_eq!(world.controller.run(grant), Ok(expected));
        assert_eq!(world.around.runs(), 0);
    }
}

#[test]
fn each_kind_of_action_has_its_environments() {
    let world = World::new();
    let kinds: [fn(&str) -> Profile; 3] = [profile, api, delivery];
    let allowed = [
        [true, true, false],
        [false, true, false],
        [false, true, true],
    ];
    for (kind, allowed) in kinds.into_iter().zip(allowed) {
        for (environment, allowed) in ["dev", "stage", "prod"].into_iter().zip(allowed) {
            let profile = kind(&format!("vault://demo/{environment}/kinds"));
            let saved = world.controller.save_profile(&profile);
            assert_eq!(saved.is_ok(), allowed, "{profile:?}");
        }
    }
    let mut nowhere = delivery("vault://demo/prod/kinds");
    if let Action::Deploy { deploy } = &mut nowhere.action {
        deploy.target.clear();
    }
    assert!(world.controller.save_profile(&nowhere).is_err());
}
