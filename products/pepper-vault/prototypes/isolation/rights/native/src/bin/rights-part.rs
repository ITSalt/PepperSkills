//! A synthetic Vault component without the code that issues fields: the core of a base of the
//! owner, the controller and every executor. See `part.rs` for what it can be told to try.
#[path = "../part.rs"]
mod part;

fn main() {
    part::run(None);
}
