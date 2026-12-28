//! The note on the screen: which lines are seen, their layouts, scrolling and drawing.

use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use fast_ui::d2d::Renderer;
use fast_ui::paint::{Painter, Rect};
use fast_ui::theme::{Theme, DARK, LIGHT};
use fast_ui::widgets::{Axis, Scrollbar};
use fastnotes_core::id::Id;
use fastnotes_core::syntax::{Inline, InlineKind, Line, LineKind, SyntaxError};
use fastnotes_edit::{Change, Editor};
use windows::core::Result;
use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D_RECT_F};
use windows::Win32::Graphics::Direct2D::*;
use windows_numerics::Vector2;

use super::layout::{metrics, LineLayout, Shaper, MARGIN};
use super::says::Says;
use super::times;
use crate::flow::{estimate, Flow};
use crate::paragraph::{paragraph, ChipKind, Kind, Names, Sign};
use crate::text::moved;

mod compose;
mod edit;
pub use edit::Held;

/// Whether a chip is a field of a task, drawn more quietly than the text.
fn quiet(kind: ChipKind) -> bool {
    matches!(kind, ChipKind::Assignee | ChipKind::Due | ChipKind::Field)
}

/// Space above the first line and below the last.
const PAD: f32 = 16.0;
/// Most lines kept laid out.
const CACHE: usize = 512;
/// Most cells of a row that are laid out side by side; a row with more is shown as written.
const CELLS: usize = 32;

fn color(c: u32) -> D2D1_COLOR_F {
    let part = |shift: u32| ((c >> shift) & 0xff) as f32 / 255.0;
    D2D1_COLOR_F {
        r: part(16),
        g: part(8),
        b: part(0),
        a: 1.0,
    }
}

fn rect(x: f32, y: f32, w: f32, h: f32) -> D2D_RECT_F {
    D2D_RECT_F {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    }
}

/// Which block a line is of; lines of no block are all alike.
fn block(kind: Option<LineKind>) -> u8 {
    match kind {
        Some(LineKind::Code | LineKind::Fence) => 1,
        Some(LineKind::Quote) => 2,
        Some(LineKind::TableRow) => 3,
        _ => 0,
    }
}

/// A note and how it is looked at. Positions are DIPs.
pub struct View {
    /// The only owner of the text, caret, selection and undo.
    pub editor: Editor,
    names: Names,
    shaper: Shaper,
    /// Draws the widgets.
    pub renderer: Renderer,
    /// Colours.
    pub theme: Theme,
    flow: Flow,
    /// Lines by number; dropped when the width or the caret line changes.
    cache: HashMap<usize, Rc<LineLayout>>,
    size: (f32, f32),
    /// The line with the caret, whose marks are shown.
    marks: Option<usize>,
    /// The caret is at the end of the upper row of a wrap.
    upstream: bool,
    /// The editor has a composition, which may still be empty.
    composing: bool,
    /// The x that up and down keep.
    wanted: Option<f32>,
    /// A drag in progress: where the pointer last was.
    drag: Option<(f32, f32)>,
    /// When and where the last double click was, for the third click.
    double: Option<(Instant, f32, f32)>,
    /// Whether the window has the caret to show.
    pub focused: bool,
    /// The phase of the blinking.
    pub lit: bool,
    /// Width of the caret.
    pub caret_width: f32,
    /// The scrollbar; its offset is the scroll position.
    pub bar: Scrollbar,
    /// Messages.
    pub(crate) toast: Says,
    /// Grows with every change of the text, composed text included.
    pub version: u64,
    /// The text can be read and copied but not changed.
    pub locked: bool,
    /// Whether links to notes and files lead somewhere, and the one that was clicked.
    pub links: bool,
    /// See `links`; taken by whoever opens it.
    pub asked: Option<Id>,
}

impl View {
    /// A view of a text; give it a size with [`View::resize`].
    pub fn new(text: String, names: Names, theme: Theme) -> std::result::Result<View, String> {
        let editor = Editor::new(text).map_err(|e: SyntaxError| e.to_string())?;
        Ok(View {
            editor,
            names,
            shaper: Shaper::new().map_err(|e| e.to_string())?,
            renderer: Renderer::new().map_err(|e| e.to_string())?,
            theme,
            flow: Flow::default(),
            cache: HashMap::new(),
            size: (0.0, 0.0),
            marks: None,
            upstream: false,
            composing: false,
            wanted: None,
            drag: None,
            double: None,
            focused: true,
            lit: true,
            caret_width: 1.0,
            bar: Scrollbar::new(Axis::Vertical),
            toast: Says::default(),
            version: 0,
            locked: false,
            links: false,
            asked: None,
        })
    }

    /// Shows another text from its start, with nothing to undo.
    pub fn replace(&mut self, text: String, names: Names) -> std::result::Result<(), SyntaxError> {
        self.editor = Editor::new(text)?;
        self.names = names;
        self.cache.clear();
        self.flow = Flow::default();
        self.marks = None;
        (self.upstream, self.composing) = (false, false);
        (self.wanted, self.drag, self.double, self.asked) = (None, None, None, None);
        self.toast.hide();
        self.bar.scroll_to(0.0);
        let (width, height) = self.size;
        self.resize(width, height);
        Ok(())
    }

    /// New names for the same text.
    pub fn rename(&mut self, names: Names) {
        self.names = names;
        self.cache.clear();
    }

    /// Width and height in DIPs.
    pub fn size(&self) -> (f32, f32) {
        self.size
    }

    /// Number of lines.
    pub fn lines(&self) -> usize {
        self.editor.document().lines().len()
    }

    /// Height of the whole page as far as it is known.
    pub fn content(&self) -> f32 {
        self.flow.total() as f32 + 2.0 * PAD
    }

    /// A new size of the view. A new width guesses all heights again and keeps
    /// the line at the top where it is.
    pub fn resize(&mut self, width: f32, height: f32) {
        let again = width != self.size.0 || self.flow.len() != self.lines();
        self.size = (width, height);
        self.bar.rect = Rect::new(width - Scrollbar::WIDTH, 0.0, Scrollbar::WIDTH, height);
        if again {
            let anchor = self.flow.anchor(self.bar.offset());
            let lines = self.editor.document().lines();
            self.flow = Flow::new(lines.iter().map(|line| self.guess(line)).collect());
            self.cache.clear();
            self.range(self.flow.scroll_of(anchor));
        } else {
            self.range(self.bar.offset());
        }
        self.place_toast();
    }

    fn place_toast(&mut self) {
        let all = Rect::new(0.0, 0.0, self.size.0, self.size.1);
        self.toast.place(all, all, &self.renderer);
    }

    /// Takes the times the system wants messages to stay.
    pub fn set_stay(&mut self, plain: Duration, with_action: Duration) {
        self.toast.set_stay(plain, with_action);
    }

    /// The height of a line before it is laid out.
    fn guess(&self, line: &Line) -> f32 {
        let text = self.editor.text();
        let source = text.get(line.range()).unwrap_or_default();
        let (size, row) = metrics(&Kind::Text);
        estimate(source, size, row, self.size.0 - 2.0 * MARGIN) + 6.0
    }

    /// Follows a change of the editor: only the changed lines are laid out again,
    /// and the line at the top stays where it is.
    fn changed(&mut self, change: Change) {
        if change.removed == 0 && change.added == 0 {
            return;
        }
        self.version += 1;
        let mut anchor = self.flow.anchor(self.bar.offset());
        let new = self.editor.document().lines();
        let heights = new
            .get(change.first..change.first + change.added)
            .unwrap_or_default();
        let heights = heights.iter().map(|line| self.guess(line)).collect();
        let span = times::Span::new(times::INDEX);
        self.flow.splice(change.first, change.removed, heights);
        drop(span);
        self.cache = std::mem::take(&mut self.cache)
            .into_iter()
            .filter_map(|(number, line)| Some((moved(number, change)?, line)))
            .collect();
        // The room above the next line depends on the block of the one before.
        self.cache.remove(&(change.first + change.added));
        self.marks = self.marks.and_then(|line| moved(line, change));
        anchor.line = moved(anchor.line, change).unwrap_or_else(|| {
            let last = change.first + change.added.saturating_sub(1);
            anchor.line.min(last)
        });
        self.measure(anchor.line);
        self.range(self.flow.scroll_of(anchor));
    }

    /// Lays out a line to learn its height.
    fn measure(&mut self, number: usize) {
        if let Ok(line) = self.line(number) {
            self.flow.set(number, line.height);
        }
    }

    fn range(&mut self, offset: f64) {
        self.bar
            .set_range(f64::from(self.content()), f64::from(self.size.1));
        self.bar.scroll_to(offset);
    }

    /// The layout of a line, made if need be.
    pub fn line(&mut self, number: usize) -> Result<Rc<LineLayout>> {
        if let Some(line) = self.cache.get(&number) {
            return Ok(line.clone());
        }
        let line = Rc::new(self.shape(number, self.marks == Some(number))?);
        if self.cache.len() >= CACHE {
            self.cache.clear();
        }
        self.cache.insert(number, line.clone());
        Ok(line)
    }

    /// A layout of a line as it is now, with or without its marks.
    pub fn shape(&self, number: usize, marks: bool) -> Result<LineLayout> {
        let _span = times::Span::new(times::LAYOUT);
        let document = self.editor.document();
        let bars = document.lines().get(number).map_or(0, |line| {
            let bar = |i: &&Inline| i.kind == InlineKind::CellSeparator;
            line.inlines.iter().filter(bar).count()
        });
        // As in the line with the caret, which is never shown as a table.
        let marks = marks || bars > CELLS + 1;
        let mut shown = paragraph(document, number, marks, &self.names);
        self.add_composed(number, &mut shown);
        let kind = |n: usize| document.lines().get(n).map(|line| line.kind);
        let apart = number > 0 && block(kind(number - 1)) != block(kind(number));
        self.shaper.line(shown, self.size.0, apart)
    }

    /// The lines in view with their tops, from the top of the view. Laying them
    /// out corrects their heights and keeps what is at the top in place.
    pub fn visible(&mut self) -> Result<Vec<(usize, f32, Rc<LineLayout>)>> {
        let anchor = self.flow.anchor(self.bar.offset());
        // The room above the first line shows the end of what is before the line at the
        // top, which therefore has to be measured too.
        let mut number = anchor.line;
        let mut above = anchor.into;
        while number > 0 && above < f64::from(PAD) {
            number -= 1;
            let line = self.line(number)?;
            self.flow.set(number, line.height);
            above += f64::from(line.height);
        }
        let mut number = anchor.line;
        let mut y = -anchor.into;
        while number < self.lines() && y < f64::from(self.size.1) {
            let line = self.line(number)?;
            self.flow.set(number, line.height);
            y += f64::from(line.height);
            number += 1;
        }
        self.range(self.flow.scroll_of(anchor));
        let offset = self.bar.offset();
        let mut number = self.flow.line_at(offset - f64::from(PAD));
        let mut y = (self.flow.top(number) - offset) as f32 + PAD;
        let mut seen = Vec::new();
        while number < self.lines() && y < self.size.1 {
            let line = self.line(number)?;
            self.flow.set(number, line.height);
            seen.push((number, y, line.clone()));
            y += line.height;
            number += 1;
        }
        Ok(seen)
    }

    /// Scrolls by a distance, towards the end if positive.
    pub fn scroll_by(&mut self, distance: f32) {
        self.bar.scroll_to(self.bar.offset() + f64::from(distance));
    }

    /// Draws the view. `scale` is the pixels in a DIP of the target.
    pub fn draw(&mut self, target: &ID2D1RenderTarget, scale: f32) -> Result<()> {
        let seen = self.visible()?;
        let theme = self.theme;
        // SAFETY: the target and brushes are valid COM objects; every reference
        // outlives its call.
        unsafe {
            // The page takes the bright surface; what is set off on it the window's colour.
            target.Clear(Some(&color(theme.surface)));
            let brush = |c: u32| target.CreateSolidColorBrush(&color(c), None);
            let ink = brush(theme.text)?;
            let dim = brush(theme.text_dim)?;
            let link = brush(theme.accent)?;
            let ground = brush(theme.bg)?;
            let edge = brush(theme.border)?;
            let faint = brush(theme.line)?;
            let chosen = brush(theme.selected)?;
            let chosen_ink = brush(theme.on_selected)?;
            // Only high contrast asks for its own text colour on a selection.
            let recolor = theme != LIGHT && theme != DARK;
            for (number, top, line) in seen {
                let p = &line.paragraph;
                let (_, row) = metrics(&p.kind);
                let left = MARGIN;
                let fill = |x: f32, y: f32, w: f32, h: f32, b: &ID2D1SolidColorBrush| {
                    target.FillRectangle(&rect(x, y, w, h), b);
                };
                let frame = |x: f32, y: f32, w: f32, h: f32| {
                    target.DrawRectangle(&rect(x, y, w, h), &edge, 1.0, None);
                };
                let (upper, tall) = (top + line.gap, line.height - line.gap);
                match &p.kind {
                    Kind::Code | Kind::Fence => fill(left, upper, line.width, tall, &ground),
                    Kind::Quote => fill(left, upper, 3.0, tall, &edge),
                    Kind::Rule if p.text.is_empty() => {
                        fill(left, top + line.height / 2.0, line.width, 1.0, &edge);
                    }
                    Kind::Table if !p.cells.is_empty() => {
                        let each = line.width / p.cells.len() as f32;
                        for i in 0..p.cells.len() {
                            frame(left + each * i as f32, upper, each, tall);
                        }
                    }
                    Kind::Item { sign, .. } if self.draws_sign(number) => {
                        let x = left + line.indent;
                        let part = line.parts.first().map_or(0.0, |part| part.y);
                        let middle = line.middle(top + part);
                        // On a whole pixel, so that thin lines stay sharp.
                        let snap = |v: f32| (v * scale).round() / scale;
                        match sign {
                            Sign::Bullet => fill(x - 13.0, snap(middle - 2.5), 5.0, 5.0, &ink),
                            Sign::Task(done) => {
                                let (bx, by) = (snap(x - 20.0), snap(middle - 6.5));
                                frame(bx, by, 13.0, 13.0);
                                if *done {
                                    let at = |x: f32, y: f32| Vector2 {
                                        X: bx + x,
                                        Y: by + y,
                                    };
                                    target.DrawLine(at(2.5, 6.5), at(5.5, 9.5), &link, 1.8, None);
                                    target.DrawLine(at(5.5, 9.5), at(10.5, 3.5), &link, 1.8, None);
                                }
                            }
                            Sign::Number(_) | Sign::Word(_) => {}
                        }
                    }
                    _ => {}
                }
                for chip in &p.chips {
                    for a in line.frames(chip.range.clone()) {
                        let shape = D2D1_ROUNDED_RECT {
                            rect: rect(left + a.x, top + a.y + 1.5, a.w, a.h - 3.0),
                            radiusX: 4.0,
                            radiusY: 4.0,
                        };
                        target.FillRoundedRectangle(&shape, &ground);
                        let border = if quiet(chip.kind) { &faint } else { &edge };
                        target.DrawRoundedRectangle(&shape, border, 1.0, None);
                    }
                }
                for run in p.runs.iter().filter(|r| r.code && p.kind != Kind::Code) {
                    for a in line.areas(run.range.clone()) {
                        fill(left + a.x, top + a.y + 2.0, a.w, a.h - 4.0, &ground);
                    }
                }
                if let Kind::Item { sign, .. } = &p.kind {
                    let word = match sign {
                        Sign::Number(n) if self.draws_sign(number) => Some((n.as_str(), 22.0)),
                        Sign::Word(w) if self.draws_sign(number) => Some((*w, 48.0)),
                        _ => None,
                    };
                    if let Some((word, back)) = word {
                        let mut painter = Painter::new(theme, scale, &self.renderer);
                        painter.text(fast_ui::paint::Text::new(
                            Rect::new(left + line.indent - back, top + 3.0, back, row),
                            word,
                            fast_ui::paint::Font::Body,
                            theme.text_dim,
                        ));
                        self.renderer.draw(target, &painter.finish())?;
                    }
                }
                let muted = matches!(
                    p.kind,
                    Kind::Heading(5 | 6)
                        | Kind::Item {
                            sign: Sign::Task(true),
                            ..
                        }
                );
                let base = if muted { &dim } else { &ink };
                let selected = self.selected_in(number, &line);
                for a in &selected.0 {
                    fill(left + a.x, top + a.y, a.w, a.h, &chosen);
                }
                for part in &line.parts {
                    part.reset_colors()?;
                    let first = p.runs.partition_point(|r| r.range.end <= part.range.start);
                    let runs = p.runs.get(first..).unwrap_or_default().iter();
                    for run in runs.take_while(|r| r.range.start < part.range.end) {
                        let chip = p.chips.partition_point(|c| c.range.end < run.range.end);
                        let chip = p.chips.get(chip);
                        let chip = chip.filter(|c| c.range.start <= run.range.start);
                        let linked = chip.is_some_and(|c| {
                            matches!(c.kind, ChipKind::Note | ChipKind::Attachment)
                        });
                        let effect = match (run.dim || chip.is_some_and(|c| quiet(c.kind)), linked)
                        {
                            (true, _) => &dim,
                            (_, true) => &link,
                            _ => continue,
                        };
                        part.set_color(&run.range, effect)?;
                    }
                    if let Some(range) = selected.1.as_ref().filter(|_| recolor) {
                        part.set_color(range, &chosen_ink)?;
                    }
                    target.DrawTextLayout(
                        Vector2 {
                            X: left + part.x,
                            Y: top + part.y,
                        },
                        &part.layout,
                        base,
                        D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                    );
                }
                self.underline(target, &ink, &line, top, scale);
                // Through the middle of the characters, Chinese ones too.
                for run in p.runs.iter().filter(|r| r.style.strike) {
                    for a in line.areas(run.range.clone()) {
                        let y = ((line.middle(top + a.y) * scale).floor() + 0.5) / scale;
                        let at = |x: f32| Vector2 { X: left + x, Y: y };
                        target.DrawLine(at(a.x), at(a.x + a.w), base, 1.0 / scale.min(1.0), None);
                    }
                }
            }
        }
        if let Some(a) = self.caret_area().filter(|_| self.focused && self.lit) {
            let width = self.caret_width.max(1.0 / scale);
            let x = ((a.x * scale).round() / scale).min(self.size.0 - width);
            // SAFETY: as above.
            unsafe {
                let ink = target.CreateSolidColorBrush(&color(theme.text), None)?;
                target.FillRectangle(&rect(x, a.y + 2.0, width, a.h - 4.0), &ink);
            }
        }
        let mut painter = Painter::new(theme, scale, &self.renderer);
        self.bar.paint(&mut painter);
        self.toast.paint(&mut painter);
        self.renderer.draw(target, &painter.finish())
    }

    /// Whether the signs of a line are drawn, not written out for the caret.
    pub fn draws_sign(&self, number: usize) -> bool {
        self.marks != Some(number)
    }
}
