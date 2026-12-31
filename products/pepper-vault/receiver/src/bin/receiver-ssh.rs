//! Installed as the account shell. OpenSSH passes the server's forced
//! command as one argument after -c. Never invoke a command interpreter.
#[cfg(target_os = "linux")]
fn main() -> std::process::ExitCode {
    use pepper_vault_receiver::transport;
    use std::process::ExitCode;
    match transport::run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}

#[cfg(not(target_os = "linux"))]
fn main() -> std::process::ExitCode {
    std::process::ExitCode::FAILURE
}
