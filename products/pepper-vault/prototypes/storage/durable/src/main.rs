//! Manual checks on a real device. See device-check.md. Synthetic data only.
use pepper_vault_durable::{Error, Store, os};
use std::error::Error as Failure;
use std::path::Path;
use std::process::ExitCode;

fn main() -> ExitCode {
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    let result = match arguments.as_slice() {
        [command, file] if command == "inspect" => inspect(Path::new(file)),
        [command, file, private] if command == "trial" => {
            trial(Path::new(file), Path::new(private))
        }
        _ => Err("Use: inspect FILE, or: trial NEW-FILE NEW-PRIVATE-DIRECTORY".into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("FAIL {error}");
            ExitCode::FAILURE
        }
    }
}

/// Never opens the file, so it cannot start a download.
fn inspect(file: &Path) -> Result<(), Box<dyn Failure>> {
    let _guard = os::NoDownload::new()?;
    let state = os::inspect(file)?;
    println!(
        "{} regular={} evicted={} flags={:#x} length={}",
        std::env::consts::OS,
        state.regular,
        state.evicted,
        state.flags,
        state.length
    );
    Ok(())
}

/// Create a synthetic file and replace it repeatedly.
fn trial(file: &Path, private: &Path) -> Result<(), Box<dyn Failure>> {
    const ROUNDS: u32 = 20;
    let content = |round: u32| format!("synthetic round {round:04}\n").repeat(4096);
    std::io::Write::write_all(&mut std::fs::File::create_new(file)?, content(0).as_bytes())?;
    let store = Store::open(file, private)?;
    for round in 1..=ROUNDS {
        let base = store.read()?;
        match store.save(&base, content(round).as_bytes(), &|_| true) {
            Ok(_) => (),
            // Written. Another program held a temporary file for too long.
            Err(Error::Unfinished { cause, .. }) => {
                println!("round {round}: written, cleanup left for the next round: {cause}");
            }
            Err(Error::Conflict(conflict)) => {
                return Err(format!("round {round}: other writer {conflict:?}").into());
            }
            Err(error) => return Err(format!("round {round}: {error}").into()),
        }
    }
    if store.read()?.bytes() != content(ROUNDS).as_bytes() {
        return Err("unexpected final content".into());
    }
    println!("PASS {ROUNDS} replacements");
    inspect(file)
}
