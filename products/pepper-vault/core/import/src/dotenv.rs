//! A dotenv file: one draft, a field for each variable.
use crate::environment::{Named, Tracker, named};
use crate::import::{Field, Import, Name, Place};
use crate::labels;
use crate::report::Doubt;
use crate::value;
use alloc::vec::Vec;

pub(crate) fn read(import: &mut Import) {
    let draft = import.draft();
    let mut tracker = Tracker::default();
    let mut at = 0;
    while at < import.source.len() {
        let line = import.source.get(at);
        let mut taken = 1;
        let environment;
        let mut put = None;
        let mut place = Place::Open(Doubt::Unclear);
        if import.source.blank(at) {
            at += 1;
            continue;
        } else if line.trim_start().starts_with('#') {
            place = Place::Comment;
            environment = tracker.mark(line, true);
        } else if value::begins(line).is_some() {
            let block = value::block(&import.source, at, line);
            taken = block.unwrap_or_else(|open| open);
            place = Place::Open(block.map_or(Doubt::Unclosed, |_| Doubt::Unclear));
            environment = tracker.mark("", true);
        } else if let Some((name, first)) = value::assignment(line) {
            let mut comment = Named::default();
            if value::begins(first).is_some() {
                // Without quotes other programs read the first line only.
                let block = value::block(&import.source, at, first);
                taken = block.unwrap_or_else(|open| open);
                place = Place::Open(block.map_or(Doubt::Unclosed, |_| Doubt::Quotes));
            } else {
                match value::read(&import.source, at, first, true, false) {
                    Err(doubt) => {
                        comment = named(value::remark(first));
                        place = Place::Open(doubt);
                    }
                    Ok(read) => {
                        taken = read.lines;
                        comment = named(read.comment.unwrap_or_else(|| value::remark(first)));
                        match (read.doubt, Name::new(name)) {
                            (Some(doubt), _) => place = Place::Open(doubt),
                            (None, None) => place = Place::Open(Doubt::UnknownName),
                            (None, Some(name)) => {
                                if labels::single(&name, read.value.as_str()) {
                                    put = Some((name, read.value, read.comment.is_some()));
                                }
                            }
                        }
                    }
                }
            }
            environment = tracker.pair(name, first, &comment);
        } else {
            environment = tracker.mark(line, true);
        }
        let lines: Vec<_> = (at..at + taken).collect();
        for at in &lines {
            if let Some(line) = import.lines.get_mut(*at) {
                line.environment = environment;
                line.place = place;
            }
        }
        if let Some((name, value, comment)) = put {
            import.put(&lines, Field::new(draft, name, value));
            if let Some(line) = import.lines.get_mut(at + taken - 1) {
                line.partial = comment;
            }
        }
        at += taken;
    }
    import.seen = tracker.seen;
}
