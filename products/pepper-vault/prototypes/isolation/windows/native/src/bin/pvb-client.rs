//! The genuine client of the agent.
//!
//! `request` asks for the operation and prints its state and ID, `wait` then follows it on the
//! same connection until it is decided, `status ID` prints the state of a request and `reason ID`
//! what ended it.
#![cfg_attr(windows, windows_subsystem = "windows")] // No console on any desktop.
#[cfg(windows)]
fn run() {
    use pvb_windows::{settings::Settings, sys};
    let words: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    let (message, wait) = match words[..] {
        ["request"] => ("request".to_string(), false),
        ["wait"] => ("request".to_string(), true),
        [verb @ ("status" | "reason"), id] => (format!("{verb} {id}"), false),
        _ => {
            eprintln!("usage: pvb-client request|wait|status ID|reason ID");
            std::process::exit(2)
        }
    };
    let pipe = match sys::dial(&Settings::load(), false) {
        Ok(pipe) => pipe,
        Err(text) => return println!("{text}"),
    };
    let answer = sys::exchange(&pipe, &message);
    println!("{answer}");
    let Some(("pending", id)) = answer.split_once('\t').filter(|_| wait) else {
        return;
    };
    loop {
        std::thread::sleep(std::time::Duration::from_millis(200));
        let state = sys::exchange(&pipe, &format!("status {id}"));
        if state != "pending" {
            return println!("{state}");
        }
    }
}

fn main() {
    #[cfg(windows)]
    run();
}
