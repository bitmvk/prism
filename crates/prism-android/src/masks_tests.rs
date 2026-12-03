//! Headless tests of the masks, driving the real app as `crate::tests` does.

use super::*;
use crate::history::Dir;
use crate::tests::{close_panel, element_rect, idle, open_via, opened, photo_png2, settle, tap};
use rune::{Key, KeyEvent, Runtime, TouchPhase};

pub(crate) type Rt = Runtime<State>;

fn view_of(s: &State) -> &View {
    s.masks.view.as_ref().expect("a mask screen is open")
}

fn mask_of(s: &State) -> &MaskStack {
    current(s).expect("a mask is open")
}

pub(crate) fn layer_ids(s: &State) -> Vec<InstanceId> {
    mask_of(s).mask.layers.iter().map(|l| l.source.id).collect()
}

pub(crate) fn settled(rt: &mut Rt) {
    // Twice: an answer may land right after a frame's `poll`, and start a render in the next.
    for _ in 0..2 {
        settle(rt, "masks idle", |s| {
            idle(s)
                && !s.masks.overlay_req.is_pending()
                && !eyedropper::is_busy(s)
                && (s.masks.shown == wanted_overlay(s) || !overlay_on(s))
        });
        rt.frame(1.0 / 60.0);
    }
}

/// Taps the row `key` near its bottom right corner, away from its name (which renames).
pub(crate) fn tap_off_name(rt: &mut Rt, key: &str) {
    rt.frame(0.0);
    let row = element_rect(rt, key);
    let (x, y) = (row[0] + row[2] - 8.0, row[1] + row[3] - 6.0);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0 / 60.0);
    assert!(rt.state.rename.is_none(), "{key}: the tap missed the name");
}

/// Back to the editor with the Masks panel open.
pub(crate) fn masks_panel(rt: &mut Rt) {
    if rt.state.masks.view.is_some() {
        tap(rt, "mask-back");
    } else if crate::panel_view(&rt.state) != PanelView::Masks {
        tap(rt, "tool-masks");
    }
    settled(rt);
}

/// Adds an empty mask from the Masks panel, as a user does.
pub(crate) fn new_mask(rt: &mut Rt) -> InstanceId {
    masks_panel(rt);
    tap(rt, "mask-add");
    settled(rt);
    let rec = rt.state.rec.as_ref().unwrap();
    mask_list(rec)
        .map(|m| m.id)
        .max()
        .expect("a mask was added")
}

/// Adds a mask with a layer of `tool`, as a user does, and leaves its panel open.
pub(crate) fn add(rt: &mut Rt, tool: &str) -> InstanceId {
    let mask = new_mask(rt);
    tap(rt, &format!("mask-edit-{}", mask.0));
    add_layer_of(rt, tool)
}

/// Adds a layer of `tool` to the open mask from its type's list.
pub(crate) fn add_layer_of(rt: &mut Rt, tool: &str) -> InstanceId {
    settled(rt);
    tap(rt, &format!("layer-tool-{tool}"));
    settled(rt);
    tap(rt, "layer-type-add");
    settled(rt);
    view_of(&rt.state).layer.expect("its panel opened")
}

/// Edit Adjustments of the mask open in Edit Mask, opened from the Masks panel.
pub(crate) fn adjust(rt: &mut Rt) -> InstanceId {
    let mask = rt.state.masks.open_mask().unwrap();
    masks_panel(rt);
    tap(rt, &format!("mask-adjust-{}", mask.0));
    settled(rt);
    mask
}

fn has(rt: &Rt, key: &str) -> bool {
    rt.elements()
        .iter()
        .any(|e| e.key.as_deref() == Some(key) && !e.exiting)
}

fn escape(rt: &mut Rt) {
    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(1.0 / 60.0);
}

fn steps(s: &State) -> usize {
    s.history.len(Dir::Undo)
}

fn mapping_of(s: &State) -> Mapping {
    layer_mapping(s).expect("a layer is selected")
}

/// The photo's rectangle in window points.
pub(crate) fn photo_rect(rt: &Rt) -> [f32; 4] {
    let [x, y, w, h] = element_rect(rt, "preview");
    let img = rt.state.zoom.image_rect(w, h, rt.state.preview_aspect());
    [x + img[0], y + img[1], img[2], img[3]]
}

/// Window point of the photo's normalized `uv`.
pub(crate) fn on_photo(rt: &Rt, uv: [f32; 2]) -> (f32, f32) {
    let r = photo_rect(rt);
    (r[0] + uv[0] * r[2], r[1] + uv[1] * r[3])
}

pub(crate) fn drag(rt: &mut Rt, from: (f32, f32), to: (f32, f32)) {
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
    let p = handles
        .into_iter()
        .find(|(h, _)| h == id)
        .expect("handle")
        .1;
    (p[0], p[1])
}

/// Adds a rotated, cropped-in geometry above everything.
pub(crate) fn rotate_photo(rt: &mut Rt) {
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
        assert_eq!(m.name, None, "a new mask is unnamed");
        assert_eq!(
            mask_title(s.rec.as_ref().unwrap(), m.id),
            format!("Mask {}", i + 1)
        );
        assert_eq!(m.mask.layers.len(), 1);
        assert_eq!(m.mask.layers[0].source.tool.0, *tool);
        assert_eq!(m.mask.layers[0].combine, Combine::Add);
        assert_eq!(view_of(s).layer, Some(m.mask.layers[0].source.id));
        assert_eq!(
            crate::panel_view(s),
            PanelView::Layer(m.mask.layers[0].source.id)
        );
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
    add_layer_of(&mut rt, "builtin.mask.linear");
    let ids = layer_ids(&rt.state);
    assert_eq!(mask_of(&rt.state).mask.layers[1].combine, Combine::Add);
    assert_eq!(
        view_of(&rt.state).layer,
        Some(ids[1]),
        "the new layer's panel is open"
    );
    rt.update(|s, _| edit_layer(s, ids[1], Quality::Final, |l| l.combine = Combine::Subtract));
    tap(&mut rt, "mask-layers");
    settled(&mut rt);
    assert_eq!(crate::panel_view(&rt.state), PanelView::Layers);

    // Dragging the second row above the first makes it first, so it adds (after the
    // first-layer warning).
    let h = element_rect(&rt, &format!("drag-{}", ids[1].0));
    let c = (h[0] + h[2] * 0.5, h[1] + h[3] * 0.5);
    drag(&mut rt, c, (c.0, c.1 - crate::STACK_ROW_PITCH));
    assert_eq!(layer_ids(&rt.state), ids, "not before the answer");
    tap(&mut rt, "first-layer-ok");
    settled(&mut rt);
    assert_eq!(layer_ids(&rt.state), [ids[1], ids[0]]);
    assert_eq!(mask_of(&rt.state).mask.layers[0].combine, Combine::Add);

    // The choice does nothing on the first layer, and works on the second.
    rt.update(|s, _| {
        edit_layer(s, ids[1], Quality::Final, |l| {
            l.combine = Combine::Intersect
        })
    });
    assert_eq!(mask_of(&rt.state).mask.layers[0].combine, Combine::Add);
    rt.update(|s, _| {
        edit_layer(s, ids[0], Quality::Final, |l| {
            l.combine = Combine::Intersect
        })
    });
    assert_eq!(
        mask_of(&rt.state).mask.layers[1].combine,
        Combine::Intersect
    );

    rt.update(|s, _| crate::set_param(s, ids[0], &[Seg::Density], 0.4, Quality::Final));
    assert_eq!(
        crate::current_scalar(&rt.state, ids[0], &[Seg::Density]),
        Some(0.4)
    );
    tap(&mut rt, &format!("layer-invert-{}", ids[0].0));
    assert!(mask_of(&rt.state).mask.layers[1].invert);
    tap(&mut rt, &format!("toggle-{}", ids[0].0));
    assert!(!mask_of(&rt.state).mask.layers[1].source.enabled);
    tap(&mut rt, &format!("toggle-{}", ids[0].0));
    // With the first layer off, the next enabled one would subtract from nothing: it adds.
    tap(&mut rt, &format!("toggle-{}", ids[1].0));
    tap(&mut rt, "first-layer-ok");
    assert_eq!(mask_of(&rt.state).mask.layers[1].combine, Combine::Add);
    tap(&mut rt, &format!("toggle-{}", ids[1].0));
    tap(&mut rt, &format!("toggle-{}", ids[0].0));

    // Deleting the first leaves the other, adding; deleting that leaves an empty mask.
    tap(&mut rt, &format!("layer-delete-{}", ids[1].0));
    assert_eq!(layer_ids(&rt.state), [ids[0]]);
    assert_eq!(mask_of(&rt.state).mask.layers[0].combine, Combine::Add);
    assert_eq!(view_of(&rt.state).layer, None, "its panel closed");
    settled(&mut rt);
    tap(&mut rt, &format!("layer-delete-{}", ids[0].0));
    assert!(layer_ids(&rt.state).is_empty());
    settled(&mut rt);
    tap(&mut rt, "mask-invert");
    assert!(mask_of(&rt.state).mask.invert);
    tap(&mut rt, "mask-feather-toggle");
    assert_eq!(mask_of(&rt.state).mask.modifiers.len(), 1);
    rt.update(|s, _| toggle_feather(s));
    assert!(mask_of(&rt.state).mask.modifiers.is_empty());
}

#[test]
fn rename_duplicate_and_delete_from_the_more_menu() {
    let mut rt = opened();
    add(&mut rt, "builtin.mask.radial");
    tap(&mut rt, "mask-more");
    tap(&mut rt, "mask-rename");
    rt.update(|s, _| s.rename_text = rune::TextEdit::new("Face"));
    tap(&mut rt, "rename-ok");
    assert_eq!(mask_of(&rt.state).name.as_deref(), Some("Face"));

    let original = adjust(&mut rt);
    rt.update(|s, _| crate::add_tool(s, &ToolId::new("builtin.basic")));
    masks_panel(&mut rt);
    tap(&mut rt, &format!("mask-edit-{}", original.0));
    tap(&mut rt, "mask-more");
    tap(&mut rt, "mask-duplicate");
    settled(&mut rt);
    let rec = rt.state.rec.as_ref().unwrap();
    assert_ne!(mask_of(&rt.state).id, original);
    assert_eq!(mask_of(&rt.state).name.as_deref(), Some("Face copy 1"));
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
    settled(&mut rt);
    assert_eq!(
        crate::panel_view(&rt.state),
        PanelView::Masks,
        "back to the list"
    );
    let rec = rt.state.rec.as_ref().unwrap();
    assert_eq!(mask_list(rec).map(|m| m.id).collect::<Vec<_>>(), [original]);
    // Delete, duplicate, add tool, rename, add layer, add mask.
    assert_eq!(steps(&rt.state), 6);
}

#[test]
fn the_brush_paints_erases_and_two_fingers_cancel_it() {
    let mut rt = opened();
    add(&mut rt, "builtin.mask.brush");
    let before_steps = steps(&rt.state);
    let (a, b) = (on_photo(&rt, [0.3, 0.5]), on_photo(&rt, [0.7, 0.5]));
    rt.pointer_down(a.0, a.1);
    rt.frame(1.0 / 60.0);
    for i in 1..=20 {
        rt.pointer_move(a.0 + (b.0 - a.0) * i as f32 / 20.0, a.1);
        rt.frame(1.0 / 60.0);
        std::thread::sleep(Duration::from_millis(5));
    }
    element_rect(&rt, "brush-circle");
    assert!(
        !strokes(&rt.state).is_empty(),
        "the stroke shows while painting"
    );
    rt.pointer_up(b.0, b.1);
    rt.frame(1.0 / 60.0);
    settled(&mut rt);
    assert_eq!(steps(&rt.state), before_steps + 1, "one step per stroke");
    let st = strokes(&rt.state);
    assert_eq!(st.len(), 1);
    // The photo is 320×200: 0.3 of its width, and half its height, in long-edge units.
    let (first, last) = (st[0].points[0].at, st[0].points.last().unwrap().at);
    assert!(first.dist(Pt::new(0.3, 0.3125)) < 0.01, "{first:?}");
    assert!(last.dist(Pt::new(0.7, 0.3125)) < 0.01, "{last:?}");
    assert!(
        (st[0].radius - 0.03).abs() < 1e-3,
        "at fit the size is the parameter's"
    );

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
    let before_steps = steps(&rt.state);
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
    assert_eq!(steps(&rt.state), before_steps);
    assert!(rt.state.zoom.is_zoomed(), "the two fingers zoomed");

    // Zoomed in, the brush keeps its size on screen: smaller on the photo.
    let z = rt.state.zoom.zoom;
    let p = element_rect(&rt, "preview");
    tap_at(&mut rt, (p[0] + p[2] * 0.5, p[1] + p[3] * 0.5));
    settled(&mut rt);
    let r = strokes(&rt.state)[2].radius;
    assert!((r * z - 0.03).abs() < 2e-3, "{r} at zoom {z}");
}

pub(crate) fn tap_at(rt: &mut Rt, p: (f32, f32)) {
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
    assert!(
        alpha(uv[0], uv[1]) > 110,
        "red under the finger: dab {dab:?}"
    );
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
    let before_steps = steps(&rt.state);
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
        assert!(
            off < if id == "rotation" { 8.0 } else { 1.5 },
            "{id}: {off}"
        );
    }
    assert_eq!(steps(&rt.state), before_steps + 4);
    tap(&mut rt, "undo");
    assert_eq!(steps(&rt.state), before_steps + 3);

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
    drag(
        &mut rt,
        (p[0] + 12.0, p[1] + 12.0),
        (p[0] + 42.0, p[1] + 32.0),
    );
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
fn the_overlay_toggles_hides_while_adjusting_and_drops_stale_answers() {
    let mut rt = opened();
    add(&mut rt, "builtin.mask.radial");
    element_rect(&rt, "mask-overlay");
    tap(&mut rt, "mask-overlay-toggle");
    assert!(!has(&rt, "mask-overlay"));
    tap(&mut rt, "mask-overlay-toggle");
    assert!(has(&rt, "mask-overlay"));

    // Edit Adjustments starts without it.
    adjust(&mut rt);
    assert!(!has(&rt, "mask-overlay"));
    tap(&mut rt, "mask-overlay-toggle");
    // Dragging an adjustment's slider hides it until release.
    tap(&mut rt, "tool-builtin.basic");
    settled(&mut rt);
    assert!(has(&rt, "mask-overlay"));
    let id = rt.state.pending.as_ref().unwrap().id;
    let key = crate::param_key(id, &[Seg::Key("tone".into()), Seg::Key("exposure".into())]);
    let k = element_rect(&rt, &key);
    let y = k[1] + k[3] * 0.5;
    rt.pointer_down(k[0] + k[2] * 0.5, y);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(k[0] + k[2] * 0.7, y);
    rt.frame(1.0 / 60.0);
    rt.frame(1.0 / 60.0);
    assert!(!has(&rt, "mask-overlay"), "hidden during the drag");
    rt.pointer_up(k[0] + k[2] * 0.7, y);
    rt.frame(1.0 / 60.0);
    rt.frame(1.0 / 60.0);
    assert!(has(&rt, "mask-overlay"), "back after it");
    settled(&mut rt);

    // An answer for what was open before never shows.
    let old = rt.state.masks.shown.unwrap();
    add(&mut rt, "builtin.mask.linear");
    let shown = rt.state.masks.shown;
    let out = OverlayOut {
        key: old,
        img: OverlayImage {
            w: 1,
            h: 1,
            rgba: vec![255; 4],
        },
    };
    rt.update(|s, _| assert!(!apply_overlay(s, out)));
    assert_eq!(rt.state.masks.shown, shown);
    rt.update(|s, _| {
        s.masks.drop_answers();
        assert_eq!(s.masks.shown, None);
    });
}

#[test]
fn the_panel_lists_shows_and_hides_the_masks() {
    let mut rt = opened();
    tap(&mut rt, "tool-builtin.basic");
    tap(&mut rt, "tool-masks");
    settled(&mut rt);
    assert_eq!(crate::panel_view(&rt.state), PanelView::Masks);
    assert!(rt.state.pending.is_none(), "one panel at a time");
    assert!(!has(&rt, "mask-add-first"), "only the header adds");
    let first = add(&mut rt, "builtin.mask.radial");
    let first = layer(rt.state.rec.as_ref().unwrap(), first).unwrap().0.id;
    let second = add(&mut rt, "builtin.mask.linear");
    let second = layer(rt.state.rec.as_ref().unwrap(), second).unwrap().0.id;
    masks_panel(&mut rt);
    let y = |id: InstanceId| element_rect(&rt, &format!("mask-{}", id.0))[1];
    assert!(y(second) < y(first), "last applied first");
    for key in ["mask-edit", "mask-adjust", "toggle", "mask-overlay"] {
        let r = element_rect(&rt, &format!("{key}-{}", first.0));
        assert!(r[2] >= 48.0 && r[3] >= 48.0, "{key} {r:?}");
    }

    let shown = rt.state.preview.with_rgba(|_, _, px| px.to_vec()).unwrap();
    tap(&mut rt, &format!("mask-adjust-{}", first.0));
    tap(&mut rt, "tool-builtin.basic");
    let id = rt.state.pending.as_ref().unwrap().id;
    let path = [Seg::Key("tone".into()), Seg::Key("exposure".into())];
    rt.update(|s, _| crate::set_param(s, id, &path, 2.0, Quality::Final));
    masks_panel(&mut rt);
    let pixels = |rt: &Rt| rt.state.preview.with_rgba(|_, _, px| px.to_vec()).unwrap();
    assert_ne!(pixels(&rt), shown);
    tap(&mut rt, &format!("toggle-{}", first.0));
    settled(&mut rt);
    let rec = rt.state.rec.as_ref().unwrap();
    assert!(!find_stack(&rec.stack, first).unwrap().enabled);
    assert_eq!(pixels(&rt), shown, "a hidden mask has no effect");

    // Only the edit button opens a screen, not the row itself (its name renames the mask); the
    // cell and the close button close the panel.
    tap(&mut rt, &format!("mask-info-{}", first.0));
    assert_eq!(rt.state.masks.screen(), None);
    assert_eq!(
        rt.state.rename.as_ref().map(|r| r.id),
        Some(first),
        "the name renames"
    );
    tap(&mut rt, "rename-cancel");
    assert_eq!(crate::panel_view(&rt.state), PanelView::Masks);
    tap(&mut rt, "tool-masks");
    assert_eq!(crate::panel_view(&rt.state), PanelView::Hidden);
    tap(&mut rt, "tool-masks");
    tap(&mut rt, "tool-builtin.basic");
    assert!(matches!(crate::panel_view(&rt.state), PanelView::Tool(_)));
    tap(&mut rt, "tool-masks");
    settled(&mut rt);
    close_panel(&mut rt);
    assert_eq!(crate::panel_view(&rt.state), PanelView::Hidden);
}

#[test]
fn back_from_either_screen_opens_the_panel_and_keeps_the_zoom() {
    let mut rt = opened();
    add(&mut rt, "builtin.mask.radial");
    let mask = rt.state.masks.open_mask().unwrap();
    masks_panel(&mut rt);
    rt.update(|s, _| {
        let aspect = s.preview_aspect();
        s.zoom.zoom_at(2.0, [100.0, 100.0], aspect, s.frame_px);
        s.schedule_zoom_tiles(Quality::Final);
    });
    settled(&mut rt);
    let zoom = (rt.state.zoom.zoom, rt.state.zoom.pan);
    for (key, screen) in [("mask-edit", Screen::Mask), ("mask-adjust", Screen::Adjust)] {
        tap(&mut rt, &format!("{key}-{}", mask.0));
        settled(&mut rt);
        assert_eq!(rt.state.masks.screen(), Some(screen));
        assert_eq!(crate::panel_view(&rt.state), PanelView::Hidden);
        assert!(!has(&rt, "open") && !has(&rt, "export"));
        element_rect(&rt, "undo");
        element_rect(&rt, "redo");
        escape(&mut rt);
        settled(&mut rt);
        assert_eq!(rt.state.masks.screen(), None);
        assert_eq!(crate::panel_view(&rt.state), PanelView::Masks);
        assert_eq!((rt.state.zoom.zoom, rt.state.zoom.pan), zoom);
    }
    // Back closes an open menu before it leaves.
    tap(&mut rt, &format!("mask-edit-{}", mask.0));
    tap(&mut rt, "mask-more");
    escape(&mut rt);
    assert_eq!(view_of(&rt.state).menu, None);
    escape(&mut rt);
    assert!(rt.state.masks.view.is_none());

    // The stack lists masks like any entry; its edit button opens Edit Mask.
    settled(&mut rt);
    tap(&mut rt, "stack");
    settled(&mut rt);
    element_rect(&rt, &format!("entry-{}", mask.0));
    tap(&mut rt, &format!("stack-edit-{}", mask.0));
    assert_eq!(rt.state.masks.open_mask(), Some(mask));
    assert_eq!(rt.state.masks.screen(), Some(Screen::Mask));
    tap(&mut rt, "mask-back");
    settled(&mut rt);
    assert_eq!(crate::panel_view(&rt.state), PanelView::Masks);
    tap(&mut rt, "stack");
    settled(&mut rt);
    tap(&mut rt, &format!("remove-{}", mask.0));
    assert!(rt.state.rec.as_ref().unwrap().stack.is_empty());
}

#[test]
fn adding_a_mask_puts_an_empty_one_in_the_stack_and_stays_on_the_list() {
    let mut rt = opened();
    let before = rt.state.rec.clone();
    let first = new_mask(&mut rt);
    assert_eq!(rt.state.masks.screen(), None, "no screen opens");
    assert_eq!(crate::panel_view(&rt.state), PanelView::Masks);
    let m = find_stack(&rt.state.rec.as_ref().unwrap().stack, first)
        .unwrap()
        .clone();
    assert_eq!(m.name, None);
    assert_eq!(mask_title(rt.state.rec.as_ref().unwrap(), first), "Mask 1");
    assert!(m.mask.layers.is_empty() && m.entries.is_empty());
    assert_eq!(steps(&rt.state), 1, "one step");
    element_rect(&rt, &format!("mask-{}", first.0));
    let second = new_mask(&mut rt);
    let rec = rt.state.rec.as_ref().unwrap();
    assert_eq!(mask_title(rec, second), "Mask 2");
    tap(&mut rt, "undo");
    tap(&mut rt, "undo");
    assert_eq!(rt.state.rec.as_ref().unwrap().stack, before.unwrap().stack);
    assert_eq!(crate::panel_view(&rt.state), PanelView::Masks);

    // An empty mask's screens work, and the Layers cell lists nothing.
    let mask = new_mask(&mut rt);
    tap(&mut rt, &format!("mask-edit-{}", mask.0));
    settled(&mut rt);
    assert_eq!(rt.state.masks.open_mask(), Some(mask));
    tap(&mut rt, "mask-layers");
    assert_eq!(crate::panel_view(&rt.state), PanelView::Layers);
    tap(&mut rt, "mask-layers");
    assert_eq!(crate::panel_view(&rt.state), PanelView::Hidden);
    tap(&mut rt, "mask-more");
    assert_eq!(view_of(&rt.state).menu, Some(Menu::More));
}

#[test]
fn the_panel_shows_one_mask_in_red_over_the_photo() {
    let mut rt = opened();
    let first = new_mask(&mut rt);
    tap(&mut rt, &format!("mask-edit-{}", first.0));
    add_layer_of(&mut rt, "builtin.mask.radial");
    let second = new_mask(&mut rt);
    tap(&mut rt, &format!("mask-edit-{}", second.0));
    add_layer_of(&mut rt, "builtin.mask.linear");
    masks_panel(&mut rt);
    assert!(!has(&rt, "mask-overlay"));
    let toggle = |rt: &mut Rt, id: InstanceId| {
        tap(rt, &format!("mask-overlay-{}", id.0));
        settled(rt);
    };
    toggle(&mut rt, first);
    assert_eq!(rt.state.masks.peek, Some(first));
    element_rect(&rt, "mask-overlay");
    assert_eq!(rt.state.masks.shown.map(|k| k.mask), Some(first));
    // One at a time.
    toggle(&mut rt, second);
    assert_eq!(rt.state.masks.peek, Some(second));
    assert_eq!(rt.state.masks.shown.map(|k| k.mask), Some(second));
    toggle(&mut rt, second);
    assert_eq!(rt.state.masks.peek, None);
    assert!(!has(&rt, "mask-overlay"));

    // Closing the panel turns it off, and it stays off when the panel opens again.
    toggle(&mut rt, first);
    close_panel(&mut rt);
    settled(&mut rt);
    assert!(!has(&rt, "mask-overlay"));
    assert_eq!(rt.state.masks.peek, None);
    masks_panel(&mut rt);
    assert!(!has(&rt, "mask-overlay"));

    // So does opening a screen, and deleting the mask.
    toggle(&mut rt, first);
    tap(&mut rt, &format!("mask-edit-{}", second.0));
    settled(&mut rt);
    masks_panel(&mut rt);
    assert_eq!(rt.state.masks.peek, None);
    toggle(&mut rt, first);
    rt.update(|s, _| crate::remove_entry(s, first));
    settled(&mut rt);
    assert_eq!(rt.state.masks.peek, None);
    assert!(!has(&rt, "mask-overlay"));
    tap(&mut rt, "undo");
    settled(&mut rt);
    assert!(
        !has(&rt, "mask-overlay"),
        "undoing the delete does not bring it back"
    );

    // And another photo.
    toggle(&mut rt, first);
    element_rect(&rt, "mask-overlay");
    open_via(&mut rt, "other.png", photo_png2());
    settle(&mut rt, "second photo", |s| {
        s.has_preview && idle(s) && s.name == "other.png"
    });
    assert_eq!(rt.state.masks.peek, None);
    assert!(!has(&rt, "mask-overlay"));
}

#[test]
fn a_layer_cell_lists_its_types_layers_and_adds_from_there() {
    let mut rt = opened();
    let first = add(&mut rt, "builtin.mask.radial");
    let cell = "layer-tool-builtin.mask.radial";
    let keys = LAYER_TOOLS.iter().map(|t| format!("layer-tool-{t}"));
    for key in keys.chain(["mask-layers".to_string()]) {
        let r = element_rect(&rt, &key);
        assert!(r[0] >= 0.0 && r[0] + r[2] <= 390.0, "{key} {r:?}");
    }
    let brush_cell = element_rect(&rt, "layer-tool-builtin.mask.brush");
    assert!(
        element_rect(&rt, "mask-layers")[0] < brush_cell[0],
        "Layers first"
    );
    assert!(
        !has(&rt, "in-stack-builtin.mask.radial"),
        "no dot on the open cell"
    );
    tap(&mut rt, cell);
    settled(&mut rt);
    assert_eq!(crate::panel_view(&rt.state), PanelView::Hidden);
    assert!(has(&rt, "in-stack-builtin.mask.radial"));
    assert!(!has(&rt, "mask-handles"), "its handles close with it");

    // The cell lists the layers of its type without adding one; a row opens its panel.
    tap(&mut rt, cell);
    settled(&mut rt);
    assert_eq!(
        crate::panel_view(&rt.state),
        PanelView::LayerType("builtin.mask.radial")
    );
    assert_eq!(layer_ids(&rt.state), [first]);
    element_rect(&rt, &format!("type-layer-{}", first.0));
    tap_off_name(&mut rt, &format!("type-open-{}", first.0));
    settled(&mut rt);
    assert_eq!(crate::panel_view(&rt.state), PanelView::Layer(first));

    // Another type's list starts empty; its + adds a layer and opens it, as one step, and
    // its cell closes the panel again.
    let before = steps(&rt.state);
    tap(&mut rt, "layer-tool-builtin.mask.brush");
    settled(&mut rt);
    assert_eq!(
        crate::panel_view(&rt.state),
        PanelView::LayerType("builtin.mask.brush")
    );
    assert_eq!(layer_ids(&rt.state), [first], "nothing added");
    tap(&mut rt, "layer-type-add");
    settled(&mut rt);
    let brush = layer_ids(&rt.state)[1];
    assert_eq!(crate::panel_view(&rt.state), PanelView::Layer(brush));
    assert_eq!(steps(&rt.state), before + 1);
    tap(&mut rt, "layer-tool-builtin.mask.brush");
    assert_eq!(crate::panel_view(&rt.state), PanelView::Hidden);

    // The list hides, shows and deletes its layers, and its close button closes it.
    tap(&mut rt, cell);
    settled(&mut rt);
    tap(&mut rt, &format!("toggle-{}", first.0));
    assert!(!rt.state.find_instance(first).unwrap().enabled);
    tap(&mut rt, &format!("toggle-{}", first.0));
    tap(&mut rt, "layer-type-add");
    settled(&mut rt);
    let second = layer_ids(&rt.state)[2];
    tap(&mut rt, cell);
    settled(&mut rt);
    tap(&mut rt, cell);
    settled(&mut rt);
    tap(&mut rt, &format!("type-delete-{}", second.0));
    settled(&mut rt);
    assert_eq!(layer_ids(&rt.state), [first, brush]);
    assert_eq!(
        crate::panel_view(&rt.state),
        PanelView::LayerType("builtin.mask.radial")
    );
    close_panel(&mut rt);
    assert_eq!(crate::panel_view(&rt.state), PanelView::Hidden);

    // The header's + adds another; the dropdown switches and deletes.
    tap(&mut rt, cell);
    settled(&mut rt);
    tap_off_name(&mut rt, &format!("type-open-{}", first.0));
    settled(&mut rt);
    tap(&mut rt, &format!("add-instance-{}", first.0));
    settled(&mut rt);
    let second = layer_ids(&rt.state)[2];
    assert_eq!(crate::panel_view(&rt.state), PanelView::Layer(second));
    tap(&mut rt, "instance-dropdown-builtin.mask.radial");
    settled(&mut rt);
    tap(&mut rt, &format!("instance-option-{}", first.0));
    settled(&mut rt);
    assert_eq!(crate::panel_view(&rt.state), PanelView::Layer(first));
    tap(&mut rt, "instance-dropdown-builtin.mask.radial");
    settled(&mut rt);
    tap(&mut rt, &format!("instance-delete-{}", first.0));
    settled(&mut rt);
    assert_eq!(
        crate::panel_view(&rt.state),
        PanelView::Layer(second),
        "the nearest"
    );
    tap(&mut rt, &format!("instance-delete-{}", second.0));
    settled(&mut rt);
    assert_eq!(crate::panel_view(&rt.state), PanelView::Hidden);
    assert!(!rt.state.instance_menu);

    // Reset and the switch work on the layer; the Layers list returns to its panel.
    let id = add_layer_of(&mut rt, "builtin.mask.radial");
    rt.update(|s, _| crate::set_param(s, id, &[Seg::Key("angle".into())], 30.0, Quality::Final));
    tap(&mut rt, &format!("reset-{}", id.0));
    let angle = |rt: &Rt| crate::current_scalar(&rt.state, id, &[Seg::Key("angle".into())]);
    assert_eq!(angle(&rt), Some(0.0));
    tap(&mut rt, &format!("toggle-tool-{}", id.0));
    assert!(!rt.state.find_instance(id).unwrap().enabled);
    tap(&mut rt, "mask-layers");
    settled(&mut rt);
    close_panel(&mut rt);
    assert_eq!(crate::panel_view(&rt.state), PanelView::Layer(id));
    settled(&mut rt);
    close_panel(&mut rt);
    assert_eq!(crate::panel_view(&rt.state), PanelView::Hidden);
}

#[test]
fn a_layers_panel_starts_with_how_it_joins_the_mask() {
    let mut rt = opened();
    let id = add(&mut rt, "builtin.mask.radial");
    let y = |key: &str| element_rect(&rt, key)[1];
    let combine = y(&format!("combine-{}-Add", id.0));
    assert!(
        y(&format!("tool-header-{}", id.0)) < combine,
        "under the header"
    );
    let feather = crate::param_key(id, &[Seg::Key("feather".into())]);
    assert!(combine < y(&feather), "above the layer's own settings");
}

#[test]
fn adjustments_are_the_editor_on_the_masks_own_tools() {
    let mut rt = opened();
    add(&mut rt, "builtin.mask.radial");
    let mask = adjust(&mut rt);
    for key in ["tool-builtin.geometry", "tool-masks", "tool-raw"] {
        assert!(!has(&rt, key), "{key}");
    }
    let entries = |rt: &Rt| {
        find_stack(&rt.state.rec.as_ref().unwrap().stack, mask)
            .unwrap()
            .entries
            .clone()
    };

    // Pending until its first change, which lands in the mask.
    tap(&mut rt, "tool-builtin.basic");
    tap(&mut rt, "tool-builtin.basic");
    assert!(entries(&rt).is_empty() && rt.state.pending.is_none());
    tap(&mut rt, "tool-builtin.basic");
    let id = rt.state.pending.as_ref().unwrap().id;
    let path = [Seg::Key("tone".into()), Seg::Key("exposure".into())];
    rt.update(|s, _| crate::set_param(s, id, &path, 1.0, Quality::Final));
    settled(&mut rt);
    assert_eq!(entries(&rt).len(), 1);
    assert_eq!(rt.state.rec.as_ref().unwrap().stack.len(), 1);
    assert_eq!(crate::panel_view(&rt.state), PanelView::Tool(id));

    // The header's + adds a second one here, and names tell them apart.
    tap(&mut rt, &format!("add-instance-{}", id.0));
    settled(&mut rt);
    let second = rt.state.selected.unwrap();
    assert_eq!(entries(&rt).len(), 2);
    let (eng, rec) = (
        rt.state.engine.clone().unwrap(),
        rt.state.rec.clone().unwrap(),
    );
    assert_eq!(
        instance_name(&eng, &rec, rec.find(second).unwrap()),
        "Basic · 2"
    );
    tap(&mut rt, "instance-dropdown-builtin.basic");
    settled(&mut rt);
    tap(&mut rt, &format!("instance-option-{}", id.0));
    assert_eq!(rt.state.selected, Some(id));

    // The stack button lists the mask's tools; rows reorder, toggle, edit and remove.
    settled(&mut rt);
    tap(&mut rt, "stack");
    settled(&mut rt);
    assert!(
        !has(&rt, &format!("entry-{}", mask.0)),
        "not the photo's stack"
    );
    let h = element_rect(&rt, &format!("drag-{}", second.0));
    let c = (h[0] + h[2] * 0.5, h[1] + h[3] * 0.5);
    drag(&mut rt, c, (c.0, c.1 + crate::STACK_ROW_PITCH));
    settled(&mut rt);
    let order: Vec<InstanceId> = entries(&rt).iter().map(|e| e.id()).collect();
    assert_eq!(order, [second, id]);
    tap(&mut rt, &format!("toggle-{}", second.0));
    assert!(!rt.state.find_instance(second).unwrap().enabled);
    tap(&mut rt, &format!("remove-{}", second.0));
    assert_eq!(entries(&rt).len(), 1);
    settled(&mut rt);
    tap(&mut rt, &format!("stack-edit-{}", id.0));
    assert_eq!(crate::panel_view(&rt.state), PanelView::Tool(id));

    // With an adjustment open, a one-finger drag adjusts it; set to adjust only when not
    // zoomed, the zoomed photo pans.
    rt.state.settings.photo_drag = crate::settings::PhotoDrag::AdjustWhenNotZoomed;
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

    // Deleting the last instance leaves the panel on a pending one, as in the editor.
    rt.update(|s, _| crate::delete_instance(s, id));
    assert!(entries(&rt).is_empty());
    assert_eq!(rt.state.pending.as_ref().unwrap().tool.0, "builtin.basic");
    tap(&mut rt, "mask-back");
    assert!(rt.state.pending.is_none());
}

#[test]
fn the_stack_lists_a_masks_adjustments_under_it() {
    let mut rt = opened();
    add(&mut rt, "builtin.mask.radial");
    let mask = adjust(&mut rt);
    let inner = |rt: &Rt| -> Vec<InstanceId> {
        let rec = rt.state.rec.as_ref().unwrap();
        find_stack(&rec.stack, mask)
            .unwrap()
            .entries
            .iter()
            .map(|e| e.id())
            .collect()
    };
    rt.update(|s, _| {
        crate::add_tool(s, &ToolId::new("builtin.basic"));
        crate::add_tool(s, &ToolId::new("builtin.vignette"));
        s.set_selected(None);
    });
    let [a, b] = inner(&rt)[..] else {
        panic!("two adjustments")
    };
    masks_panel(&mut rt);
    tap(&mut rt, "tool-builtin.basic");
    let path = [Seg::Key("tone".into()), Seg::Key("exposure".into())];
    let id = rt.state.pending.as_ref().unwrap().id;
    rt.update(|s, _| crate::set_param(s, id, &path, 0.5, Quality::Final));
    settled(&mut rt);
    tap(&mut rt, "stack");
    settled(&mut rt);

    // Indented under the mask's row, last applied first.
    let row = |rt: &Rt, id: InstanceId| element_rect(rt, &format!("entry-{}", id.0));
    let (m, ra, rb) = (row(&rt, mask), row(&rt, a), row(&rt, b));
    assert!(
        ra[0] > m[0] + 16.0 && rb[0] > m[0] + 16.0,
        "indented: {m:?} {ra:?}"
    );
    assert!(m[1] < rb[1] && rb[1] < ra[1], "{m:?} {rb:?} {ra:?}");

    // Their buttons act inside the mask.
    tap(&mut rt, &format!("toggle-{}", a.0));
    assert!(!rt.state.find_instance(a).unwrap().enabled);
    tap(&mut rt, &format!("toggle-{}", a.0));

    // A drag moves one only within its mask.
    let top = rt
        .state
        .rec
        .as_ref()
        .unwrap()
        .stack
        .iter()
        .map(|e| e.id())
        .collect::<Vec<_>>();
    let h = element_rect(&rt, &format!("drag-{}", b.0));
    let c = (h[0] + h[2] * 0.5, h[1] + h[3] * 0.5);
    drag(&mut rt, c, (c.0, c.1 + crate::STACK_ROW_PITCH * 3.0));
    settled(&mut rt);
    assert_eq!(inner(&rt), [b, a]);
    let after: Vec<_> = rt
        .state
        .rec
        .as_ref()
        .unwrap()
        .stack
        .iter()
        .map(|e| e.id())
        .collect();
    assert_eq!(after, top, "the photo's stack is as it was");

    // A drag of the mask moves it with its adjustments past the row below.
    let [first, second] = top[..] else {
        panic!("a tool and a mask")
    };
    let upper = if first == mask { second } else { first };
    let rows_y = |rt: &Rt| (row(rt, mask)[1], row(rt, upper)[1]);
    let (my, uy) = rows_y(&rt);
    let (moving, dy) = if my < uy {
        (mask, 4.0 * crate::STACK_ROW_PITCH)
    } else {
        (upper, crate::STACK_ROW_PITCH * 3.0 * 1.2)
    };
    let h = element_rect(&rt, &format!("drag-{}", moving.0));
    let c = (h[0] + h[2] * 0.5, h[1] + h[3] * 0.5);
    drag(&mut rt, c, (c.0, c.1 + dy));
    settled(&mut rt);
    let after: Vec<_> = rt
        .state
        .rec
        .as_ref()
        .unwrap()
        .stack
        .iter()
        .map(|e| e.id())
        .collect();
    assert_eq!(after, [second, first], "swapped");
    assert_eq!(inner(&rt), [b, a], "its adjustments went with it");

    // Edit opens Edit Adjustments on the mask with that adjustment's panel.
    tap(&mut rt, &format!("stack-edit-{}", a.0));
    settled(&mut rt);
    assert_eq!(rt.state.masks.screen(), Some(Screen::Adjust));
    assert_eq!(rt.state.masks.adjusted(), Some(mask));
    assert_eq!(crate::panel_view(&rt.state), PanelView::Tool(a));
    masks_panel(&mut rt);
    tap(&mut rt, "stack");
    settled(&mut rt);
    tap(&mut rt, &format!("remove-{}", a.0));
    assert_eq!(inner(&rt), [b]);
}

#[test]
fn a_masked_curves_histogram_reads_what_the_mask_sees() {
    let mut rt = opened();
    add(&mut rt, "builtin.mask.radial");
    adjust(&mut rt);
    rt.update(|s, _| crate::tap_tool(s, &ToolId::new("builtin.tone_curve")));
    let id = rt.state.pending.as_ref().unwrap().id;
    settle(&mut rt, "histogram", |s| {
        s.curve_histogram_for(id).is_some()
    });
    let s = &rt.state;
    let rec = s.rec.as_ref().unwrap();
    let before = crate::entries_before(
        s.engine.as_ref().unwrap(),
        rec,
        s.find_instance(id).unwrap(),
        s.pending_place(id),
    );
    assert!(before.is_empty(), "neither its own mask nor anything above");
}

/// The luma histogram of `px`, each pixel counting `w`, binned by hand.
fn weighted_luma(px: &[[f32; 4]], w: &[f32], working: &prism_core::WorkingSpace) -> Vec<f32> {
    let n = widgets::CURVE_HIST_BINS;
    let y = working.to_xyz().0[1];
    let mut bins = vec![0.0f32; n];
    for (p, w) in px.iter().zip(w) {
        let luma = (0..3).map(|c| y[c] as f32 * p[c]).sum::<f32>();
        let v = widgets::encode_srgb_channel(luma);
        bins[(v.clamp(0.0, 1.0) * (n - 1) as f32).round() as usize] += w;
    }
    let max = bins.iter().copied().fold(0.0, f32::max);
    bins.iter().map(|b| b / max).collect()
}

fn distance(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(a, b)| (a - b).abs()).sum()
}

#[test]
fn a_masked_curves_histogram_counts_only_the_masked_region() {
    let mut rt = opened();
    add(&mut rt, "builtin.mask.radial");
    let mask = adjust(&mut rt);
    rt.update(|s, _| crate::tap_tool(s, &ToolId::new("builtin.tone_curve")));
    let id = rt.state.pending.as_ref().unwrap().id;
    settle(&mut rt, "histogram", |s| {
        s.curve_histogram_for(id).is_some()
    });
    // What the curve sees, and its mask, at the histogram's resolution.
    let reference = |rt: &Rt| {
        let s = &rt.state;
        let (eng, rec) = (s.engine.as_ref().unwrap(), s.rec.as_ref().unwrap());
        let input =
            crate::input_record(eng, rec, s.find_instance(id).unwrap(), s.pending_place(id));
        let long = eng
            .render_size(&input, RenderRequest::full(1.0))
            .unwrap()
            .long_edge() as f32;
        let req = RenderRequest::full((crate::HISTOGRAM_LONG_EDGE / long).min(1.0))
            .develop_at((PREVIEW_LONG_EDGE / long).min(1.0));
        let (px, _) = eng.render_pixels(&input, req).unwrap();
        let (_, m, _) = eng.render_mask(rec, mask, req).unwrap();
        assert_eq!(m.len(), px.data.len());
        let whole = vec![1.0; m.len()];
        (
            weighted_luma(&px.data, &m, &rec.working),
            weighted_luma(&px.data, &whole, &rec.working),
        )
    };
    let hist = rt.state.curve_histogram_for(id).unwrap().luma.clone();
    let (masked, whole) = reference(&rt);
    assert!(
        distance(&hist, &masked) < 1e-3,
        "the mask-weighted histogram"
    );
    assert!(distance(&hist, &whole) > 1.0, "not the whole image's");

    // A change of the mask alone brings a new one.
    rt.update(|s, _| {
        s.edit(Quality::Final, |rec| {
            rec.find_mask_stack_mut(mask).unwrap().mask.invert = true;
        })
    });
    settle(&mut rt, "the inverted mask's histogram", |s| {
        idle(s) && s.curve_histogram_for(id).is_some_and(|h| h.luma != hist)
    });
    let inverted = rt.state.curve_histogram_for(id).unwrap().luma.clone();
    let (masked, _) = reference(&rt);
    assert!(distance(&inverted, &masked) < 1e-3);
    assert!(distance(&inverted, &hist) > 1.0);
}

/// A radial layer around `center` (frame fractions) of radius `r`.
fn radial(eng: &Engine, rec: &mut EditRecord, center: [f32; 2], r: f32) -> MaskLayer {
    let def = eng
        .registry()
        .tool(&ToolId::new("builtin.mask.radial"))
        .unwrap()
        .clone();
    let mut source = rec.instance(&def);
    let p = &mut source.params.0;
    p.insert(
        "center".into(),
        ParamValue::Point(Pt::new(center[0], center[1])),
    );
    p.insert("radius_x".into(), ParamValue::Float(r));
    p.insert("radius_y".into(), ParamValue::Float(r));
    MaskLayer {
        source,
        combine: Combine::Add,
        density: 1.0,
        invert: false,
    }
}

fn mask_of_layer(rec: &mut EditRecord, l: MaskLayer, entries: Vec<StackEntry>) -> MaskStack {
    let mut m = rec.mask_stack(
        "Mask",
        Mask {
            layers: vec![l],
            ..Mask::default()
        },
    );
    m.entries = entries;
    m
}

/// `curve`'s luma histogram in `rec`, and references binned by hand: weighted by the product
/// of the masks of `masks` rendered from `mask_rec`, and unweighted.
fn masked_luma(
    eng: &Engine,
    rec: &EditRecord,
    curve: &Instance,
    mask_rec: &EditRecord,
    masks: &[InstanceId],
) -> (Vec<f32>, Vec<f32>, Vec<f32>) {
    let hist = crate::render_curve_histogram(eng, rec, curve, None, false).unwrap();
    let input = crate::input_record(eng, rec, curve, None);
    let long = eng
        .render_size(&input, RenderRequest::full(1.0))
        .unwrap()
        .long_edge() as f32;
    let req = RenderRequest::full((crate::HISTOGRAM_LONG_EDGE / long).min(1.0))
        .develop_at((PREVIEW_LONG_EDGE / long).min(1.0));
    let (px, _) = eng.render_pixels(&input, req).unwrap();
    let mut w = vec![1.0f32; px.data.len()];
    for &id in masks {
        let (_, m, _) = eng.render_mask(mask_rec, id, req).unwrap();
        assert_eq!(m.len(), w.len());
        w.iter_mut().zip(&m).for_each(|(w, m)| *w *= m);
    }
    let whole = vec![1.0; w.len()];
    (
        hist.luma,
        weighted_luma(&px.data, &w, &rec.working),
        weighted_luma(&px.data, &whole, &rec.working),
    )
}

fn curve_instance(eng: &Engine, rec: &mut EditRecord) -> Instance {
    let def = eng
        .registry()
        .tool(&ToolId::new("builtin.tone_curve"))
        .unwrap()
        .clone();
    rec.instance(&def)
}

#[test]
fn nested_masks_weight_a_histogram_by_their_product() {
    let rt = opened();
    let eng = rt.state.engine.clone().unwrap();
    let mut rec = rt.state.rec.clone().unwrap();
    let curve = curve_instance(&eng, &mut rec);
    let (a, b) = (
        radial(&eng, &mut rec, [0.35, 0.5], 0.4),
        radial(&eng, &mut rec, [0.65, 0.5], 0.4),
    );
    let inner = mask_of_layer(&mut rec, b, vec![StackEntry::Tool(curve.clone())]);
    let outer = mask_of_layer(&mut rec, a, vec![StackEntry::Masked(inner.clone())]);
    let (outer_id, inner_id) = (outer.id, inner.id);
    rec.stack = vec![StackEntry::Masked(outer)];
    let (hist, both, whole) = masked_luma(&eng, &rec, &curve, &rec, &[outer_id, inner_id]);
    assert!(distance(&hist, &both) < 1e-3, "the product of both masks");
    let (_, only_inner, _) = masked_luma(&eng, &rec, &curve, &rec, &[inner_id]);
    let (_, only_outer, _) = masked_luma(&eng, &rec, &curve, &rec, &[outer_id]);
    assert!(
        distance(&hist, &only_inner) > 0.5,
        "not the inner mask alone"
    );
    assert!(
        distance(&hist, &only_outer) > 0.5,
        "not the outer mask alone"
    );
    assert!(distance(&hist, &whole) > 1.0);
}

#[test]
fn a_crop_after_the_mask_leaves_the_masked_histogram_whole() {
    let rt = opened();
    let eng = rt.state.engine.clone().unwrap();
    let mut rec = rt.state.rec.clone().unwrap();
    let curve = curve_instance(&eng, &mut rec);
    let l = radial(&eng, &mut rec, [0.4, 0.5], 0.3);
    let m = mask_of_layer(&mut rec, l, vec![StackEntry::Tool(curve.clone())]);
    let mask = m.id;
    let def = eng
        .registry()
        .tool(&ToolId::new("builtin.geometry"))
        .unwrap()
        .clone();
    let geometry = rec.instance(&def);
    let gid = geometry.id;
    rec.stack = vec![StackEntry::Masked(m), StackEntry::Tool(geometry)];
    eng.set_param(
        &mut rec,
        gid,
        &ParamPath::parse("crop.rect"),
        ParamValue::Rect(Rect::new(Pt::new(10.0, 10.0), Pt::new(70.0, 80.0))),
    )
    .unwrap();
    let (_, mask_rec) = crate::enclosing_masks(&rec, &curve, None);
    let (hist, masked, whole) = masked_luma(&eng, &rec, &curve, &mask_rec, &[mask]);
    assert!(
        distance(&hist, &masked) < 1e-3,
        "weighted in the frame the curve sees"
    );
    assert!(distance(&hist, &whole) > 1.0);
    // The crop does change the frame the whole record's mask lies in.
    let req = RenderRequest::full(0.5);
    let cropped = eng.render_mask(&rec, mask, req).unwrap().0;
    let uncropped = eng.render_mask(&mask_rec, mask, req).unwrap().0;
    assert_ne!((cropped.w, cropped.h), (uncropped.w, uncropped.h));
}

#[test]
fn a_disabled_mask_still_weights_its_histogram() {
    let rt = opened();
    let eng = rt.state.engine.clone().unwrap();
    let mut rec = rt.state.rec.clone().unwrap();
    let curve = curve_instance(&eng, &mut rec);
    let l = radial(&eng, &mut rec, [0.4, 0.5], 0.3);
    let mut m = mask_of_layer(&mut rec, l, vec![StackEntry::Tool(curve.clone())]);
    m.enabled = false;
    let mask = m.id;
    rec.stack = vec![StackEntry::Masked(m)];
    let (hist, masked, whole) = masked_luma(&eng, &rec, &curve, &rec, &[mask]);
    assert!(distance(&hist, &masked) < 1e-3);
    assert!(distance(&hist, &whole) > 1.0);
}

#[test]
fn another_photo_leaves_the_mask_screens() {
    let mut rt = opened();
    add(&mut rt, "builtin.mask.brush");
    let old = rt.state.masks.shown.unwrap();
    open_via(&mut rt, "other.png", photo_png2());
    settle(&mut rt, "second photo", |s| {
        s.has_preview && idle(s) && s.name == "other.png"
    });
    assert!(rt.state.masks.view.is_none() && !rt.state.masks_open);
    assert_eq!(steps(&rt.state), 0, "a history of its own");
    assert!(rt.state.rec.as_ref().unwrap().stack.is_empty());
    add(&mut rt, "builtin.mask.radial");
    let out = OverlayOut {
        key: old,
        img: OverlayImage {
            w: 1,
            h: 1,
            rgba: vec![255; 4],
        },
    };
    rt.update(|s, _| assert!(!apply_overlay(s, out)));
}

#[test]
fn exports_include_the_mask() {
    let mut rt = opened();
    let eng = rt.state.engine.clone().unwrap();
    let plain = crate::export_jpeg(&eng, rt.state.rec.as_ref().unwrap()).unwrap();
    add(&mut rt, "builtin.mask.radial");
    adjust(&mut rt);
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
    let px = |jpeg: &[u8], x, y| {
        image::load_from_memory(jpeg)
            .unwrap()
            .to_rgb8()
            .get_pixel(x, y)
            .0
    };
    // The radial's default center is (0.5, 0.33) of the 320 px long edge.
    let (a, b) = (px(&plain, 160, 105), px(&masked, 160, 105));
    assert!(b[1] > a[1] + 30, "brighter inside: {a:?} {b:?}");
    let (a, b) = (px(&plain, 5, 5), px(&masked, 5, 5));
    assert!(
        a.iter().zip(b).all(|(a, b)| a.abs_diff(b) < 6),
        "{a:?} {b:?}"
    );
}

#[test]
fn a_disabled_gradients_handles_are_not_draggable() {
    let mut rt = opened();
    add(&mut rt, "builtin.mask.radial");
    let id = view_of(&rt.state).layer.unwrap();
    tap(&mut rt, &format!("toggle-tool-{}", id.0));
    settled(&mut rt);
    let center = |rt: &Rt| -> Pt {
        rt.state
            .find_instance(id)
            .unwrap()
            .params
            .get("center")
            .unwrap()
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

#[test]
fn losing_the_engine_leaves_the_screens_and_their_history() {
    let mut rt = opened();
    add(&mut rt, "builtin.mask.color");
    // The mask, then its layer.
    assert!(has(&rt, "eyedropper-input") && steps(&rt.state) == 2);
    rt.update(|s, _| s.engine_lost());
    rt.frame(1.0 / 60.0);
    assert!(rt.state.masks.view.is_none() && !rt.state.masks_open);
    assert!(!has(&rt, "eyedropper-input"));
    assert_eq!(steps(&rt.state), 0);
    settle(&mut rt, "a new engine", |s| s.engine.is_some());
    open_via(&mut rt, "other.png", photo_png2());
    settle(&mut rt, "reopened", |s| s.has_preview && idle(s));
    add(&mut rt, "builtin.mask.radial");
}

#[test]
fn a_type_list_over_a_layer_closes_back_to_that_layer() {
    let mut rt = opened();
    let radial = add(&mut rt, "builtin.mask.radial");
    assert_eq!(crate::panel_view(&rt.state), PanelView::Layer(radial));
    tap(&mut rt, "layer-tool-builtin.mask.brush");
    settled(&mut rt);
    assert_eq!(
        crate::panel_view(&rt.state),
        PanelView::LayerType("builtin.mask.brush")
    );
    tap(&mut rt, "layer-tool-builtin.mask.brush");
    settled(&mut rt);
    assert_eq!(crate::panel_view(&rt.state), PanelView::Layer(radial));
}

/// The temporary app data folder of one test, emptied first.
pub(crate) fn temp_app_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("prism-test-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

/// A mask of a radial and a linear layer, the linear one subtracting, with the Layers list
/// open. Returns the layer ids.
fn subtracting_second_layer(rt: &mut Rt) -> Vec<InstanceId> {
    add(rt, "builtin.mask.radial");
    add_layer_of(rt, "builtin.mask.linear");
    let ids = layer_ids(&rt.state);
    rt.update(|s, _| edit_layer(s, ids[1], Quality::Final, |l| l.combine = Combine::Subtract));
    tap(rt, "mask-layers");
    settled(rt);
    ids
}

fn combines(s: &State) -> Vec<(InstanceId, bool, Combine)> {
    mask_of(s)
        .mask
        .layers
        .iter()
        .map(|l| (l.source.id, l.source.enabled, l.combine))
        .collect()
}

/// Hiding, deleting or moving a layer so that a subtracting (or intersecting) layer becomes
/// the first visible one asks first; Cancel changes nothing, OK makes the change as one step.
#[test]
fn the_first_layer_warning_asks_before_a_layer_acts_as_add() {
    let mut rt = opened();
    let ids = subtracting_second_layer(&mut rt);
    let before = combines(&rt.state);
    let steps_before = steps(&rt.state);
    let dialog = |rt: &Rt| has(rt, "first-layer-dialog");

    // Changes that keep the first visible layer ask nothing.
    tap(&mut rt, &format!("toggle-{}", ids[1].0));
    assert!(!dialog(&rt));
    assert!(!mask_of(&rt.state).mask.layers[1].source.enabled);
    tap(&mut rt, &format!("toggle-{}", ids[1].0));
    let steps_before = steps_before + 2;
    assert_eq!(steps(&rt.state), steps_before);

    // Hiding the first layer: the dialog names the layer that will add.
    type Change<'a> = Box<dyn Fn(&mut Rt) + 'a>;
    let changes: [(&str, Change); 3] = [
        (
            "hide",
            Box::new(|rt: &mut Rt| tap(rt, &format!("toggle-{}", ids[0].0))),
        ),
        (
            "delete",
            Box::new(|rt: &mut Rt| tap(rt, &format!("layer-delete-{}", ids[0].0))),
        ),
        (
            "move",
            Box::new(|rt: &mut Rt| rt.update(|s, _| move_layer(s, 1, 0))),
        ),
    ];
    for (what, change) in &changes {
        change(&mut rt);
        rt.frame(1.0 / 60.0);
        assert!(dialog(&rt), "{what} asks");
        let name = instance_name(
            rt.state.engine.as_ref().unwrap(),
            rt.state.rec.as_ref().unwrap(),
            &mask_of(&rt.state).mask.layers[1].source,
        );
        let message = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("first-layer-message"))
            .and_then(|e| e.text)
            .unwrap();
        assert_eq!(
            message,
            format!(
                "\u{201c}{name}\u{201d} will act as Add because it becomes the first visible layer."
            )
        );
        let role = |key: &str| {
            rt.elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some(key))
                .unwrap()
                .role
        };
        assert_eq!(role("first-layer-dialog"), "dialog");
        assert_eq!(role("first-layer-dont-show"), "checkbox");
        assert_eq!(role("first-layer-ok"), "button");
        assert_eq!(role("first-layer-cancel"), "button");
        tap(&mut rt, "first-layer-cancel");
        assert!(!dialog(&rt));
        assert_eq!(
            combines(&rt.state),
            before,
            "{what}: Cancel changes nothing"
        );
        assert_eq!(steps(&rt.state), steps_before);
    }

    // Escape cancels too.
    tap(&mut rt, &format!("toggle-{}", ids[0].0));
    assert!(dialog(&rt));
    escape(&mut rt);
    assert!(!dialog(&rt));
    assert!(
        rt.state.masks.view.is_some(),
        "Escape only closed the dialog"
    );
    assert_eq!(combines(&rt.state), before);

    // OK makes each change, as one undo step.
    for (what, change) in &changes {
        change(&mut rt);
        tap(&mut rt, "first-layer-ok");
        settled(&mut rt);
        assert!(!dialog(&rt));
        let m = mask_of(&rt.state);
        let first_visible = m.mask.layers.iter().find(|l| l.source.enabled).unwrap();
        assert_eq!(first_visible.source.id, ids[1], "{what}");
        assert_eq!(first_visible.combine, Combine::Add, "{what}: converted");
        assert_eq!(steps(&rt.state), steps_before + 1, "{what}: one step");
        tap(&mut rt, "undo");
        settled(&mut rt);
        assert_eq!(combines(&rt.state), before, "{what}: undone in one step");
    }
    assert!(!rt.state.app_data.hide_first_layer_warning());
}

/// "Don't show again" with OK turns the warning off for good (kept in the settings file);
/// with Cancel it changes nothing.
#[test]
fn dont_show_again_turns_the_first_layer_warning_off_for_good() {
    let dir = temp_app_dir("first-layer-warning");
    let mut rt = opened();
    rt.update(|s, _| s.app_data = crate::app_data::AppData::load(Some(&dir)));
    let ids = subtracting_second_layer(&mut rt);
    let before = combines(&rt.state);
    let checked = |rt: &Rt| rt.state.masks.confirm.as_ref().map(|c| c.dont_show);

    tap(&mut rt, &format!("toggle-{}", ids[0].0));
    assert_eq!(checked(&rt), Some(false));
    tap(&mut rt, "first-layer-dont-show");
    assert_eq!(checked(&rt), Some(true));
    tap(&mut rt, "first-layer-dont-show");
    assert_eq!(checked(&rt), Some(false), "it toggles");
    tap(&mut rt, "first-layer-dont-show");
    tap(&mut rt, "first-layer-cancel");
    assert_eq!(combines(&rt.state), before);
    assert!(
        !rt.state.app_data.hide_first_layer_warning(),
        "Cancel keeps the warning"
    );

    tap(&mut rt, &format!("toggle-{}", ids[0].0));
    assert_eq!(checked(&rt), Some(false), "the box starts unchecked");
    tap(&mut rt, "first-layer-dont-show");
    tap(&mut rt, "first-layer-ok");
    settled(&mut rt);
    assert!(!mask_of(&rt.state).mask.layers[0].source.enabled);
    assert!(rt.state.app_data.hide_first_layer_warning());
    assert!(
        crate::app_data::AppData::load(Some(&dir)).hide_first_layer_warning(),
        "persisted"
    );

    // No more warnings: the next such change happens at once.
    tap(&mut rt, "undo");
    settled(&mut rt);
    tap(&mut rt, &format!("layer-delete-{}", ids[0].0));
    assert!(rt.state.masks.confirm.is_none());
    assert_eq!(layer_ids(&rt.state), [ids[1]]);
    assert_eq!(mask_of(&rt.state).mask.layers[0].combine, Combine::Add);
    let _ = std::fs::remove_dir_all(&dir);
}

/// First-layer warning edge cases with a hidden index-0 layer or an already non-Add first
/// visible layer, and clearing a pending confirmation when leaving or switching screens.
#[test]
fn first_layer_warning_tracks_only_new_first_enabled_layer() {
    // 1. Hidden index-0 Subtract + deleting first enabled Add when next visible is Add: no dialog.
    let mut rt = opened();
    add(&mut rt, "builtin.mask.brush");
    add_layer_of(&mut rt, "builtin.mask.radial");
    add_layer_of(&mut rt, "builtin.mask.linear");
    let ids = layer_ids(&rt.state);
    rt.update(|s, _| {
        let id = s.masks.open_mask().unwrap();
        let m = s.rec.as_mut().unwrap().find_mask_stack_mut(id).unwrap();
        m.mask.layers[0].source.enabled = false;
        m.mask.layers[0].combine = Combine::Subtract;
        m.mask.layers[1].combine = Combine::Add;
        m.mask.layers[2].combine = Combine::Add;
    });
    tap(&mut rt, "mask-layers");
    settled(&mut rt);
    tap(&mut rt, &format!("layer-delete-{}", ids[1].0));
    assert!(
        !has(&rt, "first-layer-dialog"),
        "next visible is already Add"
    );
    assert_eq!(layer_ids(&rt.state), [ids[0], ids[2]]);
    assert_eq!(
        mask_of(&rt.state).mask.layers[0].combine,
        Combine::Subtract,
        "hidden index-0 layer is left alone"
    );

    // 2. Hidden index-0 Subtract + deleting first enabled Add when next visible is Subtract:
    // dialog opens naming the next visible layer (Linear gradient), not the hidden index-0 Brush.
    let mut rt = opened();
    add(&mut rt, "builtin.mask.brush");
    add_layer_of(&mut rt, "builtin.mask.radial");
    add_layer_of(&mut rt, "builtin.mask.linear");
    let ids = layer_ids(&rt.state);
    rt.update(|s, _| {
        let id = s.masks.open_mask().unwrap();
        let m = s.rec.as_mut().unwrap().find_mask_stack_mut(id).unwrap();
        m.mask.layers[0].source.enabled = false;
        m.mask.layers[0].combine = Combine::Subtract;
        m.mask.layers[1].combine = Combine::Add;
        m.mask.layers[2].combine = Combine::Subtract;
    });
    tap(&mut rt, "mask-layers");
    settled(&mut rt);
    tap(&mut rt, &format!("layer-delete-{}", ids[1].0));
    assert!(has(&rt, "first-layer-dialog"));
    assert_eq!(
        rt.state.masks.confirm.as_ref().map(|c| c.layer.as_str()),
        Some("Linear Gradient")
    );
    tap(&mut rt, "first-layer-ok");
    settled(&mut rt);
    assert_eq!(layer_ids(&rt.state), [ids[0], ids[2]]);
    assert_eq!(mask_of(&rt.state).mask.layers[0].combine, Combine::Subtract);
    assert_eq!(mask_of(&rt.state).mask.layers[1].combine, Combine::Add);

    // 3. Unrelated change when the first enabled layer is already non-Add: no dialog.
    let mut rt = opened();
    add(&mut rt, "builtin.mask.radial");
    add_layer_of(&mut rt, "builtin.mask.linear");
    let ids = layer_ids(&rt.state);
    rt.update(|s, _| {
        let id = s.masks.open_mask().unwrap();
        let m = s.rec.as_mut().unwrap().find_mask_stack_mut(id).unwrap();
        m.mask.layers[0].combine = Combine::Subtract;
        m.mask.layers[1].combine = Combine::Add;
    });
    tap(&mut rt, "mask-layers");
    settled(&mut rt);
    tap(&mut rt, &format!("layer-delete-{}", ids[1].0));
    assert!(
        !has(&rt, "first-layer-dialog"),
        "first enabled layer did not change"
    );

    // 4. Switching screens or leaving clears any pending first-layer confirmation.
    let mut rt = opened();
    let ids = subtracting_second_layer(&mut rt);
    tap(&mut rt, &format!("toggle-{}", ids[0].0));
    assert!(rt.state.masks.confirm.is_some());
    let mask = rt.state.masks.open_mask().unwrap();
    rt.update(|s, _| open(s, Screen::Adjust, mask));
    assert!(rt.state.masks.confirm.is_none());
}

/// Each mask screen's header switches to the other screen of the same mask, closing the
/// open panel as opening it from the Masks list does, without an undo step.
#[test]
fn the_header_switches_between_the_mask_screens() {
    let mut rt = opened();
    let layer = add(&mut rt, "builtin.mask.radial");
    let mask = rt.state.masks.open_mask().unwrap();
    assert_eq!(crate::panel_view(&rt.state), PanelView::Layer(layer));
    let steps_before = steps(&rt.state);
    let label = |rt: &Rt, key: &str| {
        let e = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key) && !e.exiting)
            .unwrap_or_else(|| panic!("no {key}"));
        (e.role, e.label)
    };
    assert_eq!(
        label(&rt, "mask-switch-adjust"),
        ("button", Some("Edit adjustments".into()))
    );
    assert!(!has(&rt, "mask-switch-mask"));
    // Just before the overlay toggle.
    let (sw, ov) = (
        element_rect(&rt, "mask-switch-adjust"),
        element_rect(&rt, "mask-overlay-toggle"),
    );
    assert!(
        sw[0] + sw[2] <= ov[0] + 0.5 && ov[0] - (sw[0] + sw[2]) < 1.0,
        "{sw:?} {ov:?}"
    );

    tap(&mut rt, "mask-switch-adjust");
    settled(&mut rt);
    assert_eq!(rt.state.masks.screen(), Some(Screen::Adjust));
    assert_eq!(rt.state.masks.open_mask(), Some(mask));
    assert_eq!(
        crate::panel_view(&rt.state),
        PanelView::Hidden,
        "the layer panel closed"
    );
    assert!(!view_of(&rt.state).overlay, "as opened from the list");
    assert_eq!(
        label(&rt, "mask-switch-mask"),
        ("button", Some("Edit mask".into()))
    );
    tap(&mut rt, "tool-builtin.basic");
    assert!(crate::panel_view(&rt.state) != PanelView::Hidden);

    tap(&mut rt, "mask-switch-mask");
    settled(&mut rt);
    assert_eq!(rt.state.masks.screen(), Some(Screen::Mask));
    assert_eq!(rt.state.masks.open_mask(), Some(mask));
    assert_eq!(
        crate::panel_view(&rt.state),
        PanelView::Hidden,
        "the tool panel closed"
    );
    assert_eq!(view_of(&rt.state).layer, None);
    assert!(view_of(&rt.state).overlay, "as opened from the list");
    assert_eq!(steps(&rt.state), steps_before, "not an edit");
}

/// At 320 dp the mask headers keep every button on screen, in order, without overlap.
#[test]
fn the_mask_headers_fit_a_narrow_phone() {
    let mut rt = crate::tests::opened_at((320.0, 700.0));
    add(&mut rt, "builtin.mask.radial");
    let check = |rt: &Rt, keys: &[&str]| {
        let mut right = 0.0f32;
        for key in keys {
            let [x, _, w, _] = element_rect(rt, key);
            assert!(
                x >= right - 0.5,
                "{key} overlaps the one before: {x} < {right}"
            );
            right = x + w;
        }
        assert!(right <= 320.5, "{keys:?} end at {right}");
        // What is left for the mask's name.
        let [_, _, w, _] = element_rect(rt, "mask-title");
        w
    };
    let title = check(
        &rt,
        &[
            "mask-back",
            "mask-title",
            "undo",
            "redo",
            "mask-switch-adjust",
            "mask-overlay-toggle",
            "mask-more",
        ],
    );
    assert!(title >= 0.0);
    tap(&mut rt, "mask-switch-adjust");
    settled(&mut rt);
    check(
        &rt,
        &[
            "mask-back",
            "mask-title",
            "undo",
            "redo",
            "mask-switch-mask",
            "mask-overlay-toggle",
            "stack",
        ],
    );
    eprintln!("mask title width at 320 dp: {title}");
}
