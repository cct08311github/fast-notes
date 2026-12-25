//! A Word file of the user with marks such as `{{標題}}` in it, which a note is filled
//! into (`docs/exports.md` §3). Only what is known to hold words and pictures is let
//! through: no macros, no embedded objects, nothing that is fetched from elsewhere.

use std::collections::HashMap;

use super::xml::{self, local, Element, Node};
use super::{word, zip, Manner, Page};
use crate::paragraph::{Kind, Sign};

/// Largest template.
pub const LARGEST: usize = 32 << 20;
/// Elements and texts in all its parts.
const PARTS: usize = 1_000_000;
/// Elements that filling in may make.
const MANY: usize = 2_000_000;
/// Bytes of words that may be filled in.
const TEXT: usize = 64 << 20;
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
/// Fields that only show something of the file itself.
const FIELDS: [&str; 16] = [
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
    "HYPERLINK",
    "DATE",
    "TIME",
    "SAVEDATE",
    "PRINTDATE",
];

/// Why a template cannot be used.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TemplateError {
    /// It is not a whole Word file, or too large.
    Unreadable,
    /// It holds something that a page of words does not need.
    Refused,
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
            "範本含有巨集、內嵌物件或外部連結，不能使用。請移除後另存成 .docx".into()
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
    let mut trees = checked(parts)?;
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
        lists: lists(page, data),
        body,
        manner,
        marks: 0,
        made: 0,
        bytes: 0,
    };
    for (_, part) in &mut trees {
        if let Part::Tree(root) = part {
            let words = ["document", "hdr", "ftr", "footnotes", "endnotes"];
            if words.contains(&local(&root.name)) {
                let children = std::mem::take(&mut root.children);
                root.children = filling.nodes(children, None)?;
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
fn checked(parts: Vec<(String, Vec<u8>)>) -> Result<Vec<(String, Part)>, TemplateError> {
    let mut trees = Vec::new();
    let mut main = false;
    let mut left = PARTS;
    for (name, content) in parts {
        if name.ends_with('/') || name.starts_with("docProps/") || name == "word/people.xml" {
            continue;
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
            relations(&mut root)?;
        } else if name.eq_ignore_ascii_case("[Content_Types].xml") {
            main = types(&mut root)?;
        } else {
            harmless(&mut root)?;
        }
        trees.push((name, Part::Tree(root)));
    }
    let has = |wanted: &str| trees.iter().any(|(name, _)| name == wanted);
    match main && has("word/document.xml") && has("_rels/.rels") {
        true => Ok(trees),
        false => Err(TemplateError::Unreadable),
    }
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

/// Leaves out what tells who made it, and refuses what is not in the file itself.
fn relations(root: &mut Element) -> Result<(), TemplateError> {
    let keys = ["Id", "Type", "Target", "TargetMode"];
    plain(root, "Relationships", &["Relationship"], &keys)?;
    let mut refused = false;
    root.children.retain(|node| {
        let Node::Element(relation) = node else {
            return false;
        };
        let kind = relation.attribute("Type").unwrap_or_default();
        let kind = kind.rsplit('/').next().unwrap_or_default();
        if DROPPED.contains(&kind) {
            return false;
        }
        let target = relation.attribute("Target").unwrap_or_default();
        let target = target.to_lowercase();
        let outside = match relation.attribute("TargetMode") {
            None | Some("Internal") => target.contains(':') || target.starts_with("//"),
            Some(_) => {
                let safe = ["https://", "http://", "mailto:"];
                kind != "hyperlink" || !safe.iter().any(|start| target.starts_with(start))
            }
        };
        refused |= outside || target.contains('\\') || !RELATIONS.contains(&kind);
        true
    });
    match refused {
        true => Err(TemplateError::Refused),
        false => Ok(()),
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
        let part = kind.attribute("PartName").unwrap_or_default();
        let end = end(kind.attribute("Extension").unwrap_or(part));
        let named = kind.attribute("ContentType").unwrap_or_default();
        let named = named.to_lowercase();
        let odd = ["macro", "vba", "oleobject", "activex"];
        refused |= odd.iter().any(|word| named.contains(word));
        // Pictures and fonts are not looked into, so Word must not read them as more.
        let picture = named.starts_with("image/") && !named.contains("xml");
        let font = end == "odttf" && named.ends_with(".obfuscatedfont");
        let known = ENDS.contains(&&*end);
        refused |= known && end != "xml" && end != "rels" && !picture && !font;
        main |=
            part == "/word/document.xml" && named.ends_with("wordprocessingml.document.main+xml");
        known && !part.starts_with("/docProps/") && part != "/word/people.xml"
    });
    match refused {
        true => Err(TemplateError::Refused),
        false => Ok(main),
    }
}

/// Follows the fields through the elements in the order of the text. Of each open one
/// there is what it says, unless its result is being shown. False if one of them, or
/// an element, could do something.
fn quiet(element: &Element, fields: &mut Vec<Option<String>>) -> bool {
    let name = local(&element.name);
    let fine = element.attributes.iter().all(|(key, value)| match &**key {
        "xmlns:w" => WORDS.contains(&&**value),
        // Pictures by address, as old Word files have them.
        key if matches!(local(key), "src" | "href" | "althref") => {
            !value.contains([':', '\\']) && !value.starts_with("//")
        }
        _ => true,
    });
    if !fine || REFUSED.contains(&name) {
        return false;
    }
    let field = matches!(name, "fldSimple" | "fldChar" | "instrText" | "delInstrText");
    if field && !element.name.starts_with("w:") {
        return false;
    }
    match &*element.name {
        "w:fldSimple" if !allowed(element.attribute("w:instr").unwrap_or_default()) => {
            return false;
        }
        "w:fldChar" => match element.attribute("w:fldCharType") {
            Some("begin") => {
                // What a field says must not be put together by another one.
                if let Some(Some(said)) = fields.last() {
                    if !allowed(said) || !said.ends_with([' ', '"']) {
                        return false;
                    }
                }
                fields.push(Some(String::new()));
            }
            Some("separate") => {
                let said = fields.last_mut().and_then(Option::take);
                if !said.is_some_and(|said| allowed(&said)) {
                    return false;
                }
            }
            Some("end") => match fields.pop() {
                Some(said) if said.as_deref().is_none_or(allowed) => {}
                _ => return false,
            },
            _ => return false,
        },
        "w:instrText" => match fields.last_mut() {
            Some(Some(said)) => said.push_str(&own_text(element)),
            _ if own_text(element).trim().is_empty() => {}
            _ => return false,
        },
        "w:delInstrText" => return false,
        // Text where a field says what it does could be read as part of that.
        "w:t" if matches!(fields.last(), Some(Some(_))) && !own_text(element).trim().is_empty() => {
            return false;
        }
        _ => {}
    }
    // Word may leave out what is in these, so a field must not be partly in one.
    let apart = !element.name.starts_with("w:")
        || matches!(
            &*element.name,
            "w:del" | "w:ins" | "w:moveFrom" | "w:moveTo"
        );
    let mut own = Vec::new();
    let inside = if apart { &mut own } else { fields };
    element.elements().all(|child| quiet(child, inside)) && own.is_empty()
}

/// Refuses elements and fields that do something, and takes out who wrote it.
fn harmless(root: &mut Element) -> Result<(), TemplateError> {
    let mut fields = Vec::new();
    if !quiet(root, &mut fields) || !fields.is_empty() {
        return Err(TemplateError::Refused);
    }
    root.each_mut(&mut |element| {
        element.children.retain(
            |node| !matches!(node, Node::Element(e) if local(&e.name) == "attachedTemplate"),
        );
        for (key, value) in &mut element.attributes {
            if matches!(local(key), "author" | "initials") {
                value.clear();
            }
        }
    });
    Ok(())
}

fn allowed(field: &str) -> bool {
    let word = field.split_whitespace().next().unwrap_or_default();
    // Links lead where those of relations may, not to files of other computers.
    let away = field.contains("\\\\") || field.to_ascii_lowercase().contains("file:");
    FIELDS.contains(&&*word.to_ascii_uppercase()) && !away
}

fn own_text(element: &Element) -> String {
    let texts = element.children.iter().filter_map(|node| match node {
        Node::Text(text) => Some(&**text),
        Node::Element(_) => None,
    });
    texts.collect()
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
    lists: HashMap<String, Vec<Item>>,
    /// The note as paragraphs.
    body: Element,
    manner: Manner<'a>,
    /// How many marks were filled in.
    marks: usize,
    made: usize,
    bytes: usize,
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
                Some(Mark::Close(name)) => return Err(TemplateError::Unpaired(name)),
                Some(Mark::Body) => {
                    self.make(self.body.size())?;
                    out.extend(self.body.children.iter().cloned());
                }
                Some(Mark::Open(name, empty)) => {
                    if item.is_some() {
                        return Err(TemplateError::Nested(name));
                    }
                    let mut block = Vec::new();
                    loop {
                        let next = nodes.next();
                        let next = next.ok_or_else(|| TemplateError::Unpaired(name.clone()))?;
                        if let Node::Element(e) = &next {
                            match mark(e) {
                                Some(Mark::Close(close)) if close == name => break,
                                Some(Mark::Open(inner, _)) => {
                                    return Err(TemplateError::Nested(inner));
                                }
                                _ => {}
                            }
                        }
                        block.push(next);
                    }
                    self.marks += 1;
                    let items = self.lists.get(&name).cloned().unwrap_or_default();
                    if empty {
                        if items.is_empty() {
                            out.extend(self.nodes(block, None)?);
                        }
                        continue;
                    }
                    let block = Element {
                        children: block,
                        ..Element::default()
                    };
                    let size = block.size();
                    for item in &items {
                        self.make(size)?;
                        let mut copy = block.clone();
                        // Each paragraph has a number of its own.
                        copy.each_mut(&mut |element| {
                            let keep = |key: &str| !matches!(local(key), "paraId" | "textId");
                            element.attributes.retain(|(key, _)| keep(key));
                        });
                        out.extend(self.nodes(copy.children, Some(item))?);
                    }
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
            let old = own_text(text);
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
    let name = |node: &Node| match node {
        Node::Element(element) => element.name.clone(),
        Node::Text(_) => String::new(),
    };
    match &*element.name {
        "w:tbl" => element.children.iter().any(|node| name(node) == "w:tr"),
        "w:tc" | "w:hdr" | "w:ftr" | "w:txbxContent" => {
            if element.children.last().map(name).as_deref() != Some("w:p") {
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

fn mark(element: &Element) -> Option<Mark> {
    if !matches!(&*element.name, "w:p" | "w:tr") {
        return None;
    }
    let text = match &*element.name {
        "w:p" => text_of(element),
        _ => {
            let mut text = String::new();
            element.each(&mut |e| {
                if e.name == "w:t" {
                    text.push_str(&own_text(e));
                }
            });
            text
        }
    };
    let name = text.trim().strip_prefix("{{")?.strip_suffix("}}")?.trim();
    if name.contains("{{") || name.contains("}}") {
        return None;
    }
    let rest = |sign: char| name.strip_prefix(sign).map(|rest| short(rest.trim()));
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
                "w:t" => out.push_str(&own_text(child)),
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
