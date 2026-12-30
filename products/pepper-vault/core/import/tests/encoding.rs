//! Encodings, ends of lines, wrong bytes and the limit.
mod support;
use pepper_vault_import::*;
use support::*;

const SOURCE: &str = "Пример\nпароль: Ёжик-№1 «я»\nтокен: €ћ\n";

fn utf16(text: &str, little: bool) -> Vec<u8> {
    let units = text.encode_utf16();
    let bytes = units.map(|unit| match little {
        true => unit.to_le_bytes(),
        false => unit.to_be_bytes(),
    });
    bytes.flatten().collect()
}

fn read(bytes: &[u8], encoding: Encoding) -> Result<Vec<(String, String)>, Refusal> {
    let import = Import::new(bytes, Format::Txt, encoding)?;
    Ok(shown(&import.finish().unwrap()[0]))
}

#[test]
fn every_encoding_gives_the_same_text() {
    let expected = Ok(pairs(&[
        ("Title", "Пример"),
        ("Password", "Ёжик-№1 «я»"),
        ("токен", "€ћ"),
    ]));
    let marked = format!("\u{FEFF}{SOURCE}");
    for text in [SOURCE, &marked] {
        assert_eq!(read(text.as_bytes(), Encoding::Utf8), expected);
        assert_eq!(read(&utf16(text, true), Encoding::Utf16Le), expected);
        assert_eq!(read(&utf16(text, false), Encoding::Utf16Be), expected);
    }
    // The bytes were made by the codec cp1251 of Python.
    let bytes = b"\xcf\xf0\xe8\xec\xe5\xf0\n\xef\xe0\xf0\xee\xeb\xfc: \xa8\xe6\xe8\xea-\xb91 \
        \xab\xff\xbb\n\xf2\xee\xea\xe5\xed: \x88\x9e\n";
    assert_eq!(read(bytes, Encoding::Windows1251), expected);
}

/// The upper half as the codec cp1251 of Python reads it, without 0x98.
#[test]
fn the_table_of_windows_1251() {
    let table = "\
ЂЃ‚ѓ„…†‡€‰Љ‹ЊЌЋЏђ‘’“”•–—™љ›њќћџ\u{A0}ЎўЈ¤Ґ¦§Ё©Є«¬\u{AD}®Ї°±Ііґµ¶·ё№є»јЅѕї\
АБВГДЕЖЗИЙКЛМНОПРСТУФХЦЧШЩЪЫЬЭЮЯабвгдежзийклмнопрстуфхцчшщъыьэюя";
    let bytes: Vec<u8> = (0x80..=0xFF).filter(|byte| *byte != 0x98).collect();
    let import = Import::new(&bytes, Format::Txt, Encoding::Windows1251).unwrap();
    assert_eq!(import.text(1), Some(table));
}

#[test]
fn ends_of_lines_do_not_get_into_values() {
    let source = "A=b\nC=\"d\ne\"\n\n# f\nG=h";
    let expected = shown(&dotenv(source).finish().unwrap()[0]);
    assert_eq!(expected[1].1, "d\ne");
    for end in ["\r\n", "\r"] {
        let other = source.replace('\n', end);
        let import = dotenv(&other);
        balanced(&import, &other);
        assert_eq!(shown(&import.finish().unwrap()[0]), expected);
        assert_eq!(import.report(), dotenv(source).report());
    }
    for (text, lines) in [("", 0), ("\n", 1), ("a", 1), ("a\n", 1), ("a\n\n", 2)] {
        assert_eq!(txt(text).report().lines.len(), lines);
    }
    assert!(txt("").finish().unwrap().is_empty());
}

#[test]
fn wrong_bytes_are_refused_with_the_line() {
    use Encoding::*;
    let bytes = |line| Err(Refusal::Bytes { line });
    let character = |line| Err(Refusal::Character { line });
    let mut lone = utf16("a\r\nb", true);
    lone.extend([0x00, 0xD8]);
    let mut odd = utf16("a\nb\n", false);
    odd.push(0);
    let marked = utf16("\u{FEFF}a", true);
    let cases: &[(&[u8], Encoding, Result<(), Refusal>)] = &[
        (b"\xffa", Utf8, bytes(1)),
        (b"a\r\nb\n\xd0", Utf8, bytes(3)),
        (b"a\rb\xd0\nc", Utf8, bytes(2)),
        (b"a\n\nb \x98", Windows1251, bytes(3)),
        (&lone, Utf16Le, bytes(2)),
        (&odd, Utf16Be, bytes(3)),
        // A mark that says another encoding than the owner.
        (&marked, Utf8, bytes(1)),
        (&marked, Utf16Be, bytes(1)),
        (b"\xef\xbb\xbfa", Windows1251, bytes(1)),
        (b"\xef\xbb\xbfa", Utf16Le, bytes(1)),
        // UTF-16 without a mark is well-formed UTF-8.
        (&utf16("a", true), Utf8, character(1)),
        (b"a\nb\x1b[0m", Utf8, character(2)),
        ("a\n\n\u{FFFF}".as_bytes(), Utf8, character(3)),
    ];
    for (source, encoding, expected) in cases {
        for format in [Format::Txt, Format::Dotenv] {
            let found = Import::new(source, format, *encoding).map(|_| ());
            assert_eq!(found, *expected, "{source:?} {encoding:?}");
        }
    }
}

#[test]
fn the_limit() {
    let mut source = vec![b'a'; LIMIT];
    assert!(Import::new(&source, Format::Txt, Encoding::Utf8).is_ok());
    source.push(b'a');
    let refused = Import::new(&source, Format::Txt, Encoding::Utf8).unwrap_err();
    assert_eq!(refused, Refusal::TooLarge);
    assert_eq!(refused.to_string(), "the file is larger than 1048576 bytes");
}
