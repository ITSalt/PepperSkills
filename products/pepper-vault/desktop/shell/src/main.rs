//! The window. Everything it does is in the logic crate: this only connects
//! it to the system. See ../../README.md.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod probe;
#[cfg_attr(target_os = "macos", path = "system/macos.rs")]
#[cfg_attr(windows, path = "system/windows.rs")]
mod system;

use arboard::Clipboard as System;
use pepper_vault_desktop_logic::update::{self, Program, Source, Updates};
use pepper_vault_desktop_logic::{Clipboard, Desk, Host, Kdbx, Language, Moment, Pick};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};
use tauri::webview::NewWindowResponse;
use tauri::{AppHandle, Manager, RunEvent, State, WebviewUrl, WebviewWindowBuilder, WindowEvent};

struct Desktop {
    app: AppHandle,
    /// The folder of a trial, which takes the place of the dialog.
    trial: Option<PathBuf>,
}

struct Shared {
    desk: Desk<Kdbx, Desktop>,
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
            });
        }
        let window = self.app.get_webview_window("main")?;
        let (send, receive) = mpsc::channel();
        // macOS shows dialogs on the main thread only.
        let shown = self.app.run_on_main_thread(move || {
            let (title, kind, name, import) = match language {
                Language::Ru => (
                    "База Pepper Vault",
                    "База KDBX",
                    "Моя база.kdbx",
                    "Файл с паролями: TXT или dotenv",
                ),
                Language::En => (
                    "Pepper Vault database",
                    "KDBX database",
                    "My vault.kdbx",
                    "File with passwords: TXT or dotenv",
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
    if update::concerns(&request) {
        return updates.call(request, &shared.desk, shared.now());
    }
    // To ask for the language waits for a save. Only this request changes it.
    let renamed = request["op"] == "language";
    let answer = shared.desk.call(request, shared.now());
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

/// Opens the new version, and then this one ends.
fn updates(app: &AppHandle, trial: Option<&probe::Asked>, data: &Path) -> Updates {
    let source = source().filter(|_| trial.is_none_or(|trial| trial.update));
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
    app.state::<Shared>().desk.lock_now();
    secure(app);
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
            menu(app.handle(), desk.language());
            app.manage(Shared { desk, start });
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
            // A save is under way: the page says so.
            if let WindowEvent::CloseRequested { api, .. } = event
                && window.state::<Shared>().desk.working()
            {
                api.prevent_close();
            }
        })
        .build(tauri::generate_context!());
    match built {
        Ok(app) => app.run(|app, event| {
            if let RunEvent::Exit = event {
                app.state::<Shared>().desk.close();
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
