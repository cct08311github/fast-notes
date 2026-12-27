//! Layout and hit tests with DirectWrite, without a window.
#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use fastnotes_app::paragraph::paragraph;
use fastnotes_app::sample;
use fastnotes_app::win::layout::Shaper;
use fastnotes_core::syntax::Document;

#[test]
fn every_position_maps_to_a_point_and_back() {
    let document = Document::parse(sample::text()).unwrap();
    let names = sample::names();
    let shaper = Shaper::new().unwrap();
    let mut wrong = Vec::new();
    // Positions are pixels of a window, so the scale decides how they round.
    for scale in [1.0f32, 1.5, 2.0] {
        for page in [360.0, 720.0] {
            for number in 0..document.lines().len() {
                for caret in [false, true] {
                    let shown = paragraph(&document, number, caret, &names);
                    let line = shaper.line(shown, page, number % 2 == 0).unwrap();
                    assert!(line.height > 0.0);
                    for at in line.stops() {
                        // The end is reached from behind the last character.
                        let (x, y) = if at == line.paragraph.text.len() {
                            let a = line.caret(at, true);
                            (a.x, a.y + a.h / 2.0)
                        } else {
                            line.point_of(at).unwrap()
                        };
                        let pixel = |v: f32| (v * scale).round() / scale;
                        let back = line.position_at(pixel(x), pixel(y));
                        // The end of one table cell and the start of the next are one.
                        if back != at {
                            wrong.push((scale, page, number, caret, at, back));
                        }
                    }
                }
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "{} wrong: {:?}",
        wrong.len(),
        &wrong[..wrong.len().min(20)]
    );
}

/// Chinese has no italic of its own; the slanted form must be as wide as the upright.
#[test]
fn italic_chinese_is_not_narrower() {
    let shaper = Shaper::new().unwrap();
    let width = |source: &str| {
        let document = Document::parse(source.to_string()).unwrap();
        let shown = paragraph(&document, 0, false, &sample::names());
        let line = shaper.line(shown, 720.0, false).unwrap();
        line.areas(0..line.paragraph.text.len())
            .iter()
            .map(|a| a.w)
            .sum::<f32>()
    };
    assert!(width("*斜體中文*") >= width("斜體中文") - 0.5);
}
