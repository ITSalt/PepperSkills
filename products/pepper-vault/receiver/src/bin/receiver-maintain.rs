//! One-shot service-identity job for boot and persistent timer activation.
//! The fixed journal directory comes from the service manager.
#[cfg(target_os = "linux")]
fn main() -> Result<(), pepper_vault_receiver::Error> {
    use pepper_vault_receiver::{Error, Receiver};
    let mut args = std::env::args_os().skip(1);
    let journal = args.next().ok_or(Error::Invalid)?;
    if args.next().is_some() || !std::path::Path::new(&journal).is_absolute() {
        return Err(Error::Invalid);
    }
    Receiver::new(journal).maintain()
}

#[cfg(not(target_os = "linux"))]
fn main() -> std::process::ExitCode {
    std::process::ExitCode::FAILURE
}
