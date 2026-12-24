//! Which font face and weight DirectWrite really gives the Chinese of a heading.
#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::cell::RefCell;
use std::ffi::c_void;
use std::rc::Rc;

use fastnotes_app::paragraph::{paragraph, Names};
use fastnotes_app::win::layout::Shaper;
use fastnotes_core::syntax::Document;
use windows::core::{Interface, Ref, BOOL, PCWSTR};
use windows::Win32::Graphics::DirectWrite::*;
use windows_core::{implement, IUnknown, Result};

/// The text and the face of one glyph run.
struct Run {
    text: String,
    family: String,
    weight: i32,
    /// The bold is made by thickening another face.
    simulated: bool,
    simulations: i32,
    file: String,
}

type Seen = Rc<RefCell<Vec<Run>>>;

/// The first name in a list of names.
fn first(names: &IDWriteLocalizedStrings) -> Result<String> {
    // SAFETY: the buffer is as long as the name and its end.
    unsafe {
        let mut name = vec![0; names.GetStringLength(0)? as usize + 1];
        names.GetString(0, &mut name)?;
        name.pop();
        Ok(String::from_utf16_lossy(&name))
    }
}

/// The name, without folders, of the file of a face, if it is a local one.
fn file_name(face: &IDWriteFontFace) -> Result<String> {
    // SAFETY: the calls get the counts and buffers they ask for.
    unsafe {
        let mut count = 0;
        face.GetFiles(&mut count, None)?;
        let mut files: Vec<Option<IDWriteFontFile>> = vec![None; count as usize];
        face.GetFiles(&mut count, Some(files.as_mut_ptr()))?;
        let Some(Some(file)) = files.first() else {
            return Ok(String::new());
        };
        let (mut key, mut size) = (std::ptr::null_mut(), 0);
        file.GetReferenceKey(&mut key, &mut size)?;
        let local: IDWriteLocalFontFileLoader = file.GetLoader()?.cast()?;
        let mut path = vec![0; local.GetFilePathLengthFromKey(key, size)? as usize + 1];
        local.GetFilePathFromKey(key, size, &mut path)?;
        path.pop();
        let path = String::from_utf16_lossy(&path);
        Ok(path.rsplit('\\').next().unwrap_or_default().to_string())
    }
}

/// Whether the system has a face of this family drawn bold, not thickened.
fn has_bold(family: &str) -> Result<bool> {
    let name: Vec<u16> = family.encode_utf16().chain([0]).collect();
    // SAFETY: the name is null-terminated; the results are written to locals.
    unsafe {
        let factory: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
        let mut all = None;
        factory.GetSystemFontCollection(&mut all, false)?;
        let Some(all) = all else { return Ok(false) };
        let (mut index, mut found) = (0, BOOL::default());
        all.FindFamilyName(PCWSTR(name.as_ptr()), &mut index, &mut found)?;
        if !found.as_bool() {
            println!("system: no family {family}");
            return Ok(false);
        }
        let font = all.GetFontFamily(index)?.GetFirstMatchingFont(
            DWRITE_FONT_WEIGHT_BOLD,
            DWRITE_FONT_STRETCH_NORMAL,
            DWRITE_FONT_STYLE_NORMAL,
        )?;
        let (weight, simulations) = (font.GetWeight().0, font.GetSimulations().0);
        println!("system: {family} bold gives weight {weight}, simulations {simulations}");
        Ok(weight >= 600 && simulations == 0)
    }
}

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
            let full: IDWriteFontFace3 = face.cast()?;
            let text =
                std::slice::from_raw_parts((*about).string.0, (*about).stringLength as usize);
            let simulations = face.GetSimulations().0;
            self.0.borrow_mut().push(Run {
                text: String::from_utf16_lossy(text),
                family: first(&full.GetFamilyNames()?)?,
                weight: full.GetWeight().0,
                simulated: simulations & DWRITE_FONT_SIMULATIONS_BOLD.0 != 0,
                simulations,
                file: file_name(face)?,
            });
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
    // Both calls are made, so that both are printed.
    let real = [
        has_bold("Microsoft JhengHei").unwrap(),
        has_bold("Microsoft JhengHei UI").unwrap(),
    ]
    .contains(&true);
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
            for run in seen.borrow().iter() {
                let Run {
                    text,
                    family,
                    weight,
                    simulated,
                    simulations,
                    file,
                } = run;
                println!(
                    "level {level} caret {caret}: {text:?} {family} {weight} sim {simulations} {file}"
                );
                if !text.contains(['週', '筆', '標']) {
                    continue;
                }
                // Level 8 is plain. Where a bold face exists, a thickened one will not do.
                let bold = *weight >= 600 && !*simulated || !real && *simulated;
                if bold == (level == 8) {
                    thin.push((level, caret, text.clone(), *weight, *simulated));
                }
            }
        }
    }
    assert!(thin.is_empty(), "wrong weight: {thin:?}");
}
