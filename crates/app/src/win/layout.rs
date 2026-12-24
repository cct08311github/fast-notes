//! One line laid out with DirectWrite, and the way between a point and a position.

use std::ops::Range;

use windows::core::{IUnknown, Interface, Result, BOOL, PCWSTR};
use windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush;
use windows::Win32::Graphics::DirectWrite::*;

use crate::paragraph::{ChipKind, Kind, Paragraph, Sign};

/// Characters only simplified Chinese writes, to pick the glyph shapes of a line.
const SIMPLIFIED: &str = "们这说对为发还过时会个简体车门问见长开关讨论认试结书请";
/// Left and right padding of the page.
pub const MARGIN: f32 = 32.0;
/// Indent of one list level.
const LEVEL: f32 = 24.0;
/// Room between the frame of a chip and its text, and between it and its neighbours.
const INNER: f32 = 3.0;
const OUTER: f32 = 4.0;
/// Room between a quote, code block or table and what is not of its block.
const GAP: f32 = 7.0;
/// Where the baseline is in a row, and how far above it the middle of a character is.
const BASELINE: f32 = 0.76;
const MIDDLE: f32 = 0.36;

/// A rectangle in DIPs from the top left of the line.
#[derive(Clone, Copy, Debug)]
pub struct Area {
    /// Left.
    pub x: f32,
    /// Top.
    pub y: f32,
    /// Width.
    pub w: f32,
    /// Height.
    pub h: f32,
}

/// One DirectWrite layout of the line: the whole text, or one cell of a table.
pub struct Part {
    /// The layout.
    pub layout: IDWriteTextLayout,
    /// Where it is in the line.
    pub x: f32,
    /// Where it is in the line.
    pub y: f32,
    /// Bytes of the paragraph text.
    pub range: Range<usize>,
    /// Chips that start a wrapped row and so have no room outside their frame.
    flush: Vec<usize>,
}

impl Part {
    /// Takes back every colour given with [`Part::set_color`].
    pub fn reset_colors(&self) -> Result<()> {
        let all = DWRITE_TEXT_RANGE {
            startPosition: 0,
            length: u32::MAX,
        };
        // SAFETY: no pointers.
        unsafe { self.layout.SetDrawingEffect(None::<&IUnknown>, all) }
    }

    /// Colours a range of the paragraph text.
    pub fn set_color(
        &self,
        text: &str,
        range: &Range<usize>,
        brush: &ID2D1SolidColorBrush,
    ) -> Result<()> {
        let text = text.get(self.range.clone()).unwrap_or_default();
        let from = range.start.clamp(self.range.start, self.range.end) - self.range.start;
        let to = range.end.clamp(self.range.start, self.range.end) - self.range.start;
        if from >= to {
            return Ok(());
        }
        let start = to_units(text, from);
        let at = DWRITE_TEXT_RANGE {
            startPosition: start,
            length: to_units(text, to) - start,
        };
        // SAFETY: the brush outlives the call, and the layout keeps its own reference.
        unsafe { self.layout.SetDrawingEffect(brush, at) }
    }
}

/// A line ready to draw.
pub struct LineLayout {
    /// What it shows.
    pub paragraph: Paragraph,
    /// Its layouts.
    pub parts: Vec<Part>,
    /// Height of the line, spacing included.
    pub height: f32,
    /// Width of the text column.
    pub width: f32,
    /// Where the text starts.
    pub indent: f32,
    /// Empty room above, between blocks.
    pub gap: f32,
}

/// Size of the text and height of its rows.
pub fn metrics(kind: &Kind) -> (f32, f32) {
    let size = match kind {
        Kind::Heading(1) => fast_look::LARGE + 3.0,
        Kind::Heading(2) => fast_look::LARGE - 1.0,
        Kind::Heading(3) => fast_look::TITLE + 2.0,
        Kind::Heading(4) => fast_look::TITLE,
        Kind::Heading(_) => fast_look::TEXT + 1.0,
        _ => fast_look::TEXT + 1.0,
    };
    (size, (size * 1.6).round())
}

fn units(text: &str) -> u32 {
    text.encode_utf16().count() as u32
}

/// The UTF-16 position of a byte position.
fn to_units(text: &str, at: usize) -> u32 {
    text.get(..at).map_or_else(|| units(text), units)
}

/// The byte position of a UTF-16 position; inside a character means its start.
fn to_bytes(text: &str, at: u32) -> usize {
    let mut seen = 0;
    for (byte, c) in text.char_indices() {
        seen += c.len_utf16() as u32;
        if seen > at {
            return byte;
        }
    }
    text.len()
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// Chinese characters and the punctuation written with them.
fn is_han(c: char) -> bool {
    matches!(c, '\u{3000}'..='\u{30ff}' | '\u{3400}'..='\u{9fff}' | '\u{ff00}'..='\u{ffef}')
        || matches!(c, '\u{f900}'..='\u{faff}' | '\u{20000}'..='\u{3ffff}')
}

/// The first family of a list such as those of `fast-look`.
fn family(list: &str, number: usize) -> Vec<u16> {
    wide(list.split(", ").nth(number).unwrap_or("Segoe UI"))
}

/// Makes layouts.
pub struct Shaper {
    dw: IDWriteFactory,
}

impl Shaper {
    /// Fails only if DirectWrite is not to be had.
    pub fn new() -> Result<Shaper> {
        // SAFETY: a plain COM call.
        let dw = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)? };
        Ok(Shaper { dw })
    }

    /// One layout of a range of the paragraph text.
    fn part(
        &self,
        p: &Paragraph,
        range: Range<usize>,
        width: f32,
    ) -> Result<(IDWriteTextLayout, Vec<usize>)> {
        let text = p.text.get(range.clone()).unwrap_or_default();
        let (size, row) = metrics(&p.kind);
        let code = matches!(p.kind, Kind::Code | Kind::Fence);
        let main = family(fast_look::FONT_MAIN, 0);
        // Consolas is on every Windows; the first code font is not.
        let mono = family(fast_look::FONT_CODE, 1);
        let simplified = text.chars().any(|c| SIMPLIFIED.contains(c));
        let locale = wide(if simplified { "zh-CN" } else { "zh-TW" });
        let base = if code { &mono } else { &main };
        let weight = match p.kind {
            Kind::Heading(_) => DWRITE_FONT_WEIGHT_BOLD,
            _ => DWRITE_FONT_WEIGHT_NORMAL,
        };
        let utf16: Vec<u16> = text.encode_utf16().collect();
        // SAFETY: the names are null-terminated and outlive the calls; the ranges
        // are only numbers.
        unsafe {
            let format = self.dw.CreateTextFormat(
                PCWSTR(base.as_ptr()),
                None,
                weight,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size,
                PCWSTR(locale.as_ptr()),
            )?;
            // One row height, so that rows with and without Chinese or emoji agree.
            format.SetLineSpacing(DWRITE_LINE_SPACING_METHOD_UNIFORM, row, row * BASELINE)?;
            let layout = self
                .dw
                .CreateTextLayout(&utf16, &format, width.max(1.0), 1.0e6)?;
            layout.SetWordWrapping(DWRITE_WORD_WRAPPING_EMERGENCY_BREAK)?;
            if matches!(p.kind, Kind::Heading(_)) {
                // The base weight alone did not reach the fallback font of
                // Traditional Chinese; a weight set on the text does, as for bold.
                let all = DWRITE_TEXT_RANGE {
                    startPosition: 0,
                    length: utf16.len() as u32,
                };
                layout.SetFontWeight(DWRITE_FONT_WEIGHT_BOLD, all)?;
                let han = family(fast_look::FONT_MAIN, 1);
                let han = if simplified {
                    wide("Microsoft YaHei UI")
                } else {
                    han
                };
                for (at, c) in text.char_indices().filter(|&(_, c)| is_han(c)) {
                    let one = DWRITE_TEXT_RANGE {
                        startPosition: to_units(text, at),
                        length: c.len_utf16() as u32,
                    };
                    layout.SetFontFamilyName(PCWSTR(han.as_ptr()), one)?;
                }
            }
            for run in &p.runs {
                let from = run.range.start.clamp(range.start, range.end) - range.start;
                let to = run.range.end.clamp(range.start, range.end) - range.start;
                if from >= to {
                    continue;
                }
                let start = to_units(text, from);
                let at = DWRITE_TEXT_RANGE {
                    startPosition: start,
                    length: to_units(text, to) - start,
                };
                if run.style.bold {
                    layout.SetFontWeight(DWRITE_FONT_WEIGHT_BOLD, at)?;
                }
                if run.style.italic {
                    layout.SetFontStyle(DWRITE_FONT_STYLE_ITALIC, at)?;
                }
                if run.code {
                    layout.SetFontFamilyName(PCWSTR(mono.as_ptr()), at)?;
                }
            }
            // Room for the frames of the chips; it belongs to the characters at
            // their ends, so that positions and points still agree.
            let spaced: IDWriteTextLayout1 = layout.cast()?;
            for chip in &p.chips {
                let from = chip.range.start.clamp(range.start, range.end) - range.start;
                let to = chip.range.end.clamp(range.start, range.end) - range.start;
                let inside = text.get(from..to).unwrap_or_default();
                let (Some(first), Some(last)) = (inside.chars().next(), inside.chars().last())
                else {
                    continue;
                };
                let before = INNER + if from == 0 { 0.0 } else { OUTER };
                let after = INNER + OUTER;
                let head = DWRITE_TEXT_RANGE {
                    startPosition: to_units(text, from),
                    length: first.len_utf16() as u32,
                };
                let tail = DWRITE_TEXT_RANGE {
                    startPosition: to_units(text, to) - last.len_utf16() as u32,
                    length: last.len_utf16() as u32,
                };
                if head.startPosition == tail.startPosition {
                    spaced.SetCharacterSpacing(before, after, 0.0, head)?;
                } else {
                    spaced.SetCharacterSpacing(before, 0.0, 0.0, head)?;
                    spaced.SetCharacterSpacing(0.0, after, 0.0, tail)?;
                }
            }
            let mut flush = Vec::new();
            for chip in &p.chips {
                if chip.range.start <= range.start || chip.range.end > range.end {
                    continue;
                }
                let inside = text.get(chip.range.start - range.start..chip.range.end - range.start);
                let Some(first) = inside.and_then(|t| t.chars().next()) else {
                    continue;
                };
                let start = to_units(text, chip.range.start - range.start);
                let head = DWRITE_TEXT_RANGE {
                    startPosition: start,
                    length: first.len_utf16() as u32,
                };
                let place = || -> Result<(f32, f32)> {
                    let (mut x, mut y) = (0.0, 0.0);
                    let mut m = DWRITE_HIT_TEST_METRICS::default();
                    layout.HitTestTextPosition(start, false, &mut x, &mut y, &mut m)?;
                    Ok((x, y))
                };
                let (x, y) = place()?;
                if x > 0.5 || y <= 0.0 {
                    continue;
                }
                let (mut before, mut after, mut min) = (0.0, 0.0, 0.0);
                spaced.GetCharacterSpacing(start, &mut before, &mut after, &mut min, None)?;
                spaced.SetCharacterSpacing(INNER, after, min, head)?;
                // Without the room it may fit in the row above, where it needs it.
                if place()?.1 < y {
                    spaced.SetCharacterSpacing(before, after, min, head)?;
                } else {
                    flush.push(chip.range.start);
                }
            }
            Ok((layout, flush))
        }
    }

    /// Lays out a paragraph for a page `page` DIPs wide.
    /// `apart` says that the line above is of another block.
    pub fn line(&self, paragraph: Paragraph, page: f32, apart: bool) -> Result<LineLayout> {
        let (_, row) = metrics(&paragraph.kind);
        let indent = match &paragraph.kind {
            Kind::Item { depth, sign } => {
                let extra = if matches!(sign, Sign::Word(_)) {
                    52.0
                } else {
                    24.0
                };
                LEVEL * f32::from(depth.saturating_sub(1)) + extra
            }
            Kind::Quote | Kind::Code | Kind::Fence => 16.0,
            _ => 0.0,
        };
        let width = (page - 2.0 * MARGIN).max(120.0);
        let gap = if apart { GAP } else { 0.0 };
        let (above, below) = match paragraph.kind {
            Kind::Heading(1 | 2) => (16.0, 4.0),
            Kind::Heading(_) => (10.0, 2.0),
            Kind::Code | Kind::Fence | Kind::Table => (0.0, 0.0),
            // A list stays compact; paragraphs stand apart.
            Kind::Item { .. } | Kind::Quote => (2.0, 0.0),
            Kind::Text | Kind::Rule => (6.0, 0.0),
        };
        let top = gap + above;
        let pad = if paragraph.kind == Kind::Table {
            6.0
        } else {
            0.0
        };
        let columns = paragraph.cells.len();
        let ranges = match columns {
            0 => vec![(0..paragraph.text.len(), indent, width - indent)],
            _ => {
                let each = width / columns as f32;
                let cell = |(i, r): (usize, &Range<usize>)| {
                    (r.clone(), each * i as f32 + 6.0, each - 12.0)
                };
                paragraph.cells.iter().enumerate().map(cell).collect()
            }
        };
        let mut parts = Vec::with_capacity(ranges.len());
        let mut tallest = row;
        for (range, x, w) in ranges {
            let (layout, flush) = self.part(&paragraph, range.clone(), w)?;
            let mut m = DWRITE_TEXT_METRICS::default();
            // SAFETY: `m` outlives the call.
            unsafe { layout.GetMetrics(&mut m)? };
            tallest = tallest.max(m.height);
            parts.push(Part {
                layout,
                x,
                y: top + pad / 2.0,
                range,
                flush,
            });
        }
        let height = match paragraph.kind {
            Kind::Fence if paragraph.text.is_empty() => gap + 10.0,
            _ => top + pad + tallest + below,
        };
        Ok(LineLayout {
            paragraph,
            parts,
            height,
            width,
            indent,
            gap,
        })
    }
}

impl LineLayout {
    /// The parts of the text a chip or run covers, one for each row.
    pub fn areas(&self, range: Range<usize>) -> Vec<Area> {
        let mut areas = Vec::new();
        for part in &self.parts {
            let text = self
                .paragraph
                .text
                .get(part.range.clone())
                .unwrap_or_default();
            let from = range.start.clamp(part.range.start, part.range.end) - part.range.start;
            let to = range.end.clamp(part.range.start, part.range.end) - part.range.start;
            if from >= to {
                continue;
            }
            let start = to_units(text, from);
            let length = to_units(text, to) - start;
            let mut found = vec![DWRITE_HIT_TEST_METRICS::default(); 32];
            // A long selection has more rows than the first buffer: ask again.
            for _ in 0..2 {
                let mut count = 0;
                // SAFETY: the buffer and the count outlive the call.
                let done = unsafe {
                    part.layout.HitTestTextRange(
                        start,
                        length,
                        part.x,
                        part.y,
                        Some(&mut found),
                        &mut count,
                    )
                };
                if done.is_ok() {
                    areas.extend(found.iter().take(count as usize).map(|m| Area {
                        x: m.left,
                        y: m.top,
                        w: m.width,
                        h: m.height,
                    }));
                    break;
                }
                found.resize(count as usize, DWRITE_HIT_TEST_METRICS::default());
            }
        }
        areas
    }

    /// The frames of a chip, one for each row, without the room around it.
    pub fn frames(&self, range: Range<usize>) -> Vec<Area> {
        let leading = self
            .parts
            .iter()
            .any(|p| p.range.start == range.start || p.flush.contains(&range.start));
        let mut areas = self.areas(range);
        if let Some(first) = areas.first_mut().filter(|_| !leading) {
            first.x += OUTER;
            first.w -= OUTER;
        }
        if let Some(last) = areas.last_mut() {
            last.w -= OUTER;
        }
        areas
    }

    /// The height of the middle of the characters in a row whose top is `top`.
    pub fn middle(&self, top: f32) -> f32 {
        let (size, row) = metrics(&self.paragraph.kind);
        top + row * BASELINE - size * MIDDLE
    }

    /// The positions a caret can stand at: the bounds of DirectWrite's clusters.
    pub fn stops(&self) -> Vec<usize> {
        let mut stops = Vec::new();
        for part in &self.parts {
            let text = self
                .paragraph
                .text
                .get(part.range.clone())
                .unwrap_or_default();
            let mut clusters = vec![DWRITE_CLUSTER_METRICS::default(); units(text) as usize + 1];
            let mut count = 0;
            // SAFETY: there are no more clusters than UTF-16 units.
            let done = unsafe {
                part.layout
                    .GetClusterMetrics(Some(&mut clusters), &mut count)
            };
            if done.is_err() {
                continue;
            }
            let mut at = 0;
            stops.push(part.range.start);
            for cluster in clusters.iter().take(count as usize) {
                at += u32::from(cluster.length);
                stops.push(part.range.start + to_bytes(text, at));
            }
        }
        stops.dedup();
        stops
    }

    /// A point inside the leading half of the character at a shown position.
    pub fn point_of(&self, at: usize) -> Option<(f32, f32)> {
        let part = self
            .parts
            .iter()
            .find(|p| at >= p.range.start && at <= p.range.end)?;
        let text = self.paragraph.text.get(part.range.clone())?;
        let (mut x, mut y) = (0.0, 0.0);
        let mut m = DWRITE_HIT_TEST_METRICS::default();
        // SAFETY: the results are written to locals.
        unsafe {
            part.layout
                .HitTestTextPosition(
                    to_units(text, at - part.range.start),
                    false,
                    &mut x,
                    &mut y,
                    &mut m,
                )
                .ok()?;
        }
        // Right to left text has its leading edge on the right.
        let inward = (m.width * 0.25).min(1.0);
        let x = if m.bidiLevel % 2 == 0 {
            x + inward
        } else {
            x - inward
        };
        Some((part.x + x, part.y + m.top + m.height / 2.0))
    }

    /// Where a caret at a shown position is: its left, top and height. At a
    /// wrap, `upstream` says that it is at the end of the upper row.
    pub fn caret(&self, at: usize, upstream: bool) -> Area {
        let holds = |p: &&Part| {
            let after = if upstream {
                at > p.range.start
            } else {
                at >= p.range.start
            };
            after && at <= p.range.end
        };
        let part = self
            .parts
            .iter()
            .find(holds)
            .or_else(|| self.parts.iter().find(|p| at <= p.range.end))
            .or_else(|| self.parts.last());
        let mut area = Area {
            x: self.indent,
            y: 0.0,
            w: 0.0,
            h: metrics(&self.paragraph.kind).1,
        };
        let Some(part) = part else { return area };
        let text = self
            .paragraph
            .text
            .get(part.range.clone())
            .unwrap_or_default();
        let inside = at.clamp(part.range.start, part.range.end) - part.range.start;
        let unit = to_units(text, inside);
        let trailing = upstream && unit > 0;
        let (mut x, mut y) = (0.0, 0.0);
        let mut m = DWRITE_HIT_TEST_METRICS::default();
        // SAFETY: the results are written to locals.
        let done = unsafe {
            part.layout.HitTestTextPosition(
                unit - u32::from(trailing),
                trailing,
                &mut x,
                &mut y,
                &mut m,
            )
        };
        if done.is_ok() {
            area = Area {
                x: (part.x + x).min(self.width),
                y: part.y + m.top,
                w: 0.0,
                h: m.height,
            };
        }
        area
    }

    /// The shown position nearest to a point of the line.
    pub fn position_at(&self, x: f32, y: f32) -> usize {
        self.hit(x, y).0
    }

    /// The same, and whether the point is behind the character before it, which
    /// at a wrap means the upper row.
    pub fn hit(&self, x: f32, y: f32) -> (usize, bool) {
        let part = self
            .parts
            .iter()
            .rev()
            .find(|p| x >= p.x - 6.0)
            .or_else(|| self.parts.first());
        let Some(part) = part else {
            return (0, false);
        };
        let text = self
            .paragraph
            .text
            .get(part.range.clone())
            .unwrap_or_default();
        let (mut trailing, mut inside) = (BOOL::default(), BOOL::default());
        let mut m = DWRITE_HIT_TEST_METRICS::default();
        // SAFETY: the results are written to locals.
        let done = unsafe {
            part.layout
                .HitTestPoint(x - part.x, y - part.y, &mut trailing, &mut inside, &mut m)
        };
        if done.is_err() {
            return (part.range.start, false);
        }
        let after = if trailing.as_bool() { m.length } else { 0 };
        let at = part.range.start + to_bytes(text, m.textPosition + after);
        (at, after > 0)
    }

    /// Where the chip at a point is, if there is one.
    pub fn chip_at(&self, x: f32, y: f32) -> Option<(ChipKind, Range<usize>)> {
        let chip = self.paragraph.chips.iter().find(|chip| {
            let hit = |a: &Area| x >= a.x && x < a.x + a.w && y >= a.y && y < a.y + a.h;
            self.frames(chip.range.clone()).iter().any(hit)
        })?;
        Some((chip.kind, chip.range.clone()))
    }
}
