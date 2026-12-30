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
        finish(folder, &report);
    }
}

fn finish(folder: &Path, report: &Value) {
    let written = std::fs::write(folder.join("report.json"), format!("{report:#}"));
    let passed = report["failed"].is_null() && written.is_ok();
    std::process::exit(i32::from(!passed));
}
