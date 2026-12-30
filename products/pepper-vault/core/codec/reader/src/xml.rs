//! A strict parser for the XML 1.0 that KDBX needs.
//!
//! It reads UTF-8 without a document type declaration and refuses the rest:
//! a `DOCTYPE` in any form, so there are no entities beyond the five
//! predefined ones and nothing external, other encodings, characters that
//! XML 1.0 forbids, raw or as references, and anything that is not
//! well-formed. Namespaces are not processed: a colon is part of a name, and
//! the caller refuses such names.
use crate::text::{push, push_char};
use crate::{ATTRIBUTE_LIMIT, Anchor, DEPTH_LIMIT, Element, Markup, NODE_LIMIT, Stop};
use zeroize::Zeroizing;

pub(crate) struct Parsed {
    pub(crate) root: Element,
    /// The comments and the processing instructions, in their order.
    pub(crate) markup: Vec<Markup>,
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
    /// The start tags so far: the number of the next element.
    elements: u32,
    markup: Vec<Markup>,
}

/// An element that is still open: its number, and the number of the child
/// that closed last.
struct Open {
    element: Element,
    number: u32,
    last: u32,
}

impl Open {
    /// Where text and markup go now: before the first child, or behind the
    /// last one.
    fn anchor(&self) -> Anchor {
        match self.element.children.is_empty() {
            true => Anchor::Text(self.number),
            false => Anchor::Tail(self.last),
        }
    }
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

    /// A start tag after its `<`. Returns the element with its number, and
    /// whether it is closed too.
    fn start(&mut self) -> Parse<(Open, bool)> {
        self.count()?;
        let number = self.elements;
        // Cannot overflow: the limit of nodes is far below.
        self.elements += 1;
        let mut open = Open {
            element: Element {
                name: self.name()?.into(),
                ..Element::default()
            },
            number,
            last: number,
        };
        let element = &mut open.element;
        loop {
            let spaced = self.spaces();
            if self.eat("/>") {
                return Ok((open, true));
            }
            if self.eat(">") {
                return Ok((open, false));
            }
            if !spaced {
                return Err(Stop::Invalid);
            }
            // Before the search below, which looks at every attribute so far.
            if element.attributes.len() >= ATTRIBUTE_LIMIT {
                return Err(Stop::AttributeLimit);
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

    /// Keep a comment or a processing instruction with its place. They
    /// count as nodes, so their number is bounded too.
    fn keep(&mut self, anchor: Anchor, offset: usize, target: &str, content: &str) -> Parse<()> {
        self.count()?;
        let mut kept = Zeroizing::new(String::new());
        push(&mut kept, content);
        self.markup.push(Markup {
            anchor,
            // The text of a document within the limits is far shorter.
            offset: u32::try_from(offset).map_err(|_| Stop::Invalid)?,
            target: target.to_owned(),
            content: kept,
        });
        Ok(())
    }

    /// A comment or a processing instruction, after `<!--` or `<?`.
    fn comment(&mut self, anchor: Anchor, offset: usize) -> Parse<()> {
        // Two hyphens end a comment and nothing else.
        let content = self.until("--")?;
        self.token(">")?;
        self.keep(anchor, offset, "", content)
    }

    fn instruction(&mut self, anchor: Anchor, offset: usize) -> Parse<()> {
        let target = self.name()?;
        if target.eq_ignore_ascii_case("xml") {
            return Err(Stop::Invalid);
        }
        if !self.rest().starts_with("?>") && !self.spaces() {
            return Err(Stop::Invalid);
        }
        let content = self.until("?>")?;
        self.keep(anchor, offset, target, content)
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
        let anchor = match before {
            true => Anchor::Prolog,
            false => Anchor::Tail(0),
        };
        loop {
            self.spaces();
            if self.eat("<!--") {
                self.comment(anchor, 0)?;
            } else if before && self.rest().starts_with("<!DOCTYPE") {
                return Err(Stop::Doctype);
            } else if self.eat("<?") {
                self.instruction(anchor, 0)?;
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
            let anchor = top.anchor();
            let top = &mut top.element;
            let sink = match top.children.last_mut() {
                Some(child) => &mut child.tail,
                None => &mut top.text,
            };
            if self.eat("</") {
                let name = self.name()?;
                self.spaces();
                self.token(">")?;
                let mut done = open.pop().ok_or(Stop::Invalid)?;
                if done.element.name != name {
                    return Err(Stop::Invalid);
                }
                // A list that grew by doubling holds room for children that
                // never came, in every element of a large document.
                done.element.children.shrink_to_fit();
                match open.last_mut() {
                    Some(parent) => {
                        parent.last = done.number;
                        parent.element.children.push(done.element);
                    }
                    None => {
                        open.push(done);
                        break;
                    }
                }
            } else if self.eat("<![CDATA[") {
                literal(self.until("]]>")?, sink)?;
            } else if self.eat("<!--") {
                let offset = sink.len();
                self.comment(anchor, offset)?;
            } else if self.eat("<?") {
                let offset = sink.len();
                self.instruction(anchor, offset)?;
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
                    let top = open.last_mut().ok_or(Stop::Invalid)?;
                    top.last = child.number;
                    top.element.children.push(child.element);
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
        Ok(open.pop().ok_or(Stop::Invalid)?.element)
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
        elements: 0,
        markup: Vec::new(),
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
        assert!(parsed.markup.is_empty());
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

    /// The markup of a document: where, how far into that text, the target
    /// and the content.
    fn markup(source: &str) -> Vec<(Anchor, u32, String, String)> {
        let parsed = parse(source.as_bytes()).unwrap();
        let kept = |item: &Markup| {
            let (target, content) = (item.target.clone(), item.content.to_string());
            (item.anchor, item.offset, target, content)
        };
        parsed.markup.iter().map(kept).collect()
    }

    #[test]
    fn markup_is_kept_with_its_place() {
        let comment =
            |anchor, offset, content: &str| (anchor, offset, String::new(), content.to_owned());
        let instruction = |anchor, offset, target: &str, content: &str| {
            (anchor, offset, target.to_owned(), content.to_owned())
        };
        assert_eq!(markup("<a/>"), []);
        assert_eq!(markup("<!--c--><a/>"), [comment(Anchor::Prolog, 0, "c")]);
        assert_eq!(
            markup("<a><!--c--></a>"),
            [comment(Anchor::Text(0), 0, "c")]
        );
        assert_eq!(
            markup("<a/><?p x?>"),
            [instruction(Anchor::Tail(0), 0, "p", "x")]
        );
        assert_eq!(
            markup("<a><?p?></a>"),
            [instruction(Anchor::Text(0), 0, "p", "")]
        );
        assert_eq!(
            markup("<?p ?><a/>"),
            [instruction(Anchor::Prolog, 0, "p", "")]
        );
        // Elements are numbered by their start tags. Markup stands in the
        // text before the first child or behind the child that closed last,
        // as far in as that text has come.
        let source = "<!-- one --><a>xy<!--two-->z<b><c/><!--three--></b> t<?p four?><d>\u{96ea}\
            <!--five--></d></a><!--six-->";
        assert_eq!(
            markup(source),
            [
                comment(Anchor::Prolog, 0, " one "),
                comment(Anchor::Text(0), 2, "two"),
                comment(Anchor::Tail(2), 0, "three"),
                instruction(Anchor::Tail(1), 2, "p", "four"),
                comment(Anchor::Text(3), 3, "five"),
                comment(Anchor::Tail(0), 0, "six"),
            ]
        );
        // The same markup in another place is other markup.
        assert_ne!(markup("<a>x<!--c-->y</a>"), markup("<a>xy<!--c--></a>"));
        assert_ne!(
            markup("<a><b/><!--c--><c/></a>"),
            markup("<a><b/><c/><!--c--></a>")
        );
    }

    #[test]
    fn attributes_of_one_element_are_bounded() {
        let attributes =
            |count: usize| -> String { (0..count).map(|index| format!(" a{index}='x'")).collect() };
        let wide = |count: usize| {
            let attributes = attributes(count);
            format!("<a><b{attributes}/><b{attributes}></b></a>")
        };
        // Sixteen times what a KDBX element has.
        assert_eq!(ATTRIBUTE_LIMIT, 16);
        let parsed = parse(wide(16).as_bytes()).unwrap();
        assert_eq!(parsed.root.children[1].attributes.len(), 16);
        assert_eq!(parse(wide(17).as_bytes()).err(), Some(Stop::AttributeLimit));
        // Refused by the count, before the names are compared: a name that
        // is repeated beyond the limit is not looked for.
        let late = format!("<a{} a0='y'/>", attributes(16));
        assert_eq!(parse(late.as_bytes()).err(), Some(Stop::AttributeLimit));
        let early = format!("<a{} a0='y'/>", attributes(15));
        assert_eq!(parse(early.as_bytes()).err(), Some(Stop::Invalid));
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
        // Comments and processing instructions are kept, so they count.
        let noted = |count: usize| format!("<a>{}</a>", "<!----><?p?>".repeat(count / 2));
        assert!(parse(noted(NODE_LIMIT - 2).as_bytes()).is_ok());
        assert_eq!(
            parse(noted(NODE_LIMIT).as_bytes()).err(),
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
