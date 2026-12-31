//! Two files for a server are built apart from this, on Linux: the command of an agent, see
//! ../../core/access/static.sh, and the receiver of settings, see ../../receiver/static.sh.
//! `PEPPER_VAULT_SERVER` and `PEPPER_VAULT_RECEIVER` name them, and the SHA-256 of each is
//! next to it. Without a variable the build has no such file.
use std::path::Path;
use std::{env, fs};

fn main() {
    carry("PEPPER_VAULT_SERVER", "server");
    carry("PEPPER_VAULT_RECEIVER", "receiver");
    tauri_build::build();
}

fn carry(variable: &str, name: &str) {
    println!("cargo:rerun-if-env-changed={variable}");
    let (mut file, mut digest) = (Vec::new(), String::new());
    if let Some(path) = env::var(variable).ok().filter(|path| !path.is_empty()) {
        let sum = format!("{path}.sha256");
        println!("cargo:rerun-if-changed={path}");
        println!("cargo:rerun-if-changed={sum}");
        file = fs::read(&path).unwrap_or_else(|error| panic!("{variable}: {error}"));
        let line = fs::read_to_string(&sum)
            .unwrap_or_else(|error| panic!("the SHA-256 next to {variable}: {error}"));
        digest = line.split_whitespace().next().unwrap_or_default().into();
    }
    let out = env::var("OUT_DIR").expect("cargo sets OUT_DIR");
    let out = Path::new(&out);
    fs::write(out.join(name), file).expect("OUT_DIR takes files");
    fs::write(out.join(format!("{name}.sha256")), digest).expect("OUT_DIR takes files");
}
