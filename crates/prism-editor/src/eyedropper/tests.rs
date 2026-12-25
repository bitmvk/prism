use super::*;
use crate::app_tests::{
    close_panel, element_rect, idle, open_via, opened, photo_png2, settle, tap, toast_text,
};
use crate::geometry::StagePt;
use crate::geometry::StageRect;
use crate::history::Dir;
use crate::masks::tests::{
    Rt, add, add_picking, adjust, on_photo, photo_rect, rotate_photo, settled, tap_at,
};
use crate::{Change, Progress};
use crate::{entries_rendered_before, set_param, write_param};
use prism_core::RenderRequest;
use prism_core::color::{Cct, Primaries};

const LUMINANCE_SLIDER_TOP: f32 = 2.218_784;
use prism_core::params::ParamPath;
use prism_core::render::{Render, Stage, WorkingAt};
use prism_core::tool::Caller;
use rune::{FileHandle, Key, KeyEvent, TouchPhase};

fn has_key(rt: &Rt, key: &str) -> bool {
    rt.elements()
        .iter()
        .any(|e| e.key.as_deref() == Some(key) && !e.exiting)
}

fn steps(rt: &Rt) -> usize {
    rt.state.session.doc.history().len(Dir::Undo)
}

fn frame_pos(rt: &Rt, id: InstanceId, uv: [f32; 2]) -> Pt {
    let map = mapping(&rt.state, id).unwrap();
    let (at, r) = (on_photo(rt, uv), photo_rect(rt));
    map.to_tool(
        rt.state.engine.get().unwrap(),
        StagePt::new(at.0, at.1),
        StageRect::of_xywh(r),
    )
    .unwrap()
}

fn tap_photo(rt: &mut Rt, uv: [f32; 2]) {
    let at = on_photo(rt, uv);
    tap_at(rt, at);
}

fn sample(rt: &Rt, at: Stage, pos: Pt) -> [f32; 3] {
    let s = &rt.state;
    let (eng, rec) = (s.engine.get().unwrap(), s.session.doc.rec().unwrap());
    let whole = Render::preview(
        RenderRequest::full(RenderScale::SOURCE),
        prism_core::render::NEVER_STALE,
    );
    let (px, _) = eng.render(rec, &whole, WorkingAt(at)).unwrap();
    let long = eng.source_size(rec).unwrap().long_edge() as f32;
    let x = ((pos.x * long) as u32).min(px.size.w - 1);
    let y = ((pos.y * long) as u32).min(px.size.h - 1);
    let rgba = px.data[(y * px.size.w + x) as usize];
    [rgba[0], rgba[1], rgba[2]]
}

fn close(a: [f32; 3], b: [f32; 3]) -> bool {
    (0..3).all(|c| (a[c] - b[c]).abs() < 0.03)
}

fn expose(rt: &mut Rt, ev: f32) {
    rt.update(|s, _| {
        let eng = s.engine.cloned().unwrap();
        crate::add_tool(s, &ToolId::new("bitmvk.tone"));
        let id = s.open_committed_tool().unwrap();
        s.apply(Change::COMPLETED, |rec| {
            let path = param_path!("tone.exposure").clone();
            crate::choose_in_record(&eng, rec, id, &path, ParamValue::Float(ev)).unwrap();
        });
        s.close_the_tool();
    });
    settled(rt);
}

#[test]
fn it_arms_and_disarms() {
    let mut rt = opened();
    tap(&mut rt, "tool-bitmvk.white_balance");
    settled(&mut rt);
    let id = rt.state.session.doc.pending().unwrap().id();
    let button = crate::eyedropper::keys::button(id, crate::eyedropper::keys::HOOK_PICK);
    let r = element_rect(&rt, &button);
    assert!(r[2] >= 48.0 && r[3] >= 48.0, "a 48 dp touch area: {r:?}");
    assert!(!has_key(&rt, crate::eyedropper::keys::INPUT));
    let is_on = |rt: &Rt| armed(&rt.state).is_some();
    tap(&mut rt, &button);
    assert!(is_on(&rt));
    element_rect(&rt, crate::eyedropper::keys::INPUT);
    tap(&mut rt, &button);
    assert!(!is_on(&rt), "its button again");
    tap(&mut rt, &button);
    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(1.0 / 60.0);
    assert!(!is_on(&rt), "Back");
    tap(&mut rt, &button);
    tap(&mut rt, "tool-bitmvk.tone");
    assert!(!is_on(&rt), "another tool");
    tap(&mut rt, "tool-bitmvk.white_balance");
    rt.frame(1.0 / 60.0);
    assert!(!is_on(&rt));
    let reopened = rt.state.session.doc.pending().unwrap().id();
    let button = crate::eyedropper::keys::button(reopened, crate::eyedropper::keys::HOOK_PICK);
    tap(&mut rt, &button);
    close_panel(&mut rt);
    rt.frame(1.0 / 60.0);
    assert!(!is_on(&rt), "its panel closed");
    assert!(rt.state.session.doc.rec().unwrap().stack().is_empty());
    tap(&mut rt, "tool-bitmvk.tone");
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
    tap(&mut rt, "tool-bitmvk.white_balance");
    rt.update(|s, _| {
        let aspect = s.preview_aspect();
        {
            let mut by_hand = s.zoom();
            by_hand.zoom_at(
                2.0,
                StagePt::new(150.0, 150.0),
                aspect,
                s.session.shown.frame_px,
            );
            s.set_view(
                by_hand.transform(),
                crate::session::view::How::ComesToRestAndRenders,
            );
        }
    });
    settled(&mut rt);
    let id = rt.state.session.doc.pending().unwrap().id();
    tap(
        &mut rt,
        &crate::eyedropper::keys::button(id, crate::eyedropper::keys::HOOK_PICK),
    );
    let p = element_rect(&rt, crate::stage::keys::PREVIEW);
    let c = (p[0] + p[2] * 0.5, p[1] + p[3] * 0.5);
    let (zoom, pan) = (rt.state.zoom().zoom, rt.state.zoom().pan);

    rt.touch(1, TouchPhase::Started, c.0, c.1, 0.0);
    rt.frame(1.0 / 60.0);
    rt.touch(1, TouchPhase::Moved, c.0 + 12.0, c.1, 0.02);
    rt.frame(1.0 / 60.0);
    element_rect(&rt, crate::eyedropper::keys::LOUPE);
    assert_eq!(
        (rt.state.zoom().zoom, rt.state.zoom().pan),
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
    assert!(rt.state.zoom().zoom > zoom, "the two fingers zoomed");
    assert!(armed(&rt.state).is_some());
    assert!(rt.state.session.doc.pending().is_some() && steps(&rt) == 0);

    let (zoom, pan) = (rt.state.zoom().zoom, rt.state.zoom().pan);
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
    assert_eq!((rt.state.zoom().zoom, rt.state.zoom().pan), (zoom, pan));
    assert_eq!(
        rt.state.open_committed_tool(),
        Some(id),
        "the pick committed the pending instance"
    );
    assert_eq!(steps(&rt), 1);
    assert!(armed(&rt.state).is_none(), "one pick per arming");

    for _ in 0..2 {
        tap(
            &mut rt,
            &crate::eyedropper::keys::button(id, crate::eyedropper::keys::HOOK_PICK),
        );
        tap_at(&mut rt, c);
    }
    assert!(
        !rt.state.session.taps.chrome_toggle_asked() && !rt.state.session.stage.chrome_hidden,
        "picks never hide the controls"
    );
    settled(&mut rt);
    let p = element_rect(&rt, crate::stage::keys::PREVIEW);
    let outside = (p[0] + 2.0, p[1] + 2.0);
    assert_eq!(rt.state.zoom().zoom, zoom);
    rt.update(|s, _| {
        let mut by_hand = s.zoom();
        by_hand.reset();
        s.set_view(
            by_hand.transform(),
            crate::session::view::How::ComesToRestAndRenders,
        );
    });
    settled(&mut rt);
    let before = steps(&rt);
    tap(
        &mut rt,
        &crate::eyedropper::keys::button(id, crate::eyedropper::keys::HOOK_PICK),
    );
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
    let id = add_picking(&mut rt, "bitmvk.mask.color");
    let (mask, _) = crate::masks::layer(rt.state.session.doc.rec().unwrap(), id).unwrap();
    let mask = mask.id();
    let uv = [0.62, 0.4];
    let at = on_photo(&rt, uv);
    let pos = frame_pos(&rt, id, uv);
    let want = sample(&rt, Stage::Before(mask), pos);
    rt.update(|s, _| crate::toggle_entry(s, mask));
    settled(&mut rt);
    let before = steps(&rt);
    tap_at(&mut rt, at);
    settled(&mut rt);
    let color = |rt: &Rt| -> [f32; 3] {
        rt.state
            .find_instance(id)
            .unwrap()
            .params()
            .at_as(param_path!("color"))
            .unwrap()
    };
    assert!(close(color(&rt), want), "{:?} vs {want:?}", color(&rt));
    assert_eq!(steps(&rt), before + 1, "one step");

    let picked = color(&rt);
    tap_photo(&mut rt, [0.2, 0.2]);
    settled(&mut rt);
    assert_eq!(color(&rt), picked);
    let twice = on_photo(&rt, [0.5, 0.5]);
    rt.frame(1.0);
    tap_at(&mut rt, twice);
    tap_at(&mut rt, twice);
    settled(&mut rt);
    assert!(rt.state.zoom().is_zoomed(), "a double tap zooms");
    rt.update(|s, _| {
        {
            let mut by_hand = s.zoom();
            by_hand.reset();
            s.set_view(
                by_hand.transform(),
                crate::session::view::How::ComesToRestAndRenders,
            );
        }
        crate::toggle_entry(s, mask);
    });
    settled(&mut rt);

    let id = crate::masks::tests::add_layer_of(&mut rt, "bitmvk.mask.luminance");
    tap(&mut rt, &crate::eyedropper::keys::button(id, "range"));
    assert!(armed(&rt.state).is_some());
    rt.frame(1.0);
    let at = on_photo(&rt, uv);
    let range = |rt: &Rt| -> RangeVal {
        rt.state
            .find_instance(id)
            .unwrap()
            .params()
            .at_as(param_path!("range"))
            .unwrap()
    };
    let width = range(&rt).hi - range(&rt).lo;
    tap_at(&mut rt, at);
    settled(&mut rt);
    let r = range(&rt);
    let top = LUMINANCE_SLIDER_TOP;
    let mid = luminance_index(&rt.state.session.doc.rec().unwrap().working(), want, top);
    assert!(((r.lo + r.hi) * 0.5 - mid).abs() < 0.03, "{r:?} {mid}");
    for mid in [0.0, 1.0, 0.5, top] {
        let r = centred(r, mid, top);
        assert!((r.hi - r.lo - width).abs() < 1e-5, "{r:?}");
        assert!(r.lo >= 0.0 && r.hi <= top + 1e-6, "{r:?}");
    }
    let key = crate::eyedropper::keys::button(id, "range");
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

fn flat(rgb: [u8; 3]) -> Vec<u8> {
    let img = image::RgbImage::from_pixel(96, 64, image::Rgb(rgb));
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

fn open_flat(rt: &mut Rt, name: &str, rgb: [u8; 3]) {
    rt.update(|s, _| s.open(FileHandle::from_bytes(name, flat(rgb))));
    settle(rt, "flat photo", |s| {
        s.has_preview && idle(s) && s.session.photo.name == name
    });
}

fn assert_neutral(rgb: [f32; 3], what: &str) {
    let max = rgb.iter().copied().fold(0.0, f32::max);
    let min = rgb.iter().copied().fold(f32::MAX, f32::min);
    assert!(min > 0.0 && max / min < 1.02, "{what}: {rgb:?}");
}

fn alpha_at(img: &(u32, u32, Vec<u8>), uv: [f32; 2]) -> f32 {
    let (w, h, px) = img;
    let x = ((uv[0] * *w as f32) as usize).min(*w as usize - 1);
    let y = ((uv[1] * *h as f32) as usize).min(*h as usize - 1);
    f32::from(px[(y * *w as usize + x) * 4 + 3])
}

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

fn preview_is_newest(s: &State) -> bool {
    let Some(a) = armed(s) else { return false };
    let (Some(x), Pick::Param(path)) = (&a.sample, &a.pick) else {
        return false;
    };
    let (Some(rgb), Some(current)) = (x.rgb, current_value(s, a.id, path)) else {
        return false;
    };
    let working = s.session.doc.rec().unwrap().working();
    let kind = param_kind(&s.engine.cloned().unwrap(), &a.tool, path);
    !x.dirty
        && x.previewed
            == picked(current, kind.as_ref(), &working, rgb).and_then(|v| preview_key(&v))
}

fn previewed(rt: &mut Rt) {
    for _ in 0..3 {
        settle(rt, "the preview", |s| {
            !s.eyedropper.in_flight() && masks::preview_rev(s).is_some() && preview_is_newest(s)
        });
        rt.frame(1.0 / 60.0);
    }
}

#[test]
fn a_mask_layer_previews_the_pick_under_the_finger() {
    let big = {
        let img = image::RgbImage::from_fn(1280, 800, |x, y| {
            image::Rgb([(x * 255 / 1279) as u8, (y * 255 / 799) as u8, 120])
        });
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    };
    for tool in ["bitmvk.mask.luminance", "bitmvk.mask.color"] {
        let mut rt = opened();
        open_via(&mut rt, "big.png", big.clone());
        settle(&mut rt, "the big photo", |s| {
            s.has_preview && idle(s) && s.session.photo.name == "big.png"
        });
        let id = add_picking(&mut rt, tool);
        settled(&mut rt);
        let params = rt.state.find_instance(id).unwrap().params().clone();
        let (before, history) = (masks::overlay_rgba(&rt.state).unwrap(), steps(&rt));

        let (from, to) = (on_photo(&rt, [0.2, 0.2]), on_photo(&rt, [0.9, 0.85]));
        rt.pointer_down(from.0, from.1);
        rt.frame(1.0 / 60.0);
        rt.pointer_move(to.0, to.1);
        rt.frame(1.0 / 60.0);
        previewed(&mut rt);
        let preview = masks::overlay_rgba(&rt.state).unwrap();
        assert!(has_key(&rt, crate::masks::keys::MASK_OVERLAY));
        assert!(
            overlay_diff(&preview, &before) > 10.0,
            "{tool}: the preview shows the pick"
        );
        assert_eq!(rt.state.find_instance(id).unwrap().params(), &params);
        assert_eq!(
            steps(&rt),
            history,
            "nothing committed while the finger is down"
        );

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

        tap(
            &mut rt,
            &crate::eyedropper::keys::button(
                id,
                if tool.ends_with("color") {
                    "color"
                } else {
                    "range"
                },
            ),
        );
        let params = rt.state.find_instance(id).unwrap().params().clone();
        let outside = {
            let p = element_rect(&rt, crate::stage::keys::PREVIEW);
            (p[0] + 2.0, p[1] + 2.0)
        };
        let back = on_photo(&rt, [0.2, 0.2]);
        rt.pointer_down(back.0, back.1);
        rt.frame(1.0 / 60.0);
        previewed(&mut rt);
        let shown = masks::overlay_rgba(&rt.state).unwrap();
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
        assert_eq!(rt.state.find_instance(id).unwrap().params(), &params);
        let now = masks::overlay_rgba(&rt.state).unwrap();
        assert_eq!(now, committed, "back to the mask as it is");
    }
}

#[test]
fn the_pick_preview_shows_in_place_of_the_overlay() {
    let mut rt = opened();
    let id = add_picking(&mut rt, "bitmvk.mask.luminance");
    settled(&mut rt);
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
    assert!(has_key(&rt, crate::masks::keys::MASK_OVERLAY));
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
    add_picking(&mut rt, "bitmvk.mask.luminance");
    let at = on_photo(&rt, [0.7, 0.6]);
    rt.pointer_down(at.0, at.1);
    rt.frame(1.0 / 60.0);
    for i in 0..60 {
        let dx = if i % 2 == 0 { 1.0 } else { -1.0 };
        rt.pointer_move(at.0 + dx, at.1);
        crate::app_tests::frame_and_let_jobs_land(&mut rt, 1.0 / 60.0);
    }
    previewed(&mut rt);
    let n = crate::test_seam::count(crate::test_seam::Seen::EyedropperPreviewStarted);
    assert!((1..=12).contains(&n), "{n} previews");
    rt.pointer_up(at.0, at.1);
    rt.frame(1.0 / 60.0);
    settled(&mut rt);
}

#[test]
fn a_preview_that_fails_is_not_asked_for_again_while_the_finger_holds_still() {
    let mut color = crate::app_tests::builtin_variant("bitmvk.mask.color");
    color.callbacks.set_on_change(Arc::new(|_, _, _, _, _| {
        Err("no color suits this mask".to_string().into())
    }));
    let mut rt = crate::bakes::tests::with_tools(vec![color]);
    add_picking(&mut rt, "bitmvk.mask.color");
    let started = || crate::test_seam::count(crate::test_seam::Seen::EyedropperPreviewStarted);
    let before = started();
    let at = on_photo(&rt, [0.7, 0.6]);
    rt.pointer_down(at.0, at.1);
    rt.frame(1.0 / 60.0);
    settle(&mut rt, "the preview failed", |s| {
        started() > before && !s.eyedropper.in_flight()
    });
    for _ in 0..60 {
        crate::app_tests::frame_and_let_jobs_land(&mut rt, 1.0 / 60.0);
    }
    assert_eq!(started() - before, 1);
    rt.pointer_up(at.0, at.1);
    rt.frame(1.0 / 60.0);
    settled(&mut rt);
}

#[test]
fn a_pick_on_a_highlight_above_one_returns_it_above_one() {
    const TWO_STOPS_OVER: f32 = 2.0;
    let mut rt = opened();
    open_flat(&mut rt, "highlight", [200, 200, 200]);
    expose(&mut rt, TWO_STOPS_OVER);
    let s = &rt.state;
    let (eng, rec) = (s.engine.get().unwrap(), s.session.doc.rec().unwrap());
    let tone = rec.stack()[0].id();
    let pos = Pt::new(0.5, 0.3);
    let picked = sample_color(
        eng,
        rec,
        prism_core::render::Working,
        pos,
        crate::fit_size::FitRoom::UNMEASURED,
        false,
        prism_core::render::NEVER_STALE,
    )
    .unwrap();
    let truth = sample(&rt, Stage::After(tone), pos);
    assert!(picked.iter().all(|&c| c > 1.0), "{picked:?}");
    assert!(close(picked, truth), "{picked:?} vs {truth:?}");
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
        tap(&mut rt, "tool-bitmvk.white_balance");
        settled(&mut rt);
        let id = rt.state.session.doc.pending().unwrap().id();
        tap(
            &mut rt,
            &crate::eyedropper::keys::button(id, crate::eyedropper::keys::HOOK_PICK),
        );
        let uv = [0.5, 0.5];
        let pos = frame_pos(&rt, id, uv);
        tap_photo(&mut rt, uv);
        settled(&mut rt);
        assert_eq!(steps(&rt), 1, "{name}: Temp and Tint are one step");
        assert_neutral(sample(&rt, Stage::After(id), pos), name);
        let px = rt
            .state
            .preview
            .with_rgba(|_, _, px| [px[0], px[1], px[2]])
            .unwrap();
        assert!(px.iter().all(|c| c.abs_diff(px[1]) <= 2), "{name}: {px:?}");
        tap(&mut rt, "undo");
        settled(&mut rt);
        assert!(rt.state.session.doc.rec().unwrap().stack().is_empty());
    }
    open_flat(&mut rt, "very green", [30, 200, 30]);
    tap(&mut rt, "tool-bitmvk.white_balance");
    settled(&mut rt);
    let id = rt.state.session.doc.pending().unwrap().id();
    tap(
        &mut rt,
        &crate::eyedropper::keys::button(id, crate::eyedropper::keys::HOOK_PICK),
    );
    tap_photo(&mut rt, [0.5, 0.5]);
    settled(&mut rt);
    let tint = crate::current_scalar(&rt.state, id, param_path!("tint"));
    assert_eq!(tint, Some(150.0));
    for (name, rgb) in [("dark", [1, 1, 2]), ("clipped", [255, 250, 240])] {
        open_flat(&mut rt, name, rgb);
        tap(&mut rt, "tool-bitmvk.white_balance");
        settled(&mut rt);
        let id = rt.state.session.doc.pending().unwrap().id();
        tap(
            &mut rt,
            &crate::eyedropper::keys::button(id, crate::eyedropper::keys::HOOK_PICK),
        );
        tap_photo(&mut rt, [0.5, 0.5]);
        settle(&mut rt, "its answer", |s| {
            !s.eyedropper.in_flight() && s.toasts.shown().is_some()
        });
        assert!(
            toast_text(&rt.state).contains("to pick"),
            "{}",
            toast_text(&rt.state)
        );
        let rec = rt.state.session.doc.rec().unwrap();
        assert!(
            rec.stack().is_empty() && steps(&rt) == 0,
            "{name}: {:?}",
            rec.stack()
        );
    }
}

#[test]
fn white_balance_picks_its_own_input_in_the_stack_and_in_a_mask() {
    let mut rt = opened();
    tap(&mut rt, "tool-bitmvk.white_balance");
    let id = rt.state.session.doc.pending().unwrap().id();
    rt.update(|s, _| {
        let path = param_path!("temperature").clone();
        write_param(s, id, &path, Progress::Completed, |v| {
            *v = ParamValue::Float(4000.0)
        });
        s.close_the_tool();
    });
    rotate_photo(&mut rt);
    rt.update(|s, _| {
        s.open_the_committed_tool(id);
        let aspect = s.preview_aspect();
        {
            let mut by_hand = s.zoom();
            by_hand.zoom_at(
                2.0,
                StagePt::new(150.0, 150.0),
                aspect,
                s.session.shown.frame_px,
            );
            s.set_view(
                by_hand.transform(),
                crate::session::view::How::ComesToRestAndRenders,
            );
        }
    });
    settled(&mut rt);
    let p = element_rect(&rt, crate::stage::keys::PREVIEW);
    let at = (p[0] + p[2] * 0.55, p[1] + p[3] * 0.5);
    let pos = mapping(&rt.state, id)
        .unwrap()
        .to_tool(
            rt.state.engine.get().unwrap(),
            StagePt::new(at.0, at.1),
            StageRect::of_xywh(photo_rect(&rt)),
        )
        .unwrap();
    tap(
        &mut rt,
        &crate::eyedropper::keys::button(id, crate::eyedropper::keys::HOOK_PICK),
    );
    tap_at(&mut rt, at);
    settled(&mut rt);
    let out = sample(&rt, Stage::After(id), pos);
    let input = sample(&rt, Stage::Before(id), pos);
    let spread = |c: [f32; 3]| {
        c.iter().copied().fold(0.0, f32::max) / c.iter().copied().fold(f32::MAX, f32::min)
    };
    let working = rt.state.session.doc.rec().unwrap().working();
    let def = rt
        .state
        .engine
        .get()
        .unwrap()
        .registry()
        .tool(&ToolId::new("bitmvk.white_balance"))
        .unwrap();
    let xyz = working
        .to_xyz_d65()
        .apply(input.map(f64::from))
        .map(|v| v as f32);
    let ctx = rt.state.instance_ctx(id).unwrap();
    let picked = def
        .pick(Caller::Gesture, &def.default_params(), &ctx, xyz, false)
        .defined()
        .unwrap()
        .unwrap();
    let mut want = def.default_params();
    def.params.apply_writes(&mut want, &picked.writes).unwrap();
    let (t, n) = (
        want.at_as::<f32>(param_path!("temperature")).unwrap(),
        want.at_as::<f32>(param_path!("tint")).unwrap(),
    );
    let get = |key: &str| crate::current_scalar(&rt.state, id, &ParamPath::key(key)).unwrap();
    assert!(
        (get("temperature") / t - 1.0).abs() < 0.12,
        "{} {t}",
        get("temperature")
    );
    assert!((get("tint") - n).abs() < 6.0, "{} {n}", get("tint"));
    assert!(spread(out) < spread(input), "{out:?} {input:?}");
    rt.update(|s, _| {
        {
            let mut by_hand = s.zoom();
            by_hand.reset();
            s.set_view(
                by_hand.transform(),
                crate::session::view::How::ComesToRestAndRenders,
            );
        }
        s.close_the_tool();
    });
    settled(&mut rt);

    add(&mut rt, "bitmvk.mask.radial");
    let mask = adjust(&mut rt);
    expose(&mut rt, 0.7);
    tap(&mut rt, "tool-bitmvk.white_balance");
    settled(&mut rt);
    let id = rt.state.session.doc.pending().unwrap().id();
    let s = &rt.state;
    let before = entries_rendered_before(
        s.session
            .doc
            .rec_with(id, s.engine.get().unwrap().registry())
            .unwrap(),
        id,
    );
    assert!(before.iter().all(|e| e.id() != mask));
    assert_eq!(before.len(), 2, "tone renders after it: {before:?}");
    tap(
        &mut rt,
        &crate::eyedropper::keys::button(id, crate::eyedropper::keys::HOOK_PICK),
    );
    tap_photo(&mut rt, [0.5, 0.5]);
    settled(&mut rt);
    let entries = &rt
        .state
        .session
        .doc
        .rec()
        .unwrap()
        .find_mask_stack(mask)
        .unwrap()
        .entries();
    assert_eq!(
        entries.first().map(|e| e.id()),
        Some(id),
        "the pick committed it into the mask, below tone"
    );
}

#[test]
fn answers_for_what_is_gone_are_dropped() {
    let mut rt = opened();
    let id = add(&mut rt, "bitmvk.mask.color");
    let tool = ToolId::new("bitmvk.mask.color");
    let at = on_photo(&rt, [0.5, 0.5]);
    let stale = |rt: &Rt| rt.state.eyedropper.epoch.load(Ordering::SeqCst);
    let epoch = stale(&rt);
    rt.pointer_down(at.0, at.1);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(at.0, at.1);
    rt.update(|s, tx| crate::history::step(s, Dir::Undo, tx));
    settled(&mut rt);
    assert!(stale(&rt) > epoch);
    let gone = |rt: &Rt| rt.state.session.doc.rec().unwrap().find(id).is_none();
    assert!(gone(&rt));
    rt.update(|s, _| {
        apply(
            s,
            id,
            &tool,
            &Pick::Param(param_path!("color").clone()),
            [0.1; 3],
        )
    });
    assert!(gone(&rt));
    assert!(rt.state.session.doc.rec().unwrap().stack().is_empty());

    tap(&mut rt, "mask-done");
    settled(&mut rt);
    tap(&mut rt, "tool-bitmvk.white_balance");
    let id = rt.state.session.doc.pending().unwrap().id();
    tap(
        &mut rt,
        &crate::eyedropper::keys::button(id, crate::eyedropper::keys::HOOK_PICK),
    );
    tap_at(&mut rt, at);
    open_via(&mut rt, "other.png", photo_png2());
    settle(&mut rt, "second photo", |s| {
        s.has_preview && idle(s) && s.session.photo.name == "other.png"
    });
    settled(&mut rt);
    assert!(armed(&rt.state).is_none());
    assert!(rt.state.session.doc.rec().unwrap().stack().is_empty() && steps(&rt) == 0);
}

fn with_as_shot(rt: &mut Rt, as_shot: Cct) {
    rt.update(|s, _| {
        let eng = s.engine.cloned().unwrap();
        let rec = s.session.doc.record_behind_the_apps_back();
        let size = eng.source_size(rec).unwrap();
        let source = prism_core::edit::SourceRef {
            content_hash: rec.source().content_hash ^ as_shot.kelvin.to_bits(),
            ..rec.source().clone()
        };
        rec.edit(eng.registry(), |rec| rec.set_source(source));
        let mut img = prism_core::io::SourceImage::new(
            rec.source().id.clone(),
            rec.source().content_hash,
            size,
            Primaries::REC709,
            prism_core::io::SourcePixels::Rgb(vec![
                [0.3, 0.25, 0.2, 1.0];
                (size.w * size.h) as usize
            ]),
        );
        img.as_shot = Some(as_shot);
        s.session.photo.source = Some(eng.add_source(img).unwrap().0);
    });
    settled(rt);
}

fn wb_params(rt: &Rt, id: InstanceId) -> prism_core::Params {
    rt.state.find_instance(id).unwrap().params().clone()
}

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
    tap(&mut rt, "tool-bitmvk.white_balance");
    settled(&mut rt);
    let id = rt.state.session.doc.pending().unwrap().id();
    let defaults = wb_params(&rt, id);
    let shown = |rt: &Rt, key: &str| crate::current_scalar(&rt.state, id, &ParamPath::key(key));
    assert_eq!(shown(&rt, "temperature"), Some(5210.0));
    assert_eq!(shown(&rt, "tint"), Some(12.0));
    assert!(!has_key(&rt, &crate::white_balance::keys::wb_relative(id)));

    rt.update(|s, _| {
        set_param(
            s,
            id,
            param_path!("temperature"),
            4800.0,
            Progress::Completed,
        )
    });
    settled(&mut rt);
    let p = wb_params(&rt, id);
    assert_eq!(
        p.at_as::<prism_core::params::OptionKey>(param_path!("mode")),
        Some("custom".into())
    );
    assert_eq!(p.at_as::<f32>(param_path!("temperature")), Some(4800.0));
    assert_eq!(p.at_as::<f32>(param_path!("tint")), Some(12.0));

    rt.update(|s, _| {
        set_param(
            s,
            id,
            param_path!("temperature"),
            5210.0,
            Progress::Completed,
        )
    });
    settled(&mut rt);
    assert_eq!(wb_params(&rt, id), defaults, "Custom at the as-shot pair");
    let before = steps(&rt);
    rt.update(|s, _| set_param(s, id, param_path!("tint"), 12.0, Progress::Completed));
    settled(&mut rt);
    assert_eq!(wb_params(&rt, id), defaults, "no flip to Custom");
    assert_eq!(steps(&rt), before, "no edit recorded");

    rt.update(|s, _| {
        set_param(
            s,
            id,
            param_path!("temperature"),
            4800.0,
            Progress::Completed,
        )
    });
    choose_mode(&mut rt, id, "as_shot");
    settled(&mut rt);
    assert_eq!(wb_params(&rt, id), defaults, "As Shot stores nothing");
    assert_eq!(shown(&rt, "temperature"), Some(5210.0));

    choose_mode(&mut rt, id, "custom");
    settled(&mut rt);
    let p = wb_params(&rt, id);
    assert_eq!(
        p.at_as::<prism_core::params::OptionKey>(param_path!("mode")),
        Some("custom".into())
    );
    assert_eq!(p.at_as::<f32>(param_path!("temperature")), Some(5210.0));
    assert_eq!(p.at_as::<f32>(param_path!("tint")), Some(12.0));
    rt.update(|s, _| set_param(s, id, param_path!("tint"), 30.0, Progress::Completed));
    choose_mode(&mut rt, id, "custom");
    settled(&mut rt);
    assert_eq!(
        wb_params(&rt, id).at_as::<f32>(param_path!("tint")),
        Some(30.0)
    );
}

fn choose_mode(rt: &mut Rt, id: InstanceId, mode: &str) {
    let path = param_path!("mode");
    tap(rt, &crate::param_key(id, path));
    settled(rt);
    tap(rt, &crate::option_dropdown::keys::option(id, path, mode));
}

#[test]
fn white_balance_notes_a_file_without_an_as_shot_white() {
    let mut rt = opened();
    tap(&mut rt, "tool-bitmvk.white_balance");
    settled(&mut rt);
    let id = rt.state.session.doc.pending().unwrap().id();
    assert!(has_key(&rt, &crate::white_balance::keys::wb_relative(id)));
    let temp = param_path!("temperature").clone();
    assert_eq!(crate::current_scalar(&rt.state, id, &temp), Some(6500.0));
    choose_mode(&mut rt, id, "custom");
    settled(&mut rt);
    let p = wb_params(&rt, id);
    assert_eq!(
        p.at_as::<prism_core::params::OptionKey>(param_path!("mode")),
        Some("custom".into())
    );
    assert_eq!(p.at_as::<f32>(param_path!("temperature")), Some(6500.0));
    assert_eq!(p.at_as::<f32>(param_path!("tint")), Some(0.0));
}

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

#[test]
fn eyedroppers_are_filled_buttons_beside_the_values_they_set() {
    let t = tok::theme(true);
    let mut rt = opened();

    tap(&mut rt, "tool-bitmvk.white_balance");
    settled(&mut rt);
    let id = rt.state.session.doc.pending().unwrap().id();
    let key = crate::eyedropper::keys::button(id, crate::eyedropper::keys::HOOK_PICK);
    let temp = crate::widgets::keys::value(&crate::param_key(id, param_path!("temperature")));
    let (b, v) = (
        element_rect(&rt, &crate::eyedropper::keys::face(&key)),
        element_rect(&rt, &temp),
    );
    assert!(
        (mid_y(&rt, &crate::eyedropper::keys::face(&key)) - mid_y(&rt, &temp)).abs() < 1.0,
        "{b:?} {v:?}"
    );
    assert!(b[0] >= v[0] + v[2], "after the value: {b:?} {v:?}");
    assert_eq!((b[2], b[3]), (36.0, 26.0), "compact");
    let hit = element_rect(&rt, &key);
    assert!(hit[2] >= 48.0 && hit[3] >= 48.0, "touch area: {hit:?}");
    assert!(hit[0] >= v[0] + v[2], "clear of the value's: {hit:?} {v:?}");
    assert!(
        !has_key(&rt, &format!("neutral-{}", id.number())),
        "no row of its own"
    );
    assert_eq!(
        fill_of(&rt, &crate::eyedropper::keys::face(&key)),
        t.control_off,
        "filled like a button"
    );
    tap(&mut rt, &temp);
    assert!(rt.state.value_entry.is_open() && armed(&rt.state).is_none());
    tap(&mut rt, "value-entry-cancel");
    rt.frame(1.0);
    let (x, y) = (hit[0] + hit[2] - 2.0, hit[1] + 2.0);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0 / 60.0);
    assert!(armed(&rt.state).is_some(), "the touch area took the tap");
    rt.pointer_move(1.0, 1.0);
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(
        fill_of(&rt, &crate::eyedropper::keys::face(&key)),
        tok::accent(0, true),
        "the accent while armed"
    );
    tap(&mut rt, &key);
    close_panel(&mut rt);
    settled(&mut rt);

    let lum = add(&mut rt, "bitmvk.mask.luminance");
    rt.update(|s, _| {
        disarm(s);
    });
    rt.frame(1.0 / 60.0);
    let key = crate::eyedropper::keys::button(lum, "range");
    let bar = crate::widgets::keys::bar(&crate::param_key(lum, param_path!("range")));
    let (b, track) = (
        element_rect(&rt, &crate::eyedropper::keys::face(&key)),
        element_rect(&rt, &bar),
    );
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
    let (x, y) = (b[0] + b[2] * 0.5, bottom - 1.0);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0 / 60.0);
    assert!(armed(&rt.state).is_some(), "the button took the tap");
    rt.update(|s, _| {
        disarm(s);
    });
    rt.frame(1.0 / 60.0);
    assert_eq!(
        fill_of(&rt, &crate::eyedropper::keys::face(&key)),
        t.control_off
    );

    let color = crate::masks::tests::add_layer_of(&mut rt, "bitmvk.mask.color");
    rt.update(|s, _| {
        disarm(s);
    });
    rt.frame(1.0 / 60.0);
    let path = param_path!("color").clone();
    let key = crate::eyedropper::keys::button(color, &path.to_string());
    let reset = crate::widgets::keys::reset(&crate::param_key(color, &path));
    assert!((mid_y(&rt, &key) - mid_y(&rt, &reset)).abs() < 1.0);
    let b = element_rect(&rt, &key);
    assert!(b[2] >= 48.0 && b[3] >= 48.0, "{b:?}");
    assert_eq!(
        fill_of(&rt, &crate::eyedropper::keys::face(&key)),
        t.control_off
    );
}

#[test]
fn the_picked_luminance_index_continues_in_stops_above_white_up_to_the_slider_top() {
    let working = WorkingSpace::default();
    let at = |y: f32| luminance_index(&working, [y; 3], LUMINANCE_SLIDER_TOP);
    assert!((at(1.0) - 1.0).abs() < 1e-4, "{}", at(1.0));
    let one_stop = at(4.0) - at(2.0);
    assert!((one_stop - 0.304_696).abs() < 1e-4, "{one_stop}");
    let just_above_white = at(1.001) - at(1.0);
    let just_below_white = at(1.0) - at(0.999);
    assert!(
        (just_above_white - just_below_white).abs() < 1e-4,
        "the index has one slope at white: {just_below_white} below, {just_above_white} above"
    );
    assert_eq!(at(1e6), LUMINANCE_SLIDER_TOP);
    assert_eq!(at(-1.0), 0.0);
}
