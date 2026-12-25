//! The sample drawn into a picture, without a window.

use std::os::windows::ffi::OsStrExt;

use fast_ui::theme::Theme;
use windows::core::{Result, PCWSTR};
use windows::Win32::Foundation::{E_FAIL, GENERIC_WRITE};
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
};

use super::view::View;
use crate::sample;

/// Width of the pictured page in DIPs.
const WIDTH: f32 = 720.0;

/// Draws the whole sample to a PNG file.
pub fn draw(
    file: &str,
    theme: Theme,
    scale: f32,
    (caret, select, compose): (Option<usize>, Option<(usize, usize)>, Option<usize>),
) -> std::result::Result<(), String> {
    let mut view = View::new(sample::text(), sample::names(), theme)?;
    if let Some(line) = caret {
        view.set_caret(line);
    }
    // Without a size there is nothing to lay out.
    view.resize(WIDTH, 100_000.0);
    if let Some((from, to)) = select {
        view.select_lines((from, 3), (to, 14));
    }
    if let Some(line) = compose {
        view.compose_sample(line);
    }
    view.focused = caret.is_some() || select.is_some() || compose.is_some();
    write(&mut view, file, scale).map_err(|e| e.to_string())
}

fn write(view: &mut View, file: &str, scale: f32) -> Result<()> {
    // Lay out every line, so that the picture is as high as the page.
    view.resize(WIDTH, 100_000.0);
    view.visible()?;
    let height = view.content().min(4000.0);
    view.resize(WIDTH, height);
    let (w, h) = ((WIDTH * scale) as u32, (height * scale).ceil() as u32);
    let name: Vec<u16> = std::path::Path::new(file)
        .as_os_str()
        .encode_wide()
        .chain([0])
        .collect();
    // SAFETY: plain COM calls; every pointer is to a value that outlives its call.
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let wic: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let bitmap =
            wic.CreateBitmap(w, h, &GUID_WICPixelFormat32bppPBGRA, WICBitmapCacheOnLoad)?;
        let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
        let kind = D2D1_RENDER_TARGET_PROPERTIES {
            dpiX: 96.0 * scale,
            dpiY: 96.0 * scale,
            ..Default::default()
        };
        let target = d2d.CreateWicBitmapRenderTarget(&bitmap, &kind)?;
        target.BeginDraw();
        let drawn = view.draw(&target, scale);
        target.EndDraw(None, None)?;
        drawn?;
        let stream = wic.CreateStream()?;
        stream.InitializeFromFilename(PCWSTR(name.as_ptr()), GENERIC_WRITE.0)?;
        let encoder = wic.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())?;
        encoder.Initialize(&stream, WICBitmapEncoderNoCache)?;
        let (mut frame, mut options) = (None, None);
        encoder.CreateNewFrame(&mut frame, &mut options)?;
        let frame = frame.ok_or(E_FAIL)?;
        frame.Initialize(options.as_ref())?;
        frame.SetSize(w, h)?;
        let mut format = GUID_WICPixelFormat32bppBGRA;
        frame.SetPixelFormat(&mut format)?;
        frame.WriteSource(&bitmap, std::ptr::null())?;
        frame.Commit()?;
        encoder.Commit()
    }
}
