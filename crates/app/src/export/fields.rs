//! Fields of a Word file, which make Word do something when the file is opened. None is
//! kept as it was written: a known one that stands by itself is written anew, and of any
//! other one only the text stays that it showed last. So nothing has to be understood the
//! way Word does; what is not recognised is gone.

use std::collections::VecDeque;

use super::xml::{local, Element, Node};

/// Fields that only show something of the file itself.
const KNOWN: [&str; 17] = [
    "PAGE",
    "NUMPAGES",
    "SECTION",
    "SECTIONPAGES",
    "PAGEREF",
    "REF",
    "NOTEREF",
    "STYLEREF",
    "SEQ",
    "TOC",
    "TC",
    "DATE",
    "TIME",
    "SAVEDATE",
    "PRINTDATE",
    "NUMWORDS",
    "NUMCHARS",
];

/// Elements that fields are made of.
const PIECES: [&str; 5] = [
    "fldSimple",
    "fldChar",
    "instrText",
    "delInstrText",
    "fldData",
];

/// What may stand between the pieces and means nothing.
const NOISE: [&str; 3] = ["proofErr", "bookmarkStart", "bookmarkEnd"];

/// Why the fields of a part cannot be put right.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Broken {
    /// One of them does not end, so that it cannot be told what text is there to be read.
    Open,
    /// It takes too much room.
    TooLarge,
}

/// What may still be copied, in all parts together.
pub struct Left {
    /// Elements that may be made.
    pub elements: usize,
    /// Bytes that copies may take, with attributes and text.
    pub bytes: usize,
}

impl Left {
    /// Takes room for copies of this; `false` if there is not enough.
    pub fn copy(&mut self, element: &Element, times: usize) -> bool {
        let bytes = element.weight().checked_mul(times);
        match bytes.and_then(|bytes| self.bytes.checked_sub(bytes)) {
            Some(left) => {
                self.bytes = left;
                true
            }
            None => false,
        }
    }
}

/// Leaves only fields that this writes itself. `left` is how much may still be made for
/// that.
pub fn settle(root: &mut Element, left: &mut Left) -> Result<(), Broken> {
    let children = std::mem::take(&mut root.children);
    root.children = whole(children, left)?;
    Ok(())
}

/// Elements in which every field that begins has to end.
fn whole(children: Vec<Node>, left: &mut Left) -> Result<Vec<Node>, Broken> {
    let mut open = Vec::new();
    let out = nodes(children, &mut open, left)?;
    match open.is_empty() {
        true => Ok(out),
        false => Err(Broken::Open),
    }
}

/// One of the pieces that a field is cut into, each in a run of its own.
enum Piece {
    Begin,
    Says(String),
    Separate,
    End,
}

/// Goes through elements that follow one another. Each field that is open has a place in
/// `open`, which tells whether what comes now is what it or one around it says, not what
/// they show. That only decides which text is dropped.
fn nodes(children: Vec<Node>, open: &mut Vec<bool>, left: &mut Left) -> Result<Vec<Node>, Broken> {
    let mut out = Vec::with_capacity(children.len());
    let mut rest = split(children, left)?;
    while let Some(node) = rest.pop_front() {
        let hidden = open.last() == Some(&true);
        let mut element = match node {
            Node::Element(element) => element,
            text => {
                out.push(text);
                continue;
            }
        };
        match piece(&element) {
            Some(Piece::Begin) => {
                match simple(rest.make_contiguous()).filter(|_| !hidden) {
                    Some((said, length)) => {
                        let inside = rest.drain(..length).collect();
                        out.extend(written(&said, inside, left)?);
                    }
                    None => open.push(true),
                }
                continue;
            }
            Some(Piece::Says(_)) => continue,
            Some(Piece::Separate) => {
                if let Some(last) = open.pop() {
                    open.push(last && open.last() == Some(&true));
                }
                continue;
            }
            Some(Piece::End) => {
                open.pop();
                continue;
            }
            None => {}
        }
        let name = element.name.clone();
        let children = std::mem::take(&mut element.children);
        if name == "w:fldSimple" {
            let said = element.attribute("w:instr").unwrap_or_default().to_string();
            let shown = nodes(children, open, left)?;
            if known(&said) && !hidden {
                element.attributes = vec![("w:instr".into(), said)];
                element.children = shown;
                out.push(Node::Element(element));
            } else {
                out.extend(shown);
            }
        } else if name == "w:r" {
            // Boxes in it have paragraphs and so fields of their own.
            element.children = whole(children, left)?;
            if !hidden {
                out.push(Node::Element(element));
            }
        } else if !PIECES.contains(&local(&name)) {
            element.children = nodes(children, open, left)?;
            out.push(Node::Element(element));
        }
    }
    Ok(out)
}

/// Gives each piece of a field a run of its own, with the looks of the one it was in.
fn split(children: Vec<Node>, left: &mut Left) -> Result<VecDeque<Node>, Broken> {
    let mut out = VecDeque::with_capacity(children.len());
    for node in children {
        let run = match node {
            Node::Element(run) if run.name == "w:r" => run,
            other => {
                out.push_back(other);
                continue;
            }
        };
        let is_piece =
            |node: &Node| matches!(node, Node::Element(e) if PIECES.contains(&local(&e.name)));
        if !run.children.iter().any(is_piece) {
            out.push_back(Node::Element(run));
            continue;
        }
        let mut looks = run.elements().find(|e| e.name == "w:rPr").cloned();
        if let Some(looks) = &mut looks {
            settle(looks, left)?;
        }
        let size = looks.as_ref().map_or(1, Element::size);
        let mut with = |inside: Vec<Node>| {
            // The same looks for thousands of pieces are more than what was read.
            left.elements = left.elements.checked_sub(size).ok_or(Broken::TooLarge)?;
            if let Some(looks) = &looks {
                if !left.copy(looks, 1) {
                    return Err(Broken::TooLarge);
                }
            }
            let looks = looks.clone().map(Node::Element);
            Ok(Node::Element(Element {
                name: "w:r".into(),
                attributes: Vec::new(),
                children: looks.into_iter().chain(inside).collect(),
            }))
        };
        let mut plain = Vec::new();
        for node in run.children {
            if is_piece(&node) {
                if !plain.is_empty() {
                    out.push_back(with(std::mem::take(&mut plain))?);
                }
                out.push_back(with(vec![node])?);
            } else if !matches!(&node, Node::Element(e) if e.name == "w:rPr") {
                plain.push(node);
            }
        }
        if !plain.is_empty() {
            out.push_back(with(plain)?);
        }
    }
    Ok(out)
}

/// What a run is if it is a piece of a field.
fn piece(run: &Element) -> Option<Piece> {
    if run.name != "w:r" {
        return None;
    }
    let inside = run.elements().find(|e| PIECES.contains(&local(&e.name)))?;
    let kind = inside.attribute("w:fldCharType");
    Some(match (&*inside.name, kind) {
        ("w:fldChar", Some("begin")) => Piece::Begin,
        ("w:fldChar", Some("separate")) => Piece::Separate,
        ("w:fldChar", Some("end")) => Piece::End,
        ("w:instrText", _) => Piece::Says(inside.own_text()),
        // Nothing that is known, and so nothing that stays.
        _ => Piece::Says(String::new()),
    })
}

/// What the field says that has just begun and how many elements belong to it, if it is a
/// known one that ends among them, with nothing but runs in it and no other field.
fn simple(rest: &[Node]) -> Option<(String, usize)> {
    let mut said = String::new();
    let mut shows = false;
    for (at, node) in rest.iter().enumerate() {
        let element = match node {
            Node::Element(element) => element,
            Node::Text(text) if text.trim().is_empty() => continue,
            Node::Text(_) => return None,
        };
        match piece(element) {
            Some(Piece::Says(more)) if !shows => said.push_str(&more),
            Some(Piece::Separate) if !shows => shows = true,
            Some(Piece::End) => return known(&said).then_some((said, at + 1)),
            Some(_) => return None,
            None if NOISE.contains(&local(&element.name)) => {}
            None if shows && element.name == "w:r" => {}
            None => return None,
        }
    }
    None
}

/// The field anew, with the runs that show what it was last.
fn written(said: &str, inside: Vec<Node>, left: &mut Left) -> Result<Vec<Node>, Broken> {
    let mut looks = None;
    // Such as the start of a bookmark, whose end is further on.
    let mut before = Vec::new();
    let mut shown = Vec::new();
    let mut shows = false;
    for node in inside {
        let Node::Element(element) = node else {
            continue;
        };
        match piece(&element) {
            Some(Piece::Separate) => shows = true,
            Some(_) => {
                let look = || element.elements().find(|e| e.name == "w:rPr").cloned();
                looks = looks.or_else(look);
            }
            None if shows => shown.push(Node::Element(element)),
            None => before.push(Node::Element(element)),
        }
    }
    // Each of the three marks has the looks.
    if looks.as_ref().is_some_and(|looks| !left.copy(looks, 3)) {
        return Err(Broken::TooLarge);
    }
    let run = |name: &str, key: &str, value: &str, text: Option<&str>| {
        let inside = Element {
            name: name.into(),
            attributes: vec![(key.into(), value.into())],
            children: text
                .map(|text| Node::Text(text.into()))
                .into_iter()
                .collect(),
        };
        let looks = looks.clone().map(Node::Element);
        Node::Element(Element {
            name: "w:r".into(),
            attributes: Vec::new(),
            children: looks.into_iter().chain([Node::Element(inside)]).collect(),
        })
    };
    let mark = |kind: &str| run("w:fldChar", "w:fldCharType", kind, None);
    let mut out = before;
    out.extend([
        mark("begin"),
        run("w:instrText", "xml:space", "preserve", Some(said)),
        mark("separate"),
    ]);
    // What is shown may have boxes with fields of their own.
    out.extend(whole(shown, left)?);
    out.push(mark("end"));
    Ok(out)
}

fn known(said: &str) -> bool {
    let word = said.split_whitespace().next().unwrap_or_default();
    KNOWN.contains(&&*word.to_ascii_uppercase())
}
