use crate::common;
use common::*;
use prism_core::params::{ColorRamp, RampStop};
use prism_core::{Engine, Primaries, RenderScale, Size, WorkingSpace};

const TOOL: &str = "bitmvk.gradient_map";

fn ramp(stops: &[(f32, [f32; 3])]) -> ColorRamp {
    ColorRamp {
        stops: (stops.iter())
            .map(|&(pos, color)| RampStop { pos, color })
            .collect(),
    }
}

fn grey_shown_as(code: f32) -> [f32; 3] {
    [srgb_decode(code); 3]
}

fn mapped(eng: &Engine, colors: &[[f32; 3]], ramp: &ColorRamp) -> Vec<[f32; 3]> {
    wide_colors_through(eng, TOOL, colors, |p| p.set("ramp", ramp.clone()))
}

#[test]
fn the_default_ramp_leaves_every_grey_unchanged() {
    let eng = engine();
    let greys: Vec<[f32; 3]> = (-100..=40)
        .map(|eighths_of_a_stop| [0.18 * (eighths_of_a_stop as f32 / 8.0).exp2(); 3])
        .chain([[0.0; 3], [1.0; 3]])
        .collect();
    for (grey, out) in greys
        .iter()
        .zip(wide_colors_through(&eng, TOOL, &greys, |_| {}))
    {
        assert_near(out, *grey, 1e-3, "a grey");
    }
}

#[test]
fn the_default_ramp_turns_a_color_into_the_grey_of_its_luminance() {
    let eng = engine();
    let colors = random_wide_colors(6, 100);
    for (color, out) in colors
        .iter()
        .zip(rec2020_colors_through(&eng, TOOL, &colors, |_| {}))
    {
        assert_near(out, [rec2020_luminance(*color); 3], 2e-3, "a colour");
    }
}

#[test]
fn the_default_ramp_leaves_greys_unchanged_in_a_d50_working_space() {
    let eng = engine();
    let mut rec = flat_record(&eng, "ramp-d50", 0.18);
    rec.edit(eng.registry(), |rec| {
        rec.set_working(WorkingSpace {
            primaries: Primaries::PROPHOTO,
        })
    });
    push(&eng, &mut rec, TOOL, |_| {});
    let (pixels, _, _) = working_pixels(&eng, &rec, RenderScale::SOURCE);
    let [r, g, b, _] = pixels[0];
    assert_near([r, g, b], [0.18; 3], 1e-3, "a grey in ProPhoto");
}

#[test]
fn light_above_white_holds_the_last_stop_once_highlights_are_not_extended() {
    let eng = engine();
    let bright = [[2.0; 3], [16.0; 3]];
    let held = wide_colors_through(&eng, TOOL, &bright, |p| p.set("extend_highlights", false));
    for out in held {
        assert_near(out, [1.0; 3], 1e-4, "held at white");
    }
}

#[test]
fn extended_highlights_keep_the_color_of_the_last_stop() {
    let eng = engine();
    let amber = srgb_to_wide([1.0, 0.32, 0.045]);
    let to_amber = ramp(&[(0.0, [0.0; 3]), (1.0, amber)]);
    let out = mapped(&eng, &[[1.0; 3], [4.0; 3]], &to_amber);
    assert_near(out[0], amber, 1e-3, "at white");
    assert_near(
        out[1],
        amber.map(|v| 4.0 * v),
        1e-3,
        "two stops above white",
    );
}

#[test]
fn red_to_cyan_keeps_some_color_in_the_middle_at_an_even_lightness() {
    let eng = engine();
    let red = srgb_to_wide([1.0, 0.0, 0.0]);
    let cyan = srgb_to_wide([0.0, 1.0, 1.0]);
    let red_to_cyan = ramp(&[(0.0, red), (1.0, cyan)]);
    let middle = mapped(&eng, &[grey_shown_as(0.5)], &red_to_cyan)[0];
    let [lightness, chroma, _] = wide_oklch(middle);
    assert!(chroma > 0.04, "{middle:?} has only {chroma} of chroma");
    let flat_grey = oklab([srgb_decode(188.0 / 255.0); 3])[0];
    assert!(
        (lightness - flat_grey).abs() > 0.01,
        "{lightness} is the lightness of the #bcbcbc a linear ramp crosses"
    );
}

#[test]
fn a_map_never_gets_more_colorful_than_the_stops_around_it() {
    let eng = engine();
    let stops = [
        (0.0, srgb_to_wide([0.01, 0.02, 0.08])),
        (0.3, srgb_to_wide([0.02, 0.2, 0.25])),
        (0.45, srgb_to_wide([0.6, 0.12, 0.03])),
        (1.0, srgb_to_wide([0.95, 0.85, 0.6])),
    ];
    let codes: Vec<f32> = (0..=255).map(|code| code as f32 / 255.0).collect();
    let greys: Vec<[f32; 3]> = codes.iter().map(|&code| grey_shown_as(code)).collect();
    let chroma = |rgb: [f32; 3]| wide_oklch(rgb)[1];
    for (code, out) in codes.iter().zip(mapped(&eng, &greys, &ramp(&stops))) {
        let next = stops.partition_point(|stop| stop.0 < *code).max(1);
        let most = chroma(stops[next - 1].1).max(chroma(stops[next].1));
        assert!(chroma(out) <= most + 1e-3, "{out:?} at {code}");
        assert!(lowest(out) >= 0.0, "{out:?} at {code}");
    }
}

#[test]
fn mapped_tiles_match_the_whole() {
    assert_tiles_render_like_the_whole(Size::new(96, 64), 32, RenderScale::SOURCE, |eng| {
        let size = Size::new(96, 64);
        let mut rec = wide_gamut_record(eng, "ramp-tiles", size, uv_ramp(size));
        push(eng, &mut rec, TOOL, |p| {
            p.set(
                "ramp",
                ramp(&[
                    (0.0, [0.01, 0.02, 0.08]),
                    (0.5, [0.5, 0.15, 0.05]),
                    (1.0, [0.95, 0.85, 0.6]),
                ]),
            );
            p.set("amount", 80.0f32);
        });
        rec
    });
}
