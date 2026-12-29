//! A strict parser for the XML 1.0 that KDBX needs.
//!
//! It reads UTF-8 without a document type declaration and refuses the rest:
//! a `DOCTYPE` in any form, so there are no entities beyond the five
//! predefined ones and nothing external, other encodings, characters that
//! XML 1.0 forbids, raw or as references, and anything that is not
//! well-formed. Namespaces are not processed: a colon is part of a name, and
//! the caller refuses such names.
use crate::text::{push, push_char};
use crate::{DEPTH_LIMIT, Element, NODE_LIMIT, Stop};
use zeroize::Zeroizing;

pub(crate) struct Parsed {
    pub(crate) root: Element,
    /// A comment or a processing instruction was seen.
    pub(crate) markup: bool,
}

fn allowed(character: char) -> bool {
    matches!(character, '\t' | '\n' | '\r' | '\u{20}'..='\u{d7ff}' | '\u{e000}'..='\u{fffd}' | '\u{10000}'..='\u{10ffff}')
}

fn name_start(character: char) -> bool {
    matches!(character, ':' | '_' | 'A'..='Z' | 'a'..='z' | '\u{c0}'..='\u{d6}' | '\u{d8}'..='\u{f6}'
        | '\u{f8}'..='\u{2ff}' | '\u{370}'..='\u{37d}' | '\u{37f}'..='\u{1fff}' | '\u{200c}'..='\u{200d}'
        | '\u{2070}'..='\u{218f}' | '\u{2c00}'..='\u{2fef}' | '\u{3001}'..='\u{d7ff}'
        | '\u{f900}'..='\u{fdcf}' | '\u{fdf0}'..='\u{fffd}' | '\u{10000}'..='\u{effff}')
}

fn name_part(character: char) -> bool {
    name_start(character)
        || matches!(character, '-' | '.' | '0'..='9' | '\u{b7}' | '\u{300}'..='\u{36f}' | '\u{203f}'..='\u{2040}')
}

struct Parser<'a> {
    source: &'a str,
    at: usize,
    nodes: usize,
    markup: bool,
}

type Parse<T> = Result<T, Stop>;

impl<'a> Parser<'a> {
    fn rest(&self) -> &'a str {
        &self.source[self.at..]
    }

    fn eat(&mut self, token: &str) -> bool {
        let found = self.rest().starts_with(token);
        if found {
            self.at += token.len();
        }
        found
    }

    fn token(&mut self, token: &str) -> Parse<()> {
        if self.eat(token) {
            Ok(())
        } else {
            Err(Stop::Invalid)
        }
    }

    fn spaces(&mut self) -> bool {
        let rest = self.rest();
        let trimmed = rest.trim_start_matches([' ', '\t', '\r', '\n']);
        self.at += rest.len() - trimmed.len();
        trimmed.len() != rest.len()
    }

    fn name(&mut self) -> Parse<&'a str> {
        let rest = self.rest();
        let mut characters = rest.char_indices();
        match characters.next() {
            Some((_, first)) if name_start(first) => {}
            _ => return Err(Stop::Invalid),
        }
        let end = characters.find(|(_, character)| !name_part(*character));
        let end = end.map_or(rest.len(), |(index, _)| index);
        self.at += end;
        Ok(&rest[..end])
    }

    /// Skip up to and over `end`. The text before it must hold only allowed
    /// characters.
    fn until(&mut self, end: &str) -> Parse<&'a str> {
        let rest = self.rest();
        let length = rest.find(end).ok_or(Stop::Invalid)?;
        if !rest[..length].chars().all(allowed) {
            return Err(Stop::Invalid);
        }
        self.at += length + end.len();
        Ok(&rest[..length])
    }

    /// `&name;` after the ampersand: one of the five entities or a character.
    fn reference(&mut self) -> Parse<char> {
        let body = self.rest();
        let length = body.find(';').ok_or(Stop::Invalid)?;
        let body = &body[..length];
        self.at += length + 1;
        let digits = |text: &str, radix| {
            let plain = !text.is_empty() && text.chars().all(|digit| digit.is_digit(radix));
            let code = u32::from_str_radix(text, radix).ok().filter(|_| plain);
            code.and_then(char::from_u32)
                .filter(|found| allowed(*found))
        };
        let found = match body {
            "lt" => Some('<'),
            "gt" => Some('>'),
            "amp" => Some('&'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ => match body.strip_prefix("#x") {
                Some(hex) => digits(hex, 16),
                None => body
                    .strip_prefix('#')
                    .and_then(|decimal| digits(decimal, 10)),
            },
        };
        found.ok_or(Stop::Invalid)
    }

    /// Text up to the next markup, with line ends as XML normalizes them.
    fn run(&mut self, into: &mut Zeroizing<String>) -> Parse<()> {
        let rest = self.rest();
        let length = rest.find(['<', '&']).unwrap_or(rest.len());
        let run = &rest[..length];
        if run.contains("]]>") {
            return Err(Stop::Invalid);
        }
        self.at += length;
        literal(run, into)
    }

    fn attribute_value(&mut self) -> Parse<Zeroizing<String>> {
        let quote = match self.rest().chars().next() {
            Some(quote @ ('"' | '\'')) => quote,
            _ => return Err(Stop::Invalid),
        };
        self.at += 1;
        let mut value = Zeroizing::new(String::new());
        loop {
            let rest = self.rest();
            let length = rest.find([quote, '&', '<']).ok_or(Stop::Invalid)?;
            let mut run = Zeroizing::new(String::new());
            literal(&rest[..length], &mut run)?;
            // A line end or a tab that is written out is one space.
            for character in run.chars() {
                push_char(
                    &mut value,
                    if "\t\n".contains(character) {
                        ' '
                    } else {
                        character
                    },
                );
            }
            self.at += length + 1;
            match rest.as_bytes()[length] {
                b'&' => push_char(&mut value, self.reference()?),
                b'<' => return Err(Stop::Invalid),
                _ => return Ok(value),
            }
        }
    }

    fn count(&mut self) -> Parse<()> {
        self.nodes += 1;
        if self.nodes > NODE_LIMIT {
            return Err(Stop::NodeLimit);
        }
        Ok(())
    }

    /// A start tag after its `<`. Returns whether the element is closed too.
    fn start(&mut self) -> Parse<(Element, bool)> {
        self.count()?;
        let mut element = Element {
            name: self.name()?.to_owned(),
            ..Element::default()
        };
        loop {
            let spaced = self.spaces();
            if self.eat("/>") {
                return Ok((element, true));
            }
            if self.eat(">") {
                return Ok((element, false));
            }
            if !spaced {
                return Err(Stop::Invalid);
            }
            self.count()?;
            let name = self.name()?;
            self.spaces();
            self.token("=")?;
            self.spaces();
            let value = self.attribute_value()?;
            if element.attribute(name).is_some() {
                return Err(Stop::Invalid);
            }
            element.attributes.push((name.to_owned(), value));
        }
    }

    /// A comment or a processing instruction, after `<!--` or `<?`.
    fn comment(&mut self) -> Parse<()> {
        // Two hyphens end a comment and nothing else.
        self.until("--")?;
        self.markup = true;
        self.token(">")
    }

    fn instruction(&mut self) -> Parse<()> {
        let target = self.name()?;
        if target.eq_ignore_ascii_case("xml") {
            return Err(Stop::Invalid);
        }
        if !self.rest().starts_with("?>") && !self.spaces() {
            return Err(Stop::Invalid);
        }
        self.until("?>")?;
        self.markup = true;
        Ok(())
    }

    /// `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>`, if any.
    fn declaration(&mut self) -> Parse<()> {
        let starts = |rest: &str| rest.starts_with("<?xml") && !rest[5..].starts_with(name_part);
        if !starts(self.rest()) {
            return Ok(());
        }
        self.at += 5;
        let mut seen = 0;
        loop {
            let spaced = self.spaces();
            if self.eat("?>") {
                return if seen == 0 {
                    Err(Stop::Invalid)
                } else {
                    Ok(())
                };
            }
            if !spaced {
                return Err(Stop::Invalid);
            }
            let name = self.name()?;
            self.spaces();
            self.token("=")?;
            self.spaces();
            let value = self.attribute_value()?;
            // In this order, the version first and the others optional.
            let (place, fits) = match name {
                "version" => (1, value.as_str() == "1.0"),
                "encoding" => (2, value.eq_ignore_ascii_case("utf-8")),
                "standalone" => (3, matches!(value.as_str(), "yes" | "no")),
                _ => return Err(Stop::Invalid),
            };
            if place <= seen || (seen == 0 && place != 1) || !fits {
                return Err(Stop::Invalid);
            }
            seen = place;
        }
    }

    /// Comments, processing instructions and spaces outside the root.
    fn outside(&mut self, before: bool) -> Parse<()> {
        loop {
            self.spaces();
            if self.eat("<!--") {
                self.comment()?;
            } else if before && self.rest().starts_with("<!DOCTYPE") {
                return Err(Stop::Doctype);
            } else if self.eat("<?") {
                self.instruction()?;
            } else {
                return Ok(());
            }
        }
    }

    fn document(&mut self) -> Parse<Element> {
        self.declaration()?;
        self.outside(true)?;
        self.token("<")?;
        let (root, empty) = self.start()?;
        let mut open = vec![root];
        // Until the root closes. An empty root has closed already.
        while !(empty && open.len() == 1) {
            let depth = open.len();
            // Text goes before the first child, or after the last one.
            let top = open.last_mut().ok_or(Stop::Invalid)?;
            let sink = match top.children.last_mut() {
                Some(child) => &mut child.tail,
                None => &mut top.text,
            };
            if self.eat("</") {
                let name = self.name()?;
                self.spaces();
                self.token(">")?;
                let done = open.pop().ok_or(Stop::Invalid)?;
                if done.name != name {
                    return Err(Stop::Invalid);
                }
                match open.last_mut() {
                    Some(parent) => parent.children.push(done),
                    None => {
                        open.push(done);
                        break;
                    }
                }
            } else if self.eat("<![CDATA[") {
                literal(self.until("]]>")?, sink)?;
            } else if self.eat("<!--") {
                self.comment()?;
            } else if self.eat("<?") {
                self.instruction()?;
            } else if self.rest().starts_with("<!") {
                // A document type declaration belongs before the root, and
                // nothing else starts like this.
                return Err(Stop::Invalid);
            } else if self.eat("<") {
                if depth >= DEPTH_LIMIT {
                    return Err(Stop::DepthLimit);
                }
                let (child, closed) = self.start()?;
                if closed {
                    top.children.push(child);
                } else {
                    open.push(child);
                }
            } else if self.eat("&") {
                push_char(sink, self.reference()?);
            } else if self.rest().is_empty() {
                return Err(Stop::Invalid);
            } else {
                self.run(sink)?;
            }
        }
        self.outside(false)?;
        if !self.rest().is_empty() {
            return Err(Stop::Invalid);
        }
        open.pop().ok_or(Stop::Invalid)
    }
}

/// Append text as it is written in the document: only allowed characters,
/// and every line end becomes a line feed.
fn literal(run: &str, into: &mut Zeroizing<String>) -> Parse<()> {
    if !run.chars().all(allowed) {
        return Err(Stop::Invalid);
    }
    if !run.contains('\r') {
        push(into, run);
        return Ok(());
    }
    let mut characters = run.chars().peekable();
    while let Some(character) = characters.next() {
        if character == '\r' {
            characters.next_if_eq(&'\n');
            push_char(into, '\n');
        } else {
            push_char(into, character);
        }
    }
    Ok(())
}

/// Parse a whole document. Refuses a document type declaration as
/// `Doctype`, too deep or too many elements as their limits and everything
/// else that is not well-formed UTF-8 XML 1.0 as `Invalid`.
pub(crate) fn parse(bytes: &[u8]) -> Result<Parsed, Stop> {
    let source = std::str::from_utf8(bytes).map_err(|_| Stop::Invalid)?;
    let mut parser = Parser {
        source: source.strip_prefix('\u{feff}').unwrap_or(source),
        at: 0,
        nodes: 0,
        markup: false,
    };
    let root = parser.document()?;
    Ok(Parsed {
        root,
        markup: parser.markup,
    })
}

/// Whether a name in the tree has a prefix or declares a namespace. KDBX has
/// neither, and a reader that drops prefixes takes `x:Entry` for an entry.
pub(crate) fn namespaced(element: &Element) -> bool {
    let marked = |name: &str| name.contains(':') || name == "xmlns";
    marked(&element.name)
        || element.attributes.iter().any(|(name, _)| marked(name))
        || element.children.iter().any(namespaced)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(source: &str) -> Result<String, Stop> {
        parse(source.as_bytes()).map(|parsed| parsed.root.text.to_string())
    }

    #[test]
    fn text_tails_and_attributes() {
        let source = "\u{feff}<?xml version=\"1.0\" encoding=\"utf-8\" standalone=\"yes\"?>\n\
            <a x='1' y=\"two\r\nlines\t&#10;&lt;\"> lead <b>inner</b> tail <c/>last<![CDATA[<&]]></a>\n";
        let parsed = parse(source.as_bytes()).unwrap();
        let root = parsed.root;
        assert!(!parsed.markup);
        assert_eq!((root.name.as_str(), root.text.as_str()), ("a", " lead "));
        assert_eq!(root.attribute("x"), Some("1"));
        // A written line end is one space, a referenced one stays.
        assert_eq!(root.attribute("y"), Some("two lines \n<"));
        let [b, c] = &root.children[..] else { panic!() };
        assert_eq!((b.text.as_str(), b.tail.as_str()), ("inner", " tail "));
        assert_eq!((c.text.as_str(), c.tail.as_str()), ("", "last<&"));
    }

    #[test]
    fn line_ends_references_and_sections() {
        assert_eq!(
            text("<a>one\r\ntwo\rthree\nfour</a>").unwrap(),
            "one\ntwo\nthree\nfour"
        );
        assert_eq!(
            text("<a>&#13;&#xA;&amp;&lt;&gt;&quot;&apos;&#x96EA;</a>").unwrap(),
            "\r\n&<>\"'\u{96ea}"
        );
        assert_eq!(
            text("<a>x<![CDATA[ ]]&gt; ]]>y<!--c-->z</a>").unwrap(),
            "x ]]&gt; yz"
        );
        assert_eq!(text("<a>]]&gt;</a>").unwrap(), "]]>");
    }

    #[test]
    fn markup_is_reported() {
        for source in [
            "<!--c--><a/>",
            "<a><!--c--></a>",
            "<a/><?p x?>",
            "<a><?p?></a>",
            "<?p ?><a/>",
        ] {
            assert!(parse(source.as_bytes()).unwrap().markup, "{source}");
        }
    }

    #[test]
    fn document_types_are_refused() {
        for source in [
            "<!DOCTYPE a><a/>",
            "<?xml version=\"1.0\"?>\n<!-- c --> <!DOCTYPE a [<!ENTITY x SYSTEM \"urn:marker\">]><a>&x;</a>",
            "<!DOCTYPE a SYSTEM \"urn:marker\"><a/>",
        ] {
            assert_eq!(
                parse(source.as_bytes()).err(),
                Some(Stop::Doctype),
                "{source}"
            );
        }
    }

    #[test]
    fn what_is_not_well_formed_is_refused() {
        for source in [
            "",
            " ",
            "text",
            "<a>",
            "<a></b>",
            "<a/><b/>",
            "<a/>text",
            "<a x=1/>",
            "<a x='1' x='2'/>",
            "<a x='<'/>",
            "<a x='1'y='2'/>",
            "<a>&x;</a>",
            "<a>&#0;</a>",
            "<a>&#x1A;</a>",
            "<a>\u{1a}</a>",
            "<a>&#xFFFE;</a>",
            "<a>\u{ffff}</a>",
            "<a>&#xD800;</a>",
            "<a>&#x110000;</a>",
            "<a>&#+65;</a>",
            "<a>&#;</a>",
            "<a>&amp</a>",
            "<a>]]></a>",
            "<a><!-- -- --></a>",
            "<a><!--c---></a>",
            "<a><?xml x?></a>",
            "<a><![CDATA[x]></a>",
            "<a><!DOCTYPE a></a>",
            "<a/><!DOCTYPE",
            "< a/>",
            "<1a/>",
            "<a b/>",
            "<a></a >text",
            "<?xml version=\"1.1\"?><a/>",
            "<?xml version=\"1.0\" encoding=\"latin-1\"?><a/>",
            "<?xml encoding=\"utf-8\"?><a/>",
            "<?xml?><a/>",
            " <?xml version=\"1.0\"?><a/>",
            "<a x='&#x1;'/>",
            "<a x='\u{1}'/>",
            "<?xml version=\"1.0\" standalone=\"yes\" encoding=\"utf-8\"?><a/>",
            "<a><b></a></b>",
        ] {
            assert_eq!(
                parse(source.as_bytes()).err(),
                Some(Stop::Invalid),
                "{source:?}"
            );
        }
        assert_eq!(
            parse(&[b'<', b'a', b'>', 0xff, b'<', b'/', b'a', b'>']).err(),
            Some(Stop::Invalid)
        );
        // UTF-16 is not read as such.
        let wide: Vec<u8> = "<a/>".encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert_eq!(parse(&wide).err(), Some(Stop::Invalid));
    }

    #[test]
    fn depth_and_size_are_bounded() {
        let nested = |depth: usize| "<a>".repeat(depth) + &"</a>".repeat(depth);
        assert!(parse(nested(DEPTH_LIMIT).as_bytes()).is_ok());
        assert_eq!(
            parse(nested(DEPTH_LIMIT + 1).as_bytes()).err(),
            Some(Stop::DepthLimit)
        );
        let wide = |count: usize| format!("<a>{}</a>", "<b/>".repeat(count));
        assert!(parse(wide(NODE_LIMIT - 1).as_bytes()).is_ok());
        assert_eq!(
            parse(wide(NODE_LIMIT).as_bytes()).err(),
            Some(Stop::NodeLimit)
        );
    }

    #[test]
    fn prefixes_and_declarations_are_seen() {
        let seen = |source: &str| namespaced(&parse(source.as_bytes()).unwrap().root);
        for source in [
            "<a:b xmlns:a='u'/>",
            "<a><b xmlns='u'/></a>",
            "<a xml:space='x'/>",
            "<a><b c:d='x'/></a>",
        ] {
            assert!(seen(source), "{source}");
        }
        assert!(!seen("<a xmlnsx='u'><b c='d'/></a>"));
    }
}
