//! Edits that keep a document well formed. Plain byte mutation breaks the XML
//! in about 98 of 100 inputs, so the save and reopen checks would see few.
use std::ops::Range;

const VALUES: &[&[u8]] = &[
    b"",
    b" ",
    b"0",
    b"-1",
    b"00",
    b"70000",
    b"4294967295",
    b"18446744073709551616",
    b"1e9",
    b"true",
    b"True",
    b"FALSE",
    b"null",
    b"a,b;c",
    b";",
    b"&#13;",
    b"&#10;",
    b"&#x1FAD1;",
    b"e\xcc\x81",
    b"\xef\xbb\xbf",
    b"&lt;&amp;&gt;",
    b"]]&gt;",
    b"<![CDATA[<x>&]]>",
    b"<!--x-->",
    b"/////////38=",
    b"AAAAAAAAAAA=",
    b"AAAAAAAAAAAAAAAAAAAAAA==",
    b"AQEBAQEBAQEBAQEBAQEBAQ==",
    b"2026-12-29T01:02:03+01:00",
    b"AAAA",
];

pub struct Random(pub u64);

impl Random {
    pub fn below(&mut self, limit: usize) -> usize {
        // splitmix64
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) % limit.max(1) as u64) as usize
    }
}

struct Element {
    whole: Range<usize>,
    /// Between the start and end tags. Empty for `<a/>`.
    content: Range<usize>,
    leaf: bool,
}

/// Finds elements by their tags. None for documents that do not balance.
fn elements(xml: &[u8]) -> Option<Vec<Element>> {
    let mut found = Vec::new();
    let mut open: Vec<(usize, usize, bool)> = Vec::new();
    let mut at = 0;
    while let Some(start) = xml[at..].iter().position(|b| *b == b'<').map(|i| at + i) {
        let rest = &xml[start..];
        let skip = [
            (&b"<!--"[..], &b"-->"[..]),
            (b"<![CDATA[", b"]]>"),
            (b"<?", b"?>"),
        ]
        .into_iter()
        .find(|(head, _)| rest.starts_with(head));
        if let Some((_, tail)) = skip {
            at = start + rest.windows(tail.len()).position(|w| w == tail)? + tail.len();
            continue;
        }
        let end = start + rest.iter().position(|b| *b == b'>')? + 1;
        if rest.get(1) == Some(&b'/') {
            let (from, content, leaf) = open.pop()?;
            found.push(Element {
                whole: from..end,
                content: content..start,
                leaf,
            });
        } else {
            if let Some(parent) = open.last_mut() {
                parent.2 = false;
            }
            if xml[end - 2] == b'/' {
                found.push(Element {
                    whole: start..end,
                    content: end..end,
                    leaf: false,
                });
            } else {
                open.push((start, end, true));
            }
        }
        at = end;
    }
    (open.is_empty() && !found.is_empty()).then_some(found)
}

/// One structural edit, or None if the input is not a balanced document.
pub fn document(xml: &[u8], random: &mut Random) -> Option<Vec<u8>> {
    let elements = elements(xml)?;
    let pick = |random: &mut Random| random.below(elements.len());
    let splice =
        |range: Range<usize>, new: &[u8]| [&xml[..range.start], new, &xml[range.end..]].concat();
    let item = &elements[pick(random)];
    let leaves: Vec<_> = elements.iter().filter(|e| e.leaf).collect();
    Some(match random.below(10) {
        0..=3 if !leaves.is_empty() => splice(
            leaves[random.below(leaves.len())].content.clone(),
            VALUES[random.below(VALUES.len())],
        ),
        4..=5 if !leaves.is_empty() => {
            // Copy a value to another leaf, for types that belong elsewhere.
            let from = leaves[random.below(leaves.len())].content.clone();
            splice(
                leaves[random.below(leaves.len())].content.clone(),
                &xml[from],
            )
        }
        6 => splice(item.whole.clone(), b""),
        7 => splice(item.whole.end..item.whole.end, &xml[item.whole.clone()]),
        8 => {
            let target = elements[pick(random)].whole.start;
            splice(target..target, &xml[item.whole.clone()])
        }
        _ => {
            let digits: Vec<_> = (0..xml.len())
                .filter(|i| xml[*i].is_ascii_alphanumeric())
                .collect();
            let at = digits[random.below(digits.len())];
            splice(at..at + 1, &[b"019AZaz"[random.below(7)]])
        }
    })
}

/// One edit of an inner header in front of XML that stays as it is.
pub fn records(plain: &[u8], random: &mut Random) -> Option<Vec<u8>> {
    let end = xml_start(plain)?;
    let mut items = Vec::new();
    let mut at = 0;
    while at < end {
        let size = u32::from_le_bytes(plain[at + 1..at + 5].try_into().unwrap()) as usize;
        items.push((plain[at], plain[at + 5..at + 5 + size].to_vec()));
        at += 5 + size;
    }
    let index = random.below(items.len());
    match random.below(6) {
        0 => items.insert(index, items[index].clone()),
        1 => drop(items.remove(index)),
        2 => items[index].0 = [0, 1, 2, 3, 4, 255][random.below(6)],
        3 => {
            let keep = random.below(items[index].1.len() + 1);
            items[index].1.truncate(keep);
        }
        4 => {
            let other = random.below(items.len());
            items.swap(index, other);
        }
        _ => {
            if !items[index].1.is_empty() {
                let at = random.below(items[index].1.len().min(8));
                items[index].1[at] ^= 1 << random.below(8);
            }
        }
    }
    let mut out = Vec::new();
    items
        .iter()
        .for_each(|(id, value)| super::put(&mut out, *id, value));
    out.extend(&plain[end..]);
    Some(out)
}

/// Offset of the XML behind a complete inner header.
pub fn xml_start(plain: &[u8]) -> Option<usize> {
    let mut at = 0;
    loop {
        let size = u32::from_le_bytes(plain.get(at + 1..at + 5)?.try_into().unwrap()) as usize;
        let id = plain[at];
        at = at.checked_add(5)?.checked_add(size)?;
        plain.get(..at)?;
        if id == 0 {
            return Some(at);
        }
    }
}
