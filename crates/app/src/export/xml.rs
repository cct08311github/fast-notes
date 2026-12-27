//! The parts of a Word file as trees. What a part may do that text cannot, such as
//! definitions of a document type, is refused.

use quick_xml::events::{BytesStart, Event};
use quick_xml::{Reader, XmlVersion};

/// How deep elements may be in each other.
const DEEP: usize = 200;
/// How many attributes one element may have; Word writes some forty at most.
const ATTRIBUTES: usize = 256;

/// A part of a document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Node {
    /// An element.
    Element(Element),
    /// Text between elements, as it reads.
    Text(String),
}

/// An element with its name as written, such as `w:p`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Element {
    pub name: String,
    pub attributes: Vec<(String, String)>,
    pub children: Vec<Node>,
}

/// A name without the prefix, which every file may choose for itself.
pub fn local(name: &str) -> &str {
    name.rsplit(':').next().unwrap_or(name)
}

impl Element {
    /// An attribute by its whole name. One with another prefix means nothing to Word,
    /// so it must not be taken for this one.
    pub fn attribute(&self, name: &str) -> Option<&str> {
        let mut all = self.attributes.iter();
        let found = all.find(|(key, _)| key == name)?;
        Some(&found.1)
    }

    /// The elements in it.
    pub fn elements(&self) -> impl Iterator<Item = &Element> {
        self.children.iter().filter_map(|node| match node {
            Node::Element(element) => Some(element),
            Node::Text(_) => None,
        })
    }

    /// The text right in it.
    pub fn own_text(&self) -> String {
        let texts = self.children.iter().filter_map(|node| match node {
            Node::Text(text) => Some(&**text),
            Node::Element(_) => None,
        });
        texts.collect()
    }

    /// Calls this for it and every element below, in the order of the text.
    pub fn each(&self, visit: &mut impl FnMut(&Element)) {
        visit(self);
        self.elements().for_each(|element| element.each(visit));
    }

    /// The same, to change them.
    pub fn each_mut(&mut self, visit: &mut impl FnMut(&mut Element)) {
        visit(self);
        for node in &mut self.children {
            if let Node::Element(element) = node {
                element.each_mut(visit);
            }
        }
    }

    /// How many elements and texts there are in it.
    pub fn size(&self) -> usize {
        let inside = self.elements().map(Element::size);
        1 + self.children.len() + inside.sum::<usize>()
    }

    /// About how many bytes a copy of it takes, with its attributes and text.
    pub fn weight(&self) -> usize {
        let attributes = self.attributes.iter();
        let attributes = attributes.map(|(key, value)| 48 + key.len() + value.len());
        let children = self.children.iter().map(|node| match node {
            Node::Element(element) => element.weight(),
            Node::Text(text) => 32 + text.len(),
        });
        80 + self.name.len() + attributes.sum::<usize>() + children.sum::<usize>()
    }
}

/// Reads one part; `None` if it is not whole or has something in it that is refused.
/// `left` is how many elements and texts there may still be in all parts together.
pub fn read(content: &[u8], left: &mut usize) -> Option<Element> {
    let text = std::str::from_utf8(content).ok()?;
    let mut reader = Reader::from_str(text.trim_start_matches('\u{feff}'));
    let mut open = vec![Element::default()];
    loop {
        *left = left.checked_sub(1)?;
        if open.len() > DEEP {
            return None;
        }
        match reader.read_event().ok()? {
            Event::Start(start) => open.push(element(&start)?),
            Event::Empty(start) => {
                let whole = Node::Element(element(&start)?);
                open.last_mut()?.children.push(whole);
            }
            Event::End(_) => {
                let whole = Node::Element(open.pop()?);
                open.last_mut()?.children.push(whole);
            }
            Event::Text(text) => add(open.last_mut()?, &text.xml10_content()),
            Event::CData(text) => add(open.last_mut()?, &text),
            Event::GeneralRef(name) => {
                let known = match &*name {
                    "amp" => '&',
                    "lt" => '<',
                    "gt" => '>',
                    "quot" => '"',
                    "apos" => '\'',
                    _ => name.resolve_char_ref().ok()??,
                };
                add(open.last_mut()?, known.encode_utf8(&mut [0; 4]));
            }
            Event::Decl(_) | Event::Comment(_) | Event::PI(_) => {}
            Event::DocType(_) => return None,
            Event::Eof => break,
        }
    }
    let top = open.pop().filter(|_| open.is_empty())?;
    let mut elements = top.children.into_iter().filter_map(|node| match node {
        Node::Element(element) => Some(element),
        Node::Text(_) => None,
    });
    let root = elements.next()?;
    elements.next().is_none().then_some(root)
}

fn element(start: &BytesStart) -> Option<Element> {
    // Each is compared with those before it, so no more are looked at than may be.
    let attributes = start.attributes().take(ATTRIBUTES + 1).map(|attribute| {
        let attribute = attribute.ok()?;
        let key = attribute.key.as_ref();
        let value = attribute.normalized_value(XmlVersion::Explicit1_0).ok()?;
        named(key).then(|| (key.to_string(), value.into_owned()))
    });
    let attributes: Vec<_> = attributes.collect::<Option<_>>()?;
    let name = start.name().as_ref().to_string();
    (named(&name) && attributes.len() <= ATTRIBUTES).then(|| Element {
        name,
        attributes,
        children: Vec::new(),
    })
}

/// Whether this can be the name of an element or attribute. It is written as it is read.
fn named(name: &str) -> bool {
    let other = |c: char| !c.is_ascii() && !c.is_whitespace() && !c.is_control();
    let start = |c: char| c.is_ascii_alphabetic() || "_:".contains(c) || other(c);
    let rest = |c: char| start(c) || c.is_ascii_digit() || ".-".contains(c);
    name.starts_with(start) && name.chars().all(rest)
}

fn add(to: &mut Element, words: &str) {
    match to.children.last_mut() {
        Some(Node::Text(text)) => text.push_str(words),
        _ => to.children.push(Node::Text(words.into())),
    }
}

/// Writes one part.
pub fn write(root: &Element) -> Vec<u8> {
    let mut out = String::from(HEAD);
    put(root, &mut out);
    out.into_bytes()
}

/// What every part begins with.
pub const HEAD: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n";

fn put(element: &Element, out: &mut String) {
    out.push('<');
    out.push_str(&element.name);
    for (key, value) in &element.attributes {
        out.push(' ');
        out.push_str(key);
        out.push_str("=\"");
        escape(value, out);
        out.push('"');
    }
    if element.children.is_empty() {
        return out.push_str("/>");
    }
    out.push('>');
    for child in &element.children {
        match child {
            Node::Element(element) => put(element, out),
            Node::Text(text) => escape(text, out),
        }
    }
    out.push_str("</");
    out.push_str(&element.name);
    out.push('>');
}

/// Text of XML, which has no room for most control characters.
pub fn escape(words: &str, out: &mut String) {
    for c in words.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\t' => out.push_str("&#9;"),
            '\n' => out.push_str("&#10;"),
            '\u{fffe}' | '\u{ffff}' => {}
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
}
