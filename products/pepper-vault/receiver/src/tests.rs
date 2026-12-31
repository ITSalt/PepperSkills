use super::*;
use std::fs::{self, File};
use std::io::{Cursor, Write};
use std::process::Command;
use std::time::Duration;

const FIRST: Sender = Sender(1);
const SECOND: Sender = Sender(2);
const ID: &str = "00000000-0000-4000-8000-000000000001";
const NEXT: &str = "00000000-0000-4000-8000-000000000002";
const PATH: &str = "/service/config";
const MARKER: &str = "SYNTHETIC_VALUE_57bf412";
const APPLIED: Receipt = Receipt {
    outcome: Outcome::Applied,
    revision: 8,
};

struct Sandbox(PathBuf);

impl Sandbox {
    fn new() -> Self {
        let mut nonce = [0; 16];
        getrandom::fill(&mut nonce).unwrap();
        let root = std::env::temp_dir().join(format!("receiver-{:x}", u128::from_be_bytes(nonce)));
        fs::create_dir(&root).unwrap();
        fs::create_dir(root.join("client")).unwrap();
        File::create(root.join("effects")).unwrap();
        let sandbox = Self(root);
        register(&sandbox.receiver(), 7).unwrap();
        sandbox
    }

    fn receiver(&self) -> Receiver {
        Receiver::new(&self.0)
    }

    fn client(&self) -> Client {
        Client::new(self.0.join("client"))
    }

    fn target(&self) -> Target {
        let mut state: State = Journal::lock(&self.0).unwrap().load().unwrap();
        state.targets.remove(PATH).unwrap()
    }

    fn effects(&self) -> u64 {
        fs::metadata(self.0.join("effects")).unwrap().len()
    }

    fn cut(&self, step: &str, mode: &str) {
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "tests::delivery_child", "--nocapture"])
            .env("RECEIVER_TEST_DIR", &self.0)
            .env("RECEIVER_TEST_CUT", step)
            .env("RECEIVER_TEST_MODE", mode)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(77), "{step}");
        sanitized(&output.stdout);
        sanitized(&output.stderr);
        for dir in [&self.0, &self.0.join("client")] {
            for entry in fs::read_dir(dir).unwrap() {
                let entry = entry.unwrap();
                if entry.file_type().unwrap().is_file() {
                    sanitized(&fs::read(entry.path()).unwrap());
                }
            }
        }
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn register(receiver: &Receiver, revision: u64) -> Result<()> {
    receiver.register(&[
        Registration {
            path: PATH,
            aliases: &["service", "alias"],
            revision,
        },
        Registration {
            path: "/other/config",
            aliases: &["other"],
            revision,
        },
    ])
}

fn sanitized(data: &[u8]) {
    assert!(!data.windows(MARKER.len()).any(|b| b == MARKER.as_bytes()));
}

fn plan(receiver: &Receiver) -> Plan {
    receiver.plan(FIRST, "service", ID, &["NAME"]).unwrap()
}

fn wire(plan: &Plan) -> String {
    serde_json::json!({
        "version": "1",
        "request_id": plan.ticket.request_id,
        "target_id": plan.ticket.target_id,
        "generation": plan.ticket.generation,
        "expected_revision": plan.expected_revision,
        "values": {"NAME": MARKER},
    })
    .to_string()
}

fn frame(plan: &Plan) -> Frame {
    Frame::read(wire(plan).as_bytes()).unwrap()
}

fn forbidden(_: &str, _: u64, _: &Values) -> Option<Outcome> {
    panic!("unexpected application")
}

// Invoked in a fresh test process. Exit without unwinding at each boundary.
// The separate synced byte counter is the effect, independent of either log.
#[test]
fn delivery_child() {
    // Also run once to completion so the output check covers actual receipts.
    let Some(dir) = std::env::var_os("RECEIVER_TEST_DIR") else {
        let sandbox = Sandbox::new();
        sandbox.cut("complete", "apply");
        assert_eq!(sandbox.client().result(), Ok(Some(APPLIED)));
        assert_eq!(sandbox.effects(), 1);
        return;
    };
    let root = PathBuf::from(dir);
    let receiver = Receiver::new(&root);
    let client = Client::new(root.join("client"));
    let mode = std::env::var("RECEIVER_TEST_MODE").unwrap();
    if mode == "register" {
        register(&receiver, 7).unwrap();
        panic!("registration checkpoint did not fire");
    }
    if mode == "resume" {
        client.resume(&receiver, FIRST).unwrap();
        panic!("recovery checkpoint did not fire");
    }
    let plan = plan(&receiver);
    if mode == "close" {
        assert_eq!(
            receiver.apply(FIRST, frame(&plan), |_, _, _| None),
            Err(Error::Unknown)
        );
        receiver
            .close(
                FIRST,
                &plan.ticket,
                Evidence {
                    outcome: Outcome::Rejected,
                    observed_revision: 7,
                },
            )
            .unwrap();
        panic!("closure checkpoint did not fire");
    }
    let response = client.send(
        &receiver,
        FIRST,
        frame(&plan),
        move |path, revision, values| {
            assert_eq!((path, revision), (PATH, 7));
            assert!(values["NAME"] == MARKER);
            if mode == "reject" {
                return Some(Outcome::Rejected);
            }
            let mut counter = File::options()
                .append(true)
                .open(root.join("effects"))
                .unwrap();
            counter.write_all(b"+").unwrap();
            counter.sync_all().unwrap();
            Some(Outcome::Applied)
        },
    );
    println!("{response:?}");
    let invalid = wire(&plan).replace(r#""version":"1""#, r#""version":"2""#);
    println!("{:?}", Frame::read(invalid.as_bytes()).err().unwrap());
    journal::checkpoint("complete");
    panic!("checkpoint did not fire");
}

#[test]
fn restart_at_each_boundary_checks_both_journals_and_effect_independently() {
    use Phase::*;
    for (mode, expected, completed, count) in [
        ("apply", APPLIED, Applied, 1),
        (
            "reject",
            Receipt {
                outcome: Outcome::Rejected,
                revision: 7,
            },
            Rejected,
            0,
        ),
    ] {
        let acked = Acknowledged(expected.outcome);
        // Step, durable phase, effect count, client journal exists, client has result.
        for (step, phase, effects, pending, recorded) in [
            ("planned-staged", None, 0, false, false),
            ("planned-renamed", None, 0, false, false),
            ("planned", None, 0, false, false),
            ("pending-staged", None, 0, false, false),
            ("pending-renamed", None, 0, true, false),
            ("pending", None, 0, true, false),
            ("prepared-staged", None, 0, true, false),
            ("prepared-renamed", Some(Prepared), 0, true, false),
            ("prepared", Some(Prepared), 0, true, false),
            ("effect", Some(Prepared), count, true, false),
            ("receipt-staged", Some(Prepared), count, true, false),
            ("receipt-renamed", Some(completed), count, true, false),
            ("receipt", Some(completed), count, true, false),
            ("response", Some(completed), count, true, false),
            ("recorded-staged", Some(completed), count, true, false),
            ("recorded-renamed", Some(completed), count, true, true),
            ("recorded", Some(completed), count, true, true),
            ("acknowledged-staged", Some(completed), count, true, true),
            ("acknowledged-renamed", Some(acked), count, true, true),
            ("acknowledged", Some(acked), count, true, true),
            ("ack-response", Some(acked), count, true, true),
            ("done-staged", Some(acked), count, true, true),
            ("done-renamed", Some(acked), count, true, true),
            ("done", Some(acked), count, true, true),
        ] {
            let sandbox = Sandbox::new();
            let receiver = sandbox.receiver();
            let epoch = receiver.open().unwrap().1.epoch;
            let ticket = Ticket {
                target_id: "service".into(),
                request_id: ID.into(),
                generation: format!("{epoch}-1"),
            };
            sandbox.cut(step, mode);
            let target = sandbox.target();
            assert_eq!(target.records.len(), usize::from(phase.is_some()), "{step}");
            assert_eq!(target.records.last().map(|r| r.phase), phase, "{step}");
            assert_eq!(target.sequence, u64::from(phase.is_some()), "{step}");
            assert_eq!(
                target.plans.len(),
                usize::from(phase.is_none() && step != "planned-staged"),
                "{step}"
            );
            if let Some(record) = target.records.last() {
                assert!(record.intent.matches(FIRST, &ticket), "{step}");
                assert_eq!(record.intent.expected_revision, 7);
            }
            let blocked = matches!(phase, Some(Prepared | Applied | Rejected));
            assert_eq!(target.blocked(), blocked, "{step}");
            let receipt = receiver.receipt(FIRST, &ticket);
            match phase {
                None => assert_eq!(receipt, Err(Error::NotFound), "{step}"),
                Some(Prepared) => assert_eq!(receipt, Err(Error::Unknown), "{step}"),
                _ => assert_eq!(receipt, Ok(expected), "{step}"),
            }
            assert_eq!(
                target.revision,
                if receipt.is_ok() {
                    expected.revision
                } else {
                    7
                },
                "{step}"
            );
            assert_eq!(sandbox.effects(), effects, "{step}");
            let client = sandbox.client();
            let local = client.result();
            if !pending {
                assert_eq!(local, Err(Error::MissingJournal));
            } else {
                assert_eq!(local, Ok(recorded.then_some(expected)), "{step}");
            }
            if blocked {
                assert_eq!(
                    receiver.plan(SECOND, "alias", NEXT, &["NAME"]),
                    Err(Error::Busy)
                );
            }
            if pending {
                assert_eq!(client.resume(&receiver, FIRST), receipt, "{step}");
                assert_eq!(sandbox.target().blocked(), phase == Some(Prepared));
                assert_eq!(sandbox.effects(), effects);
                if receipt.is_ok() {
                    assert_eq!(client.result(), Ok(Some(expected)));
                    assert_eq!(client.resume(&receiver, FIRST), Ok(expected));
                }
            }
        }
    }
}

#[test]
fn four_part_key_and_canonical_barrier_survive_late_and_repeated_acks() {
    let sandbox = Sandbox::new();
    let receiver = sandbox.receiver();
    let first = plan(&receiver);
    let competing = receiver.plan(SECOND, "alias", NEXT, &["NAME"]).unwrap();
    assert_eq!(
        receiver.apply(FIRST, frame(&first), |_, _, _| Some(Outcome::Applied)),
        Ok(APPLIED)
    );
    assert_eq!(
        receiver.apply(SECOND, frame(&competing), forbidden),
        Err(Error::Busy)
    );
    assert_eq!(receiver.apply(FIRST, frame(&first), forbidden), Ok(APPLIED));
    let key = &first.ticket;
    let mut other_path = key.clone();
    other_path.target_id = "other".into();
    let mut other_generation = key.clone();
    other_generation.generation.push('0');
    let mut other_request = key.clone();
    other_request.request_id = NEXT.into();
    for (sender, ticket) in [
        (FIRST, &other_path),
        (FIRST, &other_generation),
        (SECOND, key),
        (FIRST, &other_request),
    ] {
        assert_eq!(receiver.receipt(sender, ticket), Err(Error::NotFound));
        assert_eq!(receiver.ack(sender, ticket), Err(Error::NotFound));
        assert!(sandbox.target().blocked());
    }
    let mut alias = key.clone();
    alias.target_id = "alias".into();
    assert_eq!(receiver.receipt(FIRST, &alias), Ok(APPLIED));
    receiver.ack(FIRST, &alias).unwrap();
    receiver.ack(FIRST, key).unwrap();
    assert_eq!(
        receiver.apply(SECOND, frame(&competing), forbidden),
        Err(Error::Conflict)
    );
    let next = receiver.plan(SECOND, "alias", NEXT, &["NAME"]).unwrap();
    receiver
        .apply(SECOND, frame(&next), |_, _, _| Some(Outcome::Applied))
        .unwrap();
    for _ in 0..2 {
        receiver.ack(FIRST, key).unwrap();
        assert!(sandbox.target().blocked());
        assert_eq!(receiver.apply(FIRST, frame(&first), forbidden), Ok(APPLIED));
    }
    receiver.ack(SECOND, &next.ticket).unwrap();
    assert!(!sandbox.target().blocked());
}

#[test]
fn rejected_intents_consume_generations_even_when_revision_stays_put() {
    let sandbox = Sandbox::new();
    let mut generations = BTreeSet::new();
    for (request, sequence) in [(ID, 1), (NEXT, 2)] {
        let receiver = sandbox.receiver();
        let plan = receiver.plan(FIRST, "service", request, &["NAME"]).unwrap();
        assert_eq!(plan.expected_revision, 7);
        assert!(generations.insert(plan.ticket.generation.clone()));
        let rejected = Receipt {
            outcome: Outcome::Rejected,
            revision: 7,
        };
        assert_eq!(
            receiver.apply(FIRST, frame(&plan), |_, _, _| Some(Outcome::Rejected)),
            Ok(rejected)
        );
        assert_eq!(sandbox.target().sequence, sequence);
        assert!(sandbox.target().blocked());
        let reopened = sandbox.receiver();
        assert_eq!(reopened.receipt(FIRST, &plan.ticket), Ok(rejected));
        assert_eq!(reopened.apply(FIRST, frame(&plan), forbidden), Ok(rejected));
        reopened.ack(FIRST, &plan.ticket).unwrap();
        assert_eq!(
            reopened.plan(FIRST, "alias", request, &["NAME"]),
            Err(Error::Conflict)
        );
    }
}

#[test]
fn ten_simultaneous_copies_run_one_effect() {
    use std::sync::{
        Barrier,
        atomic::{AtomicUsize, Ordering},
    };
    let sandbox = Sandbox::new();
    let plan = plan(&sandbox.receiver());
    let gate = Barrier::new(10);
    let count = std::sync::Arc::new(AtomicUsize::new(0));
    std::thread::scope(|scope| {
        for _ in 0..10 {
            scope.spawn(|| {
                let receiver = sandbox.receiver();
                gate.wait();
                assert_eq!(
                    receiver.apply(FIRST, frame(&plan), {
                        let count = count.clone();
                        move |_, _, _| {
                            count.fetch_add(1, Ordering::SeqCst);
                            Some(Outcome::Applied)
                        }
                    }),
                    Ok(APPLIED)
                );
            });
        }
    });
    assert_eq!(count.load(Ordering::SeqCst), 1);
    assert_eq!(sandbox.target().records.len(), 1);
}

#[test]
fn clock_skew_cannot_expire_prepared_or_completed_barriers() {
    for outcome in [None, Some(Outcome::Applied), Some(Outcome::Rejected)] {
        let sandbox = Sandbox::new();
        let receiver = sandbox.receiver();
        let first = plan(&receiver);
        let next = receiver.plan(SECOND, "alias", NEXT, &["NAME"]).unwrap();
        let result = receiver.apply(FIRST, frame(&first), move |_, _, _| outcome);
        // Use another target to witness each clock jump in the same journal.
        // Its own acknowledgements must not release the original barrier.
        const YEAR: u64 = 365 * 24 * 3600;
        for (year, id) in [(100, ID), (1, NEXT)] {
            let mut reopened = sandbox.receiver();
            reopened.clock = if year == 100 {
                || SystemTime::UNIX_EPOCH + Duration::from_secs(100 * YEAR)
            } else {
                || SystemTime::UNIX_EPOCH + Duration::from_secs(YEAR)
            };
            let other = reopened.plan(SECOND, "other", id, &["NAME"]).unwrap();
            reopened
                .apply(SECOND, frame(&other), |_, _, _| Some(Outcome::Applied))
                .unwrap();
            reopened.ack(SECOND, &other.ticket).unwrap();
            let state = reopened.open().unwrap().1;
            let observed = state.targets["/other/config"].records.last().unwrap();
            assert_eq!(observed.prepared_unix_seconds, Some(year * YEAR));
            assert_eq!(
                reopened.apply(SECOND, frame(&next), forbidden),
                Err(Error::Busy)
            );
            assert_eq!(reopened.receipt(FIRST, &first.ticket), result);
            assert!(sandbox.target().blocked());
        }
    }
}

#[test]
fn uncertain_effect_needs_consistent_owner_evidence_and_new_generation() {
    let sandbox = Sandbox::new();
    let receiver = sandbox.receiver();
    let first = plan(&receiver);
    let ticket = &first.ticket;
    assert_eq!(
        receiver.apply(FIRST, frame(&first), |_, _, _| None),
        Err(Error::Unknown)
    );
    assert_eq!(
        receiver.apply(FIRST, frame(&first), forbidden),
        Err(Error::Unknown)
    );
    assert_eq!(receiver.ack(FIRST, ticket), Err(Error::Unknown));
    let evidence = |observed_revision| Evidence {
        outcome: Outcome::Applied,
        observed_revision,
    };
    assert_eq!(
        receiver.close(FIRST, ticket, evidence(7)),
        Err(Error::Conflict)
    );
    assert_eq!(
        receiver.close(SECOND, ticket, evidence(8)),
        Err(Error::NotFound)
    );
    assert!(sandbox.target().blocked());
    receiver.close(FIRST, ticket, evidence(8)).unwrap();
    assert_eq!(sandbox.target().sequence, 2);
    assert!(!sandbox.target().blocked());
    assert_eq!(receiver.receipt(FIRST, ticket), Ok(APPLIED));
    let next = sandbox
        .receiver()
        .plan(FIRST, "alias", NEXT, &["NAME"])
        .unwrap();
    assert!(next.ticket.generation.ends_with("-3"));
    assert_eq!(next.expected_revision, 8);
    receiver
        .apply(FIRST, frame(&next), |_, _, _| Some(Outcome::Rejected))
        .unwrap();
    assert_eq!(
        receiver.close(FIRST, &next.ticket, evidence(9)),
        Err(Error::Conflict)
    );
    assert_eq!(
        receiver.close(FIRST, ticket, evidence(8)),
        Err(Error::NotFound)
    );
    assert!(sandbox.target().blocked());
    receiver
        .close(
            FIRST,
            &next.ticket,
            Evidence {
                outcome: Outcome::Rejected,
                observed_revision: 8,
            },
        )
        .unwrap();
    assert_eq!(sandbox.target().sequence, 4);
}

#[test]
fn journal_loss_requires_explicit_registration_in_a_new_epoch() {
    let sandbox = Sandbox::new();
    let receiver = sandbox.receiver();
    let old = plan(&receiver);
    receiver
        .apply(FIRST, frame(&old), |_, _, _| Some(Outcome::Applied))
        .unwrap();
    assert_eq!(register(&receiver, 7), Err(Error::Conflict));
    fs::remove_file(sandbox.0.join("journal")).unwrap();
    assert_eq!(
        receiver.plan(FIRST, "service", NEXT, &["NAME"]),
        Err(Error::MissingJournal)
    );
    assert_eq!(
        receiver.apply(FIRST, frame(&old), forbidden),
        Err(Error::MissingJournal)
    );
    assert_eq!(receiver.ack(FIRST, &old.ticket), Err(Error::MissingJournal));
    register(&receiver, 8).unwrap();
    let fresh = plan(&receiver);
    assert_ne!(fresh.ticket.generation, old.ticket.generation);
    assert_eq!(fresh.expected_revision, 8);
    receiver
        .apply(FIRST, frame(&fresh), |_, _, _| Some(Outcome::Rejected))
        .unwrap();
    assert_eq!(receiver.ack(FIRST, &old.ticket), Err(Error::NotFound));
    assert!(sandbox.target().blocked());
    fs::write(sandbox.0.join("journal"), b"{").unwrap();
    assert_eq!(
        receiver.receipt(FIRST, &fresh.ticket),
        Err(Error::Unavailable)
    );
    assert_eq!(register(&receiver, 8), Err(Error::Conflict));
}

#[test]
fn plan_binds_sender_revision_and_names_before_acceptance() {
    let sandbox = Sandbox::new();
    let receiver = sandbox.receiver();
    let first = plan(&receiver);
    assert_eq!(
        receiver.plan(FIRST, "service", ID, &["NAME", "NAME"]),
        Err(Error::Invalid)
    );
    assert_eq!(
        receiver.plan(FIRST, "service", ID, &["CHANGED"]),
        Err(Error::Conflict)
    );
    assert_eq!(
        receiver.apply(SECOND, frame(&first), forbidden),
        Err(Error::Conflict)
    );
    let mut stale = frame(&first);
    stale.expected_revision += 1;
    assert_eq!(
        receiver.apply(FIRST, stale, forbidden),
        Err(Error::Conflict)
    );
    let mut different = frame(&first);
    different.values.insert("EXTRA".into(), MARKER.into());
    assert_eq!(
        receiver.apply(FIRST, different, forbidden),
        Err(Error::Conflict)
    );
    assert_eq!(sandbox.target().sequence, 0);
    assert!(!sandbox.target().blocked());
    assert_eq!(plan(&receiver), first);
    assert_eq!(
        receiver.apply(FIRST, frame(&first), |_, _, _| Some(Outcome::Applied)),
        Ok(APPLIED)
    );
}

#[test]
fn strict_frame_rejects_bad_shape_duplicate_decoded_names_and_trailing_data() {
    let sandbox = Sandbox::new();
    let plan = plan(&sandbox.receiver());
    let good = wire(&plan);
    for bad in [
        good.replace(r#""version":"1""#, r#""version":"2""#),
        good.replace(r#""version":"1""#, r#""version":1"#),
        good.replace(r#""version":"1""#, r#""version":"1","version":"1""#),
        good.replace(r#""NAME":"#, r#""NAME":"x","\u004eAME":"#),
        good.replace(r#""NAME":"#, r#""1NAME":"#),
        good.replace(r#""NAME":"#, r#""A":true,"NAME":"#),
        good.replacen('{', r#"{"sender":"fake","#, 1),
        good.replace(ID, "invalid"),
        good.replace("service", "../service"),
        good.replace(&plan.ticket.generation, "1"),
        format!("{good}{good}"),
        format!(
            r#"["1","{ID}","service","{}",7,{{}}]"#,
            plan.ticket.generation
        ),
        format!("{good}{}", "[".repeat(10000)),
    ] {
        let error = Frame::read(bad.as_bytes())
            .err()
            .expect("invalid frame accepted");
        assert_eq!(error, Error::Invalid);
        sanitized(format!("{error:?}").as_bytes());
    }
    let mut too_many = serde_json::from_str::<serde_json::Value>(&good).unwrap();
    for i in 0..frame::MAX_NAMES {
        too_many["values"][format!("V{i}")] = "v".into();
    }
    assert!(matches!(
        Frame::read(too_many.to_string().as_bytes()),
        Err(Error::Invalid)
    ));
}

#[test]
fn frame_limit_is_inclusive_and_bounds_reads_before_deserialization() {
    let sandbox = Sandbox::new();
    let mut bytes = wire(&plan(&sandbox.receiver())).into_bytes();
    bytes.resize(MAX_FRAME, b' ');
    assert!(Frame::read(&bytes[..]).is_ok());
    bytes.resize(MAX_FRAME * 2, b' ');
    let mut source = Cursor::new(bytes);
    assert!(matches!(Frame::read(&mut source), Err(Error::Invalid)));
    assert_eq!(source.position(), (MAX_FRAME + 1) as u64);
}

#[test]
fn interrupted_registration_never_exposes_partial_state() {
    for step in ["registered-staged", "registered-renamed", "registered"] {
        let sandbox = Sandbox::new();
        fs::remove_file(sandbox.0.join("journal")).unwrap();
        sandbox.cut(step, "register");
        let receiver = sandbox.receiver();
        if step == "registered-staged" {
            assert_eq!(
                receiver.plan(FIRST, "service", ID, &["NAME"]),
                Err(Error::MissingJournal)
            );
            register(&receiver, 7).unwrap();
        }
        let target = sandbox.target();
        assert_eq!(target.sequence, 0);
        assert!(target.records.is_empty());
        assert!(!target.blocked());
        assert_eq!(sandbox.effects(), 0);
        assert_eq!(
            receiver.receipt(FIRST, &plan(&receiver).ticket),
            Err(Error::NotFound)
        );
    }
}

#[test]
fn interrupted_closure_advances_generation_and_releases_barrier_together() {
    for step in ["closed-staged", "closed-renamed", "closed"] {
        let sandbox = Sandbox::new();
        let ticket = plan(&sandbox.receiver()).ticket;
        sandbox.cut(step, "close");
        let target = sandbox.target();
        let staged = step == "closed-staged";
        assert_eq!(target.records.len(), 1);
        assert_eq!(
            target.records[0].phase,
            if staged {
                Phase::Prepared
            } else {
                Phase::Closed(Outcome::Rejected)
            }
        );
        assert_eq!(target.sequence, if staged { 1 } else { 2 });
        assert_eq!(target.blocked(), staged);
        assert_eq!(sandbox.effects(), 0);
        assert_eq!(
            sandbox.receiver().receipt(FIRST, &ticket),
            if staged {
                Err(Error::Unknown)
            } else {
                Ok(Receipt {
                    outcome: Outcome::Rejected,
                    revision: 7,
                })
            }
        );
    }
}

#[test]
fn losing_the_retrieved_receipt_still_cannot_ack_or_resend_values() {
    let sandbox = Sandbox::new();
    let receiver = sandbox.receiver();
    let ticket = plan(&receiver).ticket;
    sandbox.cut("receipt", "apply");
    sandbox.cut("retrieved", "resume");
    let target = sandbox.target();
    assert_eq!(target.records[0].phase, Phase::Applied);
    assert_eq!(target.sequence, 1);
    assert!(target.blocked());
    assert_eq!(receiver.receipt(FIRST, &ticket), Ok(APPLIED));
    assert_eq!(sandbox.effects(), 1);
    let client = sandbox.client();
    assert_eq!(client.result(), Ok(None));
    assert_eq!(client.resume(&receiver, SECOND), Err(Error::NotFound));
    assert_eq!(client.resume(&receiver, FIRST), Ok(APPLIED));
    assert!(!sandbox.target().blocked());
    assert_eq!(sandbox.effects(), 1);
}

#[test]
fn repeated_ticket_checks_revision_and_names_and_reports_first_frame() {
    let sandbox = Sandbox::new();
    let receiver = sandbox.receiver();
    let planned = plan(&receiver);
    receiver
        .apply(FIRST, frame(&planned), |_, _, _| Some(Outcome::Applied))
        .unwrap();
    let mut stale = frame(&planned);
    stale.expected_revision += 1;
    assert_eq!(
        receiver.apply(FIRST, stale, forbidden),
        Err(Error::Conflict)
    );
    let mut changed = frame(&planned);
    changed.values.clear();
    assert_eq!(
        receiver.apply(FIRST, changed, forbidden),
        Err(Error::Conflict)
    );
    let mut different = frame(&planned);
    different.values.insert("NAME".into(), "SECOND".into());
    assert_eq!(receiver.apply(FIRST, different, forbidden), Ok(APPLIED));
}

#[test]
fn stalled_effect_keeps_only_its_target_blocked_even_after_returning_late() {
    let sandbox = Sandbox::new();
    let mut receiver = sandbox.receiver();
    receiver.effect_limit = Duration::from_secs(3);
    let planned = plan(&receiver);
    let (release, wait) = std::sync::mpsc::channel();
    let (started, ready) = std::sync::mpsc::channel();
    let (done, stopped) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        let handler = scope.spawn(|| {
            receiver.apply(FIRST, frame(&planned), move |_, _, _| {
                started.send(()).unwrap();
                wait.recv_timeout(Duration::from_secs(30)).unwrap();
                done.send(()).unwrap();
                Some(Outcome::Applied)
            })
        });
        ready.recv_timeout(Duration::from_secs(15)).unwrap();

        assert_eq!(
            receiver.receipt(FIRST, &planned.ticket),
            Err(Error::Unknown)
        );
        let other = receiver.plan(SECOND, "other", NEXT, &["NAME"]).unwrap();

        assert_eq!(handler.join().unwrap(), Err(Error::Unknown));
        assert_eq!(receiver.plan(SECOND, "alias", NEXT, &[]), Err(Error::Busy));
        assert_eq!(
            receiver.close(
                FIRST,
                &planned.ticket,
                Evidence {
                    outcome: Outcome::Applied,
                    observed_revision: 8
                }
            ),
            Err(Error::Busy)
        );
        receiver
            .apply(SECOND, frame(&other), |_, _, _| Some(Outcome::Applied))
            .unwrap();
        // The unrelated delivery completed while the first effect still
        // waits for this signal. A blocked delivery cannot pass this point.
        assert!(matches!(
            stopped.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Empty)
        ));
        release.send(()).unwrap();
        stopped.recv().unwrap();
    });
    assert_eq!(
        receiver.receipt(FIRST, &planned.ticket),
        Err(Error::Unknown)
    );
    assert!(sandbox.target().blocked());
}

#[test]
fn pending_plans_are_bounded_and_old_generations_do_not_revive_after_eviction() {
    let sandbox = Sandbox::new();
    let receiver = sandbox.receiver();
    let first = plan(&receiver);
    let id = |n| format!("00000000-0000-4000-8000-{n:012}");
    for n in 2..=PLAN_LIMIT {
        receiver.plan(FIRST, "service", &id(n), &["NAME"]).unwrap();
    }
    assert_eq!(
        receiver.plan(FIRST, "alias", &id(100), &[]),
        Err(Error::Busy)
    );
    assert_eq!(plan(&receiver), first);
    for n in 1..=HISTORY + 1 {
        let next = receiver.plan(FIRST, "service", &id(n), &["NAME"]).unwrap();
        receiver
            .apply(FIRST, frame(&next), |_, _, _| Some(Outcome::Rejected))
            .unwrap();
        receiver.ack(FIRST, &next.ticket).unwrap();
    }
    assert_eq!(sandbox.target().records.len(), HISTORY);
    assert_eq!(receiver.receipt(FIRST, &first.ticket), Err(Error::NotFound));
    let fresh = plan(&receiver);
    assert_ne!(first.ticket.generation, fresh.ticket.generation);
    assert_eq!(
        receiver.apply(FIRST, frame(&first), forbidden),
        Err(Error::Conflict)
    );
}

#[test]
#[cfg(unix)]
fn journal_syncs_file_before_directory() {
    let sandbox = Sandbox::new();
    let journal = Journal::lock(&sandbox.0).unwrap();
    let state: State = journal.load().unwrap();
    journal::SYNCS.with_borrow_mut(Vec::clear);
    journal.commit(&state, "test").unwrap();
    journal::SYNCS.with_borrow(|calls| assert_eq!(calls, &["journal-file", "journal-directory"]));
}

#[test]
fn abandoned_plans_expire_individually_without_reviving_a_reissued_request() {
    let sandbox = Sandbox::new();
    let mut r = sandbox.receiver();
    r.clock = || SystemTime::UNIX_EPOCH + Duration::from_secs(1);
    let old = plan(&r);
    for n in 2..PLAN_LIMIT {
        r.plan(
            FIRST,
            "service",
            &format!("00000000-0000-4000-8000-{n:012}"),
            &[],
        )
        .unwrap();
    }
    r.clock = || SystemTime::UNIX_EPOCH + Duration::from_secs(PLAN_SECONDS);
    assert_eq!(plan(&r), old);
    let later = r.plan(SECOND, "alias", NEXT, &["NAME"]).unwrap();
    assert_eq!(r.plan(SECOND, "service", ID, &[]), Err(Error::Busy));
    r.clock = || SystemTime::UNIX_EPOCH + Duration::from_secs(PLAN_SECONDS + 1);
    assert_eq!(r.apply(FIRST, frame(&old), forbidden), Err(Error::Conflict));
    let fresh = plan(&r);
    assert_ne!(fresh.ticket.generation, old.ticket.generation);
    assert_eq!(r.apply(FIRST, frame(&old), forbidden), Err(Error::Conflict));
    assert_eq!(r.plan(SECOND, "alias", NEXT, &["NAME"]).unwrap(), later);
    assert_eq!(
        r.apply(SECOND, frame(&later), |_, _, _| Some(Outcome::Applied)),
        Ok(APPLIED)
    );
}

#[test]
fn another_target_finishes_before_the_stalled_handler_returns() {
    let sandbox = Sandbox::new();
    let receiver = sandbox.receiver();
    let planned = plan(&receiver);
    let (release, wait) = std::sync::mpsc::channel();
    let (started, ready) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        let handler = scope.spawn(|| {
            receiver.apply(FIRST, frame(&planned), move |_, _, _| {
                started.send(()).unwrap();
                wait.recv_timeout(Duration::from_secs(60)).unwrap();
                Some(Outcome::Applied)
            })
        });
        ready.recv_timeout(Duration::from_secs(15)).unwrap();
        assert_eq!(
            receiver.receipt(FIRST, &planned.ticket),
            Err(Error::Unknown)
        );
        let other = receiver.plan(SECOND, "other", NEXT, &["NAME"]).unwrap();
        receiver
            .apply(SECOND, frame(&other), |_, _, _| Some(Outcome::Applied))
            .unwrap();
        assert!(!handler.is_finished());
        release.send(()).unwrap();
        assert_eq!(handler.join().unwrap(), Ok(APPLIED));
    });
}
