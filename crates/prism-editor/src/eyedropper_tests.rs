//! Headless tests of the eyedropper.

use super::*;
use crate::history::Dir;
use crate::masks::tests::{Rt, add, adjust, on_photo, photo_rect, rotate_photo, settled, tap_at};
use crate::tests::{
    close_panel, element_rect, idle, open_via, opened, photo_png2, settle, tap, toast_text,
};
use crate::{entries_before, write_param};
use prism_core::engine::ProbePoint;
use prism_core::params::ParamPath;
use rune::{FileHandle, Key, KeyEvent, TouchPhase};

fn has_key(rt: &Rt, key: &str) -> bool {
    rt.elements()
        .iter()
        .any(|e| e.key.as_deref() == Some(key) && !e.exiting)
}

fn steps(rt: &Rt) -> usize {
    rt.state.history.len(Dir::Undo)
}

/// Where the open instance's frame lies under `uv` of the photo.
fn frame_pos(rt: &Rt, id: InstanceId, uv: [f32; 2]) -> Pt {
    let map = mapping(&rt.state, id).unwrap();
    let (at, r) = (on_photo(rt, uv), photo_rect(rt));
    map.to_tool(rt.state.engine.as_ref().unwrap(), [at.0, at.1], r)
        .unwrap()
}

fn tap_photo(rt: &mut Rt, uv: [f32; 2]) {
    let at = on_photo(rt, uv);
    tap_at(rt, at);
}

fn probe(rt: &Rt, at: ProbePoint, pos: Pt) -> [f32; 3] {
    let s = &rt.state;
    let rgba = s
        .engine
        .as_ref()
        .unwrap()
        .probe(s.rec.as_ref().unwrap(), at, pos)
        .unwrap()
        .rgba;
    [rgba[0], rgba[1], rgba[2]]
}

fn close(a: [f32; 3], b: [f32; 3]) -> bool {
    (0..3).all(|c| (a[c] - b[c]).abs() < 0.03)
}

fn expose(rt: &mut Rt, ev: f32) {
    rt.update(|s, _| {
        let eng = s.engine.clone().unwrap();
        crate::add_tool(s, &ToolId::new("builtin.tone"));
        let id = s.selected.unwrap();
        s.edit(Quality::Final, |rec| {
            let path = ParamPath::parse("tone.exposure");
            eng.set_param(rec, id, &path, ParamValue::Float(ev))
                .unwrap();
        });
        s.set_selected(None);
    });
    settled(rt);
}

#[test]
fn the_light_is_found_again_wherever_it_lies() {
    // What a neutral surface looks like under (temp, tint), by the tool's own math.
    let working = WorkingSpace::default();
    let (temps, tints) = ((2000.0, 50000.0), (-150.0, 150.0));
    let neutral = Cct::NEUTRAL.xy();
    for (kelvin, tint) in [
        (3200.0, 0.0),
        (9500.0, 0.0),
        (5000.0, -18.0),
        (7000.0, 24.0),
        (30000.0, 5.0),
    ] {
        let m = working
            .to_xyz()
            .inverse()
            .unwrap()
            .mul(&bradford(neutral, Cct { kelvin, tint }.xy()))
            .mul(&working.to_xyz());
        let rgb = m.apply([0.3; 3]).map(|v| v as f32);
        let (t, n) = neutral_light(&working, rgb, neutral, temps, tints).unwrap();
        assert!(
            (f64::from(t) / kelvin - 1.0).abs() < 0.01,
            "{t} for {kelvin}"
        );
        assert!((f64::from(n) - tint).abs() < 0.5, "{n} for {tint}");
    }
    // Past what the sliders reach: the end of the Temp range, Tint measured there.
    let red = [0.6, 0.2, 0.01];
    let (t, n) = neutral_light(&working, red, neutral, temps, tints).unwrap();
    assert!((t - 2000.0).abs() < 1.0, "{t}");
    let (_, at_2000) = neutral_light(&working, red, neutral, (2000.0, 2000.0), tints).unwrap();
    assert!((n - at_2000).abs() < 1e-3, "{n} vs {at_2000}");
    // A magenta cast is a magenta light: Lightroom's negative tint.
    let (_, n) = neutral_light(&working, [0.5, 0.05, 0.5], neutral, temps, tints).unwrap();
    assert_eq!(n, -150.0);
}

#[test]
fn it_arms_and_disarms() {
    let mut rt = opened();
    tap(&mut rt, "tool-builtin.white_balance");
    settled(&mut rt);
    let id = rt.state.pending.as_ref().unwrap().id;
    let button = format!("eyedropper-{}-neutral", id.0);
    let r = element_rect(&rt, &button);
    assert!(r[2] >= 48.0 && r[3] >= 48.0, "a 48 dp touch area: {r:?}");
    assert!(!has_key(&rt, "eyedropper-input"));
    let is_on = |rt: &Rt| armed(&rt.state).is_some();
    tap(&mut rt, &button);
    assert!(is_on(&rt));
    element_rect(&rt, "eyedropper-input");
    tap(&mut rt, &button);
    assert!(!is_on(&rt), "its button again");
    tap(&mut rt, &button);
    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(1.0 / 60.0);
    assert!(!is_on(&rt), "Back");
    tap(&mut rt, &button);
    tap(&mut rt, "tool-builtin.tone");
    assert!(!is_on(&rt), "another tool");
    tap(&mut rt, "tool-builtin.white_balance");
    rt.frame(1.0 / 60.0);
    assert!(!is_on(&rt));
    tap(&mut rt, &button);
    close_panel(&mut rt);
    rt.frame(1.0 / 60.0);
    assert!(!is_on(&rt), "its panel closed");
    assert!(rt.state.rec.as_ref().unwrap().stack.is_empty());
    // Other controls have no button: an ordinary color is mixed, an ordinary slider dragged.
    tap(&mut rt, "tool-builtin.tone");
    settled(&mut rt);
    assert!(!rt.elements().iter().any(|e| {
        e.key
            .as_deref()
            .is_some_and(|k| k.starts_with("eyedropper-"))
            && !e.exiting
    }));
}

#[test]
fn while_armed_one_finger_samples_and_two_still_zoom() {
    let mut rt = opened();
    tap(&mut rt, "tool-builtin.white_balance");
    rt.update(|s, _| {
        let aspect = s.preview_aspect();
        s.zoom.zoom_at(2.0, [150.0, 150.0], aspect, s.frame_px);
        s.schedule_zoom_tiles(Quality::Final);
    });
    settled(&mut rt);
    let id = rt.state.pending.as_ref().unwrap().id;
    tap(&mut rt, &format!("eyedropper-{}-neutral", id.0));
    let p = element_rect(&rt, "preview");
    let c = (p[0] + p[2] * 0.5, p[1] + p[3] * 0.5);
    let (zoom, pan) = (rt.state.zoom.zoom, rt.state.zoom.pan);

    // A second finger drops the sample and pinches; it stays armed, and nothing is picked.
    rt.touch(1, TouchPhase::Started, c.0, c.1, 0.0);
    rt.frame(1.0 / 60.0);
    rt.touch(1, TouchPhase::Moved, c.0 + 12.0, c.1, 0.02);
    rt.frame(1.0 / 60.0);
    element_rect(&rt, "eyedropper-loupe");
    assert_eq!(
        (rt.state.zoom.zoom, rt.state.zoom.pan),
        (zoom, pan),
        "no pan"
    );
    rt.touch(2, TouchPhase::Started, c.0 + 60.0, c.1, 0.04);
    rt.frame(1.0 / 60.0);
    assert!(armed(&rt.state).is_some_and(|a| a.sample.is_none()));
    rt.touch(1, TouchPhase::Moved, c.0 - 40.0, c.1, 0.06);
    rt.touch(2, TouchPhase::Moved, c.0 + 90.0, c.1, 0.08);
    rt.frame(1.0 / 60.0);
    rt.touch(2, TouchPhase::Ended, c.0 + 90.0, c.1, 0.1);
    rt.touch(1, TouchPhase::Ended, c.0 - 40.0, c.1, 0.12);
    rt.frame(1.0 / 60.0);
    settled(&mut rt);
    assert!(rt.state.zoom.zoom > zoom, "the two fingers zoomed");
    assert!(armed(&rt.state).is_some());
    assert!(rt.state.pending.is_some() && steps(&rt) == 0);

    // Dragging moves the point, with its color in the loupe; lifting picks there, once.
    let (zoom, pan) = (rt.state.zoom.zoom, rt.state.zoom.pan);
    rt.pointer_down(c.0, c.1);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(c.0 + 30.0, c.1 + 10.0);
    settle(&mut rt, "its color", |s| {
        armed(s)
            .and_then(|a| a.sample.as_ref())
            .is_some_and(|s| s.rgb.is_some())
    });
    rt.pointer_up(c.0 + 30.0, c.1 + 10.0);
    rt.frame(1.0 / 60.0);
    settled(&mut rt);
    assert_eq!((rt.state.zoom.zoom, rt.state.zoom.pan), (zoom, pan));
    assert_eq!(
        rt.state.selected,
        Some(id),
        "the pick committed the pending instance"
    );
    assert_eq!(steps(&rt), 1);
    assert!(armed(&rt.state).is_none(), "one pick per arming");

    // Two quick taps do not zoom while armed. Each pick disarms, so re-arm before the second:
    // an unarmed tap on the photo would (correctly) schedule hiding the controls.
    for _ in 0..2 {
        tap(&mut rt, &format!("eyedropper-{}-neutral", id.0));
        tap_at(&mut rt, c);
    }
    assert!(
        rt.state.pending_chrome_toggle.is_none() && !rt.state.chrome_hidden,
        "picks never hide the controls"
    );
    settled(&mut rt);
    let p = element_rect(&rt, "preview");
    let outside = (p[0] + 2.0, p[1] + 2.0);
    assert_eq!(rt.state.zoom.zoom, zoom);
    // Off the photo there is nothing to pick.
    rt.update(|s, _| {
        s.zoom.reset();
        s.finish_unzoom();
    });
    settled(&mut rt);
    let before = steps(&rt);
    tap(&mut rt, &format!("eyedropper-{}-neutral", id.0));
    tap_at(&mut rt, outside);
    settled(&mut rt);
    assert!(armed(&rt.state).is_some());
    assert_eq!(steps(&rt), before);
}

#[test]
fn ranges_pick_what_the_mask_sees_even_when_it_is_off() {
    let mut rt = opened();
    expose(&mut rt, 0.5);
    rotate_photo(&mut rt);
    let id = add(&mut rt, "builtin.mask.color");
    assert!(armed(&rt.state).is_some(), "armed right after it is added");
    let (mask, _) = crate::masks::layer(rt.state.rec.as_ref().unwrap(), id).unwrap();
    let mask = mask.id;
    let uv = [0.62, 0.4];
    let at = on_photo(&rt, uv);
    let pos = frame_pos(&rt, id, uv);
    let want = probe(&rt, ProbePoint::Before(mask), pos);
    rt.update(|s, _| crate::toggle_entry(s, mask));
    settled(&mut rt);
    let before = steps(&rt);
    tap_at(&mut rt, at);
    settled(&mut rt);
    let color = |rt: &Rt| -> [f32; 3] {
        rt.state
            .find_instance(id)
            .unwrap()
            .params
            .get("color")
            .unwrap()
    };
    assert!(close(color(&rt), want), "{:?} vs {want:?}", color(&rt));
    assert_eq!(steps(&rt), before + 1, "one step");

    // Unarmed, a tap is the photo's own.
    let picked = color(&rt);
    tap_photo(&mut rt, [0.2, 0.2]);
    settled(&mut rt);
    assert_eq!(color(&rt), picked);
    let twice = on_photo(&rt, [0.5, 0.5]);
    rt.frame(1.0);
    tap_at(&mut rt, twice);
    tap_at(&mut rt, twice);
    settled(&mut rt);
    assert!(rt.state.zoom.is_zoomed(), "a double tap zooms");
    rt.update(|s, _| {
        s.zoom.reset();
        s.finish_unzoom();
        crate::toggle_entry(s, mask);
    });
    settled(&mut rt);

    let id = crate::masks::tests::add_layer_of(&mut rt, "builtin.mask.luminance");
    // Its panel is as tall as its rows, so the photo may have moved.
    rt.frame(1.0);
    let at = on_photo(&rt, uv);
    let range = |rt: &Rt| -> RangeVal {
        rt.state
            .find_instance(id)
            .unwrap()
            .params
            .get("range")
            .unwrap()
    };
    let width = range(&rt).hi - range(&rt).lo;
    tap_at(&mut rt, at);
    settled(&mut rt);
    let r = range(&rt);
    let mid = tone(&rt.state.rec.as_ref().unwrap().working, want);
    assert!(((r.lo + r.hi) * 0.5 - mid).abs() < 0.03, "{r:?} {mid}");
    // At either end the range moves over without narrowing.
    for mid in [0.0, 1.0, 0.5] {
        let r = centred(r, mid);
        assert!((r.hi - r.lo - width).abs() < 1e-5, "{r:?}");
        assert!(r.lo >= 0.0 && r.hi <= 1.0 + 1e-6, "{r:?}");
    }
    // Its button arms it again, and undo takes the pick back.
    let key = format!("eyedropper-{}-range", id.0);
    let b = element_rect(&rt, &key);
    assert!(
        b[0] + b[2] <= 390.0 && b[2] >= 48.0 && b[3] >= 48.0,
        "{b:?}"
    );
    tap(&mut rt, &key);
    assert!(armed(&rt.state).is_some());
    tap(&mut rt, "undo");
    settled(&mut rt);
    assert_ne!(range(&rt), r);
}

/// A flat photo of one sRGB color.
fn flat(rgb: [u8; 3]) -> Vec<u8> {
    let img = image::RgbImage::from_pixel(96, 64, image::Rgb(rgb));
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

fn open_flat(rt: &mut Rt, name: &str, rgb: [u8; 3]) {
    rt.update(|s, _| s.open(FileHandle::from_bytes(name, flat(rgb))));
    settle(rt, "flat photo", |s| {
        s.has_preview && idle(s) && s.name == name
    });
}

fn assert_neutral(rgb: [f32; 3], what: &str) {
    let max = rgb.iter().copied().fold(0.0, f32::max);
    let min = rgb.iter().copied().fold(f32::MAX, f32::min);
    assert!(min > 0.0 && max / min < 1.02, "{what}: {rgb:?}");
}

/// The overlay's alpha at `uv` of the photo.
fn alpha_at(img: &(u32, u32, Vec<u8>), uv: [f32; 2]) -> f32 {
    let (w, h, px) = img;
    let x = ((uv[0] * *w as f32) as usize).min(*w as usize - 1);
    let y = ((uv[1] * *h as f32) as usize).min(*h as usize - 1);
    f32::from(px[(y * *w as usize + x) * 4 + 3])
}

/// Mean difference of two overlays' alpha over a grid of the photo, 0..255.
fn overlay_diff(a: &(u32, u32, Vec<u8>), b: &(u32, u32, Vec<u8>)) -> f32 {
    let n = 40;
    let mut sum = 0.0;
    for i in 0..n {
        for j in 0..n {
            let uv = [(i as f32 + 0.5) / n as f32, (j as f32 + 0.5) / n as f32];
            sum += (alpha_at(a, uv) - alpha_at(b, uv)).abs();
        }
    }
    sum / (n * n) as f32
}

/// Whether the last preview asked for is that of the newest sample's color.
fn preview_is_newest(s: &State) -> bool {
    let Some(a) = armed(s) else { return false };
    let (Some(x), Pick::Param(path)) = (&a.sample, &a.pick) else {
        return false;
    };
    let (Some(rgb), Some(current)) = (x.rgb, current_value(s, a.id, path)) else {
        return false;
    };
    let working = s.rec.as_ref().unwrap().working;
    !x.dirty && x.previewed == picked(current, &working, rgb).and_then(|v| preview_key(&v))
}

/// Settles with the finger still down: every sample and the preview of the newest have landed.
fn previewed(rt: &mut Rt) {
    for _ in 0..3 {
        settle(rt, "the preview", |s| {
            !is_busy(s) && masks::preview_rev(s).is_some() && preview_is_newest(s)
        });
        rt.frame(1.0 / 60.0);
    }
}

#[test]
fn a_mask_layer_previews_the_pick_under_the_finger() {
    // Larger than the preview's resolution, so that the preview is the rough one.
    let big = {
        let img = image::RgbImage::from_fn(1280, 800, |x, y| {
            image::Rgb([(x * 255 / 1279) as u8, (y * 255 / 799) as u8, 120])
        });
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    };
    for tool in ["builtin.mask.luminance", "builtin.mask.color"] {
        let mut rt = opened();
        open_via(&mut rt, "big.png", big.clone());
        settle(&mut rt, "the big photo", |s| {
            s.has_preview && idle(s) && s.name == "big.png"
        });
        let id = add(&mut rt, tool);
        assert!(armed(&rt.state).is_some());
        settled(&mut rt);
        let params = rt.state.find_instance(id).unwrap().params.clone();
        let (before, history) = (masks::overlay_rgba(&rt.state).unwrap(), steps(&rt));

        // While the finger is down the overlay shows the pick it would make; nothing is written.
        let (from, to) = (on_photo(&rt, [0.2, 0.2]), on_photo(&rt, [0.9, 0.85]));
        rt.pointer_down(from.0, from.1);
        rt.frame(1.0 / 60.0);
        rt.pointer_move(to.0, to.1);
        rt.frame(1.0 / 60.0);
        previewed(&mut rt);
        let preview = masks::overlay_rgba(&rt.state).unwrap();
        assert!(has_key(&rt, "mask-overlay"));
        assert!(
            overlay_diff(&preview, &before) > 10.0,
            "{tool}: the preview shows the pick"
        );
        assert_eq!(rt.state.find_instance(id).unwrap().params, params);
        assert_eq!(
            steps(&rt),
            history,
            "nothing committed while the finger is down"
        );

        // Lifting picks there: one step, and the precise overlay agrees with the rough one.
        rt.pointer_up(to.0, to.1);
        rt.frame(1.0 / 60.0);
        settled(&mut rt);
        assert_eq!(
            masks::preview_rev(&rt.state),
            None,
            "the real overlay replaced it"
        );
        assert_eq!(steps(&rt), history + 1);
        let committed = masks::overlay_rgba(&rt.state).unwrap();
        assert!(committed.0 > preview.0, "the committed overlay is finer");
        let d = overlay_diff(&preview, &committed);
        assert!(d < 6.0, "{tool}: preview and pick differ by {d}");

        // Lifting off the photo picks nothing and puts the preview away.
        tap(
            &mut rt,
            &format!(
                "eyedropper-{}-{}",
                id.0,
                if tool.ends_with("color") {
                    "color"
                } else {
                    "range"
                }
            ),
        );
        let params = rt.state.find_instance(id).unwrap().params.clone();
        let outside = {
            let p = element_rect(&rt, "preview");
            (p[0] + 2.0, p[1] + 2.0)
        };
        let back = on_photo(&rt, [0.2, 0.2]);
        rt.pointer_down(back.0, back.1);
        rt.frame(1.0 / 60.0);
        previewed(&mut rt);
        let shown = masks::overlay_rgba(&rt.state).unwrap();
        // Off the photo the preview goes; back over the same color it comes again.
        rt.pointer_move(outside.0, outside.1);
        rt.frame(1.0 / 60.0);
        assert_eq!(masks::preview_rev(&rt.state), None, "{tool}: off the photo");
        assert_eq!(masks::overlay_rgba(&rt.state).unwrap(), committed);
        rt.pointer_move(back.0, back.1);
        rt.frame(1.0 / 60.0);
        previewed(&mut rt);
        assert_eq!(
            masks::overlay_rgba(&rt.state).unwrap(),
            shown,
            "{tool}: back on it"
        );
        rt.pointer_move(outside.0, outside.1);
        rt.frame(1.0 / 60.0);
        rt.pointer_up(outside.0, outside.1);
        rt.frame(1.0 / 60.0);
        settled(&mut rt);
        assert_eq!(masks::preview_rev(&rt.state), None);
        assert_eq!(rt.state.find_instance(id).unwrap().params, params);
        let now = masks::overlay_rgba(&rt.state).unwrap();
        assert_eq!(now, committed, "back to the mask as it is");
    }
}

#[test]
fn the_pick_preview_shows_in_place_of_the_overlay() {
    let mut rt = opened();
    let id = add(&mut rt, "builtin.mask.luminance");
    settled(&mut rt);
    assert!(armed(&rt.state).is_some());
    // A selected layer always shows its mask's overlay (the overlay toggle cannot turn it off).
    let own = masks::overlay_rgba(&rt.state);
    assert!(own.is_some(), "the overlay is on");
    let history = steps(&rt);
    let at = on_photo(&rt, [0.9, 0.85]);
    rt.pointer_down(at.0, at.1);
    rt.frame(1.0 / 60.0);
    previewed(&mut rt);
    assert!(
        masks::overlay_rgba(&rt.state).is_some(),
        "the preview shows anyway"
    );
    assert!(has_key(&rt, "mask-overlay"));
    rt.pointer_up(at.0, at.1);
    rt.frame(1.0 / 60.0);
    settled(&mut rt);
    assert_eq!(steps(&rt), history + 1, "picked");
    assert_eq!(
        masks::preview_rev(&rt.state),
        None,
        "put away after the lift"
    );
    assert!(
        masks::overlay_rgba(&rt.state).is_some(),
        "the mask's own again"
    );
    assert_ne!(masks::overlay_rgba(&rt.state), own, "of the picked layer");
    assert!(rt.state.find_instance(id).is_some());
}

#[test]
fn a_jittery_finger_starts_few_previews() {
    let mut rt = opened();
    add(&mut rt, "builtin.mask.luminance");
    let at = on_photo(&rt, [0.7, 0.6]);
    rt.pointer_down(at.0, at.1);
    rt.frame(1.0 / 60.0);
    // A second of a finger trembling by a point either way.
    for i in 0..60 {
        let dx = if i % 2 == 0 { 1.0 } else { -1.0 };
        rt.pointer_move(at.0 + dx, at.1);
        rt.frame(1.0 / 60.0);
        std::thread::sleep(std::time::Duration::from_millis(16));
    }
    previewed(&mut rt);
    let n = rt.state.eyedropper.previews;
    assert!((1..=12).contains(&n), "{n} previews");
    rt.pointer_up(at.0, at.1);
    rt.frame(1.0 / 60.0);
    settled(&mut rt);
}

#[test]
fn white_balance_makes_the_picked_pixel_neutral() {
    let mut rt = opened();
    let casts = [
        ("warm", [190, 150, 110]),
        ("cool", [125, 140, 165]),
        ("green", [132, 140, 130]),
        ("magenta", [148, 136, 146]),
    ];
    for (name, rgb) in casts {
        open_flat(&mut rt, name, rgb);
        tap(&mut rt, "tool-builtin.white_balance");
        settled(&mut rt);
        let id = rt.state.pending.as_ref().unwrap().id;
        tap(&mut rt, &format!("eyedropper-{}-neutral", id.0));
        let uv = [0.5, 0.5];
        let pos = frame_pos(&rt, id, uv);
        tap_photo(&mut rt, uv);
        settled(&mut rt);
        assert_eq!(steps(&rt), 1, "{name}: Temp and Tint are one step");
        assert_neutral(probe(&rt, ProbePoint::After(id), pos), name);
        // What it renders is what it measures: picking the result again changes nothing much.
        let px = rt
            .state
            .preview
            .with_rgba(|_, _, px| [px[0], px[1], px[2]])
            .unwrap();
        assert!(px.iter().all(|c| c.abs_diff(px[1]) <= 2), "{name}: {px:?}");
        tap(&mut rt, "undo");
        settled(&mut rt);
        assert!(rt.state.rec.as_ref().unwrap().stack.is_empty());
    }
    // A cast past the sliders' ends goes as far as they do: a green light, Lightroom's
    // positive Tint.
    open_flat(&mut rt, "very green", [30, 200, 30]);
    tap(&mut rt, "tool-builtin.white_balance");
    settled(&mut rt);
    let id = rt.state.pending.as_ref().unwrap().id;
    tap(&mut rt, &format!("eyedropper-{}-neutral", id.0));
    tap_photo(&mut rt, [0.5, 0.5]);
    settled(&mut rt);
    let tint = crate::current_scalar(&rt.state, id, &[Seg::Key("tint".into())]);
    assert_eq!(tint, Some(150.0));
    for (name, rgb) in [("dark", [1, 1, 2]), ("clipped", [255, 250, 240])] {
        open_flat(&mut rt, name, rgb);
        tap(&mut rt, "tool-builtin.white_balance");
        settled(&mut rt);
        let id = rt.state.pending.as_ref().unwrap().id;
        tap(&mut rt, &format!("eyedropper-{}-neutral", id.0));
        tap_photo(&mut rt, [0.5, 0.5]);
        settle(&mut rt, "its answer", |s| !is_busy(s) && s.toast.is_some());
        assert!(
            toast_text(&rt.state).contains("to pick"),
            "{}",
            toast_text(&rt.state)
        );
        let rec = rt.state.rec.as_ref().unwrap();
        assert!(
            rec.stack.is_empty() && steps(&rt) == 0,
            "{name}: {:?}",
            rec.stack
        );
    }
}

#[test]
fn white_balance_picks_its_own_input_in_the_stack_and_in_a_mask() {
    let mut rt = opened();
    // Above an exposure, rotated and zoomed.
    tap(&mut rt, "tool-builtin.white_balance");
    let id = rt.state.pending.as_ref().unwrap().id;
    rt.update(|s, _| {
        let path = [Seg::Key("temperature".into())];
        write_param(s, id, &path, Quality::Final, |v| {
            *v = ParamValue::Float(4000.0)
        });
        s.set_selected(None);
    });
    rotate_photo(&mut rt);
    rt.update(|s, _| {
        s.set_selected(Some(id));
        let aspect = s.preview_aspect();
        s.zoom.zoom_at(2.0, [150.0, 150.0], aspect, s.frame_px);
        s.schedule_zoom_tiles(Quality::Final);
    });
    settled(&mut rt);
    let p = element_rect(&rt, "preview");
    let at = (p[0] + p[2] * 0.55, p[1] + p[3] * 0.5);
    let pos = mapping(&rt.state, id)
        .unwrap()
        .to_tool(
            rt.state.engine.as_ref().unwrap(),
            [at.0, at.1],
            photo_rect(&rt),
        )
        .unwrap();
    tap(&mut rt, &format!("eyedropper-{}-neutral", id.0));
    tap_at(&mut rt, at);
    settled(&mut rt);
    // The test photo is a fine gradient: the sample averages a few of its pixels.
    let out = probe(&rt, ProbePoint::After(id), pos);
    let input = probe(&rt, ProbePoint::Before(id), pos);
    let spread = |c: [f32; 3]| {
        c.iter().copied().fold(0.0, f32::max) / c.iter().copied().fold(f32::MAX, f32::min)
    };
    let working = rt.state.rec.as_ref().unwrap().working;
    let neutral = Cct::NEUTRAL.xy();
    let (t, n) =
        neutral_light(&working, input, neutral, (2000.0, 50000.0), (-150.0, 150.0)).unwrap();
    let get = |key: &str| crate::current_scalar(&rt.state, id, &[Seg::Key(key.into())]).unwrap();
    assert!(
        (get("temperature") / t - 1.0).abs() < 0.12,
        "{} {t}",
        get("temperature")
    );
    assert!((get("tint") - n).abs() < 6.0, "{} {n}", get("tint"));
    assert!(spread(out) < spread(input), "{out:?} {input:?}");
    rt.update(|s, _| {
        s.zoom.reset();
        s.finish_unzoom();
        s.set_selected(None);
    });
    settled(&mut rt);

    // In a mask: what the mask gets, and the tools below it there.
    add(&mut rt, "builtin.mask.radial");
    let mask = adjust(&mut rt);
    expose(&mut rt, 0.7);
    tap(&mut rt, "tool-builtin.white_balance");
    settled(&mut rt);
    let id = rt.state.pending.as_ref().unwrap().id;
    let s = &rt.state;
    let before = entries_before(
        s.rec.as_ref().unwrap(),
        s.find_instance(id).unwrap(),
        s.pending_place(id),
    );
    // White Balance goes on top in the mask: it sees the photo's stack below the mask
    // (its own White Balance and the Geometry) and the mask's Tone.
    assert!(before.iter().all(|e| e.id() != mask));
    assert_eq!(before.len(), 3, "{before:?}");
    tap(&mut rt, &format!("eyedropper-{}-neutral", id.0));
    tap_photo(&mut rt, [0.5, 0.5]);
    settled(&mut rt);
    let entries = &crate::masks::find_stack(&rt.state.rec.as_ref().unwrap().stack, mask)
        .unwrap()
        .entries;
    assert_eq!(
        entries.last().map(|e| e.id()),
        Some(id),
        "the pick committed it into the mask"
    );
}

#[test]
fn answers_for_what_is_gone_are_dropped() {
    let mut rt = opened();
    let id = add(&mut rt, "builtin.mask.color");
    let tool = ToolId::new("builtin.mask.color");
    let at = on_photo(&rt, [0.5, 0.5]);
    let stale = |rt: &Rt| rt.state.eyedropper.epoch.load(Ordering::SeqCst);
    let epoch = stale(&rt);
    // Undo while the pick is on its way.
    rt.pointer_down(at.0, at.1);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(at.0, at.1);
    rt.update(|s, tx| crate::history::step(s, Dir::Undo, tx));
    settled(&mut rt);
    assert!(stale(&rt) > epoch);
    let gone = |rt: &Rt| rt.state.rec.as_ref().unwrap().find(id).is_none();
    assert!(gone(&rt));
    rt.update(|s, _| {
        apply(
            s,
            id,
            &tool,
            &Pick::Param(vec![Seg::Key("color".into())]),
            [0.1; 3],
        )
    });
    assert!(gone(&rt));
    // Its mask went with it: they were made as one step.
    assert!(rt.state.rec.as_ref().unwrap().stack.is_empty());

    // Another photo.
    tap(&mut rt, "mask-done");
    settled(&mut rt);
    tap(&mut rt, "tool-builtin.white_balance");
    let id = rt.state.pending.as_ref().unwrap().id;
    tap(&mut rt, &format!("eyedropper-{}-neutral", id.0));
    tap_at(&mut rt, at);
    open_via(&mut rt, "other.png", photo_png2());
    settle(&mut rt, "second photo", |s| {
        s.has_preview && idle(s) && s.name == "other.png"
    });
    settled(&mut rt);
    assert!(armed(&rt.state).is_none());
    assert!(rt.state.rec.as_ref().unwrap().stack.is_empty() && steps(&rt) == 0);
}

/// sRGB (255, 200, 150): red has clipped, though it reads well below 1 in the working space.
#[test]
fn a_clipped_channel_shows_in_rec709() {
    let working = WorkingSpace::default();
    let lin = |v: f32| ((v / 255.0 + 0.055) / 1.055).powf(2.4);
    let rgb = rgb_matrix(&Primaries::REC709, &working.primaries)
        .apply([255.0, 200.0, 150.0].map(|v| f64::from(lin(v))))
        .map(|v| v as f32);
    assert!(rgb[0] < NEUTRAL_MAX);
    assert!(max_709(&working, rgb) > NEUTRAL_MAX_709);
}

/// Gives the open photo an as-shot white, as a camera raw file has (same id, so the record
/// keeps pointing at it).
fn with_as_shot(rt: &mut Rt, as_shot: Cct) {
    rt.update(|s, _| {
        let eng = s.engine.clone().unwrap();
        let rec = s.rec.as_ref().unwrap();
        let size = eng.source_size(rec).unwrap();
        let mut img = prism_core::io::SourceImage::new(
            rec.source.id.clone(),
            rec.source.content_hash,
            size,
            Primaries::REC709,
            prism_core::io::SourcePixels::Rgb(vec![
                [0.3, 0.25, 0.2, 1.0];
                (size.w * size.h) as usize
            ]),
        );
        img.as_shot = Some(as_shot);
        eng.add_source(img).unwrap();
    });
    settled(rt);
}

fn wb_params(rt: &Rt, id: InstanceId) -> prism_core::Params {
    rt.state.find_instance(id).unwrap().params.clone()
}

/// On a photo with an as-shot white, As Shot shows its Temp and Tint without storing them;
/// moving one switches to Custom from what was shown, and the mode row switches back and forth.
#[test]
fn white_balance_shows_the_as_shot_white_and_switches_to_custom() {
    let mut rt = opened();
    with_as_shot(
        &mut rt,
        Cct {
            kelvin: 5210.0,
            tint: 12.0,
        },
    );
    tap(&mut rt, "tool-builtin.white_balance");
    settled(&mut rt);
    let id = rt.state.pending.as_ref().unwrap().id;
    let defaults = wb_params(&rt, id);
    let shown = |rt: &Rt, key: &str| crate::current_scalar(&rt.state, id, &[Seg::Key(key.into())]);
    assert_eq!(shown(&rt, "temperature"), Some(5210.0));
    assert_eq!(shown(&rt, "tint"), Some(12.0));
    assert!(!has_key(&rt, &format!("wb-relative-{}", id.0)));

    // A slider write, as a drag from the shown value makes.
    rt.update(|s, _| {
        set_param(
            s,
            id,
            &[Seg::Key("temperature".into())],
            4800.0,
            Quality::Final,
        )
    });
    settled(&mut rt);
    let p = wb_params(&rt, id);
    assert_eq!(p.get::<usize>("mode"), Some(1));
    assert_eq!(p.get::<f32>("temperature"), Some(4800.0));
    assert_eq!(p.get::<f32>("tint"), Some(12.0));

    // Back at the as-shot pair (a drag or a double-tap to the slider's as-shot default):
    // As Shot again, storing nothing.
    rt.update(|s, _| {
        set_param(
            s,
            id,
            &[Seg::Key("temperature".into())],
            5210.0,
            Quality::Final,
        )
    });
    settled(&mut rt);
    assert_eq!(wb_params(&rt, id), defaults, "Custom at the as-shot pair");
    // In As Shot that reset changes nothing and is no undo step.
    let before = steps(&rt);
    rt.update(|s, _| set_param(s, id, &[Seg::Key("tint".into())], 12.0, Quality::Final));
    settled(&mut rt);
    assert_eq!(wb_params(&rt, id), defaults, "no flip to Custom");
    assert_eq!(steps(&rt), before, "no edit recorded");

    rt.update(|s, _| {
        set_param(
            s,
            id,
            &[Seg::Key("temperature".into())],
            4800.0,
            Quality::Final,
        )
    });
    tap(&mut rt, &format!("wb-mode-{}-0", id.0));
    settled(&mut rt);
    assert_eq!(wb_params(&rt, id), defaults, "As Shot stores nothing");
    assert_eq!(shown(&rt, "temperature"), Some(5210.0));

    tap(&mut rt, &format!("wb-mode-{}-1", id.0));
    settled(&mut rt);
    let p = wb_params(&rt, id);
    assert_eq!(p.get::<usize>("mode"), Some(1));
    assert_eq!(p.get::<f32>("temperature"), Some(5210.0));
    assert_eq!(p.get::<f32>("tint"), Some(12.0));
    // Tapping the chosen option again keeps the values.
    rt.update(|s, _| set_param(s, id, &[Seg::Key("tint".into())], 30.0, Quality::Final));
    tap(&mut rt, &format!("wb-mode-{}-1", id.0));
    settled(&mut rt);
    assert_eq!(wb_params(&rt, id).get::<f32>("tint"), Some(30.0));
}

/// A file without an as-shot white keeps the relative values (6500 K / 0 = unchanged) and
/// says so.
#[test]
fn white_balance_notes_a_file_without_an_as_shot_white() {
    let mut rt = opened();
    tap(&mut rt, "tool-builtin.white_balance");
    settled(&mut rt);
    let id = rt.state.pending.as_ref().unwrap().id;
    assert!(has_key(&rt, &format!("wb-relative-{}", id.0)));
    let temp = [Seg::Key("temperature".into())];
    assert_eq!(crate::current_scalar(&rt.state, id, &temp), Some(6500.0));
    tap(&mut rt, &format!("wb-mode-{}-1", id.0));
    settled(&mut rt);
    let p = wb_params(&rt, id);
    assert_eq!(p.get::<usize>("mode"), Some(1));
    assert_eq!(p.get::<f32>("temperature"), Some(6500.0));
    assert_eq!(p.get::<f32>("tint"), Some(0.0));
}

/// The centre line `y` of element `key`.
fn mid_y(rt: &Rt, key: &str) -> f32 {
    let r = element_rect(rt, key);
    r[1] + r[3] * 0.5
}

fn fill_of(rt: &Rt, key: &str) -> Color {
    rt.elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(key) && !e.exiting)
        .unwrap_or_else(|| panic!("no element `{key}`"))
        .fill
}

/// The drawn button inside eyedropper `key`'s touch area.
fn face(key: &str) -> String {
    format!("{key}-face")
}

#[test]
fn eyedroppers_are_filled_buttons_beside_the_values_they_set() {
    let t = tok::theme(true);
    let mut rt = opened();

    // White Balance: a compact button beside the Temp value, which it sets (with Tint), in a
    // 48 dp touch area.
    tap(&mut rt, "tool-builtin.white_balance");
    settled(&mut rt);
    let id = rt.state.pending.as_ref().unwrap().id;
    let key = format!("eyedropper-{}-neutral", id.0);
    let temp = format!(
        "{}-value",
        crate::param_key(id, &[Seg::Key("temperature".into())])
    );
    let (b, v) = (element_rect(&rt, &face(&key)), element_rect(&rt, &temp));
    assert!(
        (mid_y(&rt, &face(&key)) - mid_y(&rt, &temp)).abs() < 1.0,
        "{b:?} {v:?}"
    );
    assert!(b[0] >= v[0] + v[2], "after the value: {b:?} {v:?}");
    assert_eq!((b[2], b[3]), (36.0, 26.0), "compact");
    let hit = element_rect(&rt, &key);
    assert!(hit[2] >= 48.0 && hit[3] >= 48.0, "touch area: {hit:?}");
    assert!(hit[0] >= v[0] + v[2], "clear of the value's: {hit:?} {v:?}");
    assert!(
        !has_key(&rt, &format!("neutral-{}", id.0)),
        "no row of its own"
    );
    assert_eq!(
        fill_of(&rt, &face(&key)),
        t.control_off,
        "filled like a button"
    );
    // The Temp value still opens its dialog, not the eyedropper.
    tap(&mut rt, &temp);
    assert!(rt.state.value_entry.is_some() && armed(&rt.state).is_none());
    tap(&mut rt, "value-entry-cancel");
    rt.frame(1.0);
    // The touch area's edge arms it.
    let (x, y) = (hit[0] + hit[2] - 2.0, hit[1] + 2.0);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0 / 60.0);
    assert!(armed(&rt.state).is_some(), "the touch area took the tap");
    // Off the button, so no hover tint is drawn over it.
    rt.pointer_move(1.0, 1.0);
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(
        fill_of(&rt, &face(&key)),
        tok::accent(0, true),
        "the accent while armed"
    );
    tap(&mut rt, &key);
    close_panel(&mut rt);
    settled(&mut rt);

    // Luminance Range: compact, in the range's label line, over the bar's right end.
    let lum = add(&mut rt, "builtin.mask.luminance");
    rt.update(|s, _| {
        disarm(s);
    });
    rt.frame(1.0 / 60.0);
    let key = format!("eyedropper-{}-range", lum.0);
    let bar = format!("{}-bar", crate::param_key(lum, &[Seg::Key("range".into())]));
    let (b, track) = (element_rect(&rt, &face(&key)), element_rect(&rt, &bar));
    // The bar's touch area reaches 8 dp above its track zone.
    let track_top = track[1] + 8.0;
    let bottom = b[1] + b[3];
    assert!(
        bottom <= track_top + 4.0,
        "in the label line: {b:?} {track:?}"
    );
    assert!(
        b[1] >= track_top - 30.0,
        "just above the bar: {b:?} {track:?}"
    );
    assert!(
        (b[0] + b[2] - (track[0] + track[2])).abs() < 1.0,
        "{b:?} {track:?}"
    );
    assert_eq!((b[2], b[3]), (36.0, 26.0), "compact");
    let hit = element_rect(&rt, &key);
    assert!(hit[2] >= 48.0 && hit[3] >= 48.0, "touch area: {hit:?}");
    // Its lower edge, over the bar's overhang, still arms it.
    let (x, y) = (b[0] + b[2] * 0.5, bottom - 1.0);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0 / 60.0);
    assert!(armed(&rt.state).is_some(), "the button took the tap");
    rt.update(|s, _| {
        disarm(s);
    });
    rt.frame(1.0 / 60.0);
    assert_eq!(fill_of(&rt, &face(&key)), t.control_off);

    // Color Range: a full button on the row showing the picked color, beside its Reset.
    let color = crate::masks::tests::add_layer_of(&mut rt, "builtin.mask.color");
    rt.update(|s, _| {
        disarm(s);
    });
    rt.frame(1.0 / 60.0);
    let path = [Seg::Key("color".into())];
    let key = format!("eyedropper-{}-{}", color.0, crate::seg_path(&path));
    let reset = format!("{}-reset", crate::param_key(color, &path));
    assert!((mid_y(&rt, &key) - mid_y(&rt, &reset)).abs() < 1.0);
    let b = element_rect(&rt, &key);
    assert!(b[2] >= 48.0 && b[3] >= 48.0, "{b:?}");
    assert_eq!(fill_of(&rt, &face(&key)), t.control_off);
}
