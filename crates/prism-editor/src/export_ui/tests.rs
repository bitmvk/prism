use crate::State;
use crate::app_tests::{element_rect, exported_files, exports_of, opened, settle, tap, toast_text};
use crate::export::{BitDepthChoice, FileFormat, SharpenChoice};
use prism_core::{ExportSpace, SharpenAmount, SharpenMedium};
use rune::{Runtime, TextEdit};

fn shown(rt: &Runtime<State>, key: &str) -> bool {
    rt.elements()
        .iter()
        .any(|e| e.key.as_deref() == Some(key) && !e.exiting)
}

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
    let p = rt.state.export_form.panel.as_ref().expect("open");
    assert_eq!(
        p.choice,
        rt.state
            .settings
            .export_choice(prism_core::DynamicRange::Sdr)
    );
    assert_eq!(rt.state.export_form.name.text, "test");
    let panel = element_rect(&rt, crate::export_ui::keys::EXPORT_PANEL);
    let header = element_rect(&rt, crate::chrome::keys::HEADER);
    assert!(
        panel[1] <= header[1] + 1.0,
        "anchored at the top: {panel:?}"
    );
    assert!(panel[3] <= 844.0, "no taller than the window");
    tap(&mut rt, "export-location");
    rt.key(rune::KeyEvent::from(rune::Key::Escape));
    rt.frame(1.0 / 60.0);
    assert!(rt.state.export_form.panel.is_none());
    assert!(!shown(&rt, crate::export_ui::keys::EXPORT_PANEL));
}

#[test]
fn the_panels_choices_change_only_its_export() {
    let mut rt = opened();
    let defaults = rt
        .state
        .settings
        .export_choice(prism_core::DynamicRange::Sdr);
    tap(&mut rt, "export");
    tap(&mut rt, "export-format-png");
    tap(&mut rt, "export-depth-high");
    tap(&mut rt, "export-space-p3");
    rt.update(|s, _| s.export_form.name = TextEdit::new("holiday"));
    let f = press_export(&mut rt);
    assert_eq!(f.name, "holiday.png");
    assert_eq!(f.mime, "image/png");
    let img = image::load_from_memory(&f.bytes).unwrap();
    assert_eq!(img.color(), image::ColorType::Rgb16);
    assert_eq!(
        rt.state
            .settings
            .export_choice(prism_core::DynamicRange::Sdr),
        defaults,
        "Settings unchanged"
    );
    assert_eq!(toast_text(&rt.state), "Exported holiday.png to Prism album");
    tap(&mut rt, "export");
    assert_eq!(
        rt.state.export_form.panel.as_ref().unwrap().choice,
        defaults
    );
}

#[test]
fn options_a_format_cannot_use_say_why() {
    let mut rt = opened();
    tap(&mut rt, "export");
    assert!(shown(&rt, "export-quality-high"));
    assert!(shown(&rt, "export-depth-na") && !shown(&rt, "export-depth-high"));
    assert!(
        !shown(&rt, "export-quality-lossless"),
        "JPEG has no lossless"
    );
    tap(&mut rt, "export-format-png");
    assert!(shown(&rt, "export-quality-na") && !shown(&rt, "export-quality-high"));
    assert!(shown(&rt, "export-depth-high"));
    tap(&mut rt, "export-format-webp");
    assert!(shown(&rt, "export-quality-lossless") && shown(&rt, "export-depth-na"));
    tap(&mut rt, "export-format-jxl");
    assert!(shown(&rt, "export-quality-lossless") && shown(&rt, "export-depth-high"));
    tap(&mut rt, "export-format-avif");
    assert!(!shown(&rt, "export-quality-lossless"));
    tap(&mut rt, "export-depth-high");
    assert_eq!(
        rt.state.export_form.panel.as_ref().unwrap().choice.depth,
        BitDepthChoice::High
    );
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
        rt.state
            .export_form
            .panel
            .as_ref()
            .unwrap()
            .choice
            .effective_space(),
        ExportSpace::Srgb
    );
    let f = press_export(&mut rt);
    assert_eq!(
        (f.name.as_str(), f.mime.as_str()),
        ("test.heic", "image/heic")
    );
    assert_eq!(&f.bytes[4..12], b"ftypheic");
    let i420 = u32::from_le_bytes(f.bytes[12..16].try_into().unwrap());
    assert_eq!(i420, 320 * 200 * 3 / 2);
}

#[test]
fn sizes_take_a_preset_or_a_typed_long_edge_and_never_enlarge() {
    let mut rt = opened();
    tap(&mut rt, "export");
    tap(&mut rt, "export-format-png");
    tap(&mut rt, "export-size-4096");
    let f = press_export(&mut rt);
    let img = image::load_from_memory(&f.bytes).unwrap();
    assert_eq!((img.width(), img.height()), (320, 200));
    tap(&mut rt, "export");
    tap(&mut rt, "export-format-png");
    tap(&mut rt, "export-size-custom");
    assert!(shown(&rt, "export-size-field"));
    rt.update(|s, _| s.export_form.edge = Some(TextEdit::new("160")));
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
    let choice = |rt: &Runtime<State>| rt.state.export_form.panel.as_ref().unwrap().choice.sharpen;
    assert_eq!(
        choice(&rt),
        SharpenChoice::On(SharpenMedium::MattePaper, SharpenAmount::Standard)
    );
    tap(&mut rt, "export-amount-high");
    tap(&mut rt, "export-sharpen-screen");
    assert_eq!(
        choice(&rt),
        SharpenChoice::On(SharpenMedium::Screen, SharpenAmount::High)
    );
    let f = press_export(&mut rt);
    assert!(f.bytes.starts_with(&[0xFF, 0xD8]));
    tap(&mut rt, "export");
    tap(&mut rt, "export-sharpen-off");
    assert_eq!(choice(&rt), SharpenChoice::Off);
}

#[test]
fn keep_location_is_per_export() {
    let mut rt = opened();
    tap(&mut rt, "export");
    tap(&mut rt, "export-location-on");
    assert!(
        rt.state
            .export_form
            .panel
            .as_ref()
            .unwrap()
            .choice
            .keep_location
    );
    press_export(&mut rt);
    assert!(!rt.state.settings.keep_location);
    tap(&mut rt, "export");
    assert!(
        !rt.state
            .export_form
            .panel
            .as_ref()
            .unwrap()
            .choice
            .keep_location
    );
}

#[test]
fn a_second_export_waits_for_the_first_and_says_so() {
    let mut rt = opened();
    let held = rt.state.engine.get().unwrap().hold_renders();
    crate::app_tests::export_now(&mut rt);
    assert!(rt.state.export_running());
    tap(&mut rt, "export");
    assert!(
        shown(&rt, "export-blocked"),
        "the panel says an export is running"
    );
    assert!(
        crate::app_tests::texts(&rt)
            .iter()
            .any(|t| t == "An export is still running")
    );
    tap(&mut rt, "export-go");
    assert!(
        rt.state.export_form.panel.is_some(),
        "Export did nothing: the panel stays"
    );
    drop(held);
    settle(&mut rt, "the first lands", |s| !s.export_running());
    rt.frame(0.0);
    assert!(!shown(&rt, "export-blocked"));
    let f = press_export(&mut rt);
    assert_eq!(exported_files(&rt).len(), 2, "{}", f.name);
}

#[test]
fn a_custom_size_that_isnt_one_says_why_and_blocks_export() {
    let mut rt = opened();
    tap(&mut rt, "export");
    tap(&mut rt, "export-size-custom");
    rt.update(|s, _| s.export_form.edge = Some(TextEdit::new("12a")));
    rt.frame(0.0);
    assert!(shown(&rt, "export-size-error"));
    assert!(shown(&rt, "export-blocked"));
    tap(&mut rt, "export-go");
    assert!(rt.state.export_form.panel.is_some(), "nothing exported");
    rt.update(|s, _| s.export_form.edge = Some(TextEdit::new("")));
    rt.frame(0.0);
    assert!(shown(&rt, "export-size-error"), "empty is no size either");
    rt.update(|s, _| s.export_form.edge = Some(TextEdit::new("9")));
    rt.frame(0.0);
    assert!(shown(&rt, "export-size-error"), "below 16 px");
    rt.update(|s, _| s.export_form.edge = Some(TextEdit::new("100")));
    rt.frame(0.0);
    assert!(!shown(&rt, "export-size-error") && !shown(&rt, "export-blocked"));
    let f = press_export(&mut rt);
    let img = image::load_from_memory(&f.bytes).unwrap();
    assert_eq!(img.width(), 100);
}

#[test]
fn a_typed_extension_is_not_doubled() {
    let mut rt = opened();
    tap(&mut rt, "export");
    tap(&mut rt, "export-format-png");
    rt.update(|s, _| s.export_form.name = TextEdit::new("beach.jpg"));
    assert_eq!(press_export(&mut rt).name, "beach.png");
}

#[test]
fn the_panel_fits_a_320_point_window() {
    let mut rt = crate::app_tests::opened_at((320.0, 640.0));
    rt.state
        .lib
        .media
        .exports()
        .unwrap()
        .heic
        .store(true, std::sync::atomic::Ordering::SeqCst);
    tap(&mut rt, "export");
    tap(&mut rt, "export-sharpen-glossy");
    tap(&mut rt, "export-size-custom");
    rt.frame(0.0);
    let panel = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(crate::export_ui::keys::EXPORT_PANEL))
        .unwrap();
    assert!(
        panel.rect[0] >= 0.0 && panel.rect[0] + panel.rect[2] <= 320.0,
        "{:?}",
        panel.rect
    );
    for e in rt.elements() {
        if !e.path.starts_with(&panel.path) || e.exiting {
            continue;
        }
        let r = e.rect;
        assert!(
            r[0] >= panel.rect[0] - 0.5 && r[0] + r[2] <= panel.rect[0] + panel.rect[2] + 0.5,
            "{:?} ({:?}) sticks out of the panel: {r:?}",
            e.key,
            e.text
        );
        assert!(!e.text_cut, "{:?} is cut", e.text);
        if let (Some(t), false) = (e.text_size, e.wrap) {
            assert!(
                t[0] <= r[2] + 1.5,
                "{:?} is wider than its box: {t:?} in {r:?}",
                e.text
            );
        }
    }
}

fn camera_jpeg_with_exif(tiff: &[u8]) -> Vec<u8> {
    use image::ImageEncoder;
    let photo = image::RgbImage::from_fn(40, 30, |x, y| {
        image::Rgb([(x * 7) as u8, (y * 5) as u8, 90])
    });
    let mut file = Vec::new();
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut file, 90);
    encoder.set_exif_metadata(tiff.to_vec()).unwrap();
    encoder.encode_image(&photo).unwrap();
    file
}

#[test]
fn a_jpeg_export_carries_the_originals_exif() {
    let mut rt = opened();
    let photo = camera_jpeg_with_exif(&crate::exif::tests::sample_tiff());
    crate::app_tests::open_via(&mut rt, "camera.jpg", photo);
    settle(&mut rt, "the camera JPEG opens", |s| {
        s.session.photo.name == "camera.jpg" && crate::app_tests::idle(s)
    });
    tap(&mut rt, "export");
    tap(&mut rt, "export-format-jpg");
    let f = press_export(&mut rt);
    assert_eq!(f.mime, "image/jpeg");
    assert!(crate::exif::jpeg_exif(&f.bytes).is_some());
    assert_eq!(toast_text(&rt.state), "Exported camera.jpg to Prism album");
}

#[test]
fn the_export_rules_say_per_format_what_applies_and_why_not() {
    use crate::export::{ExportChoice, ExportQuality};
    use crate::export_ui::ExportRules;
    for format in FileFormat::ALL {
        let c = ExportChoice {
            format,
            quality: ExportQuality::Lossless,
            ..Default::default()
        };
        let rules = ExportRules::of(&c, true);
        match &rules.quality {
            Ok(q) => {
                assert!(format.lossy());
                assert_eq!(
                    q.offered.contains(&ExportQuality::Lossless),
                    format.has_lossless()
                );
                assert_eq!(
                    q.shown == ExportQuality::Lossless,
                    format.has_lossless(),
                    "{format:?}: a lossless quality it lacks is shown as maximum"
                );
                let as_shown = ExportChoice {
                    quality: q.shown,
                    ..c.clone()
                };
                assert_eq!(as_shown.encoder(), c.encoder(), "{format:?}");
            }
            Err(why) => assert!(
                !format.lossy() && why.contains("lossless"),
                "{format:?}: {why}"
            ),
        }
        assert_eq!(rules.high_depth.is_ok(), format.high_depth().is_some());
        assert_eq!(
            rules.space.is_err(),
            format == FileFormat::Heic,
            "only HEIC is sRGB only"
        );
        assert_eq!(
            rules.sharpening, None,
            "sharpening amounts apply only once sharpening is on"
        );
    }
    let without_heic = ExportRules::of(&ExportChoice::default(), false);
    assert!(
        !without_heic.formats.contains(&FileFormat::Heic),
        "HEIC only where it can be written"
    );
    let sharpened = ExportChoice {
        sharpen: SharpenChoice::On(SharpenMedium::ALL[0], SharpenAmount::Standard),
        ..Default::default()
    };
    assert_eq!(
        ExportRules::of(&sharpened, true).sharpening,
        Some((SharpenMedium::ALL[0], SharpenAmount::Standard))
    );
}
