use crate::common;

use common::*;
use prism_core::Engine;
use prism_core::params::{HueZones, HueZonesShape};

const TOOL: &str = "bitmvk.color_harmony";
const LIGHTNESS: f32 = 0.55;
const CHROMA: f32 = 0.06;

fn every_degree() -> Vec<[f32; 3]> {
    (0..360)
        .map(|hue| wide_from_oklch([LIGHTNESS, CHROMA, hue as f32]))
        .collect()
}

fn harmonized(eng: &Engine, colors: &[[f32; 3]], zones: HueZones, amount: f32) -> Vec<[f32; 3]> {
    harmonized_with_skin(eng, colors, zones, amount, false)
}

fn harmonized_with_skin(
    eng: &Engine,
    colors: &[[f32; 3]],
    zones: HueZones,
    amount: f32,
    protect_skin: bool,
) -> Vec<[f32; 3]> {
    wide_colors_through(eng, TOOL, colors, |p| {
        p.set("zones", zones);
        p.set("amount", amount);
        p.set("protect_skin", protect_skin);
    })
}

fn at(shape: HueZonesShape, angle: f32) -> HueZones {
    HueZones { shape, angle }
}

fn hue_of_the_wheel(degrees: f32) -> f32 {
    let [r, g, b] = saturated_srgb(degrees).map(srgb_decode);
    oklch([r, g, b])[2]
}

fn saturated_srgb(hue: f32) -> [f32; 3] {
    [0.0, 120.0, 240.0].map(|peak| {
        let away = ((hue - peak + 180.0).rem_euclid(360.0) - 180.0).abs() / 60.0;
        (2.0 - away).clamp(0.0, 1.0)
    })
}

fn turned_forward(from: f32, to: f32) -> f32 {
    (to - from).rem_euclid(360.0)
}

fn is_inside(hue: f32, zones: HueZones) -> bool {
    const SLACK: f32 = 2.0;
    zones.zones().any(|zone| {
        let from = hue_of_the_wheel(zone.center_degrees - zone.width_degrees * 0.5) - SLACK;
        let to = hue_of_the_wheel(zone.center_degrees + zone.width_degrees * 0.5) + SLACK;
        turned_forward(from, hue) <= turned_forward(from, to)
    })
}

#[test]
fn at_full_amount_most_hues_land_in_the_zones_of_every_shape() {
    let eng = engine();
    let colors = every_degree();
    for shape in HueZonesShape::ALL {
        let zones = at(shape, 35.0);
        let before = (0..360).filter(|h| is_inside(*h as f32, zones)).count();
        let after = harmonized(&eng, &colors, zones, 100.0);
        let landed = after
            .iter()
            .filter(|c| is_inside(wide_oklch(**c)[2], zones))
            .count();
        let outside = 360 - before;
        let still_outside = 360 - landed;
        assert!(
            (still_outside as f32) < outside as f32 * 0.5,
            "{shape:?}: {still_outside} of {outside} hues stayed outside"
        );
    }
}

#[test]
fn neighbouring_hues_stay_neighbours_even_halfway_between_zones() {
    let eng = engine();
    let colors = every_degree();
    let step_before = CHROMA * 1f32.to_radians();
    for shape in HueZonesShape::ALL {
        for amount in [40.0, 100.0] {
            let after = harmonized(&eng, &colors, at(shape, 210.0), amount);
            for hue in 0..360 {
                let [here, next] = [hue, (hue + 1) % 360].map(|h: usize| wide_oklab(after[h]));
                let step = (here[1] - next[1]).hypot(here[2] - next[2]);
                assert!(
                    step < step_before * 4.5,
                    "{shape:?} at {amount}: a step of {step} at hue {hue}, {step_before} before"
                );
            }
        }
    }
}

#[test]
fn lightness_stays_and_only_colours_between_zones_lose_chroma() {
    let eng = engine();
    let colors = every_degree();
    let after = harmonized(&eng, &colors, at(HueZonesShape::Complementary, 0.0), 100.0);
    let mut palest = f32::MAX;
    for color in after {
        let [l, c, _] = wide_oklch(color);
        assert!((l - LIGHTNESS).abs() < 2e-3, "{l}");
        assert!(c < CHROMA + 1e-3, "{c}");
        palest = palest.min(c);
    }
    assert!((palest / CHROMA - 0.5).abs() < 0.05, "{palest}");
}

#[test]
fn amount_goes_part_of_the_way_and_nothing_moves_at_zero() {
    let eng = engine();
    let color = [wide_from_oklch([LIGHTNESS, CHROMA, 80.0])];
    let zones = at(HueZonesShape::Monochromatic, 0.0);
    let turned = |amount: f32| {
        let hue = wide_oklch(harmonized(&eng, &color, zones, amount)[0])[2];
        hue_difference(hue, 80.0).abs()
    };
    assert!(turned(0.0) < 0.1);
    assert!((turned(50.0) - turned(100.0) * 0.5).abs() < 0.5);
    assert!(turned(100.0) > 20.0);
}

#[test]
fn protected_skin_keeps_its_hue_while_a_strong_colour_of_that_hue_moves() {
    let eng = engine();
    let blue = at(HueZonesShape::Monochromatic, 210.0);
    let skin_tones = [[0.75, 0.07, 55.0], [0.55, 0.075, 50.0], [0.4, 0.05, 60.0]];
    let vivid_orange = [0.7, 0.2, 52.0];
    let turned = |lch: [f32; 3], protect: bool| {
        let after = harmonized_with_skin(&eng, &[wide_from_oklch(lch)], blue, 100.0, protect);
        hue_difference(wide_oklch(after[0])[2], lch[2]).abs()
    };
    for skin in skin_tones {
        let (kept, moved) = (turned(skin, true), turned(skin, false));
        assert!(kept < moved * 0.25, "{skin:?}: {kept} against {moved}");
    }
    let (kept, moved) = (turned(vivid_orange, true), turned(vivid_orange, false));
    assert!(
        (kept - moved).abs() < moved * 0.05,
        "{kept} against {moved}"
    );
}

#[test]
fn choosing_zones_while_the_amount_is_zero_starts_it() {
    use prism_core::param_path;
    use prism_core::tool::Caller;
    let registry = registry();
    let def = registry.tool(&prism_core::ToolId::new(TOOL)).unwrap();
    let mut p = def.default_params();
    let amount = |p: &prism_core::Params| p.at_as::<f32>(param_path!("amount")).unwrap();
    let mut choose = |angle: f32, p: &mut prism_core::Params| {
        let zones = at(HueZonesShape::Split, angle).into();
        def.apply_param(
            Caller::Gesture,
            p,
            &hook_ctx(1.0),
            param_path!("zones"),
            zones,
        )
        .unwrap();
    };
    choose(30.0, &mut p);
    assert_eq!(amount(&p), 50.0);
    p.set("amount", 80.0);
    choose(60.0, &mut p);
    assert_eq!(amount(&p), 80.0);
}
