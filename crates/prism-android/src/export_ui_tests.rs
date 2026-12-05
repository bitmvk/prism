//! The export panel and Settings › Export, driven through the test runtime.

use crate::export::{
    Amount, BitDepthChoice, ColorSpaceChoice, FileFormat, Medium,
    SharpenChoice,
};
use crate::tests::{
    element_rect, exported_files, exports_of, opened, settle, tap, toast_text,
};
use crate::State;
use rune::{Runtime, TextEdit};

fn shown(rt: &Runtime<State>, key: &str) -> bool {
    rt.elements()
        .iter()
        .any(|e| e.key.as_deref() == Some(key) && !e.exiting)
}

/// Exports with the open panel and waits for the file.
fn press_export(rt: &mut Runtime<State>) -> crate::media::ExportedFile {
    let before = exported_files(rt).len();
    tap(rt, "export-go");
    settle(rt, "exported", |s| {
        exports_of(s).len() > before && toast_text(s).starts_with("Exported")
    });
    exported_files(rt).pop().unwrap()
}

#[test]
fn the_panel_hangs_from_the_top_with_the_defaults_and_the_photos_name() {
    let mut rt = opened();
    rt.state.settings.export_format = FileFormat::Png;
    tap(&mut rt, "export");
    let p = rt.state.export_panel.as_ref().expect("open");
    assert_eq!(p.choice, rt.state.settings.export_choice());
    assert_eq!(rt.state.export_name.text, "test");
    let panel = element_rect(&rt, "export-panel");
    let header = element_rect(&rt, "header");
    assert!(panel[1] <= header[1] + 1.0, "anchored at the top: {panel:?}");
    assert!(panel[3] <= 844.0, "no taller than the window");
    // The last option scrolls into reach.
    tap(&mut rt, "export-reeditable");
    // Back closes it.
    rt.key(rune::KeyEvent::from(rune::Key::Escape));
    rt.frame(1.0 / 60.0);
    assert!(rt.state.export_panel.is_none());
    assert!(!shown(&rt, "export-panel"));
}

#[test]
fn the_panels_choices_change_only_its_export() {
    let mut rt = opened();
    let defaults = rt.state.settings.export_choice();
    tap(&mut rt, "export");
    tap(&mut rt, "export-format-png");
    tap(&mut rt, "export-depth-high");
    tap(&mut rt, "export-space-p3");
    rt.update(|s, _| s.export_name = TextEdit::new("holiday"));
    let f = press_export(&mut rt);
    assert_eq!(f.name, "holiday.png");
    assert_eq!(f.mime, "image/png");
    let img = image::load_from_memory(&f.bytes).unwrap();
    assert_eq!(img.color(), image::ColorType::Rgb16);
    assert_eq!(rt.state.settings.export_choice(), defaults, "Settings unchanged");
    assert_eq!(
        toast_text(&rt.state),
        "Exported holiday.png to Prism album"
    );
    // The next export starts from the defaults again.
    tap(&mut rt, "export");
    assert_eq!(rt.state.export_panel.as_ref().unwrap().choice, defaults);
}

#[test]
fn options_a_format_cannot_use_say_why() {
    let mut rt = opened();
    tap(&mut rt, "export");
    // JPEG: quality and Re-editable apply; bit depth doesn't.
    assert!(shown(&rt, "export-quality-high") && shown(&rt, "export-reeditable-on"));
    assert!(shown(&rt, "export-depth-na") && !shown(&rt, "export-depth-high"));
    assert!(!shown(&rt, "export-quality-lossless"), "JPEG has no lossless");
    // PNG: lossless, so no quality; not re-editable; 16-bit offered.
    tap(&mut rt, "export-format-png");
    assert!(shown(&rt, "export-quality-na") && !shown(&rt, "export-quality-high"));
    assert!(shown(&rt, "export-reeditable-na") && !shown(&rt, "export-reeditable-on"));
    assert!(shown(&rt, "export-depth-high"));
    // WebP and JPEG XL offer Lossless besides their qualities; AVIF says 10-bit.
    tap(&mut rt, "export-format-webp");
    assert!(shown(&rt, "export-quality-lossless") && shown(&rt, "export-depth-na"));
    tap(&mut rt, "export-format-jxl");
    assert!(shown(&rt, "export-quality-lossless") && shown(&rt, "export-depth-high"));
    tap(&mut rt, "export-format-avif");
    assert!(!shown(&rt, "export-quality-lossless"));
    tap(&mut rt, "export-depth-high");
    assert_eq!(
        rt.state.export_panel.as_ref().unwrap().choice.depth,
        BitDepthChoice::High
    );
    // No HEVC encoder here: no HEIC.
    assert!(!shown(&rt, "export-format-heic"));
}

#[test]
fn heic_is_offered_where_the_phone_encodes_it_in_srgb() {
    let mut rt = opened();
    let sink = rt.state.lib.media.exports().unwrap();
    sink.heic.store(true, std::sync::atomic::Ordering::SeqCst);
    tap(&mut rt, "export");
    tap(&mut rt, "export-space-p3");
    tap(&mut rt, "export-format-heic");
    assert!(shown(&rt, "export-space-na"), "HEIC says it is sRGB");
    assert_eq!(
        rt.state.export_panel.as_ref().unwrap().choice.effective_space(),
        ColorSpaceChoice::Srgb
    );
    let f = press_export(&mut rt);
    assert_eq!((f.name.as_str(), f.mime.as_str()), ("test.heic", "image/heic"));
    assert_eq!(&f.bytes[4..12], b"ftypheic");
    // The platform got the 320×200 render as I420.
    let i420 = u32::from_le_bytes(f.bytes[12..16].try_into().unwrap());
    assert_eq!(i420, 320 * 200 * 3 / 2);
}

#[test]
fn sizes_take_a_preset_or_a_typed_long_edge_and_never_enlarge() {
    let mut rt = opened();
    // The photo is 320×200: 4096 keeps it.
    tap(&mut rt, "export");
    tap(&mut rt, "export-format-png");
    tap(&mut rt, "export-size-4096");
    let f = press_export(&mut rt);
    let img = image::load_from_memory(&f.bytes).unwrap();
    assert_eq!((img.width(), img.height()), (320, 200));
    // A typed long edge.
    tap(&mut rt, "export");
    tap(&mut rt, "export-format-png");
    tap(&mut rt, "export-size-custom");
    assert!(shown(&rt, "export-size-field"));
    rt.update(|s, _| s.export_edge = Some(TextEdit::new("160")));
    let f = press_export(&mut rt);
    let img = image::load_from_memory(&f.bytes).unwrap();
    assert_eq!((img.width(), img.height()), (160, 100));
}

#[test]
fn sharpening_picks_a_medium_then_an_amount() {
    let mut rt = opened();
    tap(&mut rt, "export");
    assert!(!shown(&rt, "export-amount-high"), "Off shows no amounts");
    tap(&mut rt, "export-sharpen-matte");
    let choice = |rt: &Runtime<State>| rt.state.export_panel.as_ref().unwrap().choice.sharpen;
    assert_eq!(
        choice(&rt),
        SharpenChoice::On(Medium::MattePaper, Amount::Standard)
    );
    tap(&mut rt, "export-amount-high");
    tap(&mut rt, "export-sharpen-screen");
    assert_eq!(choice(&rt), SharpenChoice::On(Medium::Screen, Amount::High));
    let f = press_export(&mut rt);
    assert!(f.bytes.starts_with(&[0xFF, 0xD8]));
    tap(&mut rt, "export");
    tap(&mut rt, "export-sharpen-off");
    assert_eq!(choice(&rt), SharpenChoice::Off);
}

#[test]
fn keep_location_and_re_editable_are_per_export() {
    let mut rt = opened();
    tap(&mut rt, "export");
    tap(&mut rt, "export-location-on");
    tap(&mut rt, "export-reeditable-on");
    let c = rt.state.export_panel.as_ref().unwrap().choice.clone();
    assert!(c.keep_location && c.reeditable);
    let plain_len = {
        let f = press_export(&mut rt);
        f.bytes.len()
    };
    assert!(!rt.state.settings.keep_location && !rt.state.settings.reeditable_export);
    tap(&mut rt, "export");
    let f = press_export(&mut rt);
    assert!(
        plain_len > f.bytes.len(),
        "the re-editable JPEG carries its edits and original"
    );
}
