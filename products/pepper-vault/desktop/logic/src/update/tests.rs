//! The update against a server on this computer, with keys of these tests.
use super::*;
use crate::{Clipboard, Language, Pick, Standin};
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::io::{BufRead, BufReader};
use std::net::TcpListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

const SECRET: [u8; 32] = [7; 32];
const OLD: &[u8] = b"#!/bin/sh\necho old\n";
const NEW: &[u8] = b"#!/bin/sh\necho new\n";
const DAY_ONE: i64 = 1_800_000_000;
/// With letters that are in no code page of Windows together.
const HOME: &str = "программа ☂ é";

struct Fake(PathBuf);

impl Clipboard for Fake {
    fn set(&self, _: &str) -> std::result::Result<(), String> {
        Ok(())
    }
    fn get(&self) -> std::result::Result<Option<String>, String> {
        Ok(None)
    }
    fn clear(&self) -> std::result::Result<(), String> {
        Ok(())
    }
}

impl Host for Fake {
    fn pick(&self, what: Pick, _: Language) -> Option<PathBuf> {
        Some(match what {
            Pick::Import => self.0.join("passwords.txt"),
            _ => self.0.join("base/demo.kdbx"),
        })
    }
}

/// What the server gives, by the path, and what it was asked, to the last byte.
#[derive(Default)]
struct Site {
    files: Mutex<BTreeMap<String, Vec<u8>>>,
    asked: Mutex<Vec<String>>,
    /// What happens on the disk when the program is asked for.
    during: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    /// So many bytes of the program are promised and never come.
    missing: AtomicUsize,
}

impl Site {
    fn open() -> (Arc<Self>, u16) {
        let site = Arc::new(Self::default());
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let own = site.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut request = String::new();
                while reader.read_line(&mut request).unwrap() > 2 {}
                let path = request.split(' ').nth(1).unwrap().to_owned();
                own.asked.lock().unwrap().push(request);
                if path.ends_with("/program.bin")
                    && let Some(happens) = own.during.lock().unwrap().take()
                {
                    happens();
                }
                let (status, body) = match own.files.lock().unwrap().get(&path) {
                    Some(body) => ("200 OK", body.clone()),
                    None => ("404 Not Found", Vec::new()),
                };
                let missing = own.missing.load(Ordering::SeqCst);
                let missing = if path.ends_with("/program.bin") {
                    missing
                } else {
                    0
                };
                let length = body.len() + missing;
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n"
                );
                let _ = stream.write_all(&body);
            }
        });
        (site, port)
    }

    fn put(&self, path: &str, body: impl Into<Vec<u8>>) {
        self.files.lock().unwrap().insert(path.into(), body.into());
    }

    fn asked(&self) -> Vec<String> {
        std::mem::take(&mut self.asked.lock().unwrap())
    }
}

/// How the program lies on the disk of this system.
fn place(folder: &Path, content: &[u8]) -> Program {
    if !cfg!(target_os = "macos") {
        let file = folder.join("Pepper Vault.exe");
        fs::write(&file, content).unwrap();
        return Program::at(file);
    }
    let bundle = folder.join("Pepper Vault.app");
    fs::create_dir_all(bundle.join("Contents/MacOS")).unwrap();
    fs::write(bundle.join("Contents/MacOS/pepper"), content).unwrap();
    Program::at(bundle)
}

fn content(program: &Program) -> Vec<u8> {
    let inside = program.path().join("Contents/MacOS/pepper");
    fs::read(if inside.exists() {
        inside
    } else {
        program.path().to_owned()
    })
    .unwrap()
}

/// What a release holds for this system.
fn packed(folder: &Path, content: &[u8]) -> Vec<u8> {
    if !cfg!(target_os = "macos") {
        return content.to_owned();
    }
    let (from, zip) = (folder.join("made"), folder.join("made.zip"));
    let made = place(&from, content);
    let mut ditto = Command::new("/usr/bin/ditto");
    let done = ditto
        .args(["-c", "-k", "--keepParent"])
        .arg(made.path())
        .arg(&zip);
    assert!(done.status().unwrap().success());
    fs::read(zip).unwrap()
}

struct Trial {
    folder: PathBuf,
    site: Arc<Site>,
    port: u16,
    program: Program,
    updates: Updates,
    desk: Desk<Standin, Fake>,
    started: Arc<AtomicUsize>,
}

impl Drop for Trial {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.folder);
    }
}

fn at(seconds: i64) -> Moment {
    let wall = std::time::Duration::from_secs(seconds.try_into().unwrap());
    Moment::new(std::time::Duration::ZERO, wall)
}

impl Trial {
    fn new(own: &str) -> Self {
        static NUMBER: AtomicUsize = AtomicUsize::new(0);
        let number = NUMBER.fetch_add(1, Ordering::Relaxed);
        let folder = format!("pepper-vault-update-{}-{number}", std::process::id());
        let folder = std::env::temp_dir().join(folder);
        let _ = fs::remove_dir_all(&folder);
        for name in ["base", HOME] {
            fs::create_dir_all(folder.join(name)).unwrap();
        }
        let desk = Desk::new(
            Standin,
            Fake(folder.clone()),
            folder.join("data"),
            at(DAY_ONE),
        );
        let (site, port) = Site::open();
        let program = place(&folder.join(HOME), OLD);
        let started = Arc::new(AtomicUsize::new(0));
        let source = Source::local(&signing::public(&SECRET), port);
        Self {
            updates: updates(own, source, &program, &folder, &started),
            desk: desk.unwrap(),
            folder,
            site,
            port,
            program,
            started,
        }
    }

    /// The program is started once more, as another version or on another day.
    fn again(&mut self, own: &str) {
        let source = Source::local(&signing::public(&SECRET), self.port);
        self.updates = updates(own, source, &self.program, &self.folder, &self.started);
    }

    fn manifest(&self, version: &str, file: &[u8]) -> Manifest {
        let text = |text: &str| text.to_owned();
        Manifest {
            version: Version::parse(version).unwrap(),
            notes: Notes {
                ru: text("Новое"),
                en: text("News"),
            },
            files: BTreeMap::from([(SYSTEM.to_owned(), File::of("program.bin", file))]),
        }
    }

    /// A release under this name, whatever its parts say.
    fn publish(&self, name: &str, signed: Vec<u8>, file: &[u8]) {
        let tags = json!([
            { "ref": "refs/tags/pepper-vault-v0.0.1" },
            { "ref": format!("refs/tags/pepper-vault-v{name}") },
            { "ref": "refs/tags/pepper-vault-v9.0.0-beta" },
        ]);
        self.site.put("/tags", tags.to_string());
        let folder = format!("/download/pepper-vault-v{name}");
        self.site.put(&format!("{folder}/update.json"), signed);
        self.site.put(&format!("{folder}/program.bin"), file);
    }

    fn release(&self, version: &str) {
        let file = packed(&self.folder, NEW);
        let signed = signing::sign(&self.manifest(version, &file), &SECRET).unwrap();
        self.publish(version, signed, &file);
    }

    /// The program is started once more, and this happens to its next version.
    fn restarts(
        &mut self,
        restart: impl Fn(&Program) -> std::io::Result<()> + Send + Sync + 'static,
    ) {
        let source = Source::local(&signing::public(&SECRET), self.port);
        let (program, data) = (Ok(self.program.clone()), self.folder.join("data"));
        self.updates = Updates::new("0.0.1", source, program, &data, restart);
    }

    /// What lies next to the program.
    fn beside(&self) -> Vec<PathBuf> {
        let entries = fs::read_dir(self.folder.join(HOME)).unwrap();
        let paths = entries.map(|entry| entry.unwrap().path());
        paths.filter(|path| path != self.program.path()).collect()
    }

    fn call(&self, request: Value) -> Value {
        self.updates.call(request, &self.desk, at(DAY_ONE))
    }

    fn check(&self) -> Value {
        self.call(json!({ "op": "update_check", "manual": true }))
    }

    fn load(&self) -> Value {
        self.call(json!({ "op": "update_load" }))
    }

    fn install(&self, drops: bool) -> Value {
        self.call(json!({ "op": "update_install", "drops": drops }))
    }

    fn desk(&self, mut request: Value) -> Value {
        request["locks"] = json!(0);
        self.desk.call(request, at(DAY_ONE))
    }

    fn session(&self) -> Value {
        self.desk(json!({ "op": "state" }))["ok"]["session"].take()
    }

    /// An open database with an entry, and the bytes of its file.
    fn database(&self) -> Vec<u8> {
        self.desk(json!({ "op": "pick", "new": true }));
        let state = self.desk(json!({ "op": "create", "phrase": "invented phrase" }));
        assert_eq!(state["ok"]["session"], "open", "{state}");
        let added = self.desk(json!({
            "op": "add", "group": state["ok"]["root"], "title": "Mail", "username": "demo-user",
            "password": "synthetic", "url": "", "notes": "",
        }));
        assert!(added["ok"].is_string(), "{added}");
        fs::read(self.folder.join("base/demo.kdbx")).unwrap()
    }

    /// Nothing was replaced, nothing is left over and the database is open.
    #[track_caller]
    fn untouched(&self) {
        assert_eq!(content(&self.program), OLD);
        assert_eq!(self.beside(), [""; 0].map(PathBuf::from));
        assert_eq!(self.started.load(Ordering::SeqCst), 0);
        assert_eq!(self.session(), "open");
    }
}

fn updates(
    own: &str,
    source: Option<Source>,
    program: &Program,
    folder: &Path,
    started: &Arc<AtomicUsize>,
) -> Updates {
    let started = started.clone();
    let program = Ok(program.clone());
    Updates::new(own, source, program, &folder.join("data"), move |_| {
        started.fetch_add(1, Ordering::SeqCst);
        Ok(())
    })
}

#[track_caller]
fn failed(answer: &Value, code: &str) {
    assert_eq!(answer["failure"]["code"], code, "{answer}");
}

/// AC-1, AC-3. The whole way: the database is closed, its file stays as it is.
#[test]
fn a_newer_version_is_found_loaded_and_put_in_the_place_of_this_one() {
    let trial = Trial::new("0.0.1");
    let file = trial.database();
    trial.release("0.0.10");
    let found = &trial.check()["ok"];
    assert_eq!(
        (&found["stage"], &found["new"]["version"]),
        (&json!("found"), &json!("0.0.10"))
    );
    assert_eq!(
        found["new"]["notes"],
        json!({ "ru": "Новое", "en": "News" })
    );
    failed(&trial.install(true), "internal");
    assert_eq!(trial.load()["ok"]["stage"], "ready");
    assert_eq!(
        (content(&trial.program).as_slice(), trial.session()),
        (OLD, json!("open"))
    );

    let done = trial.install(false);
    assert_eq!(done["ok"]["stage"], "installed", "{done}");
    assert_eq!(content(&trial.program), NEW);
    assert_eq!(trial.started.load(Ordering::SeqCst), 1);
    assert_eq!(fs::read(trial.folder.join("base/demo.kdbx")).unwrap(), file);
    // Until the program ends nothing opens a database again.
    assert_eq!(trial.session(), "working");
    failed(
        &trial.desk(json!({ "op": "unlock", "phrase": "invented phrase" })),
        "busy",
    );
    // Until the next start the former version is there, under its own name.
    let former = trial.beside()[0].join(trial.program.path().file_name().unwrap());
    assert_eq!(content(&Program::at(former)), OLD);
    let mut trial = trial;
    trial.again("0.0.10");
    trial.updates.clean();
    assert_eq!(trial.beside().len(), 0, "the former version is gone");
}

/// Only what an update has made is removed, whatever the names next to it are.
#[test]
fn files_of_others_next_to_the_program_stay() {
    let mut trial = Trial::new("0.0.1");
    trial.database();
    trial.release("0.0.2");
    let name = trial.program.path().file_name().unwrap().to_str().unwrap();
    let others: Vec<_> = [".old", ".new", ".update", ".update-0123456789abcdef"]
        .iter()
        .map(|ending| trial.folder.join(HOME).join(format!("{name}{ending}")))
        .collect();
    fs::write(&others[0], "a backup").unwrap();
    for folder in &others[1..] {
        fs::create_dir(folder).unwrap();
        fs::write(folder.join("new"), "a letter").unwrap();
    }
    let stay = |trial: &Trial, count: usize| {
        assert_eq!(fs::read(&others[0]).unwrap(), b"a backup");
        for folder in &others[1..] {
            assert_eq!(fs::read(folder.join("new")).unwrap(), b"a letter");
        }
        assert_eq!(trial.beside().len(), others.len() + count);
    };
    // A start without an update before it.
    trial.updates.clean();
    stay(&trial, 0);
    // A name that is taken is refused, and what has it stays.
    let taken = trial.program.begin_as(".update-0123456789abcdef");
    assert_eq!(taken.unwrap_err().code, Code::UpdatePlace);
    stay(&trial, 0);
    trial.check();
    assert_eq!(trial.load()["ok"]["stage"], "ready");
    stay(&trial, 1);
    assert_eq!(trial.install(false)["ok"]["stage"], "installed");
    // Something that the owner has put into the folder of the update.
    let own = trial.beside();
    let own = own.iter().find(|path| !others.contains(path)).unwrap();
    fs::write(own.join("notes"), "mine").unwrap();
    // A build without a key removes nothing at all.
    let former = own.join(name);
    trial.updates = updates("0.0.2", None, &trial.program, &trial.folder, &trial.started);
    trial.updates.clean();
    assert!(former.exists());
    // Nor does the former version, if the owner has opened it there.
    trial.updates = {
        let source = Source::local(&signing::public(&SECRET), trial.port);
        let program = Program::at(&former);
        updates("0.0.1", source, &program, &trial.folder, &trial.started)
    };
    trial.updates.clean();
    assert!(former.exists());
    trial.again("0.0.2");
    trial.updates.clean();
    assert!(!former.exists());
    assert_eq!(fs::read(own.join("notes")).unwrap(), b"mine");
    stay(&trial, 1);
}

/// A note counts only for this program at this place and in the form that an
/// update gives it. Whatever else it names stays whole.
#[test]
fn a_note_that_points_elsewhere_removes_nothing() {
    let mut trial = Trial::new("0.0.1");
    let own = trial.program.path().to_owned();
    let name = own.file_name().unwrap().to_str().unwrap();
    let home = trial.folder.join(HOME);
    let elsewhere = trial.folder.join("elsewhere");
    let number = "0123456789abcdef";
    let wrong = [
        elsewhere.join(format!("{name}.update-{number}")),
        home.join(format!("Album.update-{number}")),
        home.join(format!("{name}.update-2026")),
        home.join(format!("{name}.update-{}", number.to_uppercase())),
        home.join(format!("{name}.update-{number}0")),
        home.join(format!("{name}.update-{number}")).join("deeper"),
    ];
    let note = |trial: &mut Trial, folder: &Path| {
        let file = trial.folder.join("data/updates.json");
        let habit = json!({ "automatic": true, "asked": null, "attempt": folder });
        fs::write(file, habit.to_string()).unwrap();
        trial.again("0.0.1");
        trial.updates.clean();
    };
    for folder in &wrong {
        fs::create_dir_all(folder).unwrap();
        for file in ["new", name] {
            fs::write(folder.join(file), "a letter").unwrap();
        }
        note(&mut trial, folder);
        for file in ["new", name] {
            let kept = fs::read(folder.join(file)).unwrap();
            assert_eq!(kept, b"a letter", "{}", folder.display());
        }
    }
    // The right form is that of `begin`, and there the note counts. This one is from
    // a version that did not record what it has made: only an empty folder goes.
    let right = trial.program.begin().unwrap();
    fs::write(right.download(), "loaded").unwrap();
    note(&mut trial, right.folder());
    assert_eq!(fs::read(right.download()).unwrap(), b"loaded");
    fs::remove_file(right.download()).unwrap();
    note(&mut trial, right.folder());
    assert!(!right.folder().exists());
}

/// In the folder of an update, also under the names that it uses itself.
#[test]
fn a_file_of_others_in_the_folder_of_an_update_stays() {
    // What the update has reached: loaded, or replaced.
    for replaced in [false, true] {
        for foreign in ["inside/mine.txt", "new/album.txt", "new", "notes"] {
            if !replaced && foreign.starts_with("new") {
                // There the loaded version has this name.
                continue;
            }
            let mut trial = Trial::new("0.0.1");
            trial.release("0.0.2");
            trial.check();
            assert_eq!(trial.load()["ok"]["stage"], "ready");
            if replaced {
                assert_eq!(trial.install(false)["ok"]["stage"], "installed");
            }
            let folder = trial.beside().remove(0);
            let file = folder.join(foreign);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(&file, "mine").unwrap();
            // Twice: the second start does not take the rest for its own.
            for _ in 0..2 {
                trial.again("0.0.2");
                trial.updates.clean();
                assert_eq!(fs::read(&file).unwrap(), b"mine", "{replaced} {foreign}");
            }
            // What the update has made is gone.
            assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);
        }
    }
}

/// RB-233. A file of somebody else under a name of the update itself, at every
/// step: it stays, and what the update has made goes all the same.
#[test]
fn a_foreign_file_under_a_name_of_the_update_stays() {
    let mac = cfg!(target_os = "macos");
    let program = if mac {
        "Pepper Vault.app"
    } else {
        "Pepper Vault.exe"
    };
    let within = format!("{program}/Contents/mine.txt");
    let unpacked = "inside/Pepper Vault.app/mine.txt";
    let mut cases = vec![
        // Loaded and not installed.
        (false, unpacked),
        (false, "new"),
        // Installed: the former version is there under the name of the program.
        (true, unpacked),
        (true, "new"),
    ];
    match mac {
        // Next to the files of the application, and in its place.
        true => cases.extend([(false, &*within), (true, &*within)]),
        false => cases.extend([(false, program), (true, program)]),
    }
    for (installed, foreign) in cases {
        let mut trial = Trial::new("0.0.1");
        trial.release("0.0.2");
        trial.check();
        assert_eq!(trial.load()["ok"]["stage"], "ready");
        if installed {
            assert_eq!(trial.install(false)["ok"]["stage"], "installed");
        }
        let folder = trial.beside().remove(0);
        let file = folder.join(foreign);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        // In the place of what the update had there, if it had something.
        fs::write(&file, "mine").unwrap();
        for _ in 0..2 {
            trial.again("0.0.2");
            trial.updates.clean();
            assert_eq!(fs::read(&file).unwrap(), b"mine", "{installed} {foreign}");
        }
        let mut left = Vec::new();
        let mut folders = vec![folder];
        while let Some(folder) = folders.pop() {
            for entry in fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                match path.is_dir() {
                    true => folders.push(path),
                    false => left.push(path),
                }
            }
        }
        assert_eq!(left, [file], "{installed} {foreign}: only the foreign file");
        assert_eq!(content(&trial.program), if installed { NEW } else { OLD });
    }
}

/// A download that breaks off leaves nothing. A crash in the middle of one leaves a
/// part that nobody can tell from a file of somebody else: it stays.
#[test]
fn a_part_of_a_download_goes_only_if_the_update_saw_it_last() {
    let mut trial = Trial::new("0.0.1");
    trial.database();
    trial.release("0.0.2");
    trial.check();
    let path = "/download/pepper-vault-v0.0.2/program.bin";
    trial.site.put(path, "a part");
    failed(&trial.load(), "update_damaged");
    assert_eq!(trial.beside().len(), 0);

    let attempt = trial.program.begin().unwrap();
    trial.updates.note(Some(&attempt)).unwrap();
    let whole = File::of("program.bin", b"whole").sha256;
    trial.updates.record(vec![Attempt::whole(&whole)]).unwrap();
    fs::write(attempt.download(), "a part").unwrap();
    trial.again("0.0.1");
    trial.updates.clean();
    assert_eq!(fs::read(attempt.download()).unwrap(), b"a part");
}

/// Another file takes the name of the download while that is loaded. The update does
/// not take it for its own part, neither now nor at the next start.
#[cfg(unix)]
#[test]
fn a_file_that_replaces_the_download_stays() {
    let mut trial = Trial::new("0.0.1");
    trial.database();
    trial.release("0.0.2");
    trial.check();
    let home = trial.folder.join(HOME);
    *trial.site.during.lock().unwrap() = Some(Box::new(move || {
        let named = |path: &PathBuf| path.to_string_lossy().contains(".update-");
        let entries = fs::read_dir(&home).unwrap();
        let mut paths = entries.map(|entry| entry.unwrap().path());
        let letter = home.join("letter");
        fs::write(&letter, "mine").unwrap();
        fs::rename(letter, paths.find(named).unwrap().join("new")).unwrap();
    }));
    failed(&trial.load(), "update_damaged");
    for _ in 0..2 {
        let left = trial.beside();
        assert_eq!(left.len(), 1);
        assert_eq!(fs::read(left[0].join("new")).unwrap(), b"mine");
        trial.again("0.0.1");
        trial.updates.clean();
    }
}

/// Somebody saves into the file of the download itself. It stays, whatever comes of
/// the download, and nothing is written over it. Without that, the part goes.
#[test]
fn contents_saved_into_the_download_stay() {
    let path = "/download/pepper-vault-v0.0.2/program.bin";
    for (kind, code) in [
        ("empty", "update_damaged"),
        ("none", "update_unreachable"),
        ("half", "update_unreachable"),
    ] {
        for saved in [true, false] {
            let mut trial = Trial::new("0.0.1");
            trial.database();
            trial.release("0.0.2");
            trial.check();
            let mut part = Vec::new();
            {
                let mut files = trial.site.files.lock().unwrap();
                let body = files.remove(path).unwrap();
                if kind == "half" {
                    part.extend_from_slice(&body[..body.len() / 2]);
                    let missing = body.len() - part.len();
                    trial.site.missing.store(missing, Ordering::SeqCst);
                }
                if kind != "none" {
                    files.insert(path.into(), part.clone());
                }
            }
            let home = trial.folder.join(HOME);
            let named = |path: &PathBuf| path.to_string_lossy().contains(".update-");
            *trial.site.during.lock().unwrap() = Some(Box::new(move || {
                let entries = fs::read_dir(&home).unwrap();
                let mut paths = entries.map(|entry| entry.unwrap().path());
                let file = paths.find(named).unwrap().join("new");
                assert_eq!(fs::read(&file).unwrap(), b"");
                if saved {
                    fs::write(file, "mine, and longer than any part of a program").unwrap();
                }
            }));
            failed(&trial.load(), code);
            let mut expected = b"mine, and longer than any part of a program".to_vec();
            expected.extend(part);
            for _ in 0..2 {
                let left = trial.beside();
                assert_eq!(left.len(), usize::from(saved), "{kind} {saved}");
                if saved {
                    assert_eq!(fs::read(left[0].join("new")).unwrap(), expected, "{kind}");
                }
                trial.again("0.0.1");
                trial.updates.clean();
            }
        }
    }
}

/// The folder of the unpacked archive can get a file of somebody else as well.
#[test]
fn only_what_comes_from_the_archive_is_recorded() {
    let trial = Trial::new("0.0.1");
    let [one, two] = ["one", "two"].map(|name| {
        let folder = trial.folder.join(name);
        fs::create_dir_all(folder.join("app/inner")).unwrap();
        fs::write(folder.join("app/inner/code"), NEW).unwrap();
        folder
    });
    fs::write(one.join("app/letter"), "mine").unwrap();
    let made = json!(program::both(&one, &two).unwrap());
    let paths: Vec<_> = made.as_array().unwrap().iter().collect();
    assert_eq!(paths.len(), 4, "{made}");
    assert!(!made.to_string().contains("letter"));
}

/// A link in the place of a folder of the update leads to files of somebody else.
#[cfg(unix)]
#[test]
fn nothing_is_removed_through_a_link() {
    let trial = Trial::new("0.0.1");
    let attempt = trial.program.begin().unwrap();
    let (home, inside) = (trial.folder.join("home"), attempt.folder().join("inside"));
    fs::create_dir(&home).unwrap();
    fs::write(home.join("letter"), "mine").unwrap();
    std::os::unix::fs::symlink(&home, &inside).unwrap();
    let made = json!([
        { "path": "inside/letter", "is": { "file": File::of("", b"mine").sha256 } },
        { "path": "inside", "is": "folder" },
    ]);
    let made: Vec<Made> = serde_json::from_value(made).unwrap();
    assert!(attempt.clean(&made, 1));
    assert_eq!(fs::read(home.join("letter")).unwrap(), b"mine");
    assert!(fs::symlink_metadata(&inside).is_ok());
}

/// The system does not open the new version: the former one is back in its place,
/// also if the new one is gone by then, and the update can be tried again.
#[test]
fn a_new_version_that_does_not_open_gives_the_place_back() {
    let mut trial = Trial::new("0.0.1");
    trial.database();
    trial.release("0.0.2");
    let tried = AtomicUsize::new(0);
    trial.restarts(move |program| {
        assert_eq!(content(program), NEW);
        match tried.fetch_add(1, Ordering::SeqCst) {
            0 => Err(std::io::ErrorKind::PermissionDenied.into()),
            1 => {
                let path = program.path();
                fs::remove_file(path).or_else(|_| fs::remove_dir_all(path))?;
                Err(std::io::ErrorKind::NotFound.into())
            }
            _ => Ok(()),
        }
    });
    trial.check();
    for _ in 0..2 {
        assert_eq!(trial.load()["ok"]["stage"], "ready");
        failed(&trial.install(false), "update_restart");
        assert_eq!(content(&trial.program), OLD);
        assert_eq!(trial.beside().len(), 0);
        let state = trial.call(json!({ "op": "update_state" }));
        assert_eq!(state["ok"]["stage"], "found");
        let state = trial.desk(json!({ "op": "unlock", "phrase": "invented phrase" }));
        assert_eq!(state["ok"]["session"], "open");
    }
    trial.load();
    assert_eq!(trial.install(false)["ok"]["stage"], "installed");
    assert_eq!(content(&trial.program), NEW);
}

/// If even that fails, the failure says where the former version is, and no
/// later start removes it.
#[cfg(unix)]
#[test]
fn a_former_version_that_cannot_return_is_named_and_kept() {
    use std::os::unix::fs::PermissionsExt;
    let mut trial = Trial::new("0.0.1");
    trial.release("0.0.2");
    let home = trial.folder.join(HOME);
    let allow = |home: &Path, mode| {
        fs::set_permissions(home, fs::Permissions::from_mode(mode)).unwrap();
    };
    let shut = home.clone();
    trial.restarts(move |_| {
        allow(&shut, 0o555);
        Err(std::io::ErrorKind::PermissionDenied.into())
    });
    trial.check();
    trial.load();
    let answer = trial.install(false);
    allow(&home, 0o755);
    failed(&answer, "update_stranded");
    let former = Program::at(answer["failure"]["detail"].as_str().unwrap());
    assert_eq!(content(&former), OLD);
    trial.again("0.0.2");
    trial.updates.clean();
    assert_eq!(content(&former), OLD);
}

/// AC-2. The former version stays and goes on.
#[test]
fn a_foreign_changed_or_older_version_is_not_installed() {
    let trial = Trial::new("0.0.5");
    trial.database();
    let file = packed(&trial.folder, NEW);
    let newer = trial.manifest("0.0.6", &file);
    let good = signing::sign(&newer, &SECRET).unwrap();

    // The key of somebody else.
    trial.publish("0.0.6", signing::sign(&newer, &[8; 32]).unwrap(), &file);
    failed(&trial.check(), "update_rejected");
    // The right key for another text: here the number was raised afterwards.
    let text = String::from_utf8(good.clone()).unwrap();
    trial.publish("0.0.7", text.replace("0.0.6", "0.0.7").into(), &file);
    failed(&trial.check(), "update_rejected");
    trial.publish("0.0.6", b"no manifest".to_vec(), &file);
    failed(&trial.check(), "update_rejected");
    // A true signature of an old version under a new name.
    for old in ["0.0.4", "0.0.5"] {
        let signed = signing::sign(&trial.manifest(old, &file), &SECRET).unwrap();
        trial.publish("0.0.9", signed, &file);
        failed(&trial.check(), "update_old");
    }
    assert_eq!(
        trial.call(json!({ "op": "update_state" }))["ok"]["stage"],
        "nothing"
    );
    failed(&trial.load(), "internal");
    trial.untouched();

    // The description is right, and the file is not the one that it names.
    let mut other = file.clone();
    *other.last_mut().unwrap() ^= 1;
    for wrong in [
        &other[..],
        &file[..file.len() - 1],
        &[&file[..], b"more"].concat(),
    ] {
        trial.publish("0.0.6", good.clone(), wrong);
        assert_eq!(trial.check()["ok"]["stage"], "found");
        failed(&trial.load(), "update_damaged");
        failed(&trial.install(true), "internal");
        trial.untouched();
    }
    trial.publish("0.0.6", good, &file);
    trial
        .site
        .files
        .lock()
        .unwrap()
        .retain(|name, _| !name.ends_with("program.bin"));
    failed(&trial.load(), "update_unreachable");
    trial.untouched();
}

/// AC-2. The replacement itself fails: this version stays and says so.
#[test]
fn a_replacement_that_fails_leaves_the_former_version() {
    let trial = Trial::new("0.0.1");
    trial.database();
    trial.release("0.0.2");
    trial.check();
    assert_eq!(trial.load()["ok"]["stage"], "ready");
    // Something has removed what was loaded.
    fs::remove_dir_all(&trial.beside()[0]).unwrap();
    failed(&trial.install(false), "update_failed");
    assert_eq!(content(&trial.program), OLD);
    assert_eq!(trial.started.load(Ordering::SeqCst), 0);
    // The database is closed, and it opens again.
    assert_eq!(trial.session(), "locked");
    let state = trial.desk(json!({ "op": "unlock", "phrase": "invented phrase" }));
    assert_eq!(state["ok"]["session"], "open");
    // And the update can be tried once more.
    assert_eq!(trial.load()["ok"]["stage"], "ready");
    assert_eq!(trial.install(false)["ok"]["stage"], "installed");
    assert_eq!(content(&trial.program), NEW);
}

/// AC-3. An import that is not saved goes only with the consent of the owner.
#[test]
fn an_import_that_is_not_saved_stops_the_update() {
    let trial = Trial::new("0.0.1");
    trial.database();
    trial.release("0.0.2");
    trial.check();
    trial.load();
    fs::write(trial.folder.join("passwords.txt"), "Mail: user / invented").unwrap();
    assert!(trial.desk(json!({ "op": "import_pick" }))["ok"].is_object());
    failed(&trial.install(false), "update_unsaved");
    assert_eq!(content(&trial.program), OLD);
    assert_eq!(trial.session(), "open");
    assert!(trial.desk(json!({ "op": "import_look" }))["ok"].is_object());
    assert_eq!(trial.install(true)["ok"]["stage"], "installed");
}

/// AC-4. The requests hold these bytes and no others, at most once a day.
#[test]
fn a_request_tells_nothing_and_comes_once_a_day() {
    let mut trial = Trial::new("0.0.1");
    trial.release("0.0.2");
    let start = |trial: &Trial, days: i64, more: i64| {
        let now = at(DAY_ONE + days * DAY + more);
        let request = json!({ "op": "update_check", "manual": false });
        trial.updates.call(request, &trial.desk, now)["ok"]["stage"].take()
    };
    assert_eq!(start(&trial, 0, 0), "found");
    let request = |path: &str| {
        format!(
            "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nUser-Agent: pepper-vault\r\nAccept: */*\r\n\r\n",
            trial.port
        )
    };
    let expected = [
        request("/tags"),
        request("/download/pepper-vault-v0.0.2/update.json"),
    ];
    assert_eq!(trial.site.asked(), expected);
    for (days, more, asks) in [
        (0, 60, false),
        (0, DAY - 1, false),
        (1, 0, true),
        (1, 60, false),
    ] {
        trial.again("0.0.1");
        start(&trial, days, more);
        assert_eq!(!trial.site.asked().is_empty(), asks, "{days} {more}");
    }
    // Turned off, also for the next starts. The owner can still ask.
    trial.call(json!({ "op": "update_automatic", "on": false }));
    trial.again("0.0.1");
    assert_eq!(
        trial.call(json!({ "op": "update_state" }))["ok"]["automatic"],
        false
    );
    assert_eq!(start(&trial, 9, 0), "nothing");
    assert_eq!(trial.site.asked(), [""; 0]);
    assert_eq!(trial.check()["ok"]["stage"], "found");
    // The newest version does not find itself.
    trial.again("0.0.2");
    assert_eq!(trial.check()["ok"]["stage"], "nothing");
}

/// AC-4. Without a network nobody is disturbed, and whoever asks hears it.
#[test]
fn without_a_network_or_a_key_everything_else_works() {
    let mut trial = Trial::new("0.0.1");
    // A port that nobody listens on.
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let source = Source::local(&signing::public(&SECRET), port);
    trial.updates = updates(
        "0.0.1",
        source,
        &trial.program,
        &trial.folder,
        &trial.started,
    );
    let quiet = json!({ "op": "update_check", "manual": false });
    assert_eq!(trial.call(quiet.clone())["ok"]["stage"], "nothing");
    failed(&trial.check(), "update_unreachable");
    trial.database();
    trial.untouched();

    // A build without a key, or with something else in its place.
    for key in [None, Some(""), Some("70")] {
        assert!(Source::new(key).is_none());
    }
    trial.updates = updates("0.0.0", None, &trial.program, &trial.folder, &trial.started);
    let state = trial.call(quiet);
    assert_eq!(
        (&state["ok"]["updates"], &state["ok"]["stage"]),
        (&json!(false), &json!("nothing"))
    );
    failed(&trial.check(), "update_none");
}

/// The addresses of a real build, and nothing on the way that is not encrypted.
#[test]
fn a_real_build_asks_the_releases_of_the_project_only() {
    let source = Source::new(Some(&signing::public(&SECRET))).unwrap();
    let ask = source.ask(&source.tags, 1);
    let arguments: Vec<_> = ask.get_args().filter_map(OsStr::to_str).collect();
    assert_eq!(arguments[0], "-q");
    assert_eq!(
        arguments.last(),
        Some(
            &"https://api.github.com/repos/ITSalt/PepperSkills/git/matching-refs/tags/pepper-vault-v"
        )
    );
    assert!(arguments.windows(2).any(|two| two == ["--proto", "=https"]));
    assert!(
        arguments
            .windows(2)
            .any(|two| two == ["--proto-redir", "=https"])
    );
    assert!(
        source
            .files
            .starts_with("https://github.com/ITSalt/PepperSkills/releases/")
    );
}

#[test]
fn a_version_is_three_numbers() {
    let parse = |text| Version::parse(text).map(|version| version.to_string());
    assert_eq!(parse("0.10.2").as_deref(), Some("0.10.2"));
    for text in [
        "",
        "1",
        "1.2",
        "1.2.3.4",
        "01.2.3",
        "1.2.3-beta",
        "+1.2.3",
        "1.2. 3",
        "1.2.4294967296",
    ] {
        assert_eq!(parse(text), None, "{text}");
    }
    assert!(Version::parse("0.0.10") > Version::parse("0.0.9"));
}
