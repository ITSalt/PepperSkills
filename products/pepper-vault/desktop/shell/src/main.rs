//! The window. Everything it does is in the logic crate: this only connects
//! it to the system. See ../../README.md.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod probe;
#[cfg_attr(target_os = "macos", path = "system/macos.rs")]
#[cfg_attr(windows, path = "system/windows.rs")]
mod system;

use arboard::Clipboard as System;
use pepper_vault_desktop_logic::agents::{self, Agents, Setup};
use pepper_vault_desktop_logic::update::{self, Program, Source, Updates};
use pepper_vault_desktop_logic::{Clipboard, Desk, Host, Kdbx, Language, Moment, Pick};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};
use tauri::webview::NewWindowResponse;
use tauri::{
    AppHandle, Manager, RunEvent, State, UserAttentionType, WebviewUrl, WebviewWindowBuilder,
    WindowEvent,
};

struct Desktop {
    app: AppHandle,
    /// The folder of a trial, which takes the place of the dialog.
    trial: Option<PathBuf>,
}

struct Shared {
    desk: Arc<Desk<Kdbx, Desktop>>,
    agents: Agents,
    start: Instant,
}

impl Shared {
    fn now(&self) -> Moment {
        Moment::now(self.start)
    }
}

impl Clipboard for Desktop {
    fn set(&self, text: &str) -> Result<(), String> {
        let mut system = System::new().map_err(|error| error.to_string())?;
        let set = system.set();
        // Programs that keep a history are asked to leave this out.
        #[cfg(target_os = "macos")]
        let set = arboard::SetExtApple::exclude_from_history(set);
        #[cfg(windows)]
        let set = arboard::SetExtWindows::exclude_from_monitoring(set);
        set.text(text).map_err(|error| error.to_string())
    }

    fn get(&self) -> Result<Option<String>, String> {
        let text = System::new().and_then(|mut system| system.get_text());
        match text {
            Ok(text) => Ok(Some(text)),
            Err(arboard::Error::ContentNotAvailable) => Ok(None),
            Err(error) => Err(error.to_string()),
        }
    }

    fn clear(&self) -> Result<(), String> {
        let cleared = System::new().and_then(|mut system| system.clear());
        cleared.map_err(|error| error.to_string())
    }
}

impl Host for Desktop {
    fn pick(&self, what: Pick, language: Language) -> Option<PathBuf> {
        if let Some(folder) = &self.trial {
            return Some(match what {
                Pick::Import => probe::old(folder),
                Pick::New | Pick::Database => probe::file(folder),
                Pick::Program => probe::program(folder),
                Pick::Backups => probe::copies(folder),
                Pick::Backup => probe::copy(folder)?,
            });
        }
        let window = self.app.get_webview_window("main")?;
        let (send, receive) = mpsc::channel();
        // macOS shows dialogs on the main thread only.
        let shown = self.app.run_on_main_thread(move || {
            let (title, kind, name, import, program, backups, backup) = match language {
                Language::Ru => (
                    "База Pepper Vault",
                    "База KDBX",
                    "Моя база.kdbx",
                    "Файл с паролями: TXT или dotenv",
                    "Программа для действия агента",
                    "Папка для резервных копий",
                    "Файл резервной копии",
                ),
                Language::En => (
                    "Pepper Vault database",
                    "KDBX database",
                    "My vault.kdbx",
                    "File with passwords: TXT or dotenv",
                    "Program for the action of an agent",
                    "Folder for backups",
                    "File of a backup",
                ),
            };
            let dialog = rfd::FileDialog::new().set_parent(&window);
            let database = |dialog: rfd::FileDialog| {
                let dialog = dialog.set_title(title);
                dialog.add_filter(kind, &["kdbx"])
            };
            let picked = match what {
                Pick::New => database(dialog).set_file_name(name).save_file(),
                Pick::Database => database(dialog).pick_file(),
                // Such a file can have any name, also one like `.env`.
                Pick::Import => dialog.set_title(import).pick_file(),
                Pick::Program => dialog.set_title(program).pick_file(),
                Pick::Backups => dialog.set_title(backups).pick_folder(),
                Pick::Backup => database(dialog).set_title(backup).pick_file(),
            };
            let _ = send.send(picked);
        });
        shown.ok()?;
        receive.recv().ok()?
    }
}

/// The only way from the page into the program. It runs outside the thread
/// of the window: opening and saving take seconds.
#[tauri::command(async)]
fn call(
    app: AppHandle,
    shared: State<'_, Shared>,
    updates: State<'_, Updates>,
    request: Value,
) -> Value {
    if agents::concerns(&request) {
        return shared.agents.call(request);
    }
    if update::concerns(&request) {
        // An update ends this program, and nobody would know how the action ended.
        if request["op"] == "update_install" && shared.agents.busy() {
            return json!({ "failure": { "code": "busy", "saved": "no", "detail": "" } });
        }
        let answer = updates.call(request, &shared.desk, shared.now());
        shared.agents.notice();
        return answer;
    }
    // To ask for the language waits for a save. Only this request changes it.
    let renamed = request["op"] == "language";
    let answer = shared.desk.call(request, shared.now());
    shared.agents.notice();
    if renamed {
        menu(&app, shared.desk.language());
    }
    answer
}

/// Both are set where a release is built, and never at the start of the program.
/// The port is for a trial with a server on the same computer.
fn source() -> Option<Source> {
    let key = option_env!("PEPPER_VAULT_UPDATE_PUBLIC");
    match option_env!("PEPPER_VAULT_UPDATE_PORT") {
        Some(port) => Source::local(key?, port.parse().ok()?),
        None => Source::new(key),
    }
}

/// What the page installs on a server: see build.rs. A build without it says so.
fn setup(trial: Option<&probe::Asked>) -> Setup {
    let carried = |file: &[u8], digest: &str| {
        let there = !file.is_empty();
        there.then(|| (file.to_vec(), digest.to_owned()))
    };
    let command = carried(
        include_bytes!(concat!(env!("OUT_DIR"), "/server")),
        include_str!(concat!(env!("OUT_DIR"), "/server.sha256")),
    );
    let receiver = carried(
        include_bytes!(concat!(env!("OUT_DIR"), "/receiver")),
        include_str!(concat!(env!("OUT_DIR"), "/receiver.sha256")),
    );
    Setup {
        command,
        // The one for Linux does not run on the computer of the trial.
        receiver: trial.and_then(probe::Asked::receiver).or(receiver),
        ssh: trial.and_then(probe::Asked::ssh),
        ..Setup::default()
    }
}

/// Opens the new version, and then this one ends.
fn updates(app: &AppHandle, trial: Option<&probe::Asked>, data: &Path) -> Updates {
    let source = source().filter(|_| trial.is_none_or(probe::Asked::updates));
    let arguments = trial.map(probe::Asked::arguments).unwrap_or_default();
    let version = app.package_info().version.to_string();
    let app = app.clone();
    let restart = move |program: &Program| {
        let arguments: Vec<_> = arguments.iter().map(AsRef::as_ref).collect();
        program.start(&arguments)?;
        let app = app.clone();
        // The page still gets its answer.
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(500));
            app.exit(0);
        });
        Ok(())
    };
    Updates::new(&version, source, Program::current(), data, restart)
}

/// The computer goes to sleep, its screen is locked or another user takes over.
/// A save that is under way ends first, but the page does not wait for it.
fn lock_now(app: &AppHandle) {
    let shared = app.state::<Shared>();
    shared.desk.lock_now();
    shared.agents.notice();
    secure(app);
}

/// An agent asks. The page shows it, and the system says that this window wants
/// something. The keys stay with the program that the owner types in.
fn ask(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.request_user_attention(Some(UserAttentionType::Critical));
        let _ = window.eval("window.pepperVaultAsked?.()");
    }
}

/// The page drops what it shows at once and does not ask first: it may not run
/// again before the sleep.
fn secure(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.eval("window.pepperVaultSecured?.()");
    }
}

/// The menu of macOS. Without it the keys for copying and pasting do nothing.
#[cfg(target_os = "macos")]
fn menu(app: &AppHandle, language: Option<Language>) {
    use tauri::menu::{Menu, MenuItem, PredefinedMenuItem as Item, Submenu};
    let word = |ru, en| match language {
        Some(Language::Ru) => ru,
        _ => en,
    };
    let make = || {
        let own = Submenu::with_items(
            app,
            "Pepper Vault",
            true,
            &[
                &Item::hide(app, Some(word("Скрыть Pepper Vault", "Hide Pepper Vault")))?,
                &Item::separator(app)?,
                &MenuItem::with_id(
                    app,
                    "quit",
                    word("Завершить Pepper Vault", "Quit Pepper Vault"),
                    true,
                    Some("Cmd+Q"),
                )?,
            ],
        )?;
        let edit = Submenu::with_items(
            app,
            word("Правка", "Edit"),
            true,
            &[
                &Item::undo(app, Some(word("Отменить", "Undo")))?,
                &Item::redo(app, Some(word("Повторить", "Redo")))?,
                &Item::separator(app)?,
                &Item::cut(app, Some(word("Вырезать", "Cut")))?,
                &Item::copy(app, Some(word("Скопировать", "Copy")))?,
                &Item::paste(app, Some(word("Вставить", "Paste")))?,
                &Item::select_all(app, Some(word("Выбрать все", "Select All")))?,
            ],
        )?;
        app.set_menu(Menu::with_items(app, &[&own, &edit])?)
    };
    let _ = make();
}

#[cfg(not(target_os = "macos"))]
fn menu(_app: &AppHandle, _language: Option<Language>) {}

fn main() {
    system::no_dumps();
    let trial = probe::requested();
    let asked = trial.clone();
    let folder = trial.as_ref().map(|trial| trial.folder.clone());
    let built = tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![
            call,
            probe::probe,
            probe::probe_event
        ])
        .manage(probe::Trial(trial))
        .manage(probe::Other::default())
        .setup(move |app| {
            let data = match &folder {
                Some(folder) => folder.clone(),
                None => app.path().app_local_data_dir()?,
            };
            let desktop = Desktop {
                app: app.handle().clone(),
                trial: folder.clone(),
            };
            let start = Instant::now();
            let data = data.join("data");
            let desk = Desk::new(Kdbx, desktop, data.clone(), Moment::now(start))?;
            let desk = Arc::new(desk);
            menu(app.handle(), desk.language());
            let agents = Agents::new(desk.clone(), &data, setup(asked.as_ref()));
            app.manage(Shared {
                desk,
                agents,
                start,
            });
            app.manage(updates(app.handle(), asked.as_ref(), &data));
            let handle = app.handle().clone();
            std::thread::spawn(move || handle.state::<Updates>().clean());
            // Without this the database is still locked after idle minutes.
            app.manage(probe::Watched(system::watch(app.handle())));

            WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
                .title("Pepper Vault")
                .inner_size(1080.0, 720.0)
                .min_inner_size(720.0, 480.0)
                // Nothing that is typed stays on the disk with the browser.
                .incognito(true)
                .general_autofill_enabled(false)
                .on_navigation(|url| {
                    url.scheme() == "tauri" || url.host_str() == Some("tauri.localhost")
                })
                .on_new_window(|_, _| NewWindowResponse::Deny)
                .on_page_load(move |window, load| {
                    if let Some(asked) = &asked
                        && load.event() == tauri::webview::PageLoadEvent::Finished
                    {
                        probe::start(&window, asked);
                    }
                })
                .build()?;

            let app = app.handle().clone();
            std::thread::spawn(move || {
                loop {
                    std::thread::sleep(Duration::from_secs(1));
                    let shared = app.state::<Shared>();
                    // The timers of a hidden page are slow, so tell it.
                    if shared.desk.tick(shared.now()) {
                        secure(&app);
                    }
                    if shared.agents.tick() {
                        ask(&app);
                    }
                }
            });
            Ok(())
        })
        .on_menu_event(|app, event| {
            if event.id() == "quit"
                && let Some(window) = app.get_webview_window("main")
            {
                let _ = window.close();
            }
        })
        .on_window_event(|window, event| {
            // A save is under way or a program runs: the page says so.
            if let WindowEvent::CloseRequested { api, .. } = event {
                let shared = window.state::<Shared>();
                if shared.desk.working() || shared.agents.busy() {
                    api.prevent_close();
                }
            }
        })
        .build(tauri::generate_context!());
    match built {
        Ok(app) => app.run(|app, event| {
            if let RunEvent::Exit = event {
                let shared = app.state::<Shared>();
                shared.agents.close();
                shared.desk.close();
            }
        }),
        Err(error) => {
            rfd::MessageDialog::new()
                .set_level(rfd::MessageLevel::Error)
                .set_title("Pepper Vault")
                .set_description(error.to_string())
                .show();
            std::process::exit(1);
        }
    }
}
