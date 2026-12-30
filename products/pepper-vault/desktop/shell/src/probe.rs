//! `--probe FOLDER` tries a finished build: the window opens, a script walks
//! through the page with invented data in that folder, and the program ends
//! with a report there. The data of the owner is not touched.
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tauri::{AppHandle, State, WebviewWindow};

/// The folder of the trial, if this is one.
pub struct Trial(pub Option<PathBuf>);

pub fn requested() -> Option<PathBuf> {
    let mut arguments = std::env::args_os().skip(1);
    let folder = match arguments.next() {
        Some(first) if first == "--probe" => PathBuf::from(arguments.next()?),
        _ => return None,
    };
    let late = folder.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(300));
        finish(&late, &json!({ "failed": "no report after 300 seconds" }));
    });
    Some(folder)
}

pub fn file(folder: &Path) -> PathBuf {
    folder.join("base").join("probe.kdbx")
}

pub fn start(window: &WebviewWindow) {
    let walk = include_str!("../../tests/walk.js");
    let _ = window.eval(format!(
        "{walk}\nwalk().then((report) => window.__TAURI__.core.invoke('probe', {{ report }}));"
    ));
}

#[tauri::command]
pub fn probe(app: AppHandle, trial: State<'_, Trial>, mut report: Value) {
    if let Some(folder) = &trial.0 {
        report["system"] = json!(std::env::consts::OS);
        report["webview"] = json!(tauri::webview_version().unwrap_or_default());
        report["version"] = json!(app.package_info().version.to_string());
        report["file"] = json!("encrypted KDBX 4");
        if let Err(wrong) = encrypted(&file(folder)) {
            report["file"] = json!(wrong);
            // What stopped the walk comes first.
            if report["failed"].is_null() {
                report["failed"] = json!(wrong);
            }
        }
        finish(folder, &report);
    }
}

/// The walk leaves a KDBX 4 file without its texts in the open.
fn encrypted(file: &Path) -> Result<(), &'static str> {
    const KDBX: [u8; 8] = [0x03, 0xd9, 0xa2, 0x9a, 0x67, 0xfb, 0x4b, 0xb5];
    let bytes = std::fs::read(file).map_err(|_| "no database file")?;
    if !bytes.starts_with(&KDBX) || bytes.get(10) != Some(&4) {
        return Err("not a KDBX 4 file");
    }
    let open = |text: &str| {
        bytes
            .windows(text.len())
            .any(|part| part == text.as_bytes())
    };
    match ["demo-user", "synthetic-first", "second line"]
        .into_iter()
        .any(open)
    {
        true => Err("a value is in the open in the file"),
        false => Ok(()),
    }
}

fn finish(folder: &Path, report: &Value) {
    let written = std::fs::write(folder.join("report.json"), format!("{report:#}"));
    let passed = report["failed"].is_null() && written.is_ok();
    std::process::exit(i32::from(!passed));
}
