//! The command for a server is built apart from this, on Linux: see
//! ../../core/access/static.sh. `PEPPER_VAULT_SERVER` names the file, and its SHA-256
//! is next to it. Without the variable the build has no such command.
use std::path::Path;
use std::{env, fs};

fn main() {
    println!("cargo:rerun-if-env-changed=PEPPER_VAULT_SERVER");
    let (mut file, mut digest) = (Vec::new(), String::new());
    if let Some(path) = env::var("PEPPER_VAULT_SERVER")
        .ok()
        .filter(|p| !p.is_empty())
    {
        let sum = format!("{path}.sha256");
        println!("cargo:rerun-if-changed={path}");
        println!("cargo:rerun-if-changed={sum}");
        file = fs::read(&path).expect("PEPPER_VAULT_SERVER cannot be read");
        let line = fs::read_to_string(&sum).expect("no SHA-256 next to PEPPER_VAULT_SERVER");
        digest = line.split_whitespace().next().unwrap_or_default().into();
    }
    let out = env::var("OUT_DIR").expect("cargo sets OUT_DIR");
    fs::write(Path::new(&out).join("server"), file).expect("OUT_DIR takes files");
    fs::write(Path::new(&out).join("server.sha256"), digest).expect("OUT_DIR takes files");
    tauri_build::build();
}
