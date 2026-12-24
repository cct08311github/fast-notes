//! Which font face and weight DirectWrite really gives the Chinese of a heading.
#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::cell::RefCell;
use std::ffi::c_void;
use std::rc::Rc;

use fastnotes_app::paragraph::{paragraph, Names};
use fastnotes_app::win::layout::Shaper;
use fastnotes_core::syntax::Document;
use windows::core::{Interface, Ref, BOOL};
use windows::Win32::Graphics::DirectWrite::*;
use windows_core::{implement, IUnknown, Result};

/// Text, weight and whether the bold is simulated, of each glyph run.
type Seen = Rc<RefCell<Vec<(String, i32, bool)>>>;

#[implement(IDWriteTextRenderer)]
struct Recorder(Seen);

impl IDWritePixelSnapping_Impl for Recorder_Impl {
    fn IsPixelSnappingDisabled(&self, _: *const c_void) -> Result<BOOL> {
        Ok(true.into())
    }
    fn GetCurrentTransform(&self, _: *const c_void, to: *mut DWRITE_MATRIX) -> Result<()> {
        // SAFETY: DirectWrite hands a matrix to fill.
        unsafe {
            *to = DWRITE_MATRIX {
                m11: 1.0,
                m22: 1.0,
                ..Default::default()
            }
        };
        Ok(())
    }
    fn GetPixelsPerDip(&self, _: *const c_void) -> Result<f32> {
        Ok(1.0)
    }
}

impl IDWriteTextRenderer_Impl for Recorder_Impl {
    fn DrawGlyphRun(
        &self,
        _: *const c_void,
        _: f32,
        _: f32,
        _: DWRITE_MEASURING_MODE,
        run: *const DWRITE_GLYPH_RUN,
        about: *const DWRITE_GLYPH_RUN_DESCRIPTION,
        _: Ref<'_, IUnknown>,
    ) -> Result<()> {
        // SAFETY: both are valid for the call, with the text as long as it says.
        unsafe {
            let face = (*run).fontFace.as_ref().unwrap();
            let simulated = face.GetSimulations().0 & DWRITE_FONT_SIMULATIONS_BOLD.0 != 0;
            let weight = face.cast::<IDWriteFontFace3>()?.GetWeight().0;
            let text =
                std::slice::from_raw_parts((*about).string.0, (*about).stringLength as usize);
            self.0
                .borrow_mut()
                .push((String::from_utf16_lossy(text), weight, simulated));
        }
        Ok(())
    }
    fn DrawUnderline(
        &self,
        _: *const c_void,
        _: f32,
        _: f32,
        _: *const DWRITE_UNDERLINE,
        _: Ref<'_, IUnknown>,
    ) -> Result<()> {
        Ok(())
    }
    fn DrawStrikethrough(
        &self,
        _: *const c_void,
        _: f32,
        _: f32,
        _: *const DWRITE_STRIKETHROUGH,
        _: Ref<'_, IUnknown>,
    ) -> Result<()> {
        Ok(())
    }
    fn DrawInlineObject(
        &self,
        _: *const c_void,
        _: f32,
        _: f32,
        _: Ref<'_, IDWriteInlineObject>,
        _: BOOL,
        _: BOOL,
        _: Ref<'_, IUnknown>,
    ) -> Result<()> {
        Ok(())
    }
}

#[test]
fn chinese_in_headings_and_bold_words_gets_a_bold_face() {
    let shaper = Shaper::new().unwrap();
    let mut thin = Vec::new();
    for level in 1..=8 {
        // Level 8 is plain text: it shows that the measure tells the faces apart.
        let source = match level {
            8 => "週會筆記".to_string(),
            7 => "這是**週會筆記**".to_string(),
            _ => format!("{} 週會筆記 Weekly 第三層標題，简体会议", "#".repeat(level)),
        };
        let document = Document::parse(source).unwrap();
        for caret in [false, true] {
            let shown = paragraph(&document, 0, caret, &Names::new());
            let line = shaper.line(shown, 720.0, false).unwrap();
            let seen = Seen::default();
            let renderer: IDWriteTextRenderer = Recorder(seen.clone()).into();
            // SAFETY: the renderer lives over the call.
            unsafe {
                line.parts[0]
                    .layout
                    .Draw(None, &renderer, 0.0, 0.0)
                    .unwrap()
            };
            for (text, weight, simulated) in seen.borrow().iter() {
                let bold = *weight >= 600 || *simulated;
                if text.contains(['週', '筆', '標']) && bold == (level == 8) {
                    thin.push((level, caret, text.clone(), *weight));
                }
            }
        }
    }
    assert!(thin.is_empty(), "wrong weight: {thin:?}");
}
