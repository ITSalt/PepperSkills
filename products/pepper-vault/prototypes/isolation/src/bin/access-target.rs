//! A synthetic vault process for the macOS process checks. It holds nothing but the
//! markers in its arguments and environment, and exits when standard input closes.
use std::io::{Read, Write};

fn main() -> std::io::Result<()> {
    println!("{{\"pid\": {}}}", std::process::id());
    std::io::stdout().flush()?;
    std::io::stdin().read_to_end(&mut Vec::new())?;
    Ok(())
}
