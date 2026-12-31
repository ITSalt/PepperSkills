//! The registry cannot be written. This needs the connection, so it cannot be outside.
use super::*;
use crate::{ApiCall, Delivery, Environment, Field, Fingerprint, Operation, Program};
use pepper_vault_codec::{Secret, Uuid};
use std::os::unix::net::UnixStream;
use std::sync::atomic::AtomicUsize;

#[derive(Default)]
struct Neighbours(AtomicUsize);

impl Subject for Neighbours {
    fn identify(&self, _: &UnixStream) -> Option<Caller> {
        None
    }
    fn active(&self, _: &str, _: &str) -> bool {
        true
    }
}

impl Values for Neighbours {
    fn revision(&self, _: &str) -> Option<String> {
        Some("1".into())
    }
    fn take(&self, _: &str, _: &str, _: Uuid, _: &[String]) -> Option<Vec<Secret>> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Some(vec![Secret::from(vec![1])])
    }
}

impl Executor for Neighbours {
    fn run(&self, _: &Program, _: Vec<Input>) -> Outcome {
        self.0.fetch_add(1, Ordering::SeqCst);
        Outcome::Succeeded
    }
    fn call(&self, _: &ApiCall, _: Secret) -> Reply {
        self.0.fetch_add(1, Ordering::SeqCst);
        Reply::Accepted
    }
}

struct Setup {
    controller: Controller,
    neighbours: Arc<Neighbours>,
    directory: std::path::PathBuf,
}

const IDS: [&str; 3] = [
    "00000001-ab20-4191-9694-a2c7d7a11ede",
    "00000002-ab20-4191-9694-a2c7d7a11ede",
    "00000003-ab20-4191-9694-a2c7d7a11ede",
];

fn address() -> Address {
    Address {
        project: "demo".into(),
        environment: Environment::Dev,
        name: "smoke".into(),
    }
}

impl Setup {
    fn new(name: &str) -> Self {
        let name = format!("pva-{name}-{}", std::process::id());
        let directory = std::env::temp_dir().join(name);
        let neighbours = Arc::new(Neighbours::default());
        let parts = Parts {
            subject: neighbours.clone(),
            values: neighbours.clone(),
            executor: neighbours.clone(),
        };
        let controller = Controller::open(&directory, parts).unwrap();
        controller.start().unwrap();
        let profile = Profile {
            address: address(),
            base: "work".into(),
            entry: Uuid([1; 16]),
            action: Action::Run {
                fields: vec![Field {
                    name: "Password".into(),
                    to: Delivery::Stdin,
                }],
                program: Program {
                    path: "/opt/example/check".into(),
                    fingerprint: Fingerprint([1; 32]),
                    arguments: vec![],
                },
            },
            rule: Rule::Ask,
        };
        controller.save_profile(&profile).unwrap();
        Self {
            controller,
            neighbours,
            directory,
        }
    }

    fn call(&self, call: &Call) -> Result<State, Code> {
        let caller = Caller {
            source: Source::Session,
            account: "agent".into(),
            attempt: "A".into(),
            task: "T".into(),
            actions: vec![address()],
        };
        match self.controller.answer(&caller, call)? {
            Answer::Status { state, .. } => Ok(state),
            other => panic!("{other:?}"),
        }
    }

    fn ask(&self, id: &str) -> Result<State, Code> {
        self.call(&Call::Request(Request {
            id: id.into(),
            task: "T".into(),
            attempt: "A".into(),
            operation: Operation::Run,
            address: address(),
        }))
    }

    fn status(&self, id: &str) -> Result<State, Code> {
        self.call(&Call::Status(id.into()))
    }

    fn writable(&self, writable: bool) {
        let text = if writable {
            "DROP TRIGGER full"
        } else {
            "CREATE TEMP TRIGGER full BEFORE INSERT ON main.event
             BEGIN SELECT RAISE(ABORT, 'no space'); END"
        };
        self.controller.lock().execute_batch(text).unwrap();
    }

    /// How often a value was taken or a program was run.
    fn calls(&self) -> usize {
        self.neighbours.0.load(Ordering::SeqCst)
    }
}

impl Drop for Setup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}

#[test]
fn nothing_is_given_without_an_entry_in_the_journal() {
    let setup = Setup::new("journal");
    setup.ask(IDS[0]).unwrap();
    let grant = setup.controller.approve(IDS[0]).unwrap();
    setup.writable(false);
    assert!(setup.controller.run(grant).is_err());
    assert_eq!(setup.calls(), 0);
    setup.writable(true);
    // The approval was not spent either, and it runs out by itself.
    assert_eq!(setup.status(IDS[0]), Ok(State::Approved));
}

#[test]
fn a_stop_that_cannot_be_written_stops_all_the_same() {
    let setup = Setup::new("stop");
    let controller = &setup.controller;
    for id in &IDS[..2] {
        setup.ask(id).unwrap();
    }
    let grant = controller.approve(IDS[0]).unwrap();
    setup.writable(false);
    assert!(controller.stop_all().is_err());
    setup.writable(true);

    // Both are still in the registry as they were, and neither gets further.
    assert_eq!(setup.status(IDS[0]), Ok(State::Approved));
    assert_eq!(setup.ask(IDS[2]), Err(Code::Unavailable));
    assert_eq!(controller.run(grant), Ok(State::Revoked));
    assert_eq!(setup.status(IDS[1]), Ok(State::Pending));
    // The next start does not bring the other one back.
    controller.start().unwrap();
    assert_eq!(setup.status(IDS[1]), Ok(State::Revoked));
    assert_eq!(setup.ask(IDS[2]), Ok(State::Pending));
    // A start that changes nothing leaves the queue alone.
    controller.start().unwrap();
    assert_eq!(setup.status(IDS[2]), Ok(State::Pending));
    assert_eq!(setup.calls(), 0);
}

const CLAIMED: &str = "f83e37d8-66d4-4fd7-8cb4-aab4dac13b98";

/// Somebody on a server, over this connection.
fn on_server(connection: i64) -> Caller {
    Caller {
        source: Source::Server {
            name: "one".into(),
            connection,
        },
        account: "agent".into(),
        attempt: String::new(),
        task: String::new(),
        actions: vec![address()],
    }
}

fn claim(setup: &Setup, caller: &Caller, number: usize, attempt: &str) -> Result<State, Code> {
    let request = Request {
        id: format!("{number:08x}-ab20-4191-9694-a2c7d7a11ede"),
        task: "T".into(),
        attempt: attempt.into(),
        operation: Operation::Run,
        address: address(),
    };
    match setup.controller.answer(caller, &Call::Request(request))? {
        Answer::Status { state, .. } => Ok(state),
        other => panic!("{other:?}"),
    }
}

#[test]
fn what_an_agent_on_a_server_claims_changes_nothing() {
    let setup = Setup::new("claims");
    let caller = on_server(setup.controller.connection_began());
    assert_eq!(claim(&setup, &caller, 0, CLAIMED), Ok(State::Pending));
    assert_eq!(claim(&setup, &caller, 0, IDS[0]), Err(Code::Conflict));
    // Another attempt gives no more room.
    for number in 1..WAITING {
        assert_eq!(claim(&setup, &caller, number, IDS[0]), Ok(State::Pending));
    }
    assert_eq!(claim(&setup, &caller, WAITING, IDS[1]), Err(Code::Busy));
    // Neither another account nor a session of this computer finds them.
    let mut other = caller.clone();
    other.account = "other".into();
    assert_eq!(claim(&setup, &other, 0, CLAIMED), Err(Code::NotFound));
    let id = "00000000-ab20-4191-9694-a2c7d7a11ede";
    assert_eq!(setup.status(id), Err(Code::NotFound));
}

#[test]
fn the_end_of_a_session_leaves_the_requests_of_a_server_alone() {
    let setup = Setup::new("ended");
    let controller = &setup.controller;
    let caller = on_server(controller.connection_began());
    // Both name the attempt `A`.
    assert_eq!(claim(&setup, &caller, 1, "A"), Ok(State::Pending));
    assert_eq!(claim(&setup, &caller, 2, "A"), Ok(State::Pending));
    assert_eq!(setup.ask(IDS[2]), Ok(State::Pending));
    let grant = controller.approve(IDS[0]).unwrap();
    controller.attempt_ended("A").unwrap();
    assert_eq!(setup.status(IDS[2]), Ok(State::Revoked));
    let waiting = controller.waiting().unwrap();
    assert_eq!(waiting.len(), 1);
    assert_eq!(waiting[0].asked.request, IDS[1]);
    assert_eq!(controller.run(grant), Ok(State::Succeeded));
    assert_eq!(claim(&setup, &caller, 4, "A"), Ok(State::Pending));
}

#[test]
fn a_connection_that_has_ended_brings_nothing_more() {
    let setup = Setup::new("connections");
    let controller = &setup.controller;
    let (first, second) = (controller.connection_began(), controller.connection_began());
    assert_eq!(
        claim(&setup, &on_server(first), 1, CLAIMED),
        Ok(State::Pending)
    );
    assert_eq!(
        claim(&setup, &on_server(second), 2, CLAIMED),
        Ok(State::Pending)
    );
    let grant = controller.approve(IDS[0]).unwrap();
    setup.writable(false);
    assert!(controller.connection_ended(first).is_err());
    setup.writable(true);
    // It could not be written down, and it holds all the same.
    assert_eq!(controller.run(grant), Ok(State::Revoked));
    assert_eq!(
        claim(&setup, &on_server(first), 3, CLAIMED),
        Err(Code::Forbidden)
    );
    assert_eq!(controller.waiting().unwrap().len(), 1);
    assert_eq!(setup.calls(), 0);

    // The numbers go on after a restart.
    let last = controller.within(|tx, _| registry::last_connection(tx));
    assert_eq!(last, Ok(second));
}
