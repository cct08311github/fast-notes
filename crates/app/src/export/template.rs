//! A Word file of the user with marks such as `{{標題}}` in it, which a note is filled
//! into (`docs/exports.md` §3). Only what is known to hold words and pictures is let
//! through: no macros, no embedded objects, nothing that is fetched from elsewhere.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use super::fields::{Broken, Left};
use super::xml::{self, local, Element, Node};
use super::{fields, word, zip, Manner, Page};
use crate::paragraph::{Kind, Sign};

/// Largest template.
pub const LARGEST: usize = 32 << 20;
/// Elements and texts in all its parts.
const PARTS: usize = 1_000_000;
/// Elements that filling in may make.
const MANY: usize = 2_000_000;
/// Bytes of words that may be filled in.
const TEXT: usize = 64 << 20;
/// Bytes that all copies of parts of the template and of the note may take.
const COPIED: usize = 256 << 20;
/// Elements that only wrap others, which are looked through.
const WRAPPERS: [&str; 3] = ["w:sdt", "w:sdtContent", "w:customXml"];
/// What `w` stands for, in both kinds of Word files.
const WORDS: [&str; 2] = [
    "http://schemas.openxmlformats.org/wordprocessingml/2006/main",
    "http://purl.oclc.org/ooxml/wordprocessingml/main",
];
/// What a part may be to another, by the last word of its address.
const RELATIONS: [&str; 22] = [
    "officeDocument",
    "styles",
    "stylesWithEffects",
    "settings",
    "webSettings",
    "fontTable",
    "font",
    "theme",
    "themeOverride",
    "numbering",
    "footnotes",
    "endnotes",
    "header",
    "footer",
    "image",
    "hyperlink",
    "customXml",
    "customXmlProps",
    "glossaryDocument",
    "comments",
    "commentsExtended",
    "commentsIds",
];
/// Those that are left out: who wrote it, and the template of the template.
const DROPPED: [&str; 7] = [
    "core-properties",
    "extended-properties",
    "custom-properties",
    "thumbnail",
    "people",
    "attachedTemplate",
    "commentsExtensible",
];
/// Ends of names of parts.
const ENDS: [&str; 12] = [
    "xml", "rels", "png", "jpg", "jpeg", "gif", "bmp", "tif", "tiff", "emf", "wmf", "odttf",
];
/// Elements that run or fetch something.
const REFUSED: [&str; 10] = [
    "altChunk",
    "object",
    "OLEObject",
    "control",
    "mailMerge",
    "subDoc",
    "frameset",
    "docVars",
    "webVideoPr",
    "saveThroughXslt",
];
/// Elements that are taken out: they only name another file or a form of data.
const LEFT_OUT: [&str; 6] = [
    "attachedTemplate",
    "attachedSchema",
    "schemaLibrary",
    "smartTagType",
    "linkStyles",
    "printerSettings",
];
/// Attributes with an address, in lower case.
const ADDRESSES: [&str; 5] = [
    "src",
    "href",
    "althref",
    "manifestlocation",
    "schemalocation",
];
/// Why a template cannot be used.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TemplateError {
    /// It is not a whole Word file, or too large.
    Unreadable,
    /// It holds something that a page of words does not need.
    Refused,
    /// A field in it begins and does not end.
    OpenField,
    /// There is not one mark in it.
    NoMarks,
    /// Nobody knows what this mark stands for.
    Unknown(String),
    /// The mark needs a paragraph or a row to itself.
    NotAlone(String),
    /// One of the two marks around a list is missing.
    Unpaired(String),
    /// A list within a list.
    Nested(String),
    /// It would become too large.
    TooLarge,
}

/// Says it to the user.
pub fn explain(error: &TemplateError) -> String {
    match error {
        TemplateError::Unreadable => "範本無法讀取，請用 Word 另存成 .docx".into(),
        TemplateError::Refused => {
            "範本含有巨集、內嵌物件、外部圖片或圖示（SVG），不能使用。請移除後另存成 .docx".into()
        }
        TemplateError::OpenField => {
            "範本裡有不完整的功能變數（只有開頭沒有結尾），請在 Word 裡刪除或重新插入後另存".into()
        }
        TemplateError::NoMarks => "範本裡沒有記號，例如 {{標題}} 或 {{內文}}".into(),
        TemplateError::Unknown(name) => format!("範本裡有不認得的記號：{{{{{name}}}}}"),
        TemplateError::NotAlone(name) => {
            format!("範本裡的記號要單獨一段或一列：{{{{{name}}}}}")
        }
        TemplateError::Unpaired(name) => {
            format!("範本裡的清單少了開頭或結尾的記號：{{{{{name}}}}}")
        }
        TemplateError::Nested(name) => format!("範本的清單裡不能再放清單：{{{{{name}}}}}"),
        TemplateError::TooLarge => "內容太多，無法套用這份範本".into(),
    }
}

/// What a mark in a list stands for, by name.
pub type Item = Vec<(&'static str, String)>;

/// What is filled in.
pub struct Data {
    /// Marks that stand for some words.
    pub words: Vec<(&'static str, String)>,
    /// The open and finished tasks.
    pub tasks: Vec<Item>,
}

/// Fills a note into a template.
pub fn fill(
    template: &[u8],
    page: &Page,
    data: &Data,
    manner: Manner,
) -> Result<Vec<u8>, TemplateError> {
    if template.len() > LARGEST {
        return Err(TemplateError::Unreadable);
    }
    let parts = zip::unpack(template).ok_or(TemplateError::Unreadable)?;
    let mut room = Left {
        elements: MANY,
        bytes: COPIED,
    };
    let mut trees = checked(parts, &mut room)?;
    let styles = trees.iter().find(|part| part.0 == "word/styles.xml");
    let styles = match styles {
        Some((_, Part::Tree(root))) => names_of(root),
        _ => HashMap::new(),
    };
    let body = word::body(page, manner, &word::Look::Theirs(&styles));
    // Written just now, so that it reads.
    let body = xml::read(body.as_bytes(), &mut MANY.clone()).ok_or(TemplateError::TooLarge)?;
    let mut filling = Filling {
        data,
        lists: lists(page, data)
            .into_iter()
            .map(|(name, items)| (name, Rc::new(items)))
            .collect(),
        body,
        manner,
        marks: 0,
        made: 0,
        bytes: 0,
        room,
    };
    for (_, part) in &mut trees {
        if let Part::Tree(root) = part {
            let words = ["document", "hdr", "ftr", "footnotes", "endnotes"];
            if words.contains(&local(&root.name)) {
                let children = std::mem::take(&mut root.children);
                root.children = filling.nodes(children, None)?;
                // A header whose list is empty still has to be one.
                whole(root);
            }
        }
    }
    if filling.marks == 0 {
        return Err(TemplateError::NoMarks);
    }
    let files = trees.into_iter().map(|(name, part)| {
        let content = match part {
            Part::Tree(root) => xml::write(&root),
            Part::Bytes(content) => content,
        };
        (name, content)
    });
    let files: Vec<(String, Vec<u8>)> = files.collect();
    let files: Vec<(&str, &[u8])> = files.iter().map(|(n, c)| (&**n, &**c)).collect();
    Ok(zip::pack(&files))
}

enum Part {
    Tree(Element),
    Bytes(Vec<u8>),
}

/// Reads every part and refuses the file if there is anything in it that is not known.
fn checked(
    parts: Vec<(String, Vec<u8>)>,
    room: &mut Left,
) -> Result<Vec<(String, Part)>, TemplateError> {
    let mut trees = Vec::new();
    let mut main = false;
    let mut left = PARTS;
    let mut outside: HashMap<String, HashSet<String>> = HashMap::new();
    let mut gone: HashSet<String> = HashSet::new();
    for (name, content) in parts {
        if name.ends_with('/') {
            continue;
        }
        // Another way to write a name that is there already, or one in this file.
        let odd = |part: &str| part.is_empty() || part.ends_with('.');
        if name.contains('%') || name.split('/').any(odd) {
            return Err(TemplateError::Refused);
        }
        let end = end(&name);
        if !ENDS.contains(&&*end) {
            return Err(TemplateError::Refused);
        }
        if end != "xml" && end != "rels" {
            trees.push((name, Part::Bytes(content)));
            continue;
        }
        let mut root = xml::read(&content, &mut left).ok_or(TemplateError::Unreadable)?;
        // What a part is comes from its name; what it calls itself proves nothing.
        if end == "rels" {
            let (folder, about) = about(&name).ok_or(TemplateError::Refused)?;
            let (away, dropped) = relations(&mut root)?;
            outside.insert(format!("{folder}{about}"), away);
            gone.extend(dropped.iter().filter_map(|to| place(&folder, to)));
        } else if name.eq_ignore_ascii_case("[Content_Types].xml") {
            main = types(&mut root)?;
        }
        trees.push((name, Part::Tree(root)));
    }
    // Parts that nothing leads to any more, and those that tell of people under any name.
    let left_out = |name: &str| {
        let name = name.to_ascii_lowercase();
        gone.contains(&name) || name.starts_with("docprops/") || name == "word/people.xml"
    };
    trees.retain(|(name, _)| !left_out(name));
    for (name, part) in &mut trees {
        if let (true, Part::Tree(root)) = (name.eq_ignore_ascii_case("[Content_Types].xml"), part) {
            root.children.retain(|node| match node {
                Node::Element(kind) => {
                    let part = kind.attribute("PartName").unwrap_or_default();
                    !left_out(part.trim_start_matches('/'))
                }
                Node::Text(_) => false,
            });
        }
    }
    let none = HashSet::new();
    for (name, part) in &mut trees {
        let own = end(name) == "xml" && !name.eq_ignore_ascii_case("[Content_Types].xml");
        if let (true, Part::Tree(root)) = (own, part) {
            let outside = outside.get(&name.to_ascii_lowercase());
            harmless(root, outside.unwrap_or(&none), room)?;
        }
    }
    let has = |wanted: &str| trees.iter().any(|(name, _)| name == wanted);
    match main && has("word/document.xml") && has("_rels/.rels") {
        true => Ok(trees),
        false => Err(TemplateError::Unreadable),
    }
}

/// The part that a part with relations is about, as its folder and its name, in lower
/// case: `word/_rels/document.xml.rels` is about `word/document.xml`. There is one way
/// only to write that, so that no part is taken for one without relations.
fn about(name: &str) -> Option<(String, String)> {
    let name = name.to_ascii_lowercase();
    let (folder, file) = name.rsplit_once('/')?;
    let folder = folder.strip_suffix("_rels")?;
    let about = file.strip_suffix(".rels")?;
    let whole = folder.is_empty() || folder.ends_with('/');
    // That of the file itself has no name.
    let named = about.is_empty() == folder.is_empty();
    let own = !folder.contains("_rels/") && !about.ends_with(".rels");
    (whole && named && own).then(|| (folder.to_string(), about.to_string()))
}

/// Where a relation of a part in this folder leads to, in lower case.
fn place(folder: &str, target: &str) -> Option<String> {
    let target = target.to_ascii_lowercase();
    let whole = match target.strip_prefix('/') {
        Some(whole) => whole.to_string(),
        None => format!("{folder}{target}"),
    };
    let mut parts = Vec::new();
    for part in whole.split('/') {
        match part {
            "" | "." => {}
            ".." => drop(parts.pop()?),
            part => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

fn end(name: &str) -> String {
    let end = name.rsplit('.').next().unwrap_or_default();
    end.to_ascii_lowercase()
}

/// Leaves only elements of these names, with these attributes and nothing in them. What
/// has a prefix is refused: it could look like one thing here and be another to Word.
fn plain(
    root: &mut Element,
    name: &str,
    kinds: &[&str],
    keys: &[&str],
) -> Result<(), TemplateError> {
    let mut refused = root.name != name;
    root.children.retain_mut(|node| {
        let Node::Element(element) = node else {
            return false;
        };
        let known = |(key, _): &(String, String)| keys.contains(&&**key) || key == "xmlns";
        refused |= !kinds.contains(&&*element.name) || !element.attributes.iter().all(known);
        element.children.clear();
        true
    });
    match refused {
        true => Err(TemplateError::Refused),
        false => Ok(()),
    }
}

/// Leaves out what tells who made it, and refuses what is not in the file itself. Gives
/// the ids of links to other places, and where that led to which is left out.
fn relations(root: &mut Element) -> Result<(HashSet<String>, Vec<String>), TemplateError> {
    let keys = ["Id", "Type", "Target", "TargetMode"];
    plain(root, "Relationships", &["Relationship"], &keys)?;
    let mut refused = false;
    let mut away = HashSet::new();
    let mut dropped = Vec::new();
    root.children.retain(|node| {
        let Node::Element(relation) = node else {
            return false;
        };
        let kind = relation.attribute("Type").unwrap_or_default();
        let kind = kind.rsplit('/').next().unwrap_or_default();
        let target = relation.attribute("Target").unwrap_or_default();
        if DROPPED.contains(&kind) {
            dropped.push(target.to_string());
            return false;
        }
        let fine = match (relation.attribute("TargetMode"), kind) {
            (_, "hyperlink") => {
                let id = relation.attribute("Id").unwrap_or_default();
                away.insert(id.trim().to_lowercase());
                let target = target.to_ascii_lowercase();
                let safe = ["https://", "http://", "mailto:", "#"];
                safe.iter().any(|start| target.starts_with(start))
            }
            (None | Some("Internal"), _) => {
                let sign = |c: char| c.is_ascii_alphanumeric() || "/._-".contains(c);
                let known = match kind {
                    "image" | "font" => true,
                    // What Word reads as such a part has to be looked into.
                    _ => end(target) == "xml",
                };
                known && target.chars().all(sign) && !target.starts_with("//")
            }
            _ => false,
        };
        refused |= !fine || !RELATIONS.contains(&kind);
        true
    });
    match refused {
        true => Err(TemplateError::Refused),
        false => Ok((away, dropped)),
    }
}

/// Whether the main part is that of an ordinary Word file.
fn types(root: &mut Element) -> Result<bool, TemplateError> {
    let keys = ["Extension", "PartName", "ContentType"];
    plain(root, "Types", &["Default", "Override"], &keys)?;
    let mut main = false;
    let mut refused = false;
    root.children.retain(|node| {
        let Node::Element(kind) = node else {
            return false;
        };
        let (part, end) = match (
            &*kind.name,
            kind.attribute("PartName"),
            kind.attribute("Extension"),
        ) {
            ("Override", Some(part), None) => (part, end(part)),
            ("Default", None, Some(end)) => ("", end.to_ascii_lowercase()),
            _ => {
                refused = true;
                return true;
            }
        };
        let named = kind.attribute("ContentType").unwrap_or_default();
        let named = named.to_lowercase();
        let odd = ["macro", "vba", "oleobject", "activex"];
        refused |= odd.iter().any(|word| named.contains(word));
        // A drawing in XML, whatever the name of its part ends with.
        refused |= named.trim_start().starts_with("image/") && named.contains("xml");
        // Pictures and fonts are not looked into, so Word must not read them as more.
        let picture = pictures(&end).contains(&named.as_str());
        refused |= named.trim_start().starts_with("image/") && !picture;
        let font = end == "odttf" && named.ends_with(".obfuscatedfont");
        let known = ENDS.contains(&&*end);
        refused |= known && end != "xml" && end != "rels" && !picture && !font;
        main |=
            part == "/word/document.xml" && named.ends_with("wordprocessingml.document.main+xml");
        known
    });
    match refused {
        true => Err(TemplateError::Refused),
        false => Ok(main),
    }
}

/// What a part whose name ends like this may be, if it is a picture.
fn pictures(end: &str) -> &'static [&'static str] {
    match end {
        "png" => &["image/png"],
        "jpg" | "jpeg" => &["image/jpeg", "image/jpg", "image/pjpeg"],
        "gif" => &["image/gif"],
        "bmp" => &["image/bmp", "image/x-ms-bmp"],
        "tif" | "tiff" => &["image/tiff"],
        "emf" => &["image/x-emf", "image/emf"],
        "wmf" => &["image/x-wmf", "image/wmf"],
        _ => &[],
    }
}

/// Whether an element neither runs nor fetches something, by itself.
fn quiet(element: &Element) -> bool {
    let attributes = element.attributes.iter().all(|(key, value)| match &**key {
        // Under another name its elements would not be known here.
        "xmlns:w" => WORDS.contains(&&**value),
        key if key == "xmlns" || key.starts_with("xmlns:") => !WORDS.contains(&&**value),
        // Pictures by address, as old Word files have them.
        key if ADDRESSES.contains(&&*local(key).to_ascii_lowercase()) => {
            // Without what a reader of addresses may skip.
            let skipped = |c: &char| !c.is_whitespace() && !c.is_control();
            let value: String = value.chars().filter(skipped).collect();
            !value.contains([':', '\\', '%']) && !value.starts_with("//")
        }
        key if local(key).eq_ignore_ascii_case("style") => {
            let value = value.to_ascii_lowercase();
            !value.contains("url") && !value.contains('\\')
        }
        _ => true,
    });
    attributes && !REFUSED.contains(&local(&element.name))
}

/// Refuses elements that do something, and takes out fields that could and who wrote it.
/// Only links lead to the addresses with these `outside` ids; as a picture they would be
/// fetched.
fn harmless(
    root: &mut Element,
    outside: &HashSet<String>,
    room: &mut Left,
) -> Result<(), TemplateError> {
    let mut fine = true;
    root.each(&mut |element| {
        fine &= quiet(element);
        let link = matches!(
            &*element.name,
            "w:hyperlink" | "a:hlinkClick" | "a:hlinkHover"
        );
        let names = |(_, value): &(String, String)| outside.contains(&value.trim().to_lowercase());
        fine &= link || outside.is_empty() || !element.attributes.iter().any(names);
    });
    if !fine {
        return Err(TemplateError::Refused);
    }
    fields::settle(root, room).map_err(|broken| match broken {
        Broken::Open => TemplateError::OpenField,
        Broken::TooLarge => TemplateError::TooLarge,
    })?;
    root.each_mut(&mut |element| {
        element.children.retain(|node| match node {
            Node::Element(e) => !LEFT_OUT.contains(&local(&e.name)),
            Node::Text(_) => true,
        });
        for (key, value) in &mut element.attributes {
            if matches!(local(key), "author" | "initials") {
                value.clear();
            }
        }
    });
    Ok(())
}

/// The styles of the template by the names that are the same in every language.
fn names_of(styles: &Element) -> HashMap<String, String> {
    let found = styles.elements().filter_map(|style| {
        let id = style.attribute("w:styleId")?;
        let name = style.elements().find(|e| local(&e.name) == "name")?;
        Some((name.attribute("w:val")?.to_lowercase(), id.to_string()))
    });
    found.collect()
}

/// The lists that a note has: its tasks, its decisions and the like, and what is below
/// each heading.
fn lists(page: &Page, data: &Data) -> HashMap<String, Vec<Item>> {
    let mut lists: HashMap<String, Vec<Item>> = HashMap::new();
    let mut below: HashMap<String, Vec<Item>> = HashMap::new();
    // The headings above, outermost first.
    let mut open: Vec<(u8, String)> = Vec::new();
    for line in &page.lines {
        match &line.kind {
            Kind::Heading(level) => {
                open.retain(|(above, _)| above < level);
                open.push((*level, line.text.trim().to_string()));
            }
            Kind::Text | Kind::Quote | Kind::Item { .. } if !line.text.trim().is_empty() => {
                let item = item(line.text.trim());
                if let Kind::Item {
                    sign: Sign::Word(word),
                    ..
                } = &line.kind
                {
                    lists
                        .entry(word.to_string())
                        .or_default()
                        .push(item.clone());
                }
                for (_, name) in &open {
                    below.entry(name.clone()).or_default().push(item.clone());
                }
            }
            _ => {}
        }
    }
    if !data.tasks.is_empty() {
        lists.insert("待辦".into(), data.tasks.clone());
    }
    for (name, items) in below {
        lists.entry(name).or_insert(items);
    }
    lists
}

/// A line as an item, with the two sides of its colon.
fn item(line: &str) -> Item {
    let (topic, state) = line.split_once('：').unwrap_or((line, ""));
    vec![
        ("內容", line.into()),
        ("主題", topic.trim().into()),
        ("現況", state.trim().into()),
        ("項目", line.into()),
        ("負責人", String::new()),
        ("期限", String::new()),
    ]
}

/// A mark that has a paragraph or a row to itself.
enum Mark {
    /// The start of what is there for each item, or if there is none.
    Open(String, bool),
    Close(String),
    Body,
}

struct Filling<'a> {
    data: &'a Data,
    lists: HashMap<String, Rc<Vec<Item>>>,
    /// The note as paragraphs.
    body: Element,
    manner: Manner<'a>,
    /// How many marks were filled in.
    marks: usize,
    made: usize,
    bytes: usize,
    room: Left,
}

impl Filling<'_> {
    /// Fills in elements that follow one another, for one item of a list if given.
    fn nodes(&mut self, nodes: Vec<Node>, item: Option<&Item>) -> Result<Vec<Node>, TemplateError> {
        let mut out = Vec::with_capacity(nodes.len());
        let mut nodes = nodes.into_iter();
        while let Some(node) = nodes.next() {
            let mut element = match node {
                Node::Element(element) => element,
                text => {
                    out.push(text);
                    continue;
                }
            };
            match mark(&element) {
                Some(Mark::Close(name)) => return Err(TemplateError::Unpaired(short(&name))),
                Some(Mark::Body) => {
                    self.make(self.body.size())?;
                    self.copy_body()?;
                    out.extend(self.body.children.iter().cloned());
                    out.extend(self.section_of(&element)?);
                }
                Some(Mark::Open(name, empty)) => {
                    if item.is_some() {
                        return Err(TemplateError::Nested(short(&name)));
                    }
                    let mut block = Vec::new();
                    let after = loop {
                        let next = nodes.next();
                        let next = next.ok_or_else(|| TemplateError::Unpaired(short(&name)))?;
                        if let Node::Element(e) = &next {
                            match mark(e) {
                                Some(Mark::Close(close)) if close == name => {
                                    break self.section_of(e)?;
                                }
                                Some(Mark::Open(inner, _)) => {
                                    return Err(TemplateError::Nested(short(&inner)));
                                }
                                _ => {}
                            }
                        }
                        block.push(next);
                    };
                    self.make(1)?;
                    // A section that ends with a mark still ends there.
                    out.extend(self.section_of(&element)?);
                    let items = self.lists.get(&name).cloned().unwrap_or_default();
                    if empty {
                        if items.is_empty() {
                            out.extend(self.nodes(block, None)?);
                        }
                        out.extend(after);
                        continue;
                    }
                    let block = Element {
                        children: block,
                        ..Element::default()
                    };
                    let size = block.size();
                    for item in items.iter() {
                        self.make(size)?;
                        if !self.room.copy(&block, 1) {
                            return Err(TemplateError::TooLarge);
                        }
                        let mut copy = block.clone();
                        // Each paragraph has a number of its own.
                        copy.each_mut(&mut |element| {
                            let keep = |key: &str| !matches!(local(key), "paraId" | "textId");
                            element.attributes.retain(|(key, _)| keep(key));
                        });
                        out.extend(self.nodes(copy.children, Some(item))?);
                    }
                    out.extend(after);
                }
                None => {
                    let children = std::mem::take(&mut element.children);
                    element.children = self.nodes(children, item)?;
                    if element.name == "w:p" {
                        self.words(&mut element, item)?;
                    }
                    if whole(&mut element) {
                        out.push(Node::Element(element));
                    }
                }
            }
        }
        Ok(out)
    }

    fn make(&mut self, size: usize) -> Result<(), TemplateError> {
        self.marks += 1;
        self.made += size;
        match self.made > MANY {
            true => Err(TemplateError::TooLarge),
            false => Ok(()),
        }
    }

    fn copy_body(&mut self) -> Result<(), TemplateError> {
        match self.room.copy(&self.body, 1) {
            true => Ok(()),
            false => Err(TemplateError::TooLarge),
        }
    }

    /// An empty paragraph that ends the section which this mark ended, if it did.
    fn section_of(&mut self, mark: &Element) -> Result<Option<Node>, TemplateError> {
        let Some(section) = section(mark) else {
            return Ok(None);
        };
        self.make(section.size())?;
        if !self.room.copy(section, 1) {
            return Err(TemplateError::TooLarge);
        }
        let around = |name: &str, child: Element| Element {
            name: name.into(),
            attributes: Vec::new(),
            children: vec![Node::Element(child)],
        };
        let properties = around("w:pPr", section.clone());
        Ok(Some(Node::Element(around("w:p", properties))))
    }

    /// Fills in the marks of one paragraph. Word cuts a text into pieces at will; what is
    /// filled in goes where the mark starts and looks like it.
    fn words(&mut self, paragraph: &mut Element, item: Option<&Item>) -> Result<(), TemplateError> {
        let all = text_of(paragraph);
        let mut found = Vec::new();
        let mut from = 0;
        while let Some((start, end)) = next_mark(&all, from) {
            let name = all.get(start + 2..end - 2).unwrap_or_default().trim();
            if name == "內文" || name.starts_with(['#', '^', '/']) {
                return Err(TemplateError::NotAlone(short(name)));
            }
            let mut known = item.into_iter().chain([&self.data.words]).flatten();
            let known = known.find(|(key, _)| *key == name);
            let (_, words) = known.ok_or_else(|| TemplateError::Unknown(short(name)))?;
            let words = (self.manner.words)(words);
            self.bytes += words.len();
            if self.bytes > TEXT {
                return Err(TemplateError::TooLarge);
            }
            found.push((start..end, words));
            from = end;
        }
        if found.is_empty() {
            return Ok(());
        }
        self.marks += found.len();
        let mut at = 0;
        // The marks that end before this piece are done with.
        let mut done = 0;
        each_text(paragraph, &mut |text| {
            let old = text.own_text();
            let here = at..at + old.len();
            at = here.end;
            let mut new = String::new();
            let mut kept = here.start;
            while found
                .get(done)
                .is_some_and(|(range, _)| range.end <= here.start)
            {
                done += 1;
            }
            let rest = found.get(done..).unwrap_or_default();
            for (range, words) in rest.iter().take_while(|(r, _)| r.start < here.end) {
                let before = all.get(kept..range.start.max(kept)).unwrap_or_default();
                new.push_str(before);
                if range.start >= here.start {
                    new.push_str(words);
                }
                kept = range.end.min(here.end).max(kept);
            }
            new.push_str(all.get(kept..here.end).unwrap_or_default());
            if new != old {
                text.attributes = vec![("xml:space".into(), "preserve".into())];
                text.children = vec![Node::Text(new)];
            }
        });
        Ok(())
    }
}

/// Puts right what Word would not open after a list turned out to be empty; false if
/// nothing is left of it.
fn whole(element: &mut Element) -> bool {
    match &*element.name {
        "w:tbl" => has_row(element),
        "w:tc" | "w:hdr" | "w:ftr" | "w:txbxContent" | "w:footnote" | "w:endnote" => {
            if !ends_with_paragraph(element) {
                element.children.push(Node::Element(Element {
                    name: "w:p".into(),
                    ..Element::default()
                }));
            }
            true
        }
        _ => true,
    }
}

fn wraps(element: &Element) -> bool {
    WRAPPERS.contains(&&*element.name)
}

/// What is in an element that only wraps, without what says how.
fn wrapped(element: &Element) -> impl DoubleEndedIterator<Item = &Element> {
    let elements = element.children.iter().filter_map(|node| match node {
        Node::Element(element) => Some(element),
        Node::Text(_) => None,
    });
    elements.filter(|e| !matches!(&*e.name, "w:sdtPr" | "w:sdtEndPr" | "w:customXmlPr"))
}

/// The one element that is wrapped, if there is just one.
fn only(element: &Element) -> Option<&Element> {
    let mut inside = wrapped(element);
    let one = inside.next()?;
    inside.next().is_none().then_some(one)
}

fn has_row(element: &Element) -> bool {
    let mut inside = element.elements();
    inside.any(|e| e.name == "w:tr" || (wraps(e) && has_row(e)))
}

fn ends_with_paragraph(element: &Element) -> bool {
    match wrapped(element).next_back() {
        Some(last) if wraps(last) => ends_with_paragraph(last),
        last => last.is_some_and(|last| last.name == "w:p"),
    }
}

/// The settings of the section that ends with this paragraph.
fn section(element: &Element) -> Option<&Element> {
    if wraps(element) {
        return section(only(element)?);
    }
    let properties = element.elements().find(|e| e.name == "w:pPr")?;
    properties.elements().find(|e| e.name == "w:sectPr")
}

fn mark(element: &Element) -> Option<Mark> {
    // A paragraph or row may be wrapped, such as in a control for content.
    if wraps(element) {
        return mark(only(element)?);
    }
    if !matches!(&*element.name, "w:p" | "w:tr") {
        return None;
    }
    let text = match &*element.name {
        "w:p" => text_of(element),
        _ => {
            let mut text = String::new();
            element.each(&mut |e| {
                if e.name == "w:t" {
                    text.push_str(&e.own_text());
                }
            });
            text
        }
    };
    let name = text.trim().strip_prefix("{{")?.strip_suffix("}}")?.trim();
    if name.contains("{{") || name.contains("}}") {
        return None;
    }
    // Whole, as it is the name of a heading; it is cut only where it is told to the user.
    let rest = |sign: char| name.strip_prefix(sign).map(|rest| rest.trim().to_string());
    if name == "內文" && element.name == "w:p" {
        return Some(Mark::Body);
    }
    let open = rest('#').map(|name| Mark::Open(name, false));
    let none = || rest('^').map(|name| Mark::Open(name, true));
    open.or_else(none).or_else(|| rest('/').map(Mark::Close))
}

/// The next mark from a place on, with its braces.
fn next_mark(text: &str, from: usize) -> Option<(usize, usize)> {
    let start = from + text.get(from..)?.find("{{")?;
    let end = start + text.get(start..)?.find("}}")? + 2;
    // Of more braces the last two belong to it.
    let start = start + text.get(start..end)?.rfind("{{")?;
    Some((start, end))
}

/// Enough of a name to find it again.
fn short(name: &str) -> String {
    name.chars().take(40).collect()
}

/// The text of a paragraph without that of boxes in it, which have paragraphs of their
/// own.
fn text_of(paragraph: &Element) -> String {
    fn collect(element: &Element, out: &mut String) {
        for child in element.elements().filter(|child| child.name != "w:p") {
            match &*child.name {
                "w:t" => out.push_str(&child.own_text()),
                _ => collect(child, out),
            }
        }
    }
    let mut out = String::new();
    collect(paragraph, &mut out);
    out
}

/// The same pieces, to change them.
fn each_text(element: &mut Element, change: &mut impl FnMut(&mut Element)) {
    for child in &mut element.children {
        match child {
            Node::Element(child) if child.name == "w:t" => change(child),
            Node::Element(child) if child.name != "w:p" => each_text(child, change),
            _ => {}
        }
    }
}
