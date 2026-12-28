use super::*;
use crate::{Client, Counts, Evidence, Outcome::*, journal};
use std::fs::{self, File};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

const USER: Sender = Sender(5);
const INITIAL: &[u8] = b"Z=old\nKEEP=same\n";
const NEW: &[u8] = b"ADD=synthetic_12\nKEEP=same\n";
const NAMES: &[&str] = &["Z", "KEEP"];
const FRESH: &[&str] = &["KEEP", "ADD"];
const ID: &str = "00000000-0000-4000-8000-000000000001";
const NEXT: &str = "00000000-0000-4000-8000-000000000002";
const OTHER: &str = "00000000-0000-4000-8000-000000000003";
const START: u64 = 100_000;

struct Fixture(PathBuf);

fn uid() -> u32 {
    rustix::process::geteuid().as_raw()
}

fn create(path: &Path, bytes: &[u8]) {
    let mut f = File::options()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(path)
        .unwrap();
    f.write_all(bytes).unwrap();
}

fn registration<'a>(path: &'a Path, alias: &'a [&'a str]) -> FileRegistration<'a> {
    FileRegistration {
        target: Registration {
            path: path.to_str().unwrap(),
            aliases: alias,
            revision: 7,
        },
        service_uid: uid(),
        names: NAMES,
    }
}

fn receiver(root: &Path) -> Receiver {
    let mut r = Receiver::new(root.join("journal"));
    r.clock = || SystemTime::UNIX_EPOCH + Duration::from_secs(START);
    r
}

fn plan(r: &Receiver) -> Plan {
    r.plan(USER, "app", ID, FRESH).unwrap()
}

fn frame(plan: &Plan, bytes: &[u8]) -> Frame {
    let json = serde_json::json!({"version":"1","target_id":plan.ticket.target_id,
        "request_id":plan.ticket.request_id,"generation":plan.ticket.generation,
        "expected_revision":plan.expected_revision,"values":dialect::parse(bytes).unwrap()});
    Frame::read(json.to_string().as_bytes()).unwrap()
}

fn read(path: &Path) -> Vec<u8> {
    let m = path.symlink_metadata().unwrap();
    assert!(m.is_file());
    assert_eq!((m.uid(), m.mode() & 0o7777, m.nlink()), (uid(), 0o600, 1));
    fs::read(path).unwrap()
}

impl Fixture {
    fn empty() -> Self {
        let mut nonce = [0; 16];
        getrandom::fill(&mut nonce).unwrap();
        let root = std::env::temp_dir().join(format!("files-{:x}", u128::from_le_bytes(nonce)));
        for dir in ["", "journal", "files", "client"] {
            // Allow traversal to the service files in the hosted access probe.
            let mode = if matches!(dir, "" | "files") {
                0o755
            } else {
                0o700
            };
            fs::DirBuilder::new()
                .mode(mode)
                .create(root.join(dir))
                .unwrap();
        }
        create(&root.join("files/app"), INITIAL);
        create(&root.join("files/other"), INITIAL);
        Self(root)
    }
    fn new() -> Self {
        let f = Self::empty();
        f.receiver()
            .register_files(&[
                registration(&f.live(), &["app", "alias"]),
                registration(&f.0.join("files/other"), &["other"]),
            ])
            .unwrap();
        f
    }
    fn receiver(&self) -> Receiver {
        receiver(&self.0)
    }
    fn live(&self) -> PathBuf {
        self.0.join("files/app")
    }
    fn previous(&self) -> PathBuf {
        let (_, mut state) = self.receiver().open().unwrap();
        let id = &state.resolve("app").unwrap().1.file.as_ref().unwrap().id;
        self.0.join(format!("files/.pv-{id}-previous"))
    }
    fn apply(&self) {
        let r = self.receiver();
        let p = plan(&r);
        assert_eq!(
            r.apply_file(USER, frame(&p, NEW)).unwrap(),
            Receipt {
                revision: 8,
                outcome: Applied
            }
        );
        r.ack(USER, &p.ticket).unwrap();
    }
    fn cut(&self, step: &str) {
        self.cut_with_plan(step, None);
    }
    fn cut_with_plan(&self, step: &str, plan: Option<&Plan>) {
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "managed::tests::file_child", "--nocapture"])
            .env("FILE_TEST_ROOT", &self.0)
            .env("RECEIVER_TEST_CUT", step)
            .env("FILE_TEST_PLAN", serde_json::to_string(&plan).unwrap())
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(77), "{step}");
        for bytes in [
            output.stdout,
            output.stderr,
            fs::read(self.0.join("journal/journal")).unwrap(),
        ] {
            assert!(!String::from_utf8_lossy(&bytes).contains("synthetic_12"));
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn file_child() {
    if let Some(root) = std::env::var_os("FILE_TEST_ROOT") {
        let r = receiver(Path::new(&root));
        let step = std::env::var("RECEIVER_TEST_CUT").unwrap();
        if step == "file-unlinked" {
            expire(r).maintain().unwrap();
        } else if let Some(plan) =
            serde_json::from_str::<Option<Plan>>(&std::env::var("FILE_TEST_PLAN").unwrap()).unwrap()
        {
            if step.starts_with("reconciled") {
                let seen = r.observe_file("app", 8, &["LOCAL"]).unwrap();
                r.close_and_reconcile_file(USER, &plan.ticket, &seen)
                    .unwrap();
            } else {
                r.restore(USER, &plan, 7, NAMES).unwrap();
            }
        } else {
            let p = r.plan(USER, "app", NEXT, NAMES).unwrap();
            Client::new(Path::new(&root).join("client"))
                .send_file(&r, USER, frame(&p, INITIAL))
                .unwrap();
        }
        panic!("missing checkpoint");
    }
    let f = Fixture::new();
    f.apply();
    f.cut("file-unlinked");
    expire(f.receiver()).maintain().unwrap();
    assert!(!f.previous().exists());
    assert_eq!(read(&f.live()), NEW);
}

#[test]
fn second_crash_after_overdue_rotation_preserves_evidence_for_owner_closure() {
    let f = Fixture::new();
    f.apply();
    let p = f.receiver().plan(USER, "app", NEXT, NAMES).unwrap();
    f.cut("file-exchanged");
    f.cut("file-unlinked");
    let r = expire(f.receiver());
    r.maintain().unwrap();
    assert!(!f.previous().exists());
    assert_eq!(r.receipt(USER, &p.ticket), Err(Error::Unknown));
    r.close(
        USER,
        &p.ticket,
        Evidence {
            outcome: Applied,
            observed_revision: 9,
        },
    )
    .unwrap();
    assert_eq!(read(&f.live()), b"KEEP=same\nZ=old\n");
}

const PERSISTED_INTENT_CUTS: &[&str] = &[
    "prepared-renamed",
    "prepared",
    "file-created",
    "file-written",
    "file-synced",
    "stage-synced",
    "file-intent-staged",
    "file-intent-renamed",
    "file-intent",
    "file-exchanged",
    "exchange-synced",
    "previous-renamed",
    "previous-synced",
    "effect",
    "receipt-staged",
    "receipt-renamed",
    "receipt",
];

#[test]
fn exits_across_second_delivery_preserve_whole_live_file_and_recover_one_backup() {
    for step in std::iter::once("prepared-staged").chain(PERSISTED_INTENT_CUTS.iter().copied()) {
        let f = Fixture::new();
        f.apply();
        let r = f.receiver();
        let p = r.plan(USER, "app", NEXT, NAMES).unwrap();
        f.cut(step);
        let live = read(&f.live());
        let next = b"KEEP=same\nZ=old\n";
        assert!(live == NEW || live == next, "{step}");
        let applied = live == next;
        let r = f.receiver();
        r.maintain().unwrap();
        assert_eq!(read(&f.live()), live);
        assert_eq!(
            read(&f.previous()),
            if applied { NEW } else { INITIAL },
            "{step}"
        );
        assert_eq!(fs::read_dir(f.0.join("files")).unwrap().count(), 3);
        match step {
            "prepared-staged" => assert_eq!(r.receipt(USER, &p.ticket), Err(Error::NotFound)),
            "receipt-renamed" | "receipt" => {
                assert_eq!(r.receipt(USER, &p.ticket).unwrap().outcome, Applied)
            }
            _ => {
                assert_eq!(r.receipt(USER, &p.ticket), Err(Error::Unknown));
                assert_eq!(r.apply_file(USER, frame(&p, INITIAL)), Err(Error::Unknown));
                r.close(
                    USER,
                    &p.ticket,
                    Evidence {
                        outcome: if applied { Applied } else { Rejected },
                        observed_revision: if applied { 9 } else { 8 },
                    },
                )
                .unwrap();
            }
        }
        assert_eq!(read(&f.live()), live);
        expire(r).maintain().unwrap();
        assert!(!f.previous().exists());
    }
}

#[test]
fn dialect_is_exact_and_bounded() {
    for bad in [
        b"KEY=a".as_slice(),
        b"\n",
        b"A=\n",
        b"a=x\n",
        b"3A=x\n",
        b"A=x\r\n",
        b"A=a\nA=b\n",
        b"A=\\x\n",
        b"A='x'\n",
        b"A=\"v\"\n",
        b"A=one two\n",
        b"#x\n",
        b"A=$X\n",
        b"A=x\0\n",
        b"A=\xff\n",
        b"A=\xc3\xa9\n",
        b"A=x\n\n",
    ] {
        assert!(dialect::parse(bad).is_err());
    }
    assert!(dialect::parse(b"").unwrap().is_empty());
    let good = b"_0=Az09_./:@%+=,-\n";
    assert_eq!(
        dialect::encode(&dialect::parse(good).unwrap()).unwrap(),
        good
    );
    assert!(dialect::parse(format!("X={}\n", "x".repeat(65533)).as_bytes()).is_ok());
    assert!(dialect::parse(format!("X={}\n", "x".repeat(65534)).as_bytes()).is_err());
    assert!(dialect::parse(&vec![b'x'; crate::MAX_FRAME + 1]).is_err());
}

#[test]
fn rejects_aliases_and_unverified_inventory_before_registration() {
    let f = Fixture::empty();
    let live = f.live();
    let r = f.receiver();
    for path in [
        f.0.join("files/../files/app"),
        live.clone(),
        f.0.join("files/link"),
    ] {
        if path.ends_with("link") {
            symlink(&live, &path).unwrap();
        }
        assert!(
            r.register_files(&[registration(&live, &["app"]), registration(&path, &["dup"])])
                .is_err()
        );
    }
    let mut item = registration(&live, &["app"]);
    item.service_uid += 1;
    assert!(r.register_files(&[item]).is_err());
    let mut item = registration(&live, &["app"]);
    item.names = &["Z"];
    assert!(r.register_files(&[item]).is_err());
    let second = f.0.join("files/APP");
    fs::hard_link(&live, &second).unwrap();
    assert!(
        r.register_files(&[
            registration(&live, &["app"]),
            registration(&second, &["dup"])
        ])
        .is_err()
    );
    assert_eq!(fs::read(live).unwrap(), INITIAL);
}

#[test]
fn rejects_foreign_inode_link_parent_replacement_drift_and_invalid_values() {
    for case in [
        "foreign",
        "parent",
        "parent-link",
        "symlink",
        "hardlink",
        "mode",
        "extra",
        "dialect",
        "drift",
    ] {
        let f = Fixture::new();
        let r = f.receiver();
        let p = plan(&r);
        let live = f.live();
        let input = frame(&p, NEW);
        let saved = f.0.join("saved");
        match case {
            "foreign" => {
                fs::rename(&live, &saved).unwrap();
                create(&live, INITIAL);
            }
            "parent" | "parent-link" => {
                let dir = live.parent().unwrap();
                fs::rename(dir, &saved).unwrap();
                if case == "parent-link" {
                    symlink(&saved, dir).unwrap();
                } else {
                    fs::DirBuilder::new().mode(0o700).create(dir).unwrap();
                    fs::rename(saved.join("app"), &live).unwrap();
                }
            }
            "symlink" => {
                fs::rename(&live, &saved).unwrap();
                symlink(&saved, &live).unwrap();
            }
            "hardlink" => fs::hard_link(&live, &saved).unwrap(),
            "mode" => {
                fs::rename(&live, &saved).unwrap();
                fs::write(&live, INITIAL).unwrap();
            }
            "extra" => fs::write(&live, b"Z=old\nKEEP=same\nEXTRA=x\n").unwrap(),
            "dialect" => fs::write(&live, b"Z='old'\nKEEP=same\n").unwrap(),
            "drift" => fs::write(&live, b"Z=abc\nKEEP=same\n").unwrap(),
            _ => unreachable!(),
        }
        let before = fs::read(&live).unwrap();
        assert_eq!(
            r.apply_file(USER, input).unwrap().outcome,
            Rejected,
            "{case}"
        );
        assert_eq!(fs::read(live).unwrap(), before);
        assert!(!f.previous().exists());
    }
}

#[test]
fn plan_counts_restore_confirmation_and_rotation_match_real_bytes() {
    let f = Fixture::new();
    let r = f.receiver();
    let p = plan(&r);
    assert_eq!(
        p.counts,
        Counts {
            added: 1,
            overwritten: 1,
            removed: 1
        }
    );
    for json in [
        serde_json::to_string(&p).unwrap(),
        fs::read_to_string(f.0.join("journal/journal")).unwrap(),
    ] {
        for marker in ["same", "old", "synthetic_12", "values"] {
            assert!(!json.contains(marker));
        }
    }
    assert!(r.restore(USER, &p, 7, FRESH).is_err());
    f.apply();
    assert_eq!(read(&f.live()), NEW);
    assert_eq!(read(&f.previous()), INITIAL);
    assert!(r.plan_restore(USER, "app", NEXT, 7, &["Z"]).is_err());
    let restore = r.plan_restore(USER, "app", NEXT, 7, NAMES).unwrap();
    assert_eq!(
        r.apply_file(USER, frame(&restore, INITIAL)),
        Err(Error::Conflict)
    );
    assert_eq!(r.restore(USER, &restore, 7, &["Z"]), Err(Error::Conflict));
    assert_eq!(r.restore(USER, &restore, 7, NAMES).unwrap().revision, 9);
    assert_eq!(read(&f.live()), INITIAL);
    assert_eq!(read(&f.previous()), NEW);
    assert_eq!(fs::read_dir(f.0.join("files")).unwrap().count(), 3);
    r.ack(USER, &restore.ticket).unwrap();
    let stale = r.plan_restore(USER, "app", OTHER, 8, FRESH).unwrap();
    fs::write(f.live(), b"Z=drift\nKEEP=same\n").unwrap();
    assert_eq!(r.restore(USER, &stale, 8, FRESH).unwrap().outcome, Rejected);
    assert_eq!(read(&f.live()), b"Z=drift\nKEEP=same\n");
}

fn expire(mut r: Receiver) -> Receiver {
    r.clock = || SystemTime::UNIX_EPOCH + Duration::from_secs(START + DAY);
    r
}

#[test]
fn expiry_after_idle_restart_invalidates_even_a_previously_confirmed_restore() {
    let f = Fixture::new();
    f.apply();
    let mut r = f.receiver();
    r.clock = || SystemTime::UNIX_EPOCH + Duration::from_secs(START + DAY - 1);
    r.maintain().unwrap();
    assert_eq!(read(&f.previous()), INITIAL);
    let plan = r.plan_restore(USER, "app", NEXT, 7, NAMES).unwrap();
    let r = expire(f.receiver());
    assert_eq!(r.restore(USER, &plan, 7, NAMES).unwrap().outcome, Rejected);
    r.maintain().unwrap();
    assert!(!f.previous().exists());
    assert_eq!(read(&f.live()), NEW);
}

#[test]
fn owner_reconciliation_is_local_and_fences_preexisting_tickets() {
    let f = Fixture::new();
    let r = f.receiver();
    let other = r.plan(USER, "other", ID, FRESH).unwrap();
    let receipt = r.apply_file(USER, frame(&other, NEW)).unwrap();
    let snapshot = || {
        let (_, mut state) = r.open().unwrap();
        serde_json::to_vec(state.resolve("other").unwrap().1).unwrap()
    };
    let before = snapshot();
    let old = plan(&r);
    fs::write(f.live(), b"Z=edited\nKEEP=same\n").unwrap();
    assert_eq!(r.reconcile_file("app", 6, NAMES), Err(Error::Conflict));
    assert_eq!(r.reconcile_file("app", 7, &["Z"]), Err(Error::Conflict));
    assert_eq!(
        r.reconcile_file("alias", 7, NAMES)
            .map(|report| report.revision),
        Ok(8)
    );
    assert_eq!(r.apply_file(USER, frame(&old, NEW)), Err(Error::Conflict));
    let fresh = plan(&r);
    assert_ne!(old.ticket.generation, fresh.ticket.generation);
    assert_eq!(r.apply_file(USER, frame(&fresh, NEW)).unwrap().revision, 9);
    assert_eq!(r.reconcile_file("app", 9, FRESH), Err(Error::Busy));
    assert_eq!(snapshot(), before);
    assert_eq!(r.receipt(USER, &other.ticket), Ok(receipt));
    assert_eq!(r.plan(USER, "other", NEXT, FRESH), Err(Error::Busy));
}

#[test]
fn response_deadline_does_not_cancel_or_repeat_the_replacement() {
    let f = Fixture::new();
    let r = f.receiver();
    let client = Client::new(f.0.join("client"));
    let p = plan(&r);
    let (tx, rx) = std::sync::mpsc::channel();
    let (unblock, wait) = std::sync::mpsc::channel();
    // Compress the client's 60s wait. Hold the response past the deadline.
    let result = client.dispatch(
        &r,
        USER,
        frame(&p, NEW),
        Duration::from_secs(3),
        move |remote, frame| {
            let receipt = remote.apply_file(USER, frame);
            tx.send(()).unwrap();
            wait.recv().unwrap();
            receipt
        },
    );
    assert_eq!(result, Err(Error::Unknown));
    rx.recv_timeout(Duration::from_secs(3)).unwrap();
    let ino = f.live().metadata().unwrap().ino();
    unblock.send(()).unwrap();
    assert_eq!(client.resume(&r, USER).unwrap().revision, 8);
    assert_eq!(client.resume(&r, USER).unwrap().revision, 8);
    assert_eq!(read(&f.live()), NEW);
    assert_eq!(f.live().metadata().unwrap().ino(), ino);
}

#[test]
fn service_file_and_directory_are_synced_in_order() {
    let f = Fixture::new();
    let (_, mut state) = f.receiver().open().unwrap();
    let (path, target) = state.resolve("app").unwrap();
    let binding = target.file.as_ref().unwrap();
    let dir = Directory::verified(path, binding, f.receiver().tag_key(false).unwrap()).unwrap();
    journal::SYNCS.with_borrow_mut(Vec::clear);
    let next = dir.stage(NEW, 8).unwrap();
    dir.exchange(binding, &next).unwrap();
    journal::SYNCS.with_borrow(|calls| {
        assert_eq!(
            calls,
            &[
                "service-file",
                "service-directory",
                "service-directory",
                "service-directory"
            ]
        )
    });
}

#[test]
fn loader_corpus_round_trips_through_managed_files() {
    let punctuation = b"PV_A0=AZaz09_./:@%+=,-\nPV_B==start=middle=end=\nPV_C=:/%._@+,-\n".to_vec();
    let max_line = format!("PV_LONG={}\n", "x".repeat(65_535 - "PV_LONG=".len())).into_bytes();
    let many = (0..crate::frame::MAX_NAMES)
        .map(|n| format!("PV_N{n:04}=v{n}\n"))
        .collect::<String>()
        .into_bytes();
    for bytes in [punctuation, max_line, many, vec![]] {
        let f = Fixture::new();
        let r = f.receiver();
        let values = dialect::parse(&bytes).unwrap();
        let names = values.keys().map(String::as_str).collect::<Vec<_>>();
        let p = r.plan(USER, "app", ID, &names).unwrap();
        assert_eq!(
            r.apply_file(USER, frame(&p, &bytes)).unwrap().outcome,
            Applied
        );
        assert_eq!(read(&f.live()), bytes);
        if std::env::var_os("RECEIVER_LOADER_REPORT").is_some() {
            assert!(
                Command::new("python")
                    .arg("ci/loaders.py")
                    .arg(f.live())
                    .arg(f.previous())
                    .status()
                    .unwrap()
                    .success()
            );
        }
    }
}

#[test]
fn replaced_previous_file_cannot_be_restored_or_rotated_over() {
    let f = Fixture::new();
    f.apply();
    let r = f.receiver();
    let restore = r.plan_restore(USER, "app", NEXT, 7, NAMES).unwrap();
    let foreign = b"Z=foreign\nKEEP=same\n";
    fs::write(f.previous(), foreign).unwrap();
    assert_eq!(
        r.restore(USER, &restore, 7, NAMES).unwrap().outcome,
        Rejected
    );
    r.ack(USER, &restore.ticket).unwrap();
    let p = r.plan(USER, "app", OTHER, NAMES).unwrap();
    assert_eq!(
        r.apply_file(USER, frame(&p, INITIAL)).unwrap().outcome,
        Rejected
    );
    assert_eq!(read(&f.live()), NEW);
    assert_eq!(read(&f.previous()), foreign);
}

#[test]
fn owner_closes_interrupted_delivery_against_the_observed_file() {
    for &step in PERSISTED_INTENT_CUTS {
        for edit in ["in-place", "replace", "unchanged"] {
            let f = Fixture::new();
            f.apply();
            let r = f.receiver();
            let p = r.plan(USER, "app", NEXT, NAMES).unwrap();
            f.cut(step);
            let exchanged = read(&f.live()) != NEW;
            let edited = b"LOCAL=manual\n";
            let names = match edit {
                "in-place" => {
                    fs::write(f.live(), edited).unwrap();
                    &["LOCAL"][..]
                }
                "replace" => {
                    let temp = f.0.join("replacement");
                    create(&temp, edited);
                    fs::rename(temp, f.live()).unwrap();
                    &["LOCAL"][..]
                }
                _ if exchanged => NAMES,
                _ => FRESH,
            };
            let live = read(&f.live());
            let ino = f.live().metadata().unwrap().ino();
            let known = matches!(step, "receipt-renamed" | "receipt");
            let seen = r
                .observe_file("alias", if known { 9 } else { 8 }, names)
                .unwrap();
            let client = Client::new(f.0.join("client"));
            if known {
                // Durable results cannot be overwritten, even after a manual edit.
                assert!(r.close_and_reconcile_file(USER, &p.ticket, &seen).is_err());
                assert_eq!(client.resume(&r, USER).unwrap().outcome, Applied);
                r.reconcile_file("app", 9, names).unwrap();
            } else {
                assert_eq!(client.resume(&r, USER), Err(Error::Unknown));
                let receipt = Receipt {
                    outcome: OwnerClosedUnknown,
                    revision: 10,
                };
                assert_eq!(
                    r.close_and_reconcile_file(USER, &p.ticket, &seen),
                    Ok(receipt),
                    "{step} {edit}"
                );
                let r = f.receiver();
                assert_eq!(r.receipt(USER, &p.ticket), Ok(receipt));
                assert_eq!(client.resume(&r, USER), Ok(receipt));
                assert_eq!(client.result(), Ok(Some(receipt)));
                assert_eq!(r.apply_file(USER, frame(&p, INITIAL)), Ok(receipt));
            }
            assert_eq!(read(&f.live()), live, "{step} {edit}");
            assert_eq!(f.live().metadata().unwrap().ino(), ino);
            assert_eq!(read(&f.previous()), if exchanged { NEW } else { INITIAL });
            assert_eq!(fs::read_dir(f.0.join("files")).unwrap().count(), 3);
            let fresh = r.plan(USER, "app", OTHER, FRESH).unwrap();
            assert_eq!(fresh.expected_revision, 10);
            assert_ne!(fresh.ticket.generation, p.ticket.generation);
            expire(f.receiver()).maintain().unwrap();
            assert!(!f.previous().exists());
            let r = expire(f.receiver());
            let fresh = r.plan(USER, "app", OTHER, FRESH).unwrap();
            assert_eq!(
                r.apply_file(USER, frame(&fresh, NEW)).unwrap().outcome,
                Applied
            );
            assert_eq!(read(&f.previous()), live);
        }
    }
}

#[test]
fn reconciliation_checks_identity_and_snapshot_and_preserves_other_targets() {
    let f = Fixture::empty();
    let third = f.0.join("files/third");
    create(&third, INITIAL);
    let r = f.receiver();
    r.register_files(&[
        registration(&f.live(), &["app", "alias"]),
        registration(&f.0.join("files/other"), &["other"]),
        registration(&third, &["third"]),
    ])
    .unwrap();
    let blocked = r.plan(USER, "other", ID, FRESH).unwrap();
    let receipt = r.apply_file(USER, frame(&blocked, NEW)).unwrap();
    let planned = r.plan(USER, "third", ID, FRESH).unwrap();
    let others = || {
        let (_, mut state) = r.open().unwrap();
        state.targets.remove(f.live().to_str().unwrap());
        serde_json::to_vec(&state).unwrap()
    };
    let before = others();
    let p = r.plan(USER, "app", NEXT, NAMES).unwrap();
    f.cut("file-intent");
    fs::write(f.live(), b"LOCAL=one\n").unwrap();
    assert!(r.observe_file("app", 8, &["LOCAL"]).is_err());
    assert!(r.observe_file("app", 7, NAMES).is_err());
    let seen = r.observe_file("alias", 7, &["LOCAL"]).unwrap();
    let close = |ticket, seen| r.close_and_reconcile_file(USER, ticket, seen);
    assert_eq!(
        r.close_and_reconcile_file(Sender(6), &p.ticket, &seen),
        Err(Error::NotFound)
    );
    let mut wrong = p.ticket.clone();
    wrong.generation.push('0');
    assert_eq!(close(&wrong, &seen), Err(Error::NotFound));
    assert_eq!(
        r.close(
            USER,
            &p.ticket,
            Evidence {
                outcome: OwnerClosedUnknown,
                observed_revision: 7
            }
        ),
        Err(Error::Invalid)
    );
    fs::write(f.live(), b"LOCAL=two\n").unwrap();
    assert_eq!(close(&p.ticket, &seen), Err(Error::Conflict));
    let seen = r.observe_file("app", 7, &["LOCAL"]).unwrap();
    let temp = f.0.join("new");
    create(&temp, b"LOCAL=two\n");
    fs::rename(temp, f.live()).unwrap();
    assert_eq!(close(&p.ticket, &seen), Err(Error::Conflict));
    assert_eq!(r.maintain(), Err(Error::Conflict));
    assert_eq!(r.receipt(USER, &p.ticket), Err(Error::Unknown));
    let seen = r.observe_file("app", 7, &["LOCAL"]).unwrap();
    close(&p.ticket, &seen).unwrap();
    assert!(close(&p.ticket, &seen).is_err());
    assert_eq!(others(), before);
    assert_eq!(fs::read_dir(f.0.join("files")).unwrap().count(), 4);
    assert!(!f.previous().exists());
    assert_eq!(r.receipt(USER, &blocked.ticket), Ok(receipt));
    assert_eq!(r.plan(USER, "other", NEXT, FRESH), Err(Error::Busy));
    assert_eq!(
        r.apply_file(USER, frame(&planned, NEW)).unwrap().outcome,
        Applied
    );
    let next = r.plan(USER, "app", OTHER, FRESH).unwrap();
    r.apply_file(USER, frame(&next, NEW)).unwrap();
    r.ack(USER, &p.ticket).unwrap();
    assert_eq!(r.plan(USER, "alias", ID, FRESH), Err(Error::Busy));
}

#[test]
fn owner_cannot_pass_a_timed_out_worker_even_through_an_alias() {
    let f = Fixture::new();
    let mut r = f.receiver();
    let p = plan(&r);
    let (release, wait) = std::sync::mpsc::channel();
    r.effect_limit = Duration::from_secs(3);
    assert_eq!(
        r.execute(USER, frame(&p, NEW), None, true, move |_, path, _| {
            wait.recv_timeout(Duration::from_secs(30)).unwrap();
            fs::write(path, NEW)?;
            Ok(Applied)
        }),
        Err(Error::Unknown)
    );
    let mut ticket = p.ticket.clone();
    ticket.target_id = "alias".into();
    let seen = r.observe_file("app", 7, NAMES).unwrap();
    assert_eq!(
        r.close_and_reconcile_file(USER, &ticket, &seen),
        Err(Error::Busy)
    );
    release.send(()).unwrap();
    drop(f.receiver().guard("app").unwrap());
    assert_eq!(
        r.close_and_reconcile_file(USER, &ticket, &seen),
        Err(Error::Conflict)
    );
    let seen = r.observe_file("app", 7, FRESH).unwrap();
    assert_eq!(
        r.close_and_reconcile_file(USER, &ticket, &seen)
            .unwrap()
            .outcome,
        OwnerClosedUnknown
    );
    assert_eq!(read(&f.live()), NEW);
}

#[test]
fn owner_can_resume_after_interrupted_reconciliation_or_prior_maintenance() {
    for step in ["file-intent", "file-exchanged"] {
        for cut in ["reconciled-staged", "reconciled-renamed", "maintained"] {
            let f = Fixture::new();
            f.apply();
            let r = f.receiver();
            let p = r.plan(USER, "app", NEXT, NAMES).unwrap();
            f.cut(step);
            if cut == "maintained" {
                r.maintain().unwrap();
            }
            fs::write(f.live(), b"LOCAL=manual\n").unwrap();
            if cut != "maintained" {
                f.cut_with_plan(cut, Some(&p));
            }
            let r = f.receiver();
            if cut != "reconciled-renamed" {
                assert_eq!(r.receipt(USER, &p.ticket), Err(Error::Unknown));
                let seen = r.observe_file("app", 8, &["LOCAL"]).unwrap();
                r.close_and_reconcile_file(USER, &p.ticket, &seen).unwrap();
            }
            assert_eq!(
                r.receipt(USER, &p.ticket).unwrap().outcome,
                OwnerClosedUnknown
            );
            assert_eq!(
                read(&f.previous()),
                if step == "file-intent" { INITIAL } else { NEW }
            );
            expire(f.receiver()).maintain().unwrap();
            assert_eq!(fs::read_dir(f.0.join("files")).unwrap().count(), 2);
        }
    }
}

#[test]
fn interrupted_restore_uses_the_same_owner_closure_without_replaying_values() {
    let f = Fixture::new();
    f.apply();
    let r = f.receiver();
    let p = r.plan_restore(USER, "app", NEXT, 7, NAMES).unwrap();
    f.cut_with_plan("file-exchanged", Some(&p));
    fs::write(f.live(), b"LOCAL=manual\n").unwrap();
    let seen = r.observe_file("app", 8, &["LOCAL"]).unwrap();
    let receipt = r.close_and_reconcile_file(USER, &p.ticket, &seen).unwrap();
    assert_eq!(receipt.outcome, OwnerClosedUnknown);
    assert_eq!(r.restore(USER, &p, 7, NAMES), Ok(receipt));
    assert_eq!(read(&f.live()), b"LOCAL=manual\n");
    assert_eq!(read(&f.previous()), NEW);
    expire(f.receiver()).maintain().unwrap();
    assert_eq!(fs::read_dir(f.0.join("files")).unwrap().count(), 2);
}

#[test]
fn invalid_fields_leave_the_plan_unconsumed_and_name_only_the_field() {
    let f = Fixture::new();
    let r = f.receiver();
    let p = plan(&r);
    let journal = f.0.join("journal/journal");
    let before = fs::read(&journal).unwrap();
    for value in ["", "synthetic?invalid", "a\nMORE=x", &"a".repeat(65532)] {
        let mut input = frame(&p, NEW);
        input.values.insert("ADD".into(), value.into());
        assert_eq!(
            r.apply_file(USER, input),
            Err(Error::InvalidValue("ADD".into()))
        );
        assert_eq!(fs::read(&journal).unwrap(), before);
        assert_eq!(r.receipt(USER, &p.ticket), Err(Error::NotFound));
    }
    assert_eq!(r.apply_file(USER, frame(&p, NEW)).unwrap().outcome, Applied);
}

#[test]
fn tags_need_a_separate_key_and_orphan_slots_stop_registration() {
    use sha2::{Digest, Sha256};
    let f = Fixture::new();
    let r = f.receiver();
    let journal = f.0.join("journal/journal");
    let contents = fs::read_to_string(&journal).unwrap();
    let key = r.tag_key(false).unwrap();
    assert!(!contents.contains(&serde_json::to_string(&key).unwrap()));
    assert!(!contents.contains(&serde_json::to_string(&Sha256::digest(INITIAL).to_vec()).unwrap()));
    let tag = |key| {
        Directory::open(f.live().to_str().unwrap(), uid(), "test", key)
            .unwrap()
            .current(7)
            .unwrap()
            .tag
    };
    assert_ne!(tag(key), tag([1; 32]));
    assert!(contents.contains(&serde_json::to_string(&tag(key)).unwrap()));
    f.apply();
    let old = f.previous();
    let live = f.live();
    let item = registration(&live, &["app"]);
    let slot = old.file_name().unwrap().to_str().unwrap();
    assert_eq!(r.discard_orphan(&item, slot), Err(Error::Conflict));
    fs::remove_file(&journal).unwrap();
    let register = || {
        r.register_files(&[FileRegistration {
            names: FRESH,
            ..registration(&f.live(), &["app"])
        }])
    };
    assert_eq!(register(), Err(Error::OrphanedFiles));
    assert!(!journal.exists());
    let staged = slot.replace("-previous", "-stage");
    create(&f.0.join("files").join(&staged), NEW);
    assert_eq!(r.discard_orphan(&item, "app"), Err(Error::Invalid));
    r.discard_orphan(&item, slot).unwrap();
    assert!(!old.exists());
    assert_eq!(register(), Err(Error::OrphanedFiles));
    r.discard_orphan(&item, &staged).unwrap();
    assert_eq!(read(&live), NEW);
    register().unwrap();
    fs::remove_file(f.0.join("journal.key")).unwrap();
    assert!(r.maintain().is_err());
    assert!(!f.0.join("journal.key").exists());
}

#[test]
fn file_metadata_guards_are_independent_of_live_content_and_inode_changes() {
    let f = Fixture::empty();
    let live = f.live();
    let path = live.to_str().unwrap();
    let mut dir = Directory::open(path, uid(), "test", [0; 32]).unwrap();
    let stamp = dir.current(7).unwrap();
    let mut seen = BTreeSet::new();
    stamp.register_inode(&mut seen).unwrap();
    assert_eq!(stamp.register_inode(&mut seen), Err(Error::Conflict));
    files::tests::wrong_owner(&mut dir);
    File::options()
        .create_new(true)
        .write(true)
        .mode(0o400)
        .open(f.live().with_file_name("readonly"))
        .unwrap();
    assert!(matches!(dir.read("readonly", 7), Err(Error::Invalid)));
}

#[test]
fn rollback_expires_backups_and_unlink_syncs_directory() {
    let f = Fixture::new();
    f.apply();
    let r = f.receiver();
    let (_, mut state) = r.open().unwrap();
    let (path, target) = state.resolve("app").unwrap();
    let file = target.file.as_mut().unwrap();
    let dir = Directory::verified(path, file, r.tag_key(false).unwrap()).unwrap();
    journal::SYNCS.with_borrow_mut(Vec::clear);
    assert!(file.expire(&dir, START - 1).unwrap());
    journal::SYNCS.with_borrow(|calls| assert_eq!(calls, &["service-directory"]));
    assert!(!f.previous().exists());
}

#[test]
fn sweep_and_receipt_keep_the_target_guard_while_unrelated_expiry_proceeds() {
    use std::sync::{Arc, Mutex, mpsc::channel};
    let f = Fixture::new();
    let mut r = f.receiver();
    let check = f.receiver();
    r.worker_probe = Some(Arc::new(move |step| {
        assert_eq!(step, "effect");
        assert!(matches!(
            check.guard_for("alias", Duration::ZERO),
            Err(Error::Busy)
        ));
    }));
    let p = plan(&r);
    r.apply_file(USER, frame(&p, NEW)).unwrap();
    r.ack(USER, &p.ticket).unwrap();
    let mut r = expire(f.receiver());
    let other = f.receiver().plan(USER, "other", NEXT, FRESH).unwrap();
    f.receiver().apply_file(USER, frame(&other, NEW)).unwrap();
    let (_, mut state) = r.open().unwrap();
    let id = &state.resolve("other").unwrap().1.file.as_ref().unwrap().id;
    let backup = f.0.join(format!("files/.pv-{id}-previous"));
    assert!(backup.exists());
    let (resume, wait) = channel();
    let wait = Mutex::new(wait);
    r.worker_probe = Some(Arc::new(move |alias| {
        if alias != "other" {
            wait.lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(30))
                .unwrap();
        }
    }));
    r.effect_limit = Duration::from_secs(3);
    assert_eq!(r.maintain(), Err(Error::Unknown));
    assert!(!backup.exists());
    assert!(f.previous().exists());
    assert_eq!(r.reconcile_file("app", 8, FRESH), Err(Error::Busy));
    resume.send(()).unwrap();
    drop(f.receiver().guard("app").unwrap());
    assert!(!f.previous().exists());
}

#[test]
fn owner_can_replace_the_directory_or_discard_a_missing_or_changed_backup() {
    for case in ["directory", "lost", "changed"] {
        let f = Fixture::new();
        f.apply();
        let r = f.receiver();
        let other = r.plan(USER, "other", ID, FRESH).unwrap();
        let previous = f.previous();
        match case {
            "directory" => {
                let old = f.0.join("old");
                fs::rename(f.0.join("files"), &old).unwrap();
                fs::DirBuilder::new()
                    .mode(0o700)
                    .create(f.0.join("files"))
                    .unwrap();
                create(&f.live(), NEW);
            }
            "lost" => fs::remove_file(previous).unwrap(),
            _ => fs::write(previous, b"manual edit").unwrap(),
        }
        assert_eq!(
            r.reconcile_file("alias", 8, FRESH)
                .map(|report| report.revision),
            Ok(9)
        );
        assert!(!f.previous().exists());
        assert_eq!(r.plan(USER, "other", ID, FRESH).unwrap(), other);
        let p = r.plan(USER, "app", NEXT, NAMES).unwrap();
        assert_eq!(
            r.apply_file(USER, frame(&p, INITIAL)).unwrap().outcome,
            Applied
        );
        assert_eq!(read(&f.previous()), NEW);
    }
}

#[test]
fn prepared_closure_confirms_backup_and_rejects_older_ticket_or_foreign_stage() {
    for step in [
        "prepared",
        "file-intent",
        "file-exchanged",
        "previous-renamed",
    ] {
        for lost in [true, false] {
            let f = Fixture::new();
            let mut r = f.receiver();
            let old = plan(&r);
            f.apply();
            let other = r.plan(USER, "other", ID, FRESH).unwrap();
            let p = r.plan(USER, "app", NEXT, NAMES).unwrap();
            f.cut(step);
            fs::write(f.live(), b"LOCAL=confirmed\n").unwrap();
            let observe = || f.receiver().observe_file("app", 8, &["LOCAL"]).unwrap();
            let seen = observe();
            assert_eq!(
                r.close_and_reconcile_file(USER, &old.ticket, &seen),
                Err(Error::NotFound)
            );
            if lost {
                fs::remove_file(f.previous()).unwrap();
            } else {
                fs::write(f.previous(), b"manual backup edit").unwrap();
            }
            assert_eq!(
                r.close_and_reconcile_file(USER, &p.ticket, &seen),
                Err(Error::Conflict)
            );
            let seen = observe();
            if step == "file-intent" {
                let stage = fs::read_dir(f.0.join("files"))
                    .unwrap()
                    .flatten()
                    .find(|e| e.file_name().to_string_lossy().ends_with("-stage"))
                    .unwrap()
                    .path();
                let bytes = read(&stage);
                fs::write(&stage, b"Z=changed\nKEEP=same\n").unwrap();
                assert_eq!(
                    r.close_and_reconcile_file(USER, &p.ticket, &seen),
                    Err(Error::MoveAsideAndRetry(stage.clone()))
                );
                assert!(stage.exists());
                fs::write(stage, bytes).unwrap();
            }
            r.clock = || SystemTime::UNIX_EPOCH + Duration::from_secs(START + 100);
            r.worker_probe = Some(std::sync::Arc::new(|step| {
                assert_eq!(step, "adopted");
                journal::SYNCS.with_borrow(|calls| {
                    assert!(calls.starts_with(&["service-file", "service-directory"]))
                });
            }));
            assert_eq!(
                r.close_and_reconcile_file(USER, &p.ticket, &seen)
                    .unwrap()
                    .outcome,
                OwnerClosedUnknown
            );
            let r = f.receiver();
            assert_eq!(r.plan(USER, "other", ID, FRESH).unwrap(), other);
            if step == "file-exchanged" {
                assert_eq!(read(&f.previous()), NEW);
                let (_, mut state) = r.open().unwrap();
                assert_eq!(
                    state
                        .resolve("app")
                        .unwrap()
                        .1
                        .file
                        .as_ref()
                        .unwrap()
                        .previous
                        .as_ref()
                        .unwrap()
                        .since,
                    START
                );
            } else {
                assert!(!f.previous().exists());
            }
            let fresh = r.plan(USER, "app", OTHER, FRESH).unwrap();
            assert_eq!(
                r.apply_file(USER, frame(&fresh, NEW)).unwrap().outcome,
                Applied
            );
            assert_eq!(read(&f.previous()), b"LOCAL=confirmed\n");
        }
    }
}

#[test]
fn timed_out_adoption_keeps_the_guard_and_cannot_commit_a_late_revision() {
    use std::sync::{Arc, Mutex, mpsc::channel};
    let f = Fixture::new();
    let mut r = f.receiver();
    let (release, wait) = channel();
    let wait = Mutex::new(wait);
    r.effect_limit = Duration::from_secs(3);
    r.worker_probe = Some(Arc::new(move |step| {
        assert_eq!(step, "adopted");
        wait.lock()
            .unwrap()
            .recv_timeout(Duration::from_secs(30))
            .unwrap();
    }));
    assert_eq!(r.reconcile_file("app", 7, NAMES), Err(Error::Unknown));
    let r = f.receiver();
    assert_eq!(r.reconcile_file("alias", 7, NAMES), Err(Error::Busy));
    release.send(()).unwrap();
    drop(r.guard("app").unwrap());
    assert_eq!(
        r.reconcile_file("app", 7, NAMES)
            .map(|report| report.revision),
        Ok(8)
    );
}

#[test]
fn dropping_the_guard_releases_the_lock_even_with_an_inherited_descriptor() {
    let f = Fixture::new();
    let r = f.receiver();
    let guard = r.guard("app").unwrap();
    // Like fork before exec, dup shares the open file description.
    let inherited = guard.0.try_clone().unwrap();
    assert_eq!(r.maintain(), Err(Error::Busy));
    drop(guard);
    r.maintain().unwrap();
    drop(inherited);
}

#[test]
fn reconciliation_without_an_intent_leaves_a_foreign_stage_untouched() {
    let f = Fixture::new();
    let stage = f
        .previous()
        .to_str()
        .unwrap()
        .replace("-previous", "-stage");
    create(Path::new(&stage), NEW);
    assert_eq!(
        f.receiver().reconcile_file("app", 7, NAMES),
        Err(Error::Conflict)
    );
    assert_eq!(read(Path::new(&stage)), NEW);
    assert_eq!(read(&f.live()), INITIAL);
}

#[test]
fn stale_live_observation_cannot_discard_an_edited_backup() {
    let f = Fixture::new();
    f.apply();
    let r = f.receiver();
    let p = r.plan(USER, "app", NEXT, NAMES).unwrap();
    f.cut("prepared");
    fs::write(f.previous(), b"edited").unwrap();
    let observed = r.observe_file("app", 8, FRESH).unwrap();
    fs::write(f.live(), INITIAL).unwrap();
    assert_eq!(
        r.close_and_reconcile_file(USER, &p.ticket, &observed),
        Err(Error::Conflict)
    );
    assert_eq!(read(&f.previous()), b"edited");
}

#[test]
fn owner_can_quarantine_the_named_slot_and_resume_without_resetting_the_journal() {
    for case in ["mode", "symlink", "oversize", "stage"] {
        for pending in [false, true] {
            if !pending && case == "stage" {
                continue;
            }
            let f = Fixture::new();
            f.apply();
            let r = f.receiver();
            let other = r.plan(USER, "other", ID, FRESH).unwrap();
            let staged = case == "stage";
            let ticket = pending.then(|| {
                let p = r.plan(USER, "app", NEXT, NAMES).unwrap();
                f.cut(if staged {
                    "file-exchanged"
                } else {
                    "file-intent"
                });
                p.ticket
            });
            let names = if staged { NAMES } else { FRESH };
            let slot = if staged {
                f.previous().with_file_name(
                    f.previous()
                        .file_name()
                        .unwrap()
                        .to_str()
                        .unwrap()
                        .replace("-previous", "-stage"),
                )
            } else {
                f.previous()
            };
            if !staged {
                fs::remove_file(&slot).unwrap();
            }
            match case {
                "mode" => {
                    File::options()
                        .create_new(true)
                        .write(true)
                        .mode(0o644)
                        .open(&slot)
                        .unwrap()
                        .write_all(NEW)
                        .unwrap();
                    assert_eq!(slot.metadata().unwrap().mode() & 0o777, 0o644);
                }
                "symlink" => symlink(f.0.join("files/other"), &slot).unwrap(),
                "oversize" => create(&slot, &vec![b'x'; crate::MAX_FRAME + 1]),
                _ => fs::write(&slot, b"LOCAL=edit\n").unwrap(),
            }
            let before = fs::read(f.0.join("journal/journal")).unwrap();
            let Err(Error::MoveAsideAndRetry(path)) = r.observe_file("app", 8, names) else {
                panic!("missing owner remedy for {case}");
            };
            assert_eq!(path, slot);
            if staged {
                assert_eq!(r.maintain(), Err(Error::MoveAsideAndRetry(slot.clone())));
            }
            if !pending {
                assert_eq!(
                    r.reconcile_file("app", 8, names),
                    Err(Error::MoveAsideAndRetry(path.clone()))
                );
            }
            assert_eq!(fs::read(f.0.join("journal/journal")).unwrap(), before);
            fs::rename(path, f.0.join("quarantined")).unwrap();
            if let Some(ticket) = ticket {
                let observed = r.observe_file("app", 8, names).unwrap();
                r.close_and_reconcile_file(USER, &ticket, &observed)
                    .unwrap();
            } else {
                r.reconcile_file("app", 8, names).unwrap();
            }
            let p = r.plan(USER, "app", OTHER, FRESH).unwrap();
            assert_eq!(r.apply_file(USER, frame(&p, NEW)).unwrap().outcome, Applied);
            assert_eq!(r.plan(USER, "other", ID, FRESH).unwrap(), other);
            assert_eq!(read(&f.0.join("files/other")), INITIAL);
        }
    }
}

#[test]
fn recreated_directory_reports_and_expires_only_unchanged_old_slots() {
    let f = Fixture::new();
    let r = f.receiver();
    let files = f.0.join("files");
    let current = f.previous();
    fs::rename(&files, f.0.join("retired")).unwrap();
    fs::DirBuilder::new().mode(0o700).create(&files).unwrap();
    create(&f.live(), INITIAL);
    let previous = ".pv-0123456789abcdef0123456789abcdef-0-previous";
    let stage = ".pv-0123456789abcdef0123456789abcdef-1-stage";
    let unrelated = ".pv-not-a-slot";
    for slot in [previous, stage, unrelated] {
        create(&files.join(slot), NEW);
    }
    let sibling = current.with_file_name(
        current
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .replace("-0-previous", "-1-previous"),
    );
    create(&sibling, NEW);
    let report = r.reconcile_file("app", 7, NAMES).unwrap();
    assert_eq!(report.revision, 8);
    assert_eq!(
        report.cleanup,
        BTreeMap::from([(previous.into(), START + DAY), (stage.into(), START + DAY)])
    );
    let mut early = f.receiver();
    early.clock = || SystemTime::UNIX_EPOCH + Duration::from_secs(START + DAY - 1);
    // The other target still refers to the retired directory.
    early.maintain_locked("app").unwrap();
    assert_eq!(read(&files.join(previous)), NEW);
    assert_eq!(read(&files.join(stage)), NEW);
    create(&files.join("other"), INITIAL);
    fs::remove_file(&sibling).unwrap();
    r.reconcile_file("other", 7, NAMES).unwrap();
    expire(f.receiver()).maintain().unwrap();
    assert!(!files.join(previous).exists());
    assert!(!files.join(stage).exists());
    assert_eq!(read(&files.join(unrelated)), NEW);
}

#[test]
fn maintenance_preserves_edits_to_a_scheduled_leftover() {
    let f = Fixture::empty();
    let r = f.receiver();
    r.register_files(&[registration(&f.live(), &["app"])])
        .unwrap();
    let files = f.0.join("files");
    fs::rename(&files, f.0.join("retired")).unwrap();
    fs::DirBuilder::new().mode(0o700).create(&files).unwrap();
    create(&f.live(), INITIAL);
    let slot = files.join(".pv-0123456789abcdef0123456789abcdef-0-previous");
    create(&slot, INITIAL);
    r.reconcile_file("app", 7, NAMES).unwrap();
    fs::write(&slot, NEW).unwrap();
    assert_eq!(
        expire(f.receiver()).maintain(),
        Err(Error::MoveAsideAndRetry(slot.clone()))
    );
    assert_eq!(read(&slot), NEW);
}

fn check_restored_slot(recreate: bool) {
    let f = Fixture::empty();
    let r = f.receiver();
    r.register_files(&[registration(&f.live(), &["app"])])
        .unwrap();
    let files = f.0.join("files");
    let before = files.metadata().unwrap().ino();
    if recreate {
        fs::remove_dir_all(&files).unwrap();
        fs::DirBuilder::new().mode(0o700).create(&files).unwrap();
        create(&f.live(), INITIAL);
    } else {
        fs::write(f.live(), INITIAL).unwrap();
    }
    let after = files.metadata().unwrap().ino();
    eprintln!("recreate={recreate}, directory inode {before} -> {after}");
    let name = ".pv-0123456789abcdef0123456789abcdef-0-previous";
    let slot = files.join(name);
    create(&slot, NEW);

    // Observation alone never authorizes cleanup.
    r.observe_file("app", 7, NAMES).unwrap();
    if before == after {
        expire(f.receiver()).maintain().unwrap();
        assert_eq!(read(&slot), NEW);
    }
    let report = r.reconcile_file("app", 7, NAMES).unwrap();
    assert_eq!(report.cleanup, BTreeMap::from([(name.into(), START + DAY)]));
    let mut early = f.receiver();
    early.clock = || SystemTime::UNIX_EPOCH + Duration::from_secs(START + DAY - 1);
    assert_eq!(
        early.reconcile_file("app", 8, NAMES).unwrap().cleanup,
        report.cleanup
    );
    early.maintain().unwrap();
    assert_eq!(read(&slot), NEW);
    expire(f.receiver()).maintain().unwrap();
    assert!(!slot.exists());
}

#[test]
fn restored_slot_in_place() {
    check_restored_slot(false);
}

#[test]
fn restored_slot_after_removal_and_recreation() {
    check_restored_slot(true);
}
