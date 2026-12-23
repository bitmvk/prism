use super::*;
use crate::app_tests::{
    element_rect, exported_files, idle, opened, settle, tap, texts, toast_text,
};
use crate::history::Dir;
use rune::Runtime;

fn at_rest(rt: &mut Runtime<State>) {
    settle(rt, "at rest", idle);
}

fn the_screen_reports(rt: &mut Runtime<State>, current: f32, potential: f32) {
    rt.update(|s, _| {
        follow_the_screen(s, EdrHeadroom::new(current, potential, None));
    });
    at_rest(rt);
}

fn switch_to(rt: &mut Runtime<State>, range: DynamicRange) {
    rt.update(|s, _| set(s, range));
    at_rest(rt);
}

fn peak(current: f32, potential: f32) -> Option<f32> {
    hdr_peak_of(EdrHeadroom::new(current, potential, None)).map(TimesSdrWhite::get)
}

#[test]
fn a_screens_peak_moves_in_third_stops_between_white_and_the_peak_of_a_file() {
    assert_eq!(peak(1.0, 1.0), None);
    assert_eq!(peak(1.0, 1.2), None, "too little to be worth HDR");
    assert_eq!(peak(1.0, 16.0), Some(2.0), "it brightens once HDR is shown");
    assert_eq!(peak(3.0, 16.0), peak(3.1, 16.0));
    assert!(peak(3.0, 16.0) > peak(2.0, 16.0));
    let brightest = peak(16.0, 16.0).unwrap();
    assert!((4.0..=TimesSdrWhite::IN_AN_HDR_FILE.get()).contains(&brightest));
}

#[test]
fn an_hdr_photo_shows_light_past_white_only_on_a_screen_that_can() {
    let mut rt = opened();
    crate::app_tests::open_via(&mut rt, "bright.png", a_photo_brighter_than_white());
    settle(&mut rt, "the bright photo", |s| {
        s.session.photo.name == "bright.png" && idle(s)
    });
    rt.update(|s, _| {
        crate::add_tool(s, &prism_core::tool::ToolId::new("bitmvk.tone"));
        let id = s.open_tool_id().expect("the tool opened");
        crate::set_param(
            s,
            id,
            crate::params::Field::param(prism_core::ParamPath::key("tone").field("exposure")),
            2.0,
            crate::Progress::Completed,
        );
    });
    switch_to(&mut rt, DynamicRange::Hdr);
    assert!(!rt.state.preview.holds_hdr(), "an SDR screen shows SDR");
    the_screen_reports(&mut rt, 3.0, 4.0);
    let brightest = rt.state.preview.brightest_light();
    let peak = rt.state.screen.hdr_peak.unwrap().get();
    assert!(
        brightest > 1.5 && brightest <= peak + 0.01,
        "{brightest} of {peak}"
    );
    switch_to(&mut rt, DynamicRange::Sdr);
    assert!(!rt.state.preview.holds_hdr());
}

fn a_photo_brighter_than_white() -> Vec<u8> {
    let img = image::RgbImage::from_pixel(64, 48, image::Rgb([250, 250, 250]));
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

#[test]
fn a_brighter_or_dimmer_screen_redraws_only_an_hdr_photo() {
    let mut rt = opened();
    let drawn = |rt: &Runtime<State>| rt.state.session.doc.drawn_version();
    let before = drawn(&rt);
    the_screen_reports(&mut rt, 2.0, 4.0);
    assert_eq!(drawn(&rt), before, "an SDR photo looks the same");
    switch_to(&mut rt, DynamicRange::Hdr);
    assert!(rt.state.preview.holds_hdr());
    let before = drawn(&rt);
    the_screen_reports(&mut rt, 2.05, 4.0);
    assert_eq!(drawn(&rt), before, "a change too small to see");
    the_screen_reports(&mut rt, 4.0, 4.0);
    assert_ne!(drawn(&rt), before);
    the_screen_reports(&mut rt, 1.0, 1.0);
    assert!(!rt.state.preview.holds_hdr(), "moved to an SDR screen");
}

#[test]
fn the_photo_before_the_edit_is_shown_in_the_same_range() {
    let mut rt = opened();
    the_screen_reports(&mut rt, 2.0, 4.0);
    switch_to(&mut rt, DynamicRange::Hdr);
    let original_holds_hdr = |rt: &mut Runtime<State>| {
        rt.update(|s, _| s.schedule_original_fit());
        settle(rt, "the original", |s| idle(s) && s.original_fit_fresh());
        rt.state.session.original.fit().unwrap().pixels.holds_hdr()
    };
    assert!(original_holds_hdr(&mut rt));
    switch_to(&mut rt, DynamicRange::Sdr);
    assert!(!original_holds_hdr(&mut rt));
}

#[test]
fn the_range_is_unsaved_work_but_no_undo_step() {
    let mut rt = opened();
    let doc = |rt: &Runtime<State>| {
        let doc = &rt.state.session.doc;
        (doc.history().len(Dir::Undo), doc.content_version())
    };
    let (steps, content) = doc(&rt);
    switch_to(&mut rt, DynamicRange::Hdr);
    let (steps_after, content_after) = doc(&rt);
    assert_eq!(steps_after, steps);
    assert_ne!(content_after, content, "autosave sees it");
}

#[test]
fn the_export_panel_switches_the_photo_and_offers_what_can_hold_its_range() {
    let mut rt = opened();
    tap(&mut rt, "export");
    let has = |rt: &Runtime<State>, key: &str| {
        (rt.elements().iter()).any(|e| e.key.as_deref() == Some(key) && !e.exiting)
    };
    assert!(has(&rt, "export-format-jpg") && has(&rt, "export-space-rec709-24"));
    assert!(!has(&rt, "export-space-pq"));
    tap(&mut rt, "export-size-1080");
    tap(&mut rt, "export-range-hdr");
    at_rest(&mut rt);
    assert_eq!(of_the_photo(&rt.state), DynamicRange::Hdr);
    assert!(has(&rt, "export-format-avif") && has(&rt, "export-format-jxl"));
    assert!(!has(&rt, "export-format-jpg") && !has(&rt, "export-space-srgb"));
    assert!(texts(&rt).iter().any(|t| t == "HDR is exported at 10-bit."));
    let says_so = |rt: &Runtime<State>| {
        (texts(rt).iter()).any(|t| t == crate::export_ui::HDR_IS_ONLY_IN_THE_FILE)
    };
    assert!(says_so(&rt), "this screen is SDR");
    the_screen_reports(&mut rt, 2.0, 2.0);
    rt.update(|_, _| {});
    rt.frame(0.0);
    assert!(!says_so(&rt));
    element_rect(&rt, "export-space-hlg");
    tap(&mut rt, "export-space-hlg");
    tap(&mut rt, "export-go");
    settle(&mut rt, "exported", |s| {
        toast_text(s).starts_with("Exported")
    });
    let file = exported_files(&rt).pop().unwrap();
    assert_eq!(file.name, "test.avif");
    assert_eq!(nclx_transfer(&file.bytes), HLG_TRANSFER);

    tap(&mut rt, "export");
    assert!(has(&rt, "export-space-pq"), "the photo stays HDR");
    tap(&mut rt, "export-range-sdr");
    at_rest(&mut rt);
    assert_eq!(of_the_photo(&rt.state), DynamicRange::Sdr);
    assert!(has(&rt, "export-format-jpg"));
}

pub(crate) const PQ_TRANSFER: u8 = 16;
const HLG_TRANSFER: u8 = 18;

pub(crate) fn nclx_transfer(avif: &[u8]) -> u8 {
    const PRIMARIES_THEN_HIGH_BYTE_OF_TRANSFER: usize = 3;
    let tag = b"colrnclx";
    let at = (avif.windows(tag.len()).position(|w| w == tag)).expect("a colour box");
    avif[at + tag.len() + PRIMARIES_THEN_HIGH_BYTE_OF_TRANSFER]
}
