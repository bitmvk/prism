//! Headless tests of the mask view, driving the real app as `crate::tests` does.

use super::*;
use crate::tests::{element_rect, idle, open_via, opened, photo_png2, settle, tap};
use rune::{Runtime, TouchPhase};

type Rt = Runtime<State>;

fn view_of(s: &State) -> &View {
    s.masks.view.as_ref().expect("the mask view is open")
}

fn mask_of(s: &State) -> &MaskStack {
    current(s).expect("a mask is open")
}

fn layer_ids(s: &State) -> Vec<InstanceId> {
    mask_of(s).mask.layers.iter().map(|l| l.source.id).collect()
}

fn settled(rt: &mut Rt) {
    settle(rt, "masks idle", |s| {
        idle(s)
            && !s.masks.overlay_req.is_pending()
            && !s.masks.pick_req.is_pending()
            && s.masks.view.as_ref().is_none_or(|v| v.pick.is_none())
            && s.masks.view.as_ref().is_none_or(|v| v.shown == wanted_overlay(s) || !overlay_on(s))
    });
    // An answer may have landed right after that frame's `poll`.
    rt.frame(1.0 / 60.0);
}

/// Opens the view from the tool row and adds a mask of `tool` through the menus.
fn add(rt: &mut Rt, tool: &str) {
    if !rt.state.masks.is_open() {
        tap(rt, "tool-masks");
    }
    rt.update(|s, _| set_section(s, Some(Section::Masks)));
    settled(rt);
    tap(rt, "mask-add");
    tap(rt, &format!("add-{tool}"));
    settled(rt);
}

fn mapping_of(s: &State) -> Mapping {
    layer_mapping(s).expect("a layer is selected")
}

/// The photo's rectangle in window points.
fn photo_rect(rt: &Rt) -> [f32; 4] {
    let [x, y, w, h] = element_rect(rt, "preview");
    let img = rt.state.zoom.image_rect(w, h, rt.state.preview_aspect());
    [x + img[0], y + img[1], img[2], img[3]]
}

/// Window point of the photo's normalized `uv`.
fn on_photo(rt: &Rt, uv: [f32; 2]) -> (f32, f32) {
    let r = photo_rect(rt);
    (r[0] + uv[0] * r[2], r[1] + uv[1] * r[3])
}

fn drag(rt: &mut Rt, from: (f32, f32), to: (f32, f32)) {
    rt.frame(0.0);
    rt.pointer_down(from.0, from.1);
    rt.frame(1.0 / 60.0);
    for i in 1..=4 {
        let t = i as f32 / 4.0;
        rt.pointer_move(from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t);
        rt.frame(1.0 / 60.0);
    }
    rt.pointer_up(to.0, to.1);
    rt.frame(1.0 / 60.0);
}

fn strokes(s: &State) -> Vec<Stroke> {
    let id = view_of(s).layer.unwrap();
    s.find_instance(id).unwrap().params.get("strokes").unwrap()
}

fn handle_at(rt: &Rt, id: &str) -> (f32, f32) {
    let s = &rt.state;
    let handles = mapping_of(s).handles(s.engine.as_ref().unwrap(), photo_rect(rt));
    let p = handles.into_iter().find(|(h, _)| h == id).expect("handle").1;
    (p[0], p[1])
}

/// Adds a rotated, cropped-in geometry above everything.
fn rotate_photo(rt: &mut Rt) {
    rt.update(|s, _| {
        let eng = s.engine.clone().unwrap();
        crate::add_tool(s, &ToolId::new("builtin.geometry"));
        let id = s.selected.unwrap();
        s.edit(Quality::Final, |rec| {
            eng.set_param(
                rec,
                id,
                &ParamPath::parse("crop.straighten"),
                ParamValue::Float(12.0),
            )
            .unwrap();
        });
        s.set_selected(None);
    });
    settled(rt);
}

#[test]
fn every_type_creates_an_add_mask_with_an_overlay_below_geometry() {
    let mut rt = opened();
    rotate_photo(&mut rt);
    for (i, tool) in LAYER_TOOLS.iter().enumerate() {
        add(&mut rt, tool);
        let s = &rt.state;
        let m = mask_of(s);
        assert_eq!(m.name, format!("Mask {}", i + 1));
        assert_eq!(m.mask.layers.len(), 1);
        assert_eq!(m.mask.layers[0].source.tool.0, *tool);
        assert_eq!(m.mask.layers[0].combine, Combine::Add);
        assert_eq!(view_of(s).layer, Some(m.mask.layers[0].source.id));
        assert_eq!(view_of(s).section, Some(Section::Layers));
        assert!(view_of(s).overlay);
        element_rect(&rt, "mask-overlay");
    }
    let rec = rt.state.rec.as_ref().unwrap();
    let last = rec.stack.last().unwrap();
    assert!(matches!(last, StackEntry::Tool(i) if i.tool.0 == "builtin.geometry"));
    assert_eq!(mask_list(rec).count(), 5);
    let eng = rt.state.engine.clone().unwrap();
    assert!(
        eng.validate(rec)
            .iter()
            .all(|i| !matches!(i, prism_core::engine::Issue::Error { .. }))
    );
}

#[test]
fn layers_reorder_combine_and_keep_the_first_adding() {
    let mut rt = opened();
    add(&mut rt, "builtin.mask.radial");
    tap(&mut rt, "mask-add");
    tap(&mut rt, "add-combine-Subtract");
    tap(&mut rt, "add-builtin.mask.linear");
    settled(&mut rt);
    let ids = layer_ids(&rt.state);
    assert_eq!(mask_of(&rt.state).mask.layers[1].combine, Combine::Subtract);
    assert_eq!(view_of(&rt.state).layer, Some(ids[1]), "the new layer is selected");

    // Dragging the second row above the first makes it first, so it adds.
    let h = element_rect(&rt, &format!("drag-{}", ids[1].0));
    let c = (h[0] + h[2] * 0.5, h[1] + h[3] * 0.5);
    drag(&mut rt, c, (c.0, c.1 - crate::STACK_ROW_PITCH));
    settled(&mut rt);
    assert_eq!(layer_ids(&rt.state), [ids[1], ids[0]]);
    assert_eq!(mask_of(&rt.state).mask.layers[0].combine, Combine::Add);

    // The choice does nothing on the first layer, and works on the second.
    rt.update(|s, _| edit_layer(s, ids[1], Quality::Final, |l| l.combine = Combine::Intersect));
    assert_eq!(mask_of(&rt.state).mask.layers[0].combine, Combine::Add);
    rt.update(|s, _| edit_layer(s, ids[0], Quality::Final, |l| l.combine = Combine::Intersect));
    assert_eq!(mask_of(&rt.state).mask.layers[1].combine, Combine::Intersect);

    rt.update(|s, _| crate::set_param(s, ids[0], &[Seg::Density], 0.4, Quality::Final));
    assert_eq!(crate::current_scalar(&rt.state, ids[0], &[Seg::Density]), Some(0.4));
    tap(&mut rt, &format!("layer-invert-{}", ids[0].0));
    assert!(mask_of(&rt.state).mask.layers[1].invert);
    tap(&mut rt, &format!("toggle-{}", ids[0].0));
    assert!(!mask_of(&rt.state).mask.layers[1].source.enabled);
    tap(&mut rt, &format!("toggle-{}", ids[0].0));
    // With the first layer off, the next enabled one would subtract from nothing: it adds.
    tap(&mut rt, &format!("toggle-{}", ids[1].0));
    assert_eq!(mask_of(&rt.state).mask.layers[1].combine, Combine::Add);
    tap(&mut rt, &format!("toggle-{}", ids[1].0));
    tap(&mut rt, &format!("toggle-{}", ids[0].0));

    // Deleting the first leaves the other, adding; deleting that leaves an empty mask.
    tap(&mut rt, &format!("layer-delete-{}", ids[1].0));
    assert_eq!(layer_ids(&rt.state), [ids[0]]);
    assert_eq!(mask_of(&rt.state).mask.layers[0].combine, Combine::Add);
    assert_eq!(view_of(&rt.state).layer, Some(ids[0]));
    settled(&mut rt);
    tap(&mut rt, &format!("layer-delete-{}", ids[0].0));
    assert!(layer_ids(&rt.state).is_empty());
    assert_eq!(view_of(&rt.state).layer, None);
    settled(&mut rt);
    rt.update(|s, _| toggle_feather(s));
    assert_eq!(mask_of(&rt.state).mask.modifiers.len(), 1);
    rt.update(|s, _| toggle_feather(s));
    assert!(mask_of(&rt.state).mask.modifiers.is_empty());
}

#[test]
fn invert_rename_duplicate_delete_and_undo() {
    let mut rt = opened();
    tap(&mut rt, "tool-masks");
    settled(&mut rt);
    let before = rt.state.rec.as_ref().unwrap().stack.clone();
    add(&mut rt, "builtin.mask.radial");
    tap(&mut rt, "mask-invert");
    assert!(mask_of(&rt.state).mask.invert);

    tap(&mut rt, "mask-more");
    tap(&mut rt, "mask-rename");
    rt.update(|s, _| {
        s.masks.view.as_mut().unwrap().name_text = rune::TextEdit::new("Face");
    });
    tap(&mut rt, "mask-rename-ok");
    assert_eq!(mask_of(&rt.state).name, "Face");

    rt.update(|s, _| crate::add_tool(s, &ToolId::new("builtin.basic")));
    let original = mask_of(&rt.state).id;
    tap(&mut rt, "mask-more");
    tap(&mut rt, "mask-duplicate");
    settled(&mut rt);
    let rec = rt.state.rec.as_ref().unwrap();
    assert_ne!(mask_of(&rt.state).id, original);
    assert_eq!(mask_of(&rt.state).name, "Face copy 1");
    let mut ids: Vec<u64> = rec.instances().iter().map(|i| i.id.0).collect();
    ids.extend(mask_list(rec).map(|m| m.id.0));
    let n = ids.len();
    assert!(ids.iter().all(|i| *i < rec.next_id));
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), n, "every id is unique");
    assert_eq!(n, 6);

    tap(&mut rt, "mask-more");
    tap(&mut rt, "mask-delete");
    assert_eq!(rt.state.masks.open_mask(), Some(original), "the other mask opens");
    settled(&mut rt);
    // Delete, duplicate, add tool, rename, invert, add mask.
    assert_eq!(view_of(&rt.state).undo.len(), 6);
    tap(&mut rt, "mask-undo");
    assert_eq!(mask_list(rt.state.rec.as_ref().unwrap()).count(), 2);
    for _ in 0..5 {
        tap(&mut rt, "mask-undo");
    }
    settled(&mut rt);
    assert_eq!(rt.state.rec.as_ref().unwrap().stack, before);
    assert_eq!(rt.state.masks.open_mask(), None);
    assert!(view_of(&rt.state).undo.is_empty());
    tap(&mut rt, "mask-undo");
    assert_eq!(rt.state.rec.as_ref().unwrap().stack, before, "nothing left to undo");
}

#[test]
fn undo_is_bounded_and_takes_one_step_per_gesture() {
    let mut rt = opened();
    add(&mut rt, "builtin.mask.radial");
    let id = view_of(&rt.state).layer.unwrap();
    let n = view_of(&rt.state).undo.len();
    let path = [Seg::Key("feather".into())];
    rt.update(|s, _| {
        for x in [10.0, 20.0, 30.0] {
            crate::set_param(s, id, &path, x, Quality::Interactive);
        }
        crate::set_param(s, id, &path, 35.0, Quality::Final);
    });
    assert_eq!(view_of(&rt.state).undo.len(), n + 1);
    // A cancelled drag puts its start back and leaves no step.
    rt.update(|s, _| {
        crate::set_param(s, id, &path, 80.0, Quality::Interactive);
        crate::set_param(s, id, &path, 35.0, Quality::Final);
    });
    assert_eq!(view_of(&rt.state).undo.len(), n + 1);
    rt.update(|s, _| {
        for i in 0..UNDO_LIMIT + 5 {
            crate::set_param(s, id, &path, i as f32, Quality::Final);
        }
    });
    assert_eq!(view_of(&rt.state).undo.len(), UNDO_LIMIT);
}

#[test]
fn the_brush_paints_erases_and_two_fingers_cancel_it() {
    let mut rt = opened();
    add(&mut rt, "builtin.mask.brush");
    let steps = view_of(&rt.state).undo.len();
    let (a, b) = (on_photo(&rt, [0.3, 0.5]), on_photo(&rt, [0.7, 0.5]));
    rt.pointer_down(a.0, a.1);
    rt.frame(1.0 / 60.0);
    for i in 1..=20 {
        rt.pointer_move(a.0 + (b.0 - a.0) * i as f32 / 20.0, a.1);
        rt.frame(1.0 / 60.0);
        std::thread::sleep(Duration::from_millis(5));
    }
    element_rect(&rt, "brush-circle");
    assert!(!strokes(&rt.state).is_empty(), "the stroke shows while painting");
    rt.pointer_up(b.0, b.1);
    rt.frame(1.0 / 60.0);
    settled(&mut rt);
    assert_eq!(view_of(&rt.state).undo.len(), steps + 1, "one step per stroke");
    let st = strokes(&rt.state);
    assert_eq!(st.len(), 1);
    // The photo is 320×200: 0.3 of its width, and half its height, in long-edge units.
    let (first, last) = (st[0].points[0].at, st[0].points.last().unwrap().at);
    assert!(first.dist(Pt::new(0.3, 0.3125)) < 0.01, "{first:?}");
    assert!(last.dist(Pt::new(0.7, 0.3125)) < 0.01, "{last:?}");
    assert!((st[0].radius - 0.03).abs() < 1e-3, "at fit the size is the parameter's");

    // Erase is this layer's own stroke.
    let id = view_of(&rt.state).layer.unwrap();
    rt.update(|s, _| crate::set_param(s, id, &[Seg::Key("erase".into())], 1.0, Quality::Final));
    let p = on_photo(&rt, [0.5, 0.5]);
    tap_at(&mut rt, p);
    settled(&mut rt);
    let st = strokes(&rt.state);
    assert!(st.len() == 2 && st[1].erase, "a tap paints one erasing dab");

    // A second finger right away drops the stroke and pinches.
    let before = rt.state.rec.as_ref().unwrap().stack.clone();
    let steps = view_of(&rt.state).undo.len();
    rt.touch(1, TouchPhase::Started, a.0, a.1, 0.0);
    rt.frame(1.0 / 60.0);
    rt.touch(1, TouchPhase::Moved, a.0 + 12.0, a.1, 0.02);
    rt.frame(1.0 / 60.0);
    assert!(view_of(&rt.state).stroke.is_some());
    rt.touch(2, TouchPhase::Started, b.0, b.1, 0.04);
    rt.frame(1.0 / 60.0);
    assert!(view_of(&rt.state).stroke.is_none());
    rt.touch(1, TouchPhase::Moved, a.0 - 30.0, a.1, 0.06);
    rt.touch(2, TouchPhase::Moved, b.0 + 30.0, b.1, 0.08);
    rt.frame(1.0 / 60.0);
    rt.touch(2, TouchPhase::Ended, b.0 + 30.0, b.1, 0.1);
    rt.touch(1, TouchPhase::Ended, a.0 - 30.0, a.1, 0.12);
    rt.frame(1.0 / 60.0);
    settled(&mut rt);
    assert_eq!(rt.state.rec.as_ref().unwrap().stack, before);
    assert_eq!(view_of(&rt.state).undo.len(), steps);
    assert!(rt.state.zoom.is_zoomed(), "the two fingers zoomed");

    // Zoomed in, the brush keeps its size on screen: smaller on the photo.
    let z = rt.state.zoom.zoom;
    let p = element_rect(&rt, "preview");
    tap_at(&mut rt, (p[0] + p[2] * 0.5, p[1] + p[3] * 0.5));
    settled(&mut rt);
    let r = strokes(&rt.state)[2].radius;
    assert!((r * z - 0.03).abs() < 2e-3, "{r} at zoom {z}");
}

fn tap_at(rt: &mut Rt, p: (f32, f32)) {
    rt.pointer_down(p.0, p.1);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(p.0, p.1);
    rt.frame(1.0 / 60.0);
}

#[test]
fn painting_under_rotation_and_zoom_lands_under_the_finger() {
    let mut rt = opened();
    rotate_photo(&mut rt);
    add(&mut rt, "builtin.mask.brush");
    rt.update(|s, _| {
        let aspect = s.preview_aspect();
        s.zoom.zoom_at(2.5, [150.0, 160.0], aspect, s.frame_px);
        s.schedule_zoom_tiles(Quality::Final);
    });
    settled(&mut rt);
    let p = element_rect(&rt, "preview");
    let at = [p[2] * 0.4, p[3] * 0.45];
    tap_at(&mut rt, (p[0] + at[0], p[1] + at[1]));
    settled(&mut rt);
    let dab = strokes(&rt.state)[0].points[0].at;
    // The overlay there is the mask: full under the finger, empty well away from it.
    let s = &rt.state;
    let img = s.zoom.image_rect(p[2], p[3], s.preview_aspect());
    let uv = [(at[0] - img[0]) / img[2], (at[1] - img[1]) / img[3]];
    let alpha = |u: f32, v: f32| {
        s.masks
            .overlay_px
            .with_rgba(|w, h, px| {
                let x = ((u * w as f32) as usize).min(w as usize - 1);
                let y = ((v * h as f32) as usize).min(h as usize - 1);
                px[(y * w as usize + x) * 4 + 3]
            })
            .unwrap()
    };
    assert!(alpha(uv[0], uv[1]) > 110, "red under the finger: dab {dab:?}");
    assert_eq!(alpha(uv[0] + 0.2, uv[1]), 0);
    // And it is not where an unrotated mapping would have put it.
    let plain = Pt::new(
        uv[0] * mapping_of(s).frame.width(),
        uv[1] * mapping_of(s).frame.height(),
    );
    assert!(dab.dist(plain) > 0.01, "{dab:?} {plain:?}");
}

#[test]
fn gradient_handles_follow_the_finger_under_rotation_and_zoom() {
    let mut rt = opened();
    rotate_photo(&mut rt);
    add(&mut rt, "builtin.mask.radial");
    rt.update(|s, _| {
        s.masks.view.as_mut().unwrap().place = None;
        let aspect = s.preview_aspect();
        s.zoom.zoom_at(1.6, [180.0, 180.0], aspect, s.frame_px);
        s.schedule_zoom_tiles(Quality::Final);
    });
    settled(&mut rt);
    let steps = view_of(&rt.state).undo.len();
    for id in ["center", "width", "rotation", "feather"] {
        let from = handle_at(&rt, id);
        // Outwards from the center, so the handle itself ends at the finger.
        let c = handle_at(&rt, "center");
        let to = match id {
            "center" => (from.0 + 25.0, from.1 - 15.0),
            "rotation" => (from.0 + 20.0, from.1 + 4.0),
            "feather" => (c.0 + (from.0 - c.0) * 0.6, c.1 + (from.1 - c.1) * 0.6),
            _ => (c.0 + (from.0 - c.0) * 1.3, c.1 + (from.1 - c.1) * 1.3),
        };
        drag(&mut rt, from, to);
        settled(&mut rt);
        let now = handle_at(&rt, id);
        let off = (now.0 - to.0).hypot(now.1 - to.1);
        // The rotation handle keeps its distance, so it only turns towards the finger.
        assert!(off < if id == "rotation" { 8.0 } else { 1.5 }, "{id}: {off}");
    }
    assert_eq!(view_of(&rt.state).undo.len(), steps + 4);
    tap(&mut rt, "mask-undo");
    assert_eq!(view_of(&rt.state).undo.len(), steps + 3);

    // At 100 % feather its handle lies on the center, and the center wins.
    let id = view_of(&rt.state).layer.unwrap();
    rt.update(|s, _| crate::set_param(s, id, &[Seg::Key("feather".into())], 100.0, Quality::Final));
    settled(&mut rt);
    let from = handle_at(&rt, "center");
    drag(&mut rt, from, (from.0 - 20.0, from.1 + 20.0));
    let inst = rt.state.find_instance(id).unwrap();
    assert_eq!(inst.params.get::<f32>("feather"), Some(100.0));

    // A drag that misses the handles pans.
    let pan = rt.state.zoom.pan;
    let p = element_rect(&rt, "preview");
    drag(&mut rt, (p[0] + 12.0, p[1] + 12.0), (p[0] + 42.0, p[1] + 32.0));
    settled(&mut rt);
    assert_ne!(rt.state.zoom.pan, pan);
}

#[test]
fn a_drag_places_a_gradient_just_added() {
    let mut rt = opened();
    add(&mut rt, "builtin.mask.linear");
    // Away from the default handles.
    let (a, b) = (on_photo(&rt, [0.1, 0.8]), on_photo(&rt, [0.4, 0.9]));
    drag(&mut rt, a, b);
    settled(&mut rt);
    let id = view_of(&rt.state).layer.unwrap();
    let p = &rt.state.find_instance(id).unwrap().params;
    let (start, end) = (p.get::<Pt>("start").unwrap(), p.get::<Pt>("end").unwrap());
    assert!(start.dist(Pt::new(0.1, 0.5)) < 0.01, "{start:?}");
    assert!(end.dist(Pt::new(0.4, 0.5625)) < 0.01, "{end:?}");
    assert_eq!(view_of(&rt.state).place, None, "only once");
}

#[test]
fn tapping_picks_what_the_mask_sees_even_when_it_is_off() {
    let mut rt = opened();
    rt.update(|s, _| {
        let eng = s.engine.clone().unwrap();
        crate::add_tool(s, &ToolId::new("builtin.basic"));
        let id = s.selected.unwrap();
        s.edit(Quality::Final, |rec| {
            eng.set_param(
                rec,
                id,
                &ParamPath::parse("tone.exposure"),
                ParamValue::Float(0.5),
            )
            .unwrap();
        });
    });
    rotate_photo(&mut rt);
    add(&mut rt, "builtin.mask.color");
    let mask = rt.state.masks.open_mask().unwrap();
    let id = view_of(&rt.state).layer.unwrap();
    let at = on_photo(&rt, [0.62, 0.4]);
    let r = photo_rect(&rt);
    let eng = rt.state.engine.clone().unwrap();
    let pos = mapping_of(&rt.state)
        .to_tool(&eng, [at.0, at.1], r)
        .unwrap();
    let want = eng
        .probe(
            rt.state.rec.as_ref().unwrap(),
            prism_core::engine::ProbePoint::Before(mask),
            pos,
        )
        .unwrap()
        .rgba;
    rt.update(|s, _| crate::toggle_entry(s, mask));
    settled(&mut rt);
    tap_at(&mut rt, at);
    settled(&mut rt);
    let got: [f32; 3] = rt.state.find_instance(id).unwrap().params.get("color").unwrap();
    for c in 0..3 {
        assert!((got[c] - want[c]).abs() < 0.03, "{got:?} vs {want:?}");
    }
    rt.update(|s, _| crate::toggle_entry(s, mask));

    add(&mut rt, "builtin.mask.luminance");
    let id = view_of(&rt.state).layer.unwrap();
    tap_at(&mut rt, at);
    settled(&mut rt);
    let r: RangeVal = rt.state.find_instance(id).unwrap().params.get("range").unwrap();
    let rec = rt.state.rec.as_ref().unwrap();
    let y = rec.working.to_xyz().0[1];
    let l: f32 = (0..3).map(|c| y[c] as f32 * want[c]).sum();
    let mid = widgets::encode_srgb_channel(l.clamp(0.0, 1.0));
    assert!(r.lo <= mid && mid <= r.hi && ((r.lo + r.hi) * 0.5 - mid).abs() < 0.03, "{r:?} {mid}");
}

#[test]
fn the_overlay_toggles_hides_while_adjusting_and_drops_stale_answers() {
    let mut rt = opened();
    add(&mut rt, "builtin.mask.radial");
    element_rect(&rt, "mask-overlay");
    let has = |rt: &Rt| {
        rt.elements()
            .iter()
            .any(|e| e.key.as_deref() == Some("mask-overlay") && !e.exiting)
    };
    tap(&mut rt, "mask-overlay-toggle");
    assert!(!has(&rt));
    tap(&mut rt, "mask-overlay-toggle");
    assert!(has(&rt));

    // Dragging an adjustment's slider hides it until release.
    rt.update(|s, _| {
        set_section(s, Some(Section::Adjust));
        crate::add_tool(s, &ToolId::new("builtin.basic"));
    });
    settled(&mut rt);
    let id = rt.state.selected.unwrap();
    let key = crate::param_key(
        id,
        &[Seg::Key("tone".into()), Seg::Key("exposure".into())],
    );
    let k = element_rect(&rt, &key);
    let y = k[1] + k[3] * 0.5;
    rt.pointer_down(k[0] + k[2] * 0.5, y);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(k[0] + k[2] * 0.7, y);
    rt.frame(1.0 / 60.0);
    rt.frame(1.0 / 60.0);
    assert!(!has(&rt), "hidden during the drag");
    rt.pointer_up(k[0] + k[2] * 0.7, y);
    rt.frame(1.0 / 60.0);
    rt.frame(1.0 / 60.0);
    assert!(has(&rt), "back after it");
    settled(&mut rt);

    // An answer for what was open before never shows.
    let old = view_of(&rt.state).shown.unwrap();
    add(&mut rt, "builtin.mask.linear");
    let shown = view_of(&rt.state).shown;
    let out = OverlayOut {
        key: old,
        w: 1,
        h: 1,
        rgba: vec![255; 4],
    };
    rt.update(|s, _| assert!(!apply_overlay(s, out)));
    assert_eq!(view_of(&rt.state).shown, shown);
    rt.update(|s, _| {
        s.masks.drop_answers();
        assert_eq!(view_of(s).shown, None);
    });
}

#[test]
fn stack_rows_open_masks_and_back_restores_the_editor() {
    let mut rt = opened();
    add(&mut rt, "builtin.mask.radial");
    let mask = rt.state.masks.open_mask().unwrap();
    tap(&mut rt, "mask-back");
    settled(&mut rt);
    assert!(!rt.state.masks.is_open());

    // An open pending tool, zoomed, then the mask view and Android's Back.
    tap(&mut rt, "tool-builtin.basic");
    rt.update(|s, _| {
        let aspect = s.preview_aspect();
        s.zoom.zoom_at(2.0, [100.0, 100.0], aspect, s.frame_px);
        s.schedule_zoom_tiles(Quality::Final);
    });
    settled(&mut rt);
    let (zoom, pan) = (rt.state.zoom.zoom, rt.state.zoom.pan);
    let pending = rt.state.pending.clone().unwrap();
    tap(&mut rt, "tool-masks");
    rt.update(|s, _| {
        s.zoom.reset();
        s.finish_unzoom();
    });
    tap(&mut rt, "mask-add");
    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(1.0 / 60.0);
    assert_eq!(view_of(&rt.state).menu, None, "Back closes the menu first");
    rt.update(|s, _| add_mask(s, &ToolId::new("builtin.mask.linear")));
    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.masks.is_open());
    assert_eq!((rt.state.zoom.zoom, rt.state.zoom.pan), (zoom, pan));
    let back = rt.state.pending.clone().unwrap();
    assert_eq!(back.tool, pending.tool);
    assert!(
        back.id.0 >= rt.state.rec.as_ref().unwrap().next_id,
        "its id was not taken by what the view added"
    );
    settled(&mut rt);

    // The stack lists masks like any entry.
    tap(&mut rt, "stack");
    settled(&mut rt);
    element_rect(&rt, &format!("entry-{}", mask.0));
    tap(&mut rt, &format!("toggle-{}", mask.0));
    let rec = rt.state.rec.as_ref().unwrap();
    assert!(!find_stack(&rec.stack, mask).unwrap().enabled);
    assert_eq!(rec.stack.len(), 2);
    let before: Vec<InstanceId> = rec.stack.iter().map(|e| e.id()).collect();
    let h = element_rect(&rt, &format!("drag-{}", before[1].0));
    let c = (h[0] + h[2] * 0.5, h[1] + h[3] * 0.5);
    drag(&mut rt, c, (c.0, c.1 + crate::STACK_ROW_PITCH));
    settled(&mut rt);
    let rec = rt.state.rec.as_ref().unwrap();
    assert_eq!(rec.stack[0].id(), before[1], "dragged below");
    tap(&mut rt, &format!("stack-edit-{}", mask.0));
    assert_eq!(rt.state.masks.open_mask(), Some(mask));
    tap(&mut rt, "mask-back");
    settled(&mut rt);
    assert!(rt.state.show_stack, "back to the stack panel");
    tap(&mut rt, &format!("remove-{}", mask.0));
    assert_eq!(rt.state.rec.as_ref().unwrap().stack.len(), 1);
}

#[test]
fn adjustments_stay_in_the_mask_and_never_change_the_frame() {
    let mut rt = opened();
    add(&mut rt, "builtin.mask.radial");
    tap(&mut rt, "section-adjust");
    settled(&mut rt);
    tap(&mut rt, "mask-add");
    assert!(rt.find("add-builtin.geometry").is_none());
    tap(&mut rt, "add-builtin.basic");
    settled(&mut rt);
    let id = rt.state.selected.unwrap();
    assert_eq!(panel_view(&rt.state), PanelView::Tool(id));
    assert_eq!(mask_of(&rt.state).entries.len(), 1);
    assert_eq!(rt.state.rec.as_ref().unwrap().stack.len(), 1);
    // The header's + adds a second one here, and names tell them apart.
    tap(&mut rt, &format!("add-instance-{}", id.0));
    settled(&mut rt);
    assert_eq!(mask_of(&rt.state).entries.len(), 2);
    let second = rt.state.selected.unwrap();
    rt.update(|s, _| crate::delete_instance(s, second));
    assert_eq!(rt.state.selected, Some(id), "the remaining instance opens");
    // With an adjustment open the photo still pans.
    rt.update(|s, _| {
        let aspect = s.preview_aspect();
        s.zoom.zoom_at(3.0, [180.0, 180.0], aspect, s.frame_px);
        s.schedule_zoom_tiles(Quality::Final);
    });
    settled(&mut rt);
    let pan = rt.state.zoom.pan;
    let p = element_rect(&rt, "preview");
    let c = (p[0] + p[2] * 0.5, p[1] + p[3] * 0.5);
    drag(&mut rt, c, (c.0 + 30.0, c.1));
    settled(&mut rt);
    assert_ne!(rt.state.zoom.pan, pan);
    tap(&mut rt, "panel-close");
    settled(&mut rt);
    tap(&mut rt, &format!("toggle-{}", id.0));
    assert!(!rt.state.find_instance(id).unwrap().enabled);
    tap(&mut rt, &format!("adjust-delete-{}", id.0));
    assert!(mask_of(&rt.state).entries.is_empty());
}

#[test]
fn a_masked_curves_histogram_reads_what_the_mask_sees() {
    let mut rt = opened();
    add(&mut rt, "builtin.mask.radial");
    rt.update(|s, _| {
        set_section(s, Some(Section::Adjust));
        crate::add_tool(s, &ToolId::new("builtin.tone_curve"));
    });
    let id = rt.state.selected.unwrap();
    settle(&mut rt, "histogram", |s| s.curve_histogram_for(id).is_some());
    let s = &rt.state;
    let rec = s.rec.as_ref().unwrap();
    let before = crate::entries_before(
        s.engine.as_ref().unwrap(),
        rec,
        s.find_instance(id).unwrap(),
        false,
    );
    assert!(before.is_empty(), "neither its own mask nor anything above");
}

#[test]
fn another_photo_leaves_the_mask_view() {
    let mut rt = opened();
    add(&mut rt, "builtin.mask.brush");
    let old = view_of(&rt.state).shown.unwrap();
    open_via(&mut rt, "other.png", photo_png2());
    settle(&mut rt, "second photo", |s| s.has_preview && idle(s) && s.name == "other.png");
    assert!(!rt.state.masks.is_open());
    assert!(rt.state.rec.as_ref().unwrap().stack.is_empty());
    tap(&mut rt, "tool-masks");
    let out = OverlayOut {
        key: old,
        w: 1,
        h: 1,
        rgba: vec![255; 4],
    };
    rt.update(|s, _| assert!(!apply_overlay(s, out)));
}

#[test]
fn exports_include_the_mask() {
    let mut rt = opened();
    let eng = rt.state.engine.clone().unwrap();
    let plain = crate::export_jpeg(&eng, rt.state.rec.as_ref().unwrap()).unwrap();
    add(&mut rt, "builtin.mask.radial");
    rt.update(|s, _| {
        let eng = s.engine.clone().unwrap();
        crate::add_tool(s, &ToolId::new("builtin.basic"));
        let id = s.selected.unwrap();
        s.edit(Quality::Final, |rec| {
            eng.set_param(
                rec,
                id,
                &ParamPath::parse("tone.exposure"),
                ParamValue::Float(2.0),
            )
            .unwrap();
        });
    });
    let masked = crate::export_jpeg(&eng, rt.state.rec.as_ref().unwrap()).unwrap();
    let px = |jpeg: &[u8], x, y| image::load_from_memory(jpeg).unwrap().to_rgb8().get_pixel(x, y).0;
    // The radial's default center is (0.5, 0.33) of the 320 px long edge.
    let (a, b) = (px(&plain, 160, 105), px(&masked, 160, 105));
    assert!(b[1] > a[1] + 30, "brighter inside: {a:?} {b:?}");
    let (a, b) = (px(&plain, 5, 5), px(&masked, 5, 5));
    assert!(a.iter().zip(b).all(|(a, b)| a.abs_diff(b) < 6), "{a:?} {b:?}");
}

#[test]
fn picks_wait_out_a_double_tap_and_keep_the_range_width() {
    let mut rt = opened();
    add(&mut rt, "builtin.mask.luminance");
    let id = view_of(&rt.state).layer.unwrap();
    let range = |rt: &Rt| -> RangeVal {
        rt.state.find_instance(id).unwrap().params.get("range").unwrap()
    };
    let before = range(&rt);
    let at = on_photo(&rt, [0.5, 0.5]);
    tap_at(&mut rt, at);
    tap_at(&mut rt, at);
    settled(&mut rt);
    assert_eq!(range(&rt), before, "a double tap zooms");

    // A pick at either end moves the range without narrowing it.
    let width = before.hi - before.lo;
    for rgb in [[0.0; 3], [1.0; 3], [0.2; 3]] {
        rt.update(move |s, _| {
            let epoch = s.masks.epoch.load(Ordering::SeqCst);
            apply_pick(s, PickOut { epoch, layer: id, rgb });
        });
        let r = range(&rt);
        assert!((r.hi - r.lo - width).abs() < 1e-5, "{r:?}");
        assert!(r.lo >= 0.0 && r.hi <= 1.0 + 1e-6, "{r:?}");
    }
}

#[test]
fn a_disabled_gradients_handles_are_not_draggable() {
    let mut rt = opened();
    add(&mut rt, "builtin.mask.radial");
    let id = view_of(&rt.state).layer.unwrap();
    tap(&mut rt, &format!("toggle-{}", id.0));
    settled(&mut rt);
    let center = |rt: &Rt| -> Pt {
        rt.state.find_instance(id).unwrap().params.get("center").unwrap()
    };
    let before = center(&rt);
    let r = photo_rect(&rt);
    let eng = rt.state.engine.clone().unwrap();
    let handles = mapping_of(&rt.state).handles(&eng, r);
    let at = handles.iter().find(|(h, _)| h == "center").unwrap().1;
    drag(&mut rt, (at[0], at[1]), (at[0] + 40.0, at[1] + 10.0));
    settled(&mut rt);
    assert_eq!(center(&rt), before);
}
