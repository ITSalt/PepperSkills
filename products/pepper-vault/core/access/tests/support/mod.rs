//! Stand-ins for the neighbours, and a directory that goes away.
#![allow(dead_code)]
pub mod remote;

use pepper_vault_access::wire::{Answer, Call, Code, Request};
use pepper_vault_access::*;
use pepper_vault_codec::{Secret, Uuid};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

/// Invented. It stands for a value that must not appear anywhere.
pub const MARKER: &str = "INVENTED-c41f-value-of-a-secret";
pub const ATTEMPT: &str = "f83e37d8-66d4-4fd7-8cb4-aab4dac13b98";
pub const OTHER_ATTEMPT: &str = "0b0de0a5-31f2-4d8c-9a4e-5f5b8f1f7a10";

pub fn id(number: u32) -> String {
    format!("{number:08x}-ab20-4191-9694-a2c7d7a11ede")
}

pub fn address(text: &str) -> Address {
    text.parse().unwrap()
}

pub fn caller() -> Caller {
    Caller {
        source: Source::Session,
        account: "agent".into(),
        attempt: ATTEMPT.into(),
        task: "WP-APP-01".into(),
        actions: vec![
            address("vault://demo/stage/smoke"),
            address("vault://demo/dev/smoke"),
            // Allowed, but there is no such profile.
            address("vault://demo/stage/missing"),
        ],
    }
}

pub fn request(number: u32) -> Request {
    Request {
        id: id(number),
        task: "WP-APP-01".into(),
        attempt: ATTEMPT.into(),
        operation: Operation::Run,
        address: address("vault://demo/stage/smoke"),
    }
}

pub fn profile(text: &str) -> Profile {
    Profile {
        address: address(text),
        base: "work".into(),
        entry: Uuid([7; 16]),
        action: Action::Run {
            fields: vec![Field {
                name: "Password".into(),
                to: Delivery::Variable("DEMO_PASSWORD".into()),
            }],
            program: Program {
                path: "/opt/example/check".into(),
                fingerprint: Fingerprint([9; 32]),
                arguments: vec!["--quick".into()],
            },
        },
        rule: Rule::Ask,
    }
}

/// The same address and entry, with a call of an API.
pub fn api(text: &str) -> Profile {
    Profile {
        action: Action::Call {
            call: ApiCall {
                url: "https://api.example.com/health".into(),
                authorization: Authorization::Header("X-Key".into()),
                accepted: vec![200],
                private: false,
                field: "Password".into(),
            },
        },
        ..profile(text)
    }
}

/// The same address and entry, with a delivery of settings.
pub fn delivery(text: &str) -> Profile {
    Profile {
        action: Action::Deploy {
            deploy: Deployment {
                target: "invented-target".into(),
            },
        },
        ..profile(text)
    }
}

/// Everything around the controller, and what the tests change in it.
pub struct Around {
    pub caller: Mutex<Option<Caller>>,
    pub ended: AtomicBool,
    pub revision: Mutex<Option<String>>,
    pub gives: AtomicBool,
    pub outcome: Mutex<Outcome>,
    pub reply: Mutex<Reply>,
    pub called: Mutex<Vec<ApiCall>>,
    /// The names of the settings in the entry. Each has the marker as its value.
    pub settings: Mutex<Vec<String>>,
    pub delivered: Mutex<Vec<(String, Deployment, Vec<String>)>>,
    pub runs: AtomicUsize,
    pub received: Mutex<Vec<Vec<u8>>>,
    /// While it is closed, the executor waits.
    pub gate: (Mutex<bool>, Condvar),
    pub on_run: Mutex<Option<fn()>>,
    /// Happens once, while a request is being admitted.
    pub on_revision: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    pub running: AtomicU64,
    pub wall: AtomicU64,
}

impl Around {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            caller: Mutex::new(Some(caller())),
            ended: AtomicBool::new(false),
            revision: Mutex::new(Some("1".into())),
            gives: AtomicBool::new(true),
            outcome: Mutex::new(Outcome::Succeeded),
            reply: Mutex::new(Reply::Accepted),
            called: Mutex::default(),
            settings: Mutex::new(vec!["DEMO_TOKEN".into(), "DEMO_URL".into()]),
            delivered: Mutex::default(),
            runs: AtomicUsize::new(0),
            received: Mutex::default(),
            gate: (Mutex::new(true), Condvar::new()),
            on_run: Mutex::new(None),
            on_revision: Mutex::new(None),
            running: AtomicU64::new(1_000),
            wall: AtomicU64::new(1_800_000_000),
        })
    }

    pub fn parts(self: &Arc<Self>) -> Parts {
        Parts {
            subject: self.clone(),
            values: self.clone(),
            executor: self.clone(),
        }
    }

    pub fn runs(&self) -> usize {
        self.runs.load(Ordering::SeqCst)
    }

    pub fn pass(&self, seconds: u64) {
        self.running.fetch_add(seconds, Ordering::SeqCst);
        self.wall.fetch_add(seconds, Ordering::SeqCst);
    }

    pub fn open_gate(&self, open: bool) {
        *self.gate.0.lock().unwrap() = open;
        self.gate.1.notify_all();
    }
}

impl Subject for Around {
    fn identify(&self, _: &UnixStream) -> Option<Caller> {
        self.caller.lock().unwrap().clone()
    }

    fn active(&self, account: &str, attempt: &str) -> bool {
        assert_eq!((account, attempt), ("agent", ATTEMPT));
        !self.ended.load(Ordering::SeqCst)
    }
}

impl Values for Around {
    fn revision(&self, base: &str) -> Option<String> {
        assert_eq!(base, "work");
        let action = self.on_revision.lock().unwrap().take();
        if let Some(action) = action {
            action();
        }
        self.revision.lock().unwrap().clone()
    }

    fn take(&self, _: &str, revision: &str, entry: Uuid, fields: &[String]) -> Option<Vec<Secret>> {
        let settings = self.settings.lock().unwrap().clone();
        assert_eq!(entry, Uuid([7; 16]));
        assert!(fields == ["Password"] || fields == settings);
        let same = self.revision.lock().unwrap().as_deref() == Some(revision);
        let value = |_: &String| Secret::from(String::from(MARKER));
        (same && self.gives.load(Ordering::SeqCst)).then(|| fields.iter().map(value).collect())
    }

    fn settings(&self, _: &str, revision: &str, entry: Uuid) -> Option<Vec<String>> {
        assert_eq!(entry, Uuid([7; 16]));
        let same = self.revision.lock().unwrap().as_deref() == Some(revision);
        same.then(|| self.settings.lock().unwrap().clone())
    }
}

impl Executor for Around {
    fn run(&self, program: &Program, inputs: Vec<Input>) -> Outcome {
        self.runs.fetch_add(1, Ordering::SeqCst);
        assert_eq!(program.arguments, ["--quick"]);
        let values = inputs.iter().map(|input| input.value.expose().to_vec());
        self.received.lock().unwrap().extend(values);
        if let Some(action) = *self.on_run.lock().unwrap() {
            action();
        }
        let gate = self.gate.0.lock().unwrap();
        drop(self.gate.1.wait_while(gate, |open| !*open).unwrap());
        *self.outcome.lock().unwrap()
    }

    fn call(&self, call: &ApiCall, key: Secret) -> Reply {
        self.runs.fetch_add(1, Ordering::SeqCst);
        self.called.lock().unwrap().push(call.clone());
        self.received.lock().unwrap().push(key.expose().to_vec());
        *self.reply.lock().unwrap()
    }

    fn deliver(
        &self,
        request: &str,
        deploy: &Deployment,
        settings: Vec<(String, Secret)>,
    ) -> Delivered {
        self.runs.fetch_add(1, Ordering::SeqCst);
        let values = settings.iter().map(|(_, value)| value.expose().to_vec());
        self.received.lock().unwrap().extend(values);
        let names = settings.into_iter().map(|(name, _)| name).collect();
        let delivered = (request.into(), deploy.clone(), names);
        self.delivered.lock().unwrap().push(delivered);
        Delivered {
            outcome: *self.outcome.lock().unwrap(),
            reason: "an invented reason",
        }
    }
}

pub struct Directory(pub PathBuf);

impl Directory {
    /// Short, since the path of a socket has little room.
    pub fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let next = NEXT.fetch_add(1, Ordering::SeqCst);
        let name = format!("pva-{}-{next}", std::process::id());
        let path = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&path);
        let mut builder = std::fs::DirBuilder::new();
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder.create(&path).unwrap();
        Self(path)
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub struct World {
    pub around: Arc<Around>,
    pub controller: Arc<Controller>,
    pub directory: Directory,
}

pub fn open(directory: &Directory, around: &Arc<Around>) -> Arc<Controller> {
    let clock = around.clone();
    let time = move |clock: &AtomicU64| Duration::from_secs(clock.load(Ordering::SeqCst));
    let controller = Controller::open_with(&directory.0, around.parts(), move || {
        Moment::new(time(&clock.running), time(&clock.wall))
    });
    Arc::new(controller.unwrap())
}

impl World {
    /// Started, with one profile.
    pub fn new() -> Self {
        let (around, directory) = (Around::new(), Directory::new());
        let controller = open(&directory, &around);
        controller.start().unwrap();
        controller
            .save_profile(&profile("vault://demo/stage/smoke"))
            .unwrap();
        Self {
            around,
            controller,
            directory,
        }
    }

    pub fn ask(&self, request: Request) -> Result<State, Code> {
        self.call(&Call::Request(request))
    }

    pub fn status(&self, number: u32) -> Result<State, Code> {
        self.call(&Call::Status(id(number)))
    }

    pub fn call(&self, call: &Call) -> Result<State, Code> {
        match self.controller.answer(&caller(), call)? {
            Answer::Status { state, .. } => Ok(state),
            other => panic!("{other:?}"),
        }
    }
}
