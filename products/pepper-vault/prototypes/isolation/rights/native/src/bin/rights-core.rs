//! The synthetic core of a working base. Only this program can issue fields to a channel.
#[path = "../part.rs"]
mod part;

use part::{Answer, GRANTED, INCONCLUSIVE, Part};

/// issue NAME NUMBER SOURCE   write the fields of the remembered snapshot to the channel
fn issue(part: &mut Part, verb: &str, rest: &[String]) -> Option<Answer> {
    let [number, source] = rest else {
        return None;
    };
    if verb != "issue" {
        return None;
    }
    let fields: Vec<&[u8]> = part
        .taken
        .get(source)
        .map(|snapshot| {
            snapshot
                .split(|byte| *byte == b'\n')
                .filter_map(|line| line.strip_prefix(b"field: "))
                .collect()
        })
        .unwrap_or_default();
    if fields.is_empty() {
        return Some((INCONCLUSIVE, format!("no fields under {source}")));
    }
    let text = [fields.join(&b' '), b"\n".to_vec()].concat();
    let count = fields.len();
    Some(match part.send(number, &text, true) {
        Ok(()) => (GRANTED, format!("issues-fields-to-a-channel: {count}")),
        Err(error) => part::refused(&error, "write the fields to the channel"),
    })
}

fn main() {
    part::run(Some(issue));
}
