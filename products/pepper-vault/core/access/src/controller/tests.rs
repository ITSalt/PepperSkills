//! The journal fails. This needs the connection, so it cannot be outside.
use super::*;
use crate::{Delivery, Environment, Field, Fingerprint, Program};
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
}

#[test]
fn nothing_is_given_without_an_entry_in_the_journal() {
    let directory = std::env::temp_dir().join(format!("pva-journal-{}", std::process::id()));
    let neighbours = Arc::new(Neighbours::default());
    let parts = Parts {
        subject: neighbours.clone(),
        values: neighbours.clone(),
        executor: neighbours.clone(),
    };
    let controller = Controller::open(&directory, parts).unwrap();
    controller.start().unwrap();
    let address = Address {
        project: "demo".into(),
        environment: Environment::Dev,
        name: "smoke".into(),
    };
    let profile = Profile {
        address: address.clone(),
        base: "work".into(),
        entry: Uuid([1; 16]),
        fields: vec![Field {
            name: "Password".into(),
            to: Delivery::Stdin,
        }],
        program: Program {
            path: "/opt/example/check".into(),
            fingerprint: Fingerprint([1; 32]),
            arguments: vec![],
        },
        rule: Rule::Ask,
    };
    controller.save_profile(&profile).unwrap();
    let request = Request {
        id: "dcc74e70-ab20-4191-9694-a2c7d7a11ede".into(),
        task: "T".into(),
        attempt: "A".into(),
        address: address.clone(),
    };
    let caller = Caller {
        account: "agent".into(),
        attempt: "A".into(),
        task: "T".into(),
        actions: vec![address],
    };
    let call = Call::Request(request.clone());
    controller.answer(&caller, &call).unwrap();
    let grant = controller.approve(&request.id).unwrap();
    let sql = |text: &str| controller.registry.lock().unwrap().execute_batch(text);
    sql("CREATE TEMP TRIGGER full BEFORE INSERT ON main.event
         BEGIN SELECT RAISE(ABORT, 'no space'); END")
    .unwrap();
    assert!(controller.run(grant).is_err());
    assert_eq!(neighbours.0.load(Ordering::SeqCst), 0);
    sql("DROP TRIGGER full").unwrap();
    let state = |state| Answer::Status {
        request: request.id.clone(),
        state,
    };
    // The approval was not spent either, and it runs out by itself.
    let status = controller.answer(&caller, &Call::Status(request.id.clone()));
    assert_eq!(status, Ok(state(State::Approved)));
    drop(controller);
    std::fs::remove_dir_all(directory).unwrap();
}
