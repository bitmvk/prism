//! Headless tests of Mask mode, driving the real app as `crate::tests` does.

use super::*;
use crate::history::Dir;
use crate::tests::{
    element_rect, idle, open_via, opened, opened_at, photo_png2, pull_up, reveal_in_layers, settle, settle_still,
    tap, toast_text, toggle_stack,
};
use rune::{Key, KeyEvent, Runtime, TouchPhase};

pub(crate) type Rt = Runtime<State>;

fn view_of(s: &State) -> &View {
    s.masks.view.as_ref().expect("Mask mode is open")
}

fn mask_of(s: &State) -> &MaskStack {
    current(s).expect("a mask is selected")
}

/// The selected layer.
fn layer_of(s: &State) -> InstanceId {
    s.masks.open_layer().expect("a layer is selected")
}

/// The ids of the layer types the type dialog offers ([`layer_tools`]).
fn layer_tool_ids(s: &State) -> Vec<String> {
    layer_tools(s.engine.as_ref().unwrap()).into_iter().map(|d| d.id.0.clone()).collect()
}

pub(crate) fn layer_ids(s: &State) -> Vec<InstanceId> {
    mask_of(s).mask.layers.iter().map(|l| l.source.id).collect()
}

pub(crate) fn settled(rt: &mut Rt) {
    let quiet = |s: &State| {
        idle(s)
            && !s.masks.overlay_req.is_pending()
            && !s.masks.pin_req.is_pending()
            && !eyedropper::is_busy(s)
            && (s.masks.shown == wanted_overlay(s) || !overlay_on(s))
    };
    // At least twice: an answer may land right after a frame's `poll`, and start a render in
    // the next (pins render one at a time, each once the rest is idle).
    for i in 0..12 {
        settle(rt, "masks idle", quiet);
        rt.frame(1.0 / 60.0);
        if i > 0 && quiet(&rt.state) {
            break;
        }
    }
}

/// Taps the row `key` near its bottom right corner, away from its name (which renames),
/// opening the Layers panel first when `key` is one of its rows.
pub(crate) fn tap_off_name(rt: &mut Rt, key: &str) {
    rt.frame(0.0);
    crate::tests::past_stage_motion(rt);
    // A layer row is the Layers panel's: its button opens it when it is not open.
    reveal_in_layers(rt, key);
    let row = element_rect(rt, key);
    let (x, y) = (row[0] + row[2] - 8.0, row[1] + row[3] - 6.0);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0 / 60.0);
    assert!(rt.state.rename.is_none(), "{key}: the tap missed the name");
    // Past the stage's resize to the layer's panel, so the photo is where it lands.
    crate::tests::past_stage_motion(rt);
}

/// Enters Mask mode from the editor's Masks cell, unless it is open.
pub(crate) fn enter_mode(rt: &mut Rt) {
    if !rt.state.masks.open() {
        tap(rt, "tool-masks");
    }
    settled(rt);
}

/// Leaves Mask mode with ✓.
pub(crate) fn done(rt: &mut Rt) {
    tap(rt, "mask-done");
    settled(rt);
}

fn picker(s: &State) -> Option<Picker> {
    s.masks.view.as_ref()?.picker
}

/// Makes a mask holding a layer of `tool` from the picker, as a user does, and returns the
/// layer, which is selected.
pub(crate) fn add(rt: &mut Rt, tool: &str) -> InstanceId {
    enter_mode(rt);
    if picker(&rt.state) != Some(Picker::Create) {
        tap(rt, "mask-new");
        settled(rt);
    }
    tap(rt, &format!("mask-type-{tool}"));
    settled(rt);
    layer_of(&rt.state)
}

/// [`add`] for a color or luminance range, then turns its eyedropper on with its button.
pub(crate) fn add_picking(rt: &mut Rt, tool: &str) -> InstanceId {
    let id = add(rt, tool);
    let key = if tool.ends_with("color") { "color" } else { "range" };
    tap(rt, &format!("eyedropper-{}-{key}", id.0));
    assert!(eyedropper::any_armed(&rt.state), "{tool}: its button arms the eyedropper");
    id
}

/// [`add`], returning the mask.
pub(crate) fn new_mask(rt: &mut Rt) -> InstanceId {
    add(rt, "builtin.mask.radial");
    rt.state.masks.open_mask().unwrap()
}

/// Adds a layer of `tool` to the selected mask with its card's +, and returns it.
pub(crate) fn add_layer_of(rt: &mut Rt, tool: &str) -> InstanceId {
    settled(rt);
    tap(rt, "mask-add-layer");
    settled(rt);
    tap(rt, &format!("mask-type-{tool}"));
    settled(rt);
    layer_of(&rt.state)
}

/// Leaves the selected layer (or the Layers panel) for its mask with the selected mask on the
/// rail, a level at a time, so the tool row edits the mask's adjustments.
pub(crate) fn adjust(rt: &mut Rt) -> InstanceId {
    let mask = rt.state.masks.open_mask().unwrap();
    for _ in 0..3 {
        if !covers_tools(&rt.state) {
            break;
        }
        tap(rt, CURRENT);
    }
    settled(rt);
    assert_eq!(rt.state.masks.adjusted(), Some(mask));
    mask
}

/// Opens the selected mask's Layers panel with the selected mask on the rail (from a layer's
/// panel it goes back to it), unless it is open.
fn open_layers(rt: &mut Rt) {
    if !layers_open(&rt.state) {
        tap(rt, CURRENT);
    }
    settled(rt);
    assert!(layers_open(&rt.state));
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

/// A finger held still on element `key` until it long-presses, then lifted.
fn long_press(rt: &mut Rt, key: &str) {
    rt.frame(0.0);
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("no element `{key}`"));
    rt.touch(1, TouchPhase::Started, x, y, 0.0);
    for i in 1..=45 {
        rt.touch(1, TouchPhase::Moved, x, y, i as f64 / 60.0);
        rt.frame(1.0 / 60.0);
    }
    rt.touch(1, TouchPhase::Ended, x, y, 0.8);
    rt.frame(1.0 / 60.0);
}

fn strokes(s: &State) -> Vec<Stroke> {
    let id = layer_of(s);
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

/// Where gradient layer `id`'s center handle is on screen, whatever is selected.
fn centre_handle(rt: &Rt, id: InstanceId) -> (f32, f32) {
    let s = &rt.state;
    let (eng, rec) = (s.engine.as_ref().unwrap(), s.rec.as_ref().unwrap());
    let map = Mapping::new(eng, rec, rec.find(id).unwrap(), None).unwrap();
    let p = map
        .handles(eng, photo_rect(rt))
        .into_iter()
        .find(|(h, _)| h == "center")
        .expect("handle")
        .1;
    (p[0], p[1])
}

/// The centre of element `key`.
fn centre_of(rt: &Rt, key: &str) -> (f32, f32) {
    let r = element_rect(rt, key);
    (r[0] + r[2] * 0.5, r[1] + r[3] * 0.5)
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

/// Moves the photo's Geometry to the top of the stack, above the masks added after it.
pub(crate) fn raise_geometry(rt: &mut Rt) {
    rt.update(|s, _| {
        s.edit(Quality::Final, |rec| {
            let at = rec.stack.iter().position(|e| {
                matches!(e, StackEntry::Tool(i) if i.tool.0 == "builtin.geometry")
            });
            if let Some(at) = at {
                let e = rec.stack.remove(at);
                rec.stack.push(e);
            }
        });
    });
    settled(rt);
}

/// The exposure of Tone `id`.
fn exposure() -> [Seg; 2] {
    [Seg::Key("tone".into()), Seg::Key("exposure".into())]
}

#[test]
fn entering_without_masks_shows_only_the_rail_and_its_new_mask_makes_a_mask_from_the_sheet() {
    let mut rt = opened();
    tap(&mut rt, "tool-builtin.tone");
    tap(&mut rt, "tool-masks");
    settled(&mut rt);
    assert!(rt.state.masks.open());
    assert!(rt.state.pending.is_none(), "the editor's panel closed");
    // No mask: the rail with its "New mask" and nothing else. No tool row, selected mask,
    // hint, panel or dialog.
    assert_eq!(picker(&rt.state), None);
    assert_eq!(crate::panel_view(&rt.state), PanelView::Hidden);
    assert!(!crate::tool_row_shown(&rt.state));
    for key in [
        "tool-builtin.tone",
        "tool-row",
        CURRENT,
        "mask-thumbs",
        "mask-row",
        "mask-row-hint",
        "mask-expand",
        "mask-card",
        "mask-picker",
        "panel-inset",
    ] {
        assert!(!has(&rt, key), "{key}");
    }
    element_rect(&rt, "mask-new");
    assert_eq!(steps(&rt.state), 0);
    assert!(rt.state.rec.as_ref().unwrap().stack.is_empty());

    // + opens the type dialog; Back (or the scrim) closes it, making nothing.
    tap(&mut rt, "mask-new");
    assert_eq!(picker(&rt.state), Some(Picker::Create));
    element_rect(&rt, "mask-picker");
    for tool in layer_tool_ids(&rt.state) {
        element_rect(&rt, &format!("mask-type-{tool}"));
    }
    escape(&mut rt);
    assert_eq!(picker(&rt.state), None);
    assert!(rt.state.masks.open(), "Back closed only the dialog");
    assert_eq!(steps(&rt.state), 0);

    tap(&mut rt, "mask-new");
    tap(&mut rt, "mask-type-builtin.mask.brush");
    settled(&mut rt);
    assert!(!has(&rt, "mask-picker"));
    let rec = rt.state.rec.as_ref().unwrap();
    let m = top_masks(rec).last().expect("a mask");
    assert_eq!(m.mask.layers.len(), 1, "made with its first layer");
    assert_eq!(m.mask.layers[0].source.tool.0, "builtin.mask.brush");
    assert_eq!(steps(&rt.state), 1, "as one step");
    assert_eq!(
        rt.state.masks.open_mask(),
        Some(m.id),
        "the new mask is selected"
    );
    assert_eq!(
        rt.state.masks.open_layer(),
        Some(m.mask.layers[0].source.id),
        "with its layer selected, to draw at once"
    );
    assert_eq!(picker(&rt.state), None);
    assert_eq!(
        crate::panel_view(&rt.state),
        PanelView::Layer(m.mask.layers[0].source.id)
    );
    // The new mask is the rail's selected one, expanded; its layer's panel covers the tool
    // row.
    element_rect(&rt, CURRENT);
    element_rect(&rt, &format!("mask-thumb-{}", m.id.0));
    assert!(!has(&rt, "tool-row"));
    // Its tools are there once the layer is left: the tool row edits its adjustments.
    adjust(&mut rt);
    assert!(crate::tool_row_shown(&rt.state));
    element_rect(&rt, "tool-builtin.tone");

    // With masks, entering selects the newest and opens no dialog.
    done(&mut rt);
    let id = new_mask(&mut rt);
    done(&mut rt);
    tap(&mut rt, "tool-masks");
    settled(&mut rt);
    assert_eq!(rt.state.masks.open_mask(), Some(id));
    assert_eq!(rt.state.masks.adjusted(), Some(id));
    assert_eq!(picker(&rt.state), None);
}

/// The layer types come from the manifests: the built-ins in their order, then other mask
/// sources in the Masking category by name (a downloaded type shows too, under its own name);
/// not the feather (a modifier), the Subject (an AI type) or a tool without a category (the
/// internal bitmap mask).
#[test]
fn the_layer_types_come_from_the_manifests() {
    let luma = prism_tools::tools().into_iter().find(|d| d.id.0 == "builtin.mask.luminance").unwrap();
    let copy = |id: &str, name: &str| {
        let mut d = luma.clone();
        d.id = ToolId::new(id);
        d.name = name.into();
        d
    };
    let mut hidden = copy("test.hidden", "Hidden");
    hidden.category = None;
    let extra = vec![copy("test.spot", "Spot"), copy("test.aardvark", "Aardvark"), hidden];
    let mut rt = crate::tests::opened_with((390.0, 844.0), extra);
    assert_eq!(
        layer_tool_ids(&rt.state),
        [
            "builtin.mask.brush",
            "builtin.mask.linear",
            "builtin.mask.radial",
            "builtin.mask.color",
            "builtin.mask.luminance",
            "test.aardvark",
            "test.spot",
        ]
    );
    let eng = rt.state.engine.clone().unwrap();
    assert!(eng.registry().tool(&ToolId::new(prism_core::registry::BITMAP_MASK)).is_some());
    enter_mode(&mut rt);
    tap(&mut rt, "mask-new");
    element_rect(&rt, "mask-type-test.aardvark");
    assert!(!has(&rt, "mask-type-test.hidden"));
    // Without a short name, the cell shows the tool's name.
    assert_eq!(crate::tool_label(eng.registry().tool(&ToolId::new("test.spot")).unwrap()), "Spot");
    tap(&mut rt, "mask-type-test.spot");
    settled(&mut rt);
    assert_eq!(mask_of(&rt.state).mask.layers[0].source.tool.0, "test.spot");
}

#[test]
fn every_type_creates_an_add_mask_on_top_with_an_overlay() {
    let mut rt = opened();
    rotate_photo(&mut rt);
    for (i, tool) in layer_tool_ids(&rt.state).iter().enumerate() {
        add(&mut rt, tool);
        assert!(!eyedropper::any_armed(&rt.state), "{tool}: the eyedropper starts off");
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
        assert_eq!(layer_of(s), m.mask.layers[0].source.id);
        assert_eq!(
            crate::panel_view(s),
            PanelView::Layer(m.mask.layers[0].source.id)
        );
        rt.frame(1.0 / 60.0);
        settled(&mut rt);
        element_rect(&rt, "mask-overlay");
    }
    let rec = rt.state.rec.as_ref().unwrap();
    let first = rec.stack.first().unwrap();
    assert!(
        matches!(first, StackEntry::Tool(i) if i.tool.0 == "builtin.geometry"),
        "each mask went on top of the geometry"
    );
    assert_eq!(top_masks(rec).rev().count(), 5);
    let eng = rt.state.engine.clone().unwrap();
    assert!(
        eng.validate(rec)
            .iter()
            .all(|i| !matches!(i, prism_core::engine::Issue::Error { .. }))
    );
}

#[test]
fn plus_adds_a_layer_from_the_dialog_and_the_layer_panel_changes_its_combine() {
    let mut rt = opened();
    let first = add(&mut rt, "builtin.mask.radial");
    let before = steps(&rt.state);
    // One + in place of Add and Subtract.
    reveal_in_layers(&mut rt, "mask-add-layer");
    assert!(!has(&rt, "mask-join-add") && !has(&rt, "mask-join-subtract"));
    tap(&mut rt, "mask-add-layer");
    let title = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("mask-picker-title"))
        .and_then(|e| e.text);
    assert_eq!(title.as_deref(), Some("Add to Mask 1"));
    assert_eq!(picker(&rt.state), Some(Picker::Join));
    tap(&mut rt, "mask-type-builtin.mask.linear");
    settled(&mut rt);
    let second = layer_of(&rt.state);
    assert_eq!(steps(&rt.state), before + 1, "one step");
    let added = add_layer_of(&mut rt, "builtin.mask.brush");
    let combines = |rt: &Rt| -> Vec<_> {
        mask_of(&rt.state)
            .mask
            .layers
            .iter()
            .map(|l| (l.source.id, l.combine))
            .collect()
    };
    assert_eq!(
        combines(&rt),
        [
            (first, Combine::Add),
            (second, Combine::Add),
            (added, Combine::Add)
        ],
        "a new layer always adds"
    );
    assert_eq!(crate::panel_view(&rt.state), PanelView::Layer(added));
    // The layer's own panel subtracts or intersects it.
    tap(&mut rt, &format!("combine-{}-Subtract", added.0));
    tap(&mut rt, &format!("combine-{}-Intersect", added.0));
    assert_eq!(combines(&rt)[2], (added, Combine::Intersect));
}

#[test]
fn layers_reorder_combine_and_keep_the_first_adding() {
    let mut rt = opened();
    add(&mut rt, "builtin.mask.radial");
    add_layer_of(&mut rt, "builtin.mask.linear");
    let ids = layer_ids(&rt.state);
    assert_eq!(mask_of(&rt.state).mask.layers[1].combine, Combine::Add);
    assert_eq!(layer_of(&rt.state), ids[1], "the new layer is selected");
    rt.update(|s, _| edit_layer(s, ids[1], Quality::Final, |l| l.combine = Combine::Subtract));

    // Dragging the second row of the Layers panel above the first makes it first, so it adds
    // (after the first-layer warning).
    reveal_in_layers(&mut rt, &format!("drag-{}", ids[1].0));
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
    // A Layers row selects its layer; its panel inverts it.
    tap_off_name(&mut rt, &format!("mask-layer-open-{}", ids[0].0));
    assert_eq!(layer_of(&rt.state), ids[0]);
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

    // Deleting the selected layer (from its dropdown) leaves the mask selected, the other
    // layer adding.
    tap(&mut rt, &format!("mask-layer-edit-{}", ids[0].0));
    settled(&mut rt);
    tap(&mut rt, "instance-dropdown-builtin.mask.radial");
    settled(&mut rt);
    tap(&mut rt, &format!("instance-delete-{}", ids[0].0));
    settled(&mut rt);
    assert_eq!(layer_ids(&rt.state), [ids[1]]);
    assert_eq!(mask_of(&rt.state).mask.layers[0].combine, Combine::Add);
    assert_eq!(rt.state.masks.open_layer(), None, "its mask is selected");
    assert!(!rt.state.instance_menu);

    // Deleting the last layer deletes the mask: no mask is left empty.
    let mask = mask_of(&rt.state).id;
    rt.update(|s, _| delete_layer(s, ids[1]));
    settled(&mut rt);
    assert!(find_stack(&rt.state.rec.as_ref().unwrap().stack, mask).is_none());
    assert_eq!(rt.state.masks.open_mask(), None);
    assert_eq!(picker(&rt.state), None);
    assert_eq!(
        toast_text(&rt.state),
        "Last layer deleted \u{2014} mask removed"
    );
    tap(&mut rt, "undo");
    settled(&mut rt);
    assert!(find_stack(&rt.state.rec.as_ref().unwrap().stack, mask).is_some());
}

#[test]
fn a_long_press_or_the_layers_panel_opens_the_actions_rename_duplicate_delete() {
    let mut rt = opened();
    add(&mut rt, "builtin.mask.radial");
    let original = rt.state.masks.open_mask().unwrap();
    // A long press on the selected mask opens its actions, as a card just above the rail, and
    // leaves its layer as it was (it doesn't toggle Layers).
    long_press(&mut rt, CURRENT);
    assert_eq!(view_of(&rt.state).menu, Some(original));
    settled(&mut rt);
    let card = element_rect(&rt, "mask-menu");
    let rail = element_rect(&rt, "mask-rail");
    let gap = rail[1] - (card[1] + card[3]);
    assert!((0.0..=16.0).contains(&gap), "the card sits on the rail: {card:?} {rail:?}");
    assert!(rt.state.masks.layer_selected(), "the long press didn't toggle Layers");
    tap(&mut rt, "mask-rename");
    assert_eq!(view_of(&rt.state).menu, None);
    assert_eq!(rt.state.rename.as_ref().map(|r| r.id), Some(original));
    rt.update(|s, _| s.rename_text = rune::TextEdit::new("Face"));
    tap(&mut rt, "rename-ok");
    assert_eq!(mask_of(&rt.state).name.as_deref(), Some("Face"));
    assert_eq!(
        thumb_label(&rt, CURRENT),
        "Face, layers",
        "the selected mask shows the name, and says what it opens"
    );
    // Escape closes the actions.
    long_press(&mut rt, CURRENT);
    assert_eq!(view_of(&rt.state).menu, Some(original));
    escape(&mut rt);
    assert_eq!(view_of(&rt.state).menu, None);

    // The Layers panel's ⋯ opens it too. Hide, Invert and Feather are the Layers panel's, not
    // the menu's: it holds only what is nowhere else.
    adjust(&mut rt);
    rt.update(|s, _| crate::add_tool(s, &ToolId::new("builtin.tone")));
    tap(&mut rt, "mask-actions");
    assert_eq!(view_of(&rt.state).menu, Some(original));
    let menu = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("mask-menu") && !e.exiting)
        .expect("the menu");
    let items: Vec<String> = rt
        .elements()
        .into_iter()
        .filter(|e| !e.exiting && e.path.starts_with(&format!("{}/", menu.path)))
        .filter_map(|e| e.key)
        .filter(|k| k.starts_with("mask-"))
        .collect();
    assert_eq!(
        items,
        ["mask-rename", "mask-duplicate", "mask-delete"],
        "{items:?}"
    );

    // Duplicate selects the copy, with new ids everywhere.
    tap(&mut rt, "mask-duplicate");
    settled(&mut rt);
    assert_eq!(view_of(&rt.state).menu, None);
    let rec = rt.state.rec.as_ref().unwrap();
    assert_ne!(mask_of(&rt.state).id, original);
    assert_eq!(mask_of(&rt.state).name.as_deref(), Some("Face copy 1"));
    let mut ids: Vec<u64> = rec.instances().iter().map(|i| i.id.0).collect();
    ids.extend(top_masks(rec).rev().map(|m| m.id.0));
    let n = ids.len();
    assert!(ids.iter().all(|i| *i < rec.next_id));
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), n, "every id is unique");
    assert_eq!(n, 6);

    // A long press on the other mask's thumbnail opens that mask's actions.
    long_press(&mut rt, &format!("mask-thumb-{}", original.0));
    assert_eq!(view_of(&rt.state).menu, Some(original));
    escape(&mut rt);
    assert_eq!(view_of(&rt.state).menu, None);

    // Delete leaves the other mask selected; deleting that leaves the rail's "New mask" alone.
    long_press(&mut rt, CURRENT);
    tap(&mut rt, "mask-delete");
    settled(&mut rt);
    let rec = rt.state.rec.as_ref().unwrap();
    assert_eq!(
        top_masks(rec).rev().map(|m| m.id).collect::<Vec<_>>(),
        [original]
    );
    assert_eq!(rt.state.masks.open_mask(), Some(original));
    // Delete, duplicate, add tool, rename, create.
    assert_eq!(steps(&rt.state), 5);
    long_press(&mut rt, CURRENT);
    tap(&mut rt, "mask-delete");
    settled(&mut rt);
    assert_eq!(rt.state.masks.open_mask(), None);
    assert_eq!(picker(&rt.state), None, "no dialog opens by itself");
    assert!(rt.state.masks.open(), "still in the mode");
    assert!(has(&rt, "mask-new"));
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
    let id = layer_of(&rt.state);
    rt.update(|s, _| crate::set_param(s, id, &[Seg::Key("mode".into())], 1.0, Quality::Final));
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
    // The rotation applies after the mask, so it maps the finger to the mask.
    raise_geometry(&mut rt);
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
    let id = layer_of(&rt.state);
    rt.update(|s, _| crate::set_param(s, id, &[Seg::Key("feather".into())], 100.0, Quality::Final));
    settled(&mut rt);
    let from = handle_at(&rt, "center");
    drag(&mut rt, from, (from.0 - 20.0, from.1 + 20.0));
    let inst = rt.state.find_instance(id).unwrap();
    assert_eq!(inst.params.get::<f32>("feather"), Some(100.0));

    // A drag that misses the handles pans.
    let pan = rt.state.zoom.pan;
    let p = element_rect(&rt, "preview");
    let from = (p[0] + p[2] - 12.0, p[1] + p[3] - 12.0);
    drag(&mut rt, from, (from.0 - 30.0, from.1 - 20.0));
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
    let id = layer_of(&rt.state);
    let p = &rt.state.find_instance(id).unwrap().params;
    let (start, end) = (p.get::<Pt>("start").unwrap(), p.get::<Pt>("end").unwrap());
    assert!(start.dist(Pt::new(0.1, 0.5)) < 0.01, "{start:?}");
    assert!(end.dist(Pt::new(0.4, 0.5625)) < 0.01, "{end:?}");
    assert_eq!(view_of(&rt.state).place, None, "only once");
}

/// Waits until the overlay that belongs on screen has landed.
fn overlay_landed(rt: &mut Rt) {
    // The flash's clock stands still meanwhile, so a slow render can't outlast it.
    settle_still(rt, "the overlay", |s| {
        !s.masks.overlay_req.is_pending() && s.masks.shown == wanted_overlay(s)
    });
    rt.frame(0.0);
}

#[test]
fn the_overlay_flashes_after_selecting_a_mask_or_changing_what_it_selects_not_adjusting_it() {
    let mut rt = opened();
    add(&mut rt, "builtin.mask.radial");
    assert!(has(&rt, "mask-overlay"), "on while a layer is selected");
    rt.frame(FLASH_SECS + 0.5);
    assert!(has(&rt, "mask-overlay"), "and it stays");

    // Selecting the mask (Back from its layer) flashes it, then it fades. (Its thumbnail
    // opens its Layers without a flash.)
    escape(&mut rt);
    settled(&mut rt);
    let mask = rt.state.masks.adjusted().expect("the mask is selected");
    overlay_landed(&mut rt);
    assert!(has(&rt, "mask-overlay"), "it flashes");
    rt.frame(FLASH_SECS + 0.05);
    rt.frame(1.0 / 60.0);
    assert!(!has(&rt, "mask-overlay"), "then fades");

    // Adjusting the mask never shows its overlay: not a slider's drag, nor its end.
    tap(&mut rt, "tool-builtin.tone");
    settled(&mut rt);
    assert!(!has(&rt, "mask-overlay"), "opening a tool is no edit");
    let id = rt.state.pending.as_ref().unwrap().id;
    let key = crate::param_key(id, &exposure());
    let k = element_rect(&rt, &key);
    let y = k[1] + k[3] * 0.5;
    rt.pointer_down(k[0] + k[2] * 0.5, y);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(k[0] + k[2] * 0.7, y);
    rt.frame(1.0 / 60.0);
    rt.frame(1.0 / 60.0);
    assert!(!has(&rt, "mask-overlay"), "not during the drag");
    rt.pointer_up(k[0] + k[2] * 0.7, y);
    rt.frame(1.0 / 60.0);
    settled(&mut rt);
    assert!(!has(&rt, "mask-overlay"), "nor after it");
    assert_eq!(
        find_stack(&rt.state.rec.as_ref().unwrap().stack, mask)
            .unwrap()
            .entries
            .len(),
        1
    );
    // Nor a typed value, nor a drag on the photo adjusting the open tool.
    rt.update(|s, _| crate::set_param(s, id, &exposure(), 0.7, Quality::Final));
    rt.frame(1.0 / 60.0);
    settled(&mut rt);
    assert!(!has(&rt, "mask-overlay"));
    let before = crate::current_scalar(&rt.state, id, &exposure());
    let p = on_photo(&rt, [0.3, 0.75]);
    drag(&mut rt, p, (p.0 + 80.0, p.1));
    assert_ne!(crate::current_scalar(&rt.state, id, &exposure()), before);
    settled(&mut rt);
    assert!(!has(&rt, "mask-overlay"), "nor after a drag on the photo");

    // A change to what the mask selects flashes it: a layer shown or hidden, the mask hidden
    // or inverted.
    let layer = layer_ids(&rt.state)[0];
    for key in [
        format!("toggle-{}", layer.0),
        format!("toggle-{}", layer.0),
        "mask-hide".to_string(),
        "mask-hide".to_string(),
        "mask-invert".to_string(),
        "mask-invert".to_string(),
    ] {
        tap(&mut rt, &key);
        overlay_landed(&mut rt);
        assert!(has(&rt, "mask-overlay"), "{key} flashes it");
        rt.frame(FLASH_SECS + 0.05);
        rt.frame(1.0 / 60.0);
        assert!(!has(&rt, "mask-overlay"), "{key}: then it fades");
    }

    // The toggle pins it on, except while a slider is dragged. (The Layers panel took Tone's
    // place: open Tone again.)
    tap(&mut rt, "tool-builtin.tone");
    settled(&mut rt);
    let k = element_rect(&rt, &key);
    let y = k[1] + k[3] * 0.5;
    tap(&mut rt, "mask-overlay-toggle");
    settled(&mut rt);
    rt.frame(FLASH_SECS + 0.5);
    assert!(has(&rt, "mask-overlay"));
    rt.pointer_down(k[0] + k[2] * 0.5, y);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(k[0] + k[2] * 0.3, y);
    rt.frame(1.0 / 60.0);
    rt.frame(1.0 / 60.0);
    assert!(!has(&rt, "mask-overlay"), "hidden during the drag");
    rt.pointer_up(k[0] + k[2] * 0.3, y);
    rt.frame(1.0 / 60.0);
    settled(&mut rt);
    rt.frame(FLASH_SECS + 0.5);
    assert!(has(&rt, "mask-overlay"), "pinned");
    tap(&mut rt, "mask-overlay-toggle");
    rt.frame(FLASH_SECS + 0.5);
    assert!(!has(&rt, "mask-overlay"));

    // An answer for another mask never shows, even one of the current epoch.
    let previous = rt.state.masks.shown.unwrap();
    assert_eq!(previous.mask, mask);
    add(&mut rt, "builtin.mask.linear");
    let shown = rt.state.masks.shown;
    let old = OverlayKey {
        epoch: rt.state.masks.epoch.load(Ordering::SeqCst),
        ..previous
    };
    let out = OverlayOut {
        key: old,
        edit_rev: 0,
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
fn a_selected_mask_is_edited_by_the_tool_row_with_no_label_naming_it() {
    let mut rt = opened();
    add(&mut rt, "builtin.mask.radial");
    // A layer selected: its panel covers the tool row, over the rail.
    assert!(!has(&rt, "tool-builtin.tone") && has(&rt, CURRENT));
    adjust(&mut rt);
    assert!(has(&rt, "tool-builtin.tone"));
    let mask = rt.state.masks.adjusted().expect("the mask is selected");
    for key in ["tool-builtin.geometry", "tool-masks", "tool-raw"] {
        assert!(!has(&rt, key), "{key}");
    }
    let entries = |rt: &Rt| {
        find_stack(&rt.state.rec.as_ref().unwrap().stack, mask)
            .unwrap()
            .entries
            .clone()
    };
    assert_eq!(crate::place(&rt.state), Place::Mask(mask));

    // Pending until its first change, which lands in the mask.
    tap(&mut rt, "tool-builtin.tone");
    tap(&mut rt, "tool-builtin.tone");
    assert!(entries(&rt).is_empty() && rt.state.pending.is_none());
    tap(&mut rt, "tool-builtin.tone");
    let id = rt.state.pending.as_ref().unwrap().id;
    rt.update(|s, _| crate::set_param(s, id, &exposure(), 1.0, Quality::Final));
    settled(&mut rt);
    assert_eq!(entries(&rt).len(), 1);
    assert_eq!(rt.state.rec.as_ref().unwrap().stack.len(), 1);
    assert_eq!(crate::panel_view(&rt.state), PanelView::Tool(id));

    // No "Mask 1 ▸ Tone" label over the panel: the rail's selected mask and the header say where
    // edits land.
    assert!(!has(&rt, "mask-chip-text"));
    assert!(
        !rt.elements()
            .iter()
            .any(|e| !e.exiting && e.text.as_deref().is_some_and(|t| t.contains('▸'))),
        "no breadcrumb"
    );
    element_rect(&rt, &format!("tool-header-{}", id.0));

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
        "Tone · 2"
    );
    tap(&mut rt, "instance-dropdown-builtin.tone");
    settled(&mut rt);
    tap(&mut rt, &format!("instance-option-{}", id.0));
    assert_eq!(rt.state.selected, Some(id));

    // The stack button lists the mask's adjustments; rows reorder, toggle, edit and remove.
    settled(&mut rt);
    toggle_stack(&mut rt);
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

    // With an adjustment open, a one-finger drag on the photo adjusts it, in the mask.
    let before = crate::current_scalar(&rt.state, id, &exposure()).unwrap();
    let p = element_rect(&rt, "preview");
    let c = (p[0] + p[2] * 0.5, p[1] + p[3] * 0.85);
    drag(&mut rt, c, (c.0 + 60.0, c.1));
    settled(&mut rt);
    let after = crate::current_scalar(&rt.state, id, &exposure()).unwrap();
    assert!(after > before, "{before} -> {after}");
    // Set to adjust only when not zoomed, the zoomed photo pans.
    rt.state.settings.photo_drag = crate::settings::PhotoDrag::AdjustWhenNotZoomed;
    rt.update(|s, _| {
        let aspect = s.preview_aspect();
        s.zoom.zoom_at(3.0, [180.0, 180.0], aspect, s.frame_px);
        s.schedule_zoom_tiles(Quality::Final);
    });
    settled(&mut rt);
    let pan = rt.state.zoom.pan;
    // Away from the mask's pin, which the zoom brought near `c`.
    let off_pin = (p[0] + p[2] * 0.3, c.1);
    drag(&mut rt, off_pin, (off_pin.0 + 30.0, off_pin.1));
    settled(&mut rt);
    assert_ne!(rt.state.zoom.pan, pan);

    // A single tap on the photo closes the adjustment's panel; with none open, the next hides
    // the controls, the rail and the pins too.
    rt.state.settings.photo_drag = crate::settings::PhotoDrag::Adjust;
    rt.frame(1.0);
    tap_at(&mut rt, c);
    rt.frame(crate::DOUBLE_TAP_WINDOW_SECS + 0.1);
    assert_eq!(crate::panel_view(&rt.state), PanelView::Hidden);
    assert!(!rt.state.chrome_hidden);
    settled(&mut rt);
    rt.frame(1.0);
    tap_at(&mut rt, c);
    rt.frame(crate::DOUBLE_TAP_WINDOW_SECS + 0.1);
    rt.frame(1.0 / 60.0);
    assert!(rt.state.chrome_hidden);
    assert!(!has(&rt, "mask-rail") && !has(&rt, "mask-header"));
    assert!(!has(&rt, &format!("mask-pin-{}", mask.0)));
    rt.frame(1.0);
    tap_at(&mut rt, c);
    rt.frame(crate::DOUBLE_TAP_WINDOW_SECS + 0.1);
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.chrome_hidden);
    element_rect(&rt, "mask-rail");

    // Deleting the last instance leaves the panel on a pending one, as in the editor.
    tap(&mut rt, "tool-builtin.tone");
    settled(&mut rt);
    assert!(matches!(crate::panel_view(&rt.state), PanelView::Tool(_)));
    rt.update(|s, _| crate::delete_instance(s, id));
    assert!(entries(&rt).is_empty());
    assert_eq!(rt.state.pending.as_ref().unwrap().tool.0, "builtin.tone");
    done(&mut rt);
    assert!(rt.state.pending.is_none());
}

#[test]
fn a_selected_layer_owns_the_photo_with_its_overlay_on() {
    let mut rt = opened();
    add(&mut rt, "builtin.mask.brush");
    let layer = layer_of(&rt.state);
    assert_eq!(crate::panel_view(&rt.state), PanelView::Layer(layer));
    assert_eq!(
        rt.state.masks.adjusted(),
        None,
        "the tool row edits nothing"
    );
    assert!(view_of(&rt.state).flash == Flash::Off && !view_of(&rt.state).overlay);
    assert!(overlay_on(&rt.state), "the overlay is on");
    assert!(overlay_pinned(&rt.state), "its toggle says so");

    // A tap paints, and does not hide the controls; a drag paints, and does not adjust.
    rt.frame(1.0);
    let p = on_photo(&rt, [0.5, 0.8]);
    tap_at(&mut rt, p);
    rt.frame(crate::DOUBLE_TAP_WINDOW_SECS + 0.1);
    settled(&mut rt);
    assert!(!rt.state.chrome_hidden);
    assert_eq!(strokes(&rt.state).len(), 1);
    drag(&mut rt, p, (p.0 + 60.0, p.1));
    settled(&mut rt);
    assert_eq!(strokes(&rt.state).len(), 2);
    assert!(!rt.state.photo_adjust.active());

    // A gradient's handles move under the finger.
    let radial = add_layer_of(&mut rt, "builtin.mask.radial");
    assert_eq!(crate::panel_view(&rt.state), PanelView::Layer(radial));
    rt.update(|s, _| s.masks.view.as_mut().unwrap().place = None);
    let from = handle_at(&rt, "center");
    drag(&mut rt, from, (from.0 + 20.0, from.1 + 10.0));
    settled(&mut rt);
    let now = handle_at(&rt, "center");
    assert!((now.0 - from.0 - 20.0).abs() < 1.5, "{from:?} {now:?}");
}

/// The overlay turns on as a layer is selected, and the header's toggle turns it off and on
/// again while the layer stays selected; the next layer selected turns it on again. The mask's
/// own setting is kept apart.
#[test]
fn the_overlay_toggle_turns_a_selected_layers_overlay_off_and_on() {
    let mut rt = opened();
    let layer = add(&mut rt, "builtin.mask.radial");
    rt.update(|s, _| s.masks.view.as_mut().unwrap().place = None);
    settled(&mut rt);
    assert!(overlay_pinned(&rt.state) && has(&rt, "mask-overlay"));
    let toggle = |rt: &mut Rt| {
        tap(rt, "mask-overlay-toggle");
        settled(rt);
        rt.frame(FLASH_SECS + 0.5);
    };
    toggle(&mut rt);
    assert_eq!(rt.state.masks.open_layer(), Some(layer), "the layer stays selected");
    assert!(!overlay_pinned(&rt.state) && !overlay_on(&rt.state));
    assert!(!has(&rt, "mask-overlay"), "off");
    toggle(&mut rt);
    assert!(overlay_pinned(&rt.state) && has(&rt, "mask-overlay"), "on again");
    toggle(&mut rt);
    assert!(!has(&rt, "mask-overlay"));

    // The mask's own setting is apart: still off with the mask selected.
    adjust(&mut rt);
    rt.frame(FLASH_SECS + 0.5);
    settled(&mut rt);
    assert!(!overlay_pinned(&rt.state) && !has(&rt, "mask-overlay"));
    // A layer selected again turns its overlay on, and turning it off leaves the mask's on.
    toggle(&mut rt);
    assert!(view_of(&rt.state).overlay);
    rt.update(|s, _| select_layer(s, layer));
    settled(&mut rt);
    assert!(overlay_pinned(&rt.state) && has(&rt, "mask-overlay"));
    rt.update(|s, _| toggle_overlay(s));
    assert!(!overlay_pinned(&rt.state));
    adjust(&mut rt);
    assert!(overlay_pinned(&rt.state), "the mask's stays on");
    rt.update(|s, _| select_layer(s, layer));
    assert!(overlay_pinned(&rt.state), "on again for the layer");
}

#[test]
fn pins_mark_each_mask_while_one_is_selected_and_tapping_one_selects_it() {
    let mut rt = opened();
    let radial = add(&mut rt, "builtin.mask.radial");
    let radial_mask = rt.state.masks.open_mask().unwrap();
    let pin_key = |id: InstanceId| format!("mask-pin-{}", id.0);
    assert!(
        !has(&rt, &pin_key(radial_mask)),
        "a selected layer owns the photo: no pins"
    );
    // A gradient's pin is at its center handle.
    adjust(&mut rt);
    let handle = centre_handle(&rt, radial);
    let pin = centre_of(&rt, &pin_key(radial_mask));
    assert!(
        (pin.0 - handle.0).hypot(pin.1 - handle.1) < 1.0,
        "{pin:?} {handle:?}"
    );

    // A brush mask's is at its overlay's centroid, once it selects anything.
    add(&mut rt, "builtin.mask.brush");
    let brush_mask = rt.state.masks.open_mask().unwrap();
    adjust(&mut rt);
    assert!(
        !has(&rt, &pin_key(brush_mask)),
        "a mask that selects nothing has none"
    );
    element_rect(&rt, &pin_key(radial_mask));
    let brush = layer_ids(&rt.state)[0];
    tap_off_name(&mut rt, &format!("mask-layer-open-{}", brush.0));
    // Past the stage's resize to the layer's controls.
    settled(&mut rt);
    rt.frame(1.0);
    let (a, b) = (on_photo(&rt, [0.6, 0.75]), on_photo(&rt, [0.9, 0.75]));
    rt.pointer_down(a.0, a.1);
    rt.frame(1.0 / 60.0);
    for i in 1..=10 {
        rt.pointer_move(a.0 + (b.0 - a.0) * i as f32 / 10.0, a.1);
        rt.frame(1.0 / 60.0);
    }
    assert!(gesture_live(&rt.state) && !has(&rt, &pin_key(radial_mask)));
    rt.pointer_up(b.0, b.1);
    rt.frame(1.0 / 60.0);
    settled(&mut rt);
    adjust(&mut rt);
    // Its centroid comes from a pin render once nothing else renders: wait for that pin,
    // not for a number of frames.
    settle(&mut rt, "the brush mask's pin", |s| {
        s.masks.pins.get(&brush_mask).is_some_and(|p| p.at.is_some())
    });
    rt.frame(1.0 / 60.0);
    let pin = centre_of(&rt, &pin_key(brush_mask));
    let mid = on_photo(&rt, [0.75, 0.75]);
    let r = photo_rect(&rt);
    assert!(
        (pin.0 - mid.0).abs() < r[2] * 0.03 && (pin.1 - mid.1).abs() < r[3] * 0.03,
        "{pin:?} {mid:?}"
    );
    // One per mask.
    let pins = rt
        .elements()
        .iter()
        .filter(|e| !e.exiting && e.key.as_deref().is_some_and(|k| k.starts_with("mask-pin-")))
        .count();
    assert_eq!(pins, 2);

    // A pin is a finger's target, though its dot is small.
    let r = element_rect(&rt, &pin_key(radial_mask));
    assert!(r[2] >= 44.0 && r[3] >= 44.0, "{r:?}");

    // Tapping a pin selects its mask.
    tap(&mut rt, &pin_key(radial_mask));
    settled(&mut rt);
    assert_eq!(rt.state.masks.adjusted(), Some(radial_mask));

    // A moved gradient moves its pin.
    tap_off_name(&mut rt, &format!("mask-layer-open-{}", radial.0));
    let from = handle_at(&rt, "center");
    let to = (from.0 - 30.0, from.1 + 10.0);
    drag(&mut rt, from, to);
    settled(&mut rt);
    adjust(&mut rt);
    let pin = centre_of(&rt, &pin_key(radial_mask));
    let handle = centre_handle(&rt, radial);
    assert!(
        (pin.0 - handle.0).hypot(pin.1 - handle.1) < 1.0,
        "{pin:?} {handle:?}"
    );
}

#[test]
fn done_and_back_leave_and_undo_works_inside_the_mode() {
    let mut rt = opened();
    add(&mut rt, "builtin.mask.radial");
    // The mask selected, no panel is open, as in the editor after leaving.
    let mask = adjust(&mut rt);
    rt.update(|s, _| {
        let aspect = s.preview_aspect();
        s.zoom.zoom_at(2.0, [100.0, 100.0], aspect, s.frame_px);
        s.schedule_zoom_tiles(Quality::Final);
    });
    settled(&mut rt);
    let zoom = (rt.state.zoom.zoom, rt.state.zoom.pan);
    assert!(
        !has(&rt, "library") && !has(&rt, "export"),
        "not the editor's header"
    );
    assert!(!has(&rt, "mask-back"), "no cancel");
    element_rect(&rt, "undo");
    element_rect(&rt, "redo");
    done(&mut rt);
    assert!(!rt.state.masks.open());
    assert_eq!(crate::panel_view(&rt.state), PanelView::Hidden);
    // The same zoom and sideways pan; vertically the photo re-centres in the stage the rail
    // no longer shortens.
    assert_eq!((rt.state.zoom.zoom, rt.state.zoom.pan[0]), (zoom.0, zoom.1[0]));
    element_rect(&rt, "library");

    // Back leaves too, after closing an open menu and the Layers panel (⋯ is the Layers
    // panel's, which its button opens).
    enter_mode(&mut rt);
    assert_eq!(rt.state.masks.open_mask(), Some(mask));
    tap(&mut rt, "mask-actions");
    escape(&mut rt);
    assert_eq!(view_of(&rt.state).menu, None);
    assert!(layers_open(&rt.state));
    escape(&mut rt);
    assert!(rt.state.masks.open() && !layers_open(&rt.state));
    escape(&mut rt);
    assert!(!rt.state.masks.open());
    // Past the menu's exit, whose scrim takes taps while it fades.
    rt.frame(1.0);

    // Undo inside the mode: a layer goes and its mask is selected; the mask goes and only the
    // bar's + is left; the mode stays.
    enter_mode(&mut rt);
    let second = add_layer_of(&mut rt, "builtin.mask.linear");
    assert_eq!(layer_of(&rt.state), second);
    tap(&mut rt, "undo");
    settled(&mut rt);
    assert_eq!(rt.state.masks.open_mask(), Some(mask));
    assert_eq!(rt.state.masks.open_layer(), None);
    tap(&mut rt, "undo");
    settled(&mut rt);
    assert!(rt.state.masks.open());
    assert_eq!(rt.state.masks.open_mask(), None);
    assert_eq!(picker(&rt.state), None);
    tap(&mut rt, "redo");
    settled(&mut rt);
    assert_eq!(rt.state.masks.open_mask(), Some(mask));
    assert_eq!(picker(&rt.state), None);
}

#[test]
fn the_stack_enters_the_mode_on_a_mask_or_its_adjustment() {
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
        crate::add_tool(s, &ToolId::new("builtin.tone"));
        crate::add_tool(s, &ToolId::new("builtin.vignette"));
        s.set_selected(None);
    });
    let [a, b] = inner(&rt)[..] else {
        panic!("two adjustments")
    };
    done(&mut rt);
    tap(&mut rt, "tool-builtin.tone");
    let id = rt.state.pending.as_ref().unwrap().id;
    rt.update(|s, _| crate::set_param(s, id, &exposure(), 0.5, Quality::Final));
    settled(&mut rt);
    toggle_stack(&mut rt);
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

    // A drag within its mask reorders it there (dragged out of the mask's rows it would go to
    // the stack: see `editor_ui_tests`).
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
    drag(&mut rt, c, (c.0, c.1 + crate::STACK_ROW_PITCH));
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

    // A mask's edit enters the mode with it selected.
    tap(&mut rt, &format!("stack-edit-{}", mask.0));
    settled(&mut rt);
    assert!(rt.state.masks.open());
    assert_eq!(rt.state.masks.adjusted(), Some(mask));
    done(&mut rt);

    // An adjustment's edit enters it on its mask with that adjustment's panel.
    toggle_stack(&mut rt);
    settled(&mut rt);
    tap(&mut rt, &format!("stack-edit-{}", a.0));
    settled(&mut rt);
    assert_eq!(rt.state.masks.adjusted(), Some(mask));
    assert_eq!(crate::panel_view(&rt.state), PanelView::Tool(a));
    done(&mut rt);
    toggle_stack(&mut rt);
    settled(&mut rt);
    tap(&mut rt, &format!("remove-{}", a.0));
    assert_eq!(inner(&rt), [b]);
    tap(&mut rt, &format!("remove-{}", mask.0));
    assert_eq!(rt.state.rec.as_ref().unwrap().stack.len(), 1);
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
            crate::input_record(rec, s.find_instance(id).unwrap(), s.pending_place(id));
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
    let input = crate::input_record(rec, curve, None);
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
fn another_photo_leaves_mask_mode() {
    let mut rt = opened();
    add(&mut rt, "builtin.mask.brush");
    let old = rt.state.masks.shown.unwrap();
    open_via(&mut rt, "other.png", photo_png2());
    settle(&mut rt, "second photo", |s| {
        s.has_preview && idle(s) && s.name == "other.png"
    });
    assert!(rt.state.masks.view.is_none());
    assert!(rt.state.masks.pins.is_empty());
    assert_eq!(steps(&rt.state), 0, "a history of its own");
    assert!(rt.state.rec.as_ref().unwrap().stack.is_empty());
    add(&mut rt, "builtin.mask.radial");
    let out = OverlayOut {
        key: old,
        edit_rev: 0,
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
    let plain = eng.export_jpeg_bytes(rt.state.rec.as_ref().unwrap(), 92).unwrap();
    add(&mut rt, "builtin.mask.radial");
    adjust(&mut rt);
    rt.update(|s, _| {
        let eng = s.engine.clone().unwrap();
        crate::add_tool(s, &ToolId::new("builtin.tone"));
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
    let masked = eng.export_jpeg_bytes(rt.state.rec.as_ref().unwrap(), 92).unwrap();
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
    let id = layer_of(&rt.state);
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
fn losing_the_engine_leaves_mask_mode_and_its_history() {
    let mut rt = opened();
    add_picking(&mut rt, "builtin.mask.color");
    // The mask with its layer, as one step.
    assert!(has(&rt, "eyedropper-input") && steps(&rt.state) == 1);
    rt.update(|s, _| s.engine_lost());
    rt.frame(1.0 / 60.0);
    assert!(rt.state.masks.view.is_none());
    assert!(!has(&rt, "eyedropper-input"));
    assert_eq!(steps(&rt.state), 0);
    settle(&mut rt, "a new engine", |s| s.engine.is_some());
    open_via(&mut rt, "other.png", photo_png2());
    settle(&mut rt, "reopened", |s| s.has_preview && idle(s));
    add(&mut rt, "builtin.mask.radial");
}

/// The temporary app data folder of one test, emptied first.
pub(crate) fn temp_app_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("prism-test-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

/// A mask of a radial and a linear layer, the linear one subtracting. Returns the layer ids.
fn subtracting_second_layer(rt: &mut Rt) -> Vec<InstanceId> {
    add(rt, "builtin.mask.radial");
    let second = add_layer_of(rt, "builtin.mask.linear");
    tap(rt, &format!("combine-{}-Subtract", second.0));
    settled(rt);
    layer_ids(&rt.state)
}

fn combines(s: &State) -> Vec<(InstanceId, bool, Combine)> {
    mask_of(s)
        .mask
        .layers
        .iter()
        .map(|l| (l.source.id, l.source.enabled, l.combine))
        .collect()
}

/// Deletes layer `id` from its panel's instance dropdown, as a user does.
fn delete_from_dropdown(rt: &mut Rt, id: InstanceId) {
    tap_off_name(rt, &format!("mask-layer-open-{}", id.0));
    settled(rt);
    let tool = rt.state.find_instance(id).unwrap().tool.0.clone();
    tap(rt, &format!("instance-dropdown-{tool}"));
    settled(rt);
    tap(rt, &format!("instance-delete-{}", id.0));
}

/// Hiding, deleting or moving a layer so that a subtracting (or intersecting) layer becomes
/// the first visible one asks first; Cancel changes nothing, OK makes the change as one step.
#[test]
fn the_first_layer_warning_asks_before_a_layer_acts_as_add() {
    let mut rt = opened();
    let ids = subtracting_second_layer(&mut rt);
    let before = combines(&rt.state);
    assert_eq!(before[1].2, Combine::Subtract);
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
            Box::new(|rt: &mut Rt| delete_from_dropdown(rt, ids[0])),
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

    // The dropdown the delete came from stays open after Cancel: put it away.
    rt.update(|s, _| s.instance_menu = false);

    // Escape cancels too.
    tap(&mut rt, &format!("toggle-{}", ids[0].0));
    assert!(dialog(&rt));
    escape(&mut rt);
    assert!(!dialog(&rt));
    assert!(rt.state.masks.open(), "Escape only closed the dialog");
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
    delete_from_dropdown(&mut rt, ids[0]);
    assert!(rt.state.masks.confirm.is_none());
    assert_eq!(layer_ids(&rt.state), [ids[1]]);
    assert_eq!(mask_of(&rt.state).mask.layers[0].combine, Combine::Add);
    let _ = std::fs::remove_dir_all(&dir);
}

/// First-layer warning edge cases with a hidden index-0 layer or an already non-Add first
/// visible layer, and clearing a pending confirmation when leaving.
#[test]
fn first_layer_warning_tracks_only_new_first_enabled_layer() {
    let three = |rt: &mut Rt, combines: [Combine; 3]| -> Vec<InstanceId> {
        add(rt, "builtin.mask.brush");
        add_layer_of(rt, "builtin.mask.radial");
        add_layer_of(rt, "builtin.mask.linear");
        rt.update(|s, _| {
            let id = s.masks.open_mask().unwrap();
            let m = s.rec.as_mut().unwrap().find_mask_stack_mut(id).unwrap();
            m.mask.layers[0].source.enabled = false;
            for (l, c) in m.mask.layers.iter_mut().zip(combines) {
                l.combine = c;
            }
        });
        settled(rt);
        layer_ids(&rt.state)
    };
    // 1. Hidden index-0 Subtract + deleting first enabled Add when next visible is Add: no dialog.
    let mut rt = opened();
    let ids = three(&mut rt, [Combine::Subtract, Combine::Add, Combine::Add]);
    rt.update(|s, _| delete_layer(s, ids[1]));
    rt.frame(1.0 / 60.0);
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
    let ids = three(
        &mut rt,
        [Combine::Subtract, Combine::Add, Combine::Subtract],
    );
    rt.update(|s, _| delete_layer(s, ids[1]));
    rt.frame(1.0 / 60.0);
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
    rt.update(|s, _| delete_layer(s, ids[1]));
    rt.frame(1.0 / 60.0);
    assert!(
        !has(&rt, "first-layer-dialog"),
        "first enabled layer did not change"
    );

    // 4. Leaving clears any pending first-layer confirmation.
    let mut rt = opened();
    let ids = subtracting_second_layer(&mut rt);
    tap(&mut rt, &format!("toggle-{}", ids[0].0));
    assert!(rt.state.masks.confirm.is_some());
    rt.update(|s, _| {
        leave(s);
    });
    assert!(rt.state.masks.confirm.is_none());
}

/// Mask mode's header replaces the editor's and looks like it in nothing but its undo and
/// redo: an accent fill, "Masks", the overlay toggle and ✓ (a selected mask's adjustments
/// open from the floating stack button).
#[test]
fn the_mask_header_is_its_own_and_fits_a_narrow_phone() {
    let mut rt = crate::tests::opened_at((320.0, 700.0));
    let editor = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("library"))
        .is_some();
    assert!(editor);
    add(&mut rt, "builtin.mask.radial");
    let title = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("mask-title"))
        .and_then(|e| e.text);
    assert_eq!(title.as_deref(), Some("Masks"));
    let check = |rt: &Rt, keys: &[&str]| {
        let mut right = 0.0f32;
        for key in keys {
            let [x, _, w, h] = element_rect(rt, key);
            assert!(
                x >= right - 0.5,
                "{key} overlaps the one before: {x} < {right}"
            );
            if *key != "mask-title" {
                assert!(w >= 48.0 && h >= 48.0, "{key} {w}×{h}");
            }
            right = x + w;
        }
        assert!(right <= 320.5, "{keys:?} end at {right}");
    };
    let keys = [
        "mask-title",
        "undo",
        "redo",
        "mask-overlay-toggle",
        "mask-done",
    ];
    check(&rt, &keys);
    adjust(&mut rt);
    // Past the header's layout transition to its new button.
    rt.frame(1.0);
    check(
        &rt,
        &[
            "mask-title",
            "undo",
            "redo",
            "mask-overlay-toggle",
            "mask-done",
        ],
    );
    // The adjustments open from the tool row's Stack cell, not the header.
    let b = element_rect(&rt, "stack");
    let row = element_rect(&rt, "tool-row");
    assert!(b[1] >= row[1] && b[0] >= 0.0 && b[0] + b[2] <= 320.5, "{b:?} in {row:?}");
    // The header stays at the top; the rail spans the window under the tool row.
    assert!(element_rect(&rt, "mask-header")[1] < 0.5);
    assert_rail_spans_the_window(&rt);
}

/// The rects of the rail's masks (by id) and of +, as drawn now.
fn rail_rects(rt: &Rt, masks: &[InstanceId]) -> Vec<[f32; 4]> {
    masks
        .iter()
        .map(|m| format!("mask-thumb-{}", m.0))
        .chain(["mask-new".to_string()])
        .map(|k| element_rect(rt, &k))
        .collect()
}

/// Whether mask `id` shows whole in the rail's strip.
fn in_strip(rt: &Rt, id: InstanceId) -> bool {
    let strip = element_rect(rt, RAIL_LIST);
    let item = element_rect(rt, &format!("mask-thumb-{}", id.0));
    item[0] >= strip[0] - 0.5 && item[0] + item[2] <= strip[0] + strip[2] + 0.5
}

/// Steps frames until mask `id` shows whole in the rail's strip (its reveal eases there).
fn until_in_strip(rt: &mut Rt, id: InstanceId) {
    for _ in 0..300 {
        if in_strip(rt, id) {
            return;
        }
        rt.frame(1.0 / 60.0);
    }
    panic!("mask {id:?} never scrolled into view");
}

/// The mask rail is the bottom-most row, under the tool row: the masks (the selected one
/// expanded: the Layers entry) and +, one slim row whatever is selected
/// or however many layers the mask has. The Layers panel, opened from the selected mask,
/// covers the tool row, the rail staying under it; its buttons and layer rows are touch
/// targets that fit a narrow phone.
#[test]
fn the_rail_sits_under_the_tool_row_and_the_layers_panel_covers_the_row() {
    for size in [(390.0, 844.0), (320.0, 700.0)] {
        let mut rt = opened_at(size);
        add(&mut rt, "builtin.mask.radial");
        for _ in 0..5 {
            add_layer_of(&mut rt, "builtin.mask.linear");
        }
        let mask = rt.state.masks.open_mask().unwrap();
        // The mask's adjustments: the tool row, then the rail at the very bottom.
        adjust(&mut rt);
        settled(&mut rt);
        rt.frame(1.0);
        let rail = element_rect(&rt, "mask-rail-host");
        let row = element_rect(&rt, "tool-row");
        assert!((rail[3] - RAIL_H).abs() < 0.5, "{size:?}: {rail:?}");
        assert!((row[1] + row[3] - rail[1]).abs() < 0.5, "{size:?}: {row:?} on {rail:?}");
        assert!((rail[1] + rail[3] - size.1).abs() < 0.5, "{size:?}: {rail:?}");
        assert_rail_spans_the_window(&rt);
        // Left to right: the selected mask, then +. No Layers button.
        assert!(!has(&rt, "mask-layers-button") && !has(&rt, "mask-layer-count"));
        let item = element_rect(&rt, &format!("mask-thumb-{}", mask.0));
        let body = element_rect(&rt, CURRENT);
        let new = element_rect(&rt, "mask-new");
        let mut right = rail[0];
        for r in [body, new] {
            assert!(r[0] >= right - 0.5, "{size:?}: {r:?} overlaps");
            assert!(r[1] >= rail[1] - 0.5 && r[1] + r[3] <= rail[1] + rail[3] + 0.5);
            right = r[0] + r[2];
        }
        assert!(right <= rail[0] + rail[2] + 0.5, "{size:?}: + ends at {right}");
        assert!(body[0] >= item[0] - 0.5 && body[0] + body[2] <= item[0] + item[2] + 0.5);
        assert!(body[2] >= 48.0 && body[3] >= 48.0, "{size:?}: {body:?}");
        assert_eq!(thumb_label(&rt, CURRENT), "Mask 1, layers");
        // Stack leads the tool row, Layers no longer in it.
        assert!(!has(&rt, "tool-layers"));
        let stack = element_rect(&rt, "stack");
        let cells: Vec<f32> = rt
            .elements()
            .into_iter()
            .filter(|e| !e.exiting && e.rect[1] >= row[1] - 1.0 && e.rect[1] < rail[1])
            .filter(|e| {
                e.key
                    .as_deref()
                    .is_some_and(|k| k.starts_with("tool-") && k != "tool-row")
            })
            .map(|e| e.rect[0])
            .collect();
        assert!(!cells.is_empty() && cells.iter().all(|x| *x > stack[0]), "{size:?}");

        // The selected mask opens the Layers panel over the tool row: the panel reaches down
        // to the rail, which stays as it was.
        tap(&mut rt, CURRENT);
        settled(&mut rt);
        rt.frame(1.0);
        assert!(layers_open(&rt.state) && has(&rt, "mask-layers-header"));
        assert!(!has(&rt, "tool-row") && !has(&rt, "tool-builtin.tone"), "{size:?}");
        assert_eq!(element_rect(&rt, "mask-rail-host"), rail, "{size:?}");
        let shell = element_rect(&rt, "panel-shell");
        assert!((shell[1] + shell[3] - rail[1]).abs() < 0.5, "{size:?}: {shell:?}");
        // It may take the tool row's room on top of a panel's third of the window.
        assert!(shell[3] <= (size.1 / 3.0).floor() + crate::TOOL_ROW_H + 0.5);
        let panel = element_rect(&rt, "panel");
        let first = layer_ids(&rt.state)[0];
        let name = element_rect(&rt, &format!("rename-{}", first.0));
        assert!(name[2] >= NAME_MIN_W - 0.5, "{size:?}: {name:?}");
        // A layer row's eye, edit and ×: touch targets, whole inside the panel, after the
        // name.
        let mut right = name[0] + name[2];
        for key in [
            format!("toggle-{}", first.0),
            format!("mask-layer-edit-{}", first.0),
            format!("mask-layer-delete-{}", first.0),
        ] {
            let r = element_rect(&rt, &key);
            assert!(r[2] >= 48.0 && r[3] >= 48.0, "{size:?}: {key} {r:?}");
            assert!(r[0] >= right - 0.5, "{size:?}: {key} overlaps");
            assert!(
                r[0] + r[2] <= panel[0] + panel[2] + 0.5,
                "{size:?}: {key} {r:?}"
            );
            right = r[0] + r[2];
        }
        // The header's buttons: touch targets in a row, whole inside the panel.
        let mut right = 0.0f32;
        for key in [
            "mask-hide",
            "mask-invert",
            "mask-feather",
            "mask-actions",
        ] {
            let r = element_rect(&rt, key);
            assert!(r[3] >= 48.0 && r[2] >= 40.0, "{size:?}: {key} {r:?}");
            assert!(r[0] >= right - 0.5, "{size:?}: {key} overlaps");
            right = r[0] + r[2];
        }
        assert!(
            right <= panel[0] + panel[2] + 0.5,
            "{size:?}: buttons end at {right}"
        );
        let add_row = element_rect(&rt, "mask-add-layer");
        assert!(add_row[3] >= 48.0, "{size:?}: {add_row:?}");

        // Again: Layers closes and the tool row is back above the rail.
        tap(&mut rt, CURRENT);
        settled(&mut rt);
        rt.frame(1.0);
        assert_eq!(crate::panel_view(&rt.state), PanelView::Hidden);
        assert_eq!(element_rect(&rt, "tool-row"), row, "{size:?}");
    }

    // Six masks on a narrow phone: the strip scrolls, + stays put at the rail's right end,
    // and the newest (selected) mask was scrolled into view.
    let mut rt = opened_at((320.0, 700.0));
    let masks: Vec<InstanceId> = (0..6).map(|_| new_mask(&mut rt)).collect();
    adjust(&mut rt);
    settled(&mut rt);
    rt.frame(1.0);
    let strip = element_rect(&rt, RAIL_LIST);
    let rail = element_rect(&rt, "mask-rail");
    let new = element_rect(&rt, "mask-new");
    assert!((new[0] + new[2] - (rail[0] + rail[2] - BAR_PAD)).abs() < 0.5, "{new:?}");
    until_in_strip(&mut rt, masks[5]);
    let first = element_rect(&rt, &format!("mask-thumb-{}", masks[0].0));
    assert!(first[0] < strip[0] - 0.5, "the first ones scrolled off: {first:?}");
    rt.wheel_xy(strip[0] + strip[2] * 0.5, strip[1] + strip[3] * 0.5, 400.0, 0.0);
    rt.frame(1.0);
    let scrolled = element_rect(&rt, &format!("mask-thumb-{}", masks[0].0));
    assert!(scrolled[0] > first[0] + 10.0, "the strip scrolled: {first:?} {scrolled:?}");
    assert_eq!(element_rect(&rt, "mask-new"), new);

    // Selecting the first mask, now in view, leaves the strip where the finger left it.
    let before = rail_rects(&rt, &masks[..1]);
    tap(&mut rt, &format!("mask-thumb-{}", masks[0].0));
    settled(&mut rt);
    rt.frame(1.0);
    assert_eq!(rt.state.masks.open_mask(), Some(masks[0]));
    assert!((rail_rects(&rt, &masks[..1])[0][0] - before[0][0]).abs() < 0.5);
}

/// The rail keeps the masks in their own order whatever is selected: tapping a thumbnail
/// selects that mask in place, which expands (filled and ringed in the accent, its name
/// shown), the others staying thumbnails (icon only, their name their label). The selected
/// mask and the thumbnails sit with the same room above and below in the rail, and the
/// icons are centred across the thumbnails. Default names show whole.
#[test]
fn selecting_a_mask_keeps_the_rails_order_and_expands_it_in_place() {
    for size in [(390.0, 844.0), (320.0, 700.0)] {
        let mut rt = opened_at(size);
        let masks: Vec<InstanceId> = (0..3).map(|_| new_mask(&mut rt)).collect();
        adjust(&mut rt);
        for &id in masks.iter().chain([&masks[0], &masks[2]]) {
            if rt.state.masks.open_mask() != Some(id) {
                tap(&mut rt, &format!("mask-thumb-{}", id.0));
            }
            settled(&mut rt);
            rt.frame(1.0);
            assert_eq!(rt.state.masks.open_mask(), Some(id), "{size:?}");
            let order = rt.state.rec.as_ref().unwrap();
            let in_stack: Vec<InstanceId> = top_masks(order).map(|m| m.id).collect();
            assert_eq!(in_stack, masks, "selecting moves nothing in the stack");
            // Left to right in creation order, never overlapping.
            let rects = rail_rects(&rt, &masks);
            for w in rects.windows(2) {
                assert!(w[1][0] >= w[0][0] + w[0][2] - 0.5, "{size:?}: {rects:?}");
            }
            let name = mask_title(rt.state.rec.as_ref().unwrap(), id);
            assert_eq!(thumb_label(&rt, CURRENT), format!("{name}, layers"));
            let rail = element_rect(&rt, "mask-rail");
            let item = element_rect(&rt, &format!("mask-thumb-{}", id.0));
            assert!((item[3] - THUMB).abs() < 0.5, "{item:?}");
            assert!(item[2] > THUMB, "{size:?}: expanded: {item:?}");
            let (above, below) = (item[1] - rail[1], rail[1] + rail[3] - item[1] - item[3]);
            assert!((above - BAR_PAD).abs() < 0.5, "{size:?}: {above}");
            assert!((above - below).abs() < 1.5, "{size:?}: {above} vs {below}");
            let drawn = rt
                .elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some(format!("mask-thumb-{}", id.0).as_str()))
                .unwrap();
            assert!(drawn.fill.a > 0.0 && drawn.border_color.is_some(), "filled and ringed");
            assert!(has(&rt, &format!("mask-current-name-{}", id.0)));
            for &other in masks.iter().filter(|o| **o != id) {
                let t = element_rect(&rt, &format!("mask-thumb-{}", other.0));
                assert!(
                    (t[2] - THUMB).abs() < 0.5 && (t[3] - THUMB).abs() < 0.5,
                    "{t:?}"
                );
                assert!((t[1] - item[1]).abs() < 0.5, "{size:?}: level with the selected");
                assert!(!has(&rt, &format!("mask-current-name-{}", other.0)));
                let name = mask_title(rt.state.rec.as_ref().unwrap(), other);
                assert_eq!(thumb_label(&rt, &format!("mask-thumb-{}", other.0)), name);
                let icon = element_rect(&rt, &format!("mask-thumb-icon-{}", other.0));
                let (l, r) = (icon[0] - t[0], t[0] + t[2] - icon[0] - icon[2]);
                assert!((l - r).abs() < 0.5, "{size:?}: icon {l} vs {r}");
            }
        }
    }

    // "Mask 1" to "Mask 12" show whole, not cut to "Mas…", when selected.
    let mut rt = opened_at((320.0, 700.0));
    enter_mode(&mut rt);
    let tool = ToolId::new("builtin.mask.radial");
    rt.update(|s, _| {
        for _ in 0..12 {
            create_mask(s, &tool);
        }
    });
    settled(&mut rt);
    let ids: Vec<InstanceId> = top_masks(rt.state.rec.as_ref().unwrap())
        .map(|m| m.id)
        .collect();
    for (i, id) in ids.iter().enumerate() {
        rt.update(|s, _| select_mask(s, Some(*id)));
        rt.frame(1.0 / 60.0);
        rt.frame(1.0);
        let key = format!("mask-current-name-{}", id.0);
        let e = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key.as_str()) && !e.exiting)
            .expect("the name");
        assert_eq!(e.text.as_deref(), Some(format!("Mask {}", i + 1).as_str()));
        assert!(!e.text_cut, "Mask {} is cut", i + 1);
        // Selected from code (as a pin or an undo does), it is scrolled into view.
        until_in_strip(&mut rt, *id);
    }
}

/// The rail holds still while the panels above it move: opening and closing Layers, going
/// into a layer's panel and back, and the feather's, move none of the rail's masks or its +,
/// sideways or up and down, in any frame of the stage's motion. (The rail used to slide by the
/// tool row's height on its own spring each time the row came or went: off the screen as
/// Layers opened, up over the photo as it closed.)
#[test]
fn the_rail_never_moves_as_layers_opens_and_closes() {
    for size in [(390.0, 844.0), (320.0, 700.0)] {
        let mut rt = opened_at(size);
        let masks: Vec<InstanceId> = (0..5).map(|_| new_mask(&mut rt)).collect();
        tap(&mut rt, &format!("mask-thumb-{}", masks[1].0));
        adjust(&mut rt);
        settled(&mut rt);
        rt.frame(1.0);
        let xs = |rt: &Rt| -> Vec<[f32; 2]> {
            rail_rects(rt, &masks).iter().map(|r| [r[0], r[1]]).collect()
        };
        let still = xs(&rt);
        let same = |a: &[[f32; 2]], b: &[[f32; 2]]| {
            a.iter().zip(b).all(|(p, q)| (p[0] - q[0]).abs() < 0.5 && (p[1] - q[1]).abs() < 0.5)
        };
        // Steps frames from a press until the stage has settled, checking every frame.
        let press = |rt: &mut Rt, key: &str, what: &str| {
            let (x, y) = rt.find(key).unwrap_or_else(|| panic!("no {key}"));
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            for i in 0..600 {
                rt.frame(1.0 / 60.0);
                let now = xs(rt);
                assert!(
                    same(&now, &still),
                    "{size:?} {what}: frame {i}: {now:?} vs {still:?}"
                );
                if i > 2 && crate::tests::stage_settled(&rt.state) && idle(&rt.state) {
                    break;
                }
            }
            settled(rt);
            rt.frame(1.0);
            assert!(same(&xs(rt), &still), "{size:?} {what}: settled");
        };
        press(&mut rt, CURRENT, "open Layers");
        assert!(layers_open(&rt.state));
        let layer = layer_ids(&rt.state)[0];
        press(&mut rt, &format!("mask-layer-edit-{}", layer.0), "open a layer");
        assert_eq!(crate::panel_view(&rt.state), PanelView::Layer(layer));
        press(&mut rt, CURRENT, "back to Layers");
        assert!(layers_open(&rt.state));
        press(&mut rt, "mask-feather", "open the feather");
        assert!(matches!(crate::panel_view(&rt.state), PanelView::MaskFeather(_)));
        press(&mut rt, CURRENT, "feather back to Layers");
        assert!(layers_open(&rt.state));
        press(&mut rt, CURRENT, "close Layers");
        assert_eq!(crate::panel_view(&rt.state), PanelView::Hidden);
    }
}

/// The selected mask on the rail is the Layers entry, a level at a time as Back goes: it opens
/// Layers; from a layer's panel, or the feather's, it goes back to Layers; on Layers it closes
/// it. A long press on it opens the actions and leaves the level as it was.
#[test]
fn the_selected_mask_toggles_layers_and_goes_back_from_a_layer_first() {
    let mut rt = opened_at((390.0, 844.0));
    let layer = add(&mut rt, "builtin.mask.radial");
    assert_eq!(crate::panel_view(&rt.state), PanelView::Layer(layer));
    tap(&mut rt, CURRENT);
    assert!(layers_open(&rt.state), "from the layer: back to the Layers stack");
    assert!(!rt.state.masks.layer_selected());
    tap(&mut rt, CURRENT);
    assert_eq!(crate::panel_view(&rt.state), PanelView::Hidden, "again: Layers closes");
    tap(&mut rt, CURRENT);
    assert!(layers_open(&rt.state), "and opens");
    tap_off_name(&mut rt, &format!("mask-layer-open-{}", layer.0));
    assert_eq!(crate::panel_view(&rt.state), PanelView::Layer(layer));
    // Back does the same, one level at a time.
    escape(&mut rt);
    assert!(layers_open(&rt.state));
    tap(&mut rt, "mask-feather");
    assert!(matches!(crate::panel_view(&rt.state), PanelView::MaskFeather(_)));
    tap(&mut rt, CURRENT);
    assert!(layers_open(&rt.state), "from the feather: back to Layers");
    long_press(&mut rt, CURRENT);
    assert!(view_of(&rt.state).menu.is_some() && layers_open(&rt.state));
    escape(&mut rt);
    assert!(view_of(&rt.state).menu.is_none() && layers_open(&rt.state));
    tap(&mut rt, CURRENT);
    assert_eq!(crate::panel_view(&rt.state), PanelView::Hidden);
    assert!(rt.state.masks.open());
}

/// A hidden mask's adjustments leave the photo.
#[test]
fn hiding_a_mask_takes_its_adjustments_off_the_photo() {
    let mut rt = opened();
    let eng = rt.state.engine.clone().unwrap();
    let plain = eng.export_jpeg_bytes(rt.state.rec.as_ref().unwrap(), 92).unwrap();
    add(&mut rt, "builtin.mask.radial");
    adjust(&mut rt);
    rt.update(|s, _| {
        crate::add_tool(s, &ToolId::new("builtin.tone"));
        let id = s.selected.unwrap();
        crate::set_param(s, id, &exposure(), 2.0, Quality::Final);
    });
    settled(&mut rt);
    let px = |jpeg: &[u8]| {
        image::load_from_memory(jpeg)
            .unwrap()
            .to_rgb8()
            .get_pixel(160, 105)
            .0
    };
    let masked = eng.export_jpeg_bytes(rt.state.rec.as_ref().unwrap(), 92).unwrap();
    assert!(px(&masked)[1] > px(&plain)[1] + 30);
    tap(&mut rt, "mask-hide");
    settled(&mut rt);
    let hidden = eng.export_jpeg_bytes(rt.state.rec.as_ref().unwrap(), 92).unwrap();
    let (a, b) = (px(&plain), px(&hidden));
    assert!(
        a.iter().zip(b).all(|(a, b)| a.abs_diff(b) < 6),
        "{a:?} {b:?}"
    );
}

/// On a 320 pt phone every type shows in the type dialog's one row, none scrolled away.
#[test]
fn the_type_dialog_fits_a_narrow_phone() {
    let mut rt = opened_at((320.0, 700.0));
    enter_mode(&mut rt);
    tap(&mut rt, "mask-new");
    assert_eq!(picker(&rt.state), Some(Picker::Create));
    rt.frame(1.0);
    let keys = (layer_tool_ids(&rt.state).into_iter())
        .chain(AI_LAYER_TYPES.iter().map(|t| t.key.to_string()));
    let cells: Vec<[f32; 4]> = keys
        .map(|k| element_rect(&rt, &format!("mask-type-{k}")))
        .collect();
    assert_eq!(cells.len(), 7);
    for (i, r) in cells.iter().enumerate() {
        assert!(r[0] >= 0.0 && r[0] + r[2] <= 320.0, "{r:?}");
        assert_eq!(r[2], cells[0][2], "every cell alike");
        // Four to a row, AI types among the rest.
        assert_eq!(r[1], cells[i / 4 * 4][1], "{i}");
        assert_eq!(r[0], cells[i % 4][0], "{i}");
    }
    assert!(cells[4][1] > cells[0][1], "a second row");
}

/// The selected mask on the rail toggles the Layers level, from an adjustment's panel too,
/// without flashing the overlay; from a layer's panel it goes back to Layers first, selecting
/// the mask again with its flash, as Back does. It is lit while a panel of the Layers level
/// shows. A long press on it opens the mask's actions and leaves Layers as
/// it was; another mask's thumbnail selects it.
#[test]
fn the_selected_mask_toggles_the_layers_level_without_a_flash() {
    let mut rt = opened_at((390.0, 844.0));
    let first = new_mask(&mut rt);
    let second = new_mask(&mut rt);
    let edits = steps(&rt.state);
    tap(&mut rt, &format!("mask-thumb-{}", first.0));
    settled(&mut rt);
    assert_eq!(rt.state.masks.open_mask(), Some(first));
    rt.frame(FLASH_SECS + 0.5);
    settled(&mut rt);
    let no_flash = |rt: &Rt, what: &str| {
        assert!(view_of(&rt.state).flash == Flash::Off, "{what}");
        assert!(!overlay_on(&rt.state), "{what}");
    };
    // Lit: filled, as a tool cell is while its panel is open.
    let lit = |rt: &Rt| {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(CURRENT) && !e.exiting)
            .is_some_and(|e| e.fill.a > 0.0)
    };
    no_flash(&rt, "the selection's flash is over");
    // Another mask's selection keeps the Layers level it had: the layer's panel, as Layers.
    assert!(layers_open(&rt.state) && lit(&rt));
    tap(&mut rt, CURRENT);
    no_flash(&rt, "closing");
    settled(&mut rt);
    rt.frame(1.0);
    assert!(!layers_open(&rt.state) && !lit(&rt), "open: the tap closes Layers");
    assert!(has(&rt, "tool-builtin.tone"), "the tools are back");
    tap(&mut rt, CURRENT);
    no_flash(&rt, "opening");
    settled(&mut rt);
    rt.frame(1.0);
    assert!(layers_open(&rt.state) && lit(&rt), "closed: the tap opens Layers");

    // A long press opens the actions; Layers stays.
    long_press(&mut rt, CURRENT);
    assert_eq!(view_of(&rt.state).menu, Some(first));
    assert!(layers_open(&rt.state));
    escape(&mut rt);
    rt.frame(1.0);

    // In place of an adjustment's panel; a selected layer's closes with it.
    tap(&mut rt, "tool-builtin.tone");
    settled(&mut rt);
    assert!(matches!(crate::panel_view(&rt.state), PanelView::Tool(_)));
    rt.frame(1.0);
    assert!(!lit(&rt));
    tap(&mut rt, CURRENT);
    assert!(layers_open(&rt.state), "from an adjustment");
    no_flash(&rt, "from an adjustment");
    settled(&mut rt);
    let layer = layer_ids(&rt.state)[0];
    rt.update(|s, _| select_layer(s, layer));
    settled(&mut rt);
    rt.frame(1.0);
    let view = crate::panel_view(&rt.state);
    assert!(!has(&rt, "tool-row"), "a layer's panel covers the tools: {view:?}");
    assert!(lit(&rt), "the mask is lit for a layer's panel: {view:?}");
    tap(&mut rt, CURRENT);
    assert!(layers_open(&rt.state), "from a layer: back to Layers");
    // Back from a layer selects its mask again, as Back does: the mask flashes once.
    assert!(view_of(&rt.state).flash != Flash::Off, "back from a layer flashes, as Back");
    overlay_landed(&mut rt);
    rt.frame(FLASH_SECS + 0.05);
    rt.frame(1.0 / 60.0);
    no_flash(&rt, "the flash from the layer is over");
    tap(&mut rt, CURRENT);
    assert_eq!(crate::panel_view(&rt.state), PanelView::Hidden);
    assert_eq!(rt.state.masks.adjusted(), Some(first));
    assert!(has(&rt, "tool-row"));
    no_flash(&rt, "closing Layers");
    assert_eq!(steps(&rt.state), edits, "no edit");

    tap(&mut rt, &format!("mask-thumb-{}", second.0));
    settled(&mut rt);
    assert_eq!(rt.state.masks.open_mask(), Some(second));
}

/// A selected layer's panel covers the tool row from the rail up (capped like every panel
/// plus the row's room, scrolling beyond); Back returns to the mask's Layers panel, then
/// closes it, bringing the tools back, then leaves.
#[test]
fn a_selected_layers_panel_covers_the_tool_row_and_back_returns_to_its_mask() {
    let mut rt = opened_at((390.0, 844.0));
    add(&mut rt, "builtin.mask.brush");
    settled(&mut rt);
    // Past the panel's height animation.
    rt.frame(1.0);
    assert!(rt.state.masks.layer_selected());
    assert!(!has(&rt, "tool-row") && has(&rt, CURRENT));
    assert_rail_spans_the_window(&rt);
    let id = layer_of(&rt.state);
    let panel = element_rect(&rt, &format!("panel-layer-{}", id.0));
    let shell = element_rect(&rt, "panel-shell");
    let rail = element_rect(&rt, "mask-rail-host");
    assert!(
        shell[3] <= (844.0_f32 / 3.0).floor() + crate::TOOL_ROW_H + 0.5,
        "{shell:?}"
    );
    assert!((shell[1] + shell[3] - rail[1]).abs() < 0.5, "{shell:?} {rail:?}");
    assert!(panel[2] > 0.0);
    let mask = rt.state.masks.open_mask().expect("a mask");

    escape(&mut rt);
    settled(&mut rt);
    rt.frame(1.0);
    assert!(rt.state.masks.open(), "Back stays in Mask mode");
    assert_eq!(rt.state.masks.adjusted(), Some(mask));
    assert!(layers_open(&rt.state), "the Layers panel");
    assert!(!has(&rt, "tool-row"), "Layers covers the tools too");
    escape(&mut rt);
    settled(&mut rt);
    assert!(rt.state.masks.open(), "Back closes the Layers panel");
    assert_eq!(crate::panel_view(&rt.state), PanelView::Hidden);
    assert!(has(&rt, "tool-builtin.tone"), "the tool row is back");
    escape(&mut rt);
    assert!(!rt.state.masks.open(), "then Back leaves Mask mode");
}

/// Back in Mask mode closes what is open, one thing at a time: a dialog or menu, then the
/// layer's or a tool's panel; only with nothing open does it leave the mode.
#[test]
fn back_in_mask_mode_closes_what_is_open_before_leaving() {
    let mut rt = opened_at((390.0, 844.0));
    let mask = new_mask(&mut rt);
    adjust(&mut rt);
    let back = |rt: &mut Rt, what: &str| {
        escape(rt);
        settled(rt);
        assert!(rt.state.masks.open(), "{what}: Back stays in Mask mode");
    };

    // The mask's actions menu, then the Layers panel.
    open_layers(&mut rt);
    rt.update(|s, _| set_menu(s, Some(mask)));
    rt.frame(1.0 / 60.0);
    assert!(has(&rt, "mask-menu"));
    back(&mut rt, "menu");
    assert!(view_of(&rt.state).menu.is_none());
    assert!(layers_open(&rt.state), "the menu only");
    back(&mut rt, "Layers");
    assert_eq!(crate::panel_view(&rt.state), PanelView::Hidden);

    // The type dialog, then nothing else.
    tap(&mut rt, "mask-new");
    settled(&mut rt);
    assert!(view_of(&rt.state).picker.is_some());
    back(&mut rt, "type dialog");
    assert!(view_of(&rt.state).picker.is_none());
    assert_eq!(crate::panel_view(&rt.state), PanelView::Hidden);

    // An adjustment's panel, its tool menu first; the stack; the tools browser.
    tap(&mut rt, "tool-builtin.tone");
    settled(&mut rt);
    rt.update(|s, _| s.instance_menu = true);
    back(&mut rt, "tool menu");
    assert!(!rt.state.instance_menu);
    assert!(matches!(crate::panel_view(&rt.state), PanelView::Tool(_)));
    back(&mut rt, "tool panel");
    assert_eq!(crate::panel_view(&rt.state), PanelView::Hidden);
    for (cell, view) in [("stack", PanelView::Stack), ("tool-all", PanelView::Tools)] {
        tap(&mut rt, cell);
        settled(&mut rt);
        assert_eq!(crate::panel_view(&rt.state), view);
        back(&mut rt, cell);
        assert_eq!(crate::panel_view(&rt.state), PanelView::Hidden, "{cell}");
    }

    // A layer's panel goes back to the Layers panel, which closes next.
    let layer = layer_ids(&rt.state)[0];
    rt.update(|s, _| select_layer(s, layer));
    settled(&mut rt);
    back(&mut rt, "layer");
    assert!(layers_open(&rt.state));
    back(&mut rt, "Layers");

    escape(&mut rt);
    assert!(!rt.state.masks.open(), "nothing open: Back leaves");
}

/// The keys of layer `id`'s sliders: its scalar parameters and Layer strength.
fn layer_sliders(s: &State, id: InstanceId) -> Vec<String> {
    let inst = s.find_instance(id).unwrap();
    let def = s
        .engine
        .as_ref()
        .unwrap()
        .registry()
        .tool(&inst.tool)
        .unwrap();
    def.params
        .iter()
        .filter(|p| matches!(p.kind, ParamKind::Float { .. }))
        .map(|p| crate::param_key(id, &[Seg::Key(p.key.clone())]))
        .chain([crate::param_key(id, &[Seg::Density])])
        .collect()
}

/// A layer's panel is as tall as its rows, up to its cap (a third of the window, as every
/// panel's). On a tall phone Linear's panel shows whole (packing its sliders where needed); what
/// doesn't fit scrolls full-size rows (accepted: a few panels may scroll). Every hit area stays
/// 48.
#[test]
fn layer_panels_size_to_their_rows_and_pack_sliders_to_fit() {
    for size in [(390.0_f32, 844.0_f32), (360.0, 640.0), (320.0, 700.0)] {
        // A layer's panel covers the tool row, so it may take that row's room too.
        let cap = (size.1 / 3.0).floor() + crate::TOOL_ROW_H;
        for tool in [
            "builtin.mask.brush",
            "builtin.mask.radial",
            "builtin.mask.linear",
            "builtin.mask.color",
        ] {
            let mut rt = opened_at(size);
            let id = add(&mut rt, tool);
            rt.frame(1.0);
            let fits = crate::tests::panel_fits(
                &rt,
                &format!("panel-layer-{}", id.0),
                &layer_sliders(&rt.state, id),
                cap,
            );
            // Capped at a third of the window and the tool row's room, Linear's panel shows
            // whole on a tall phone; the others may scroll.
            if size.1 == 844.0 && tool == "builtin.mask.linear" {
                assert!(fits, "{size:?}: {tool}");
            }
        }
    }
}

/// A layer that isn't its mask's first has no hint line, so its rows pack less (or not at all);
/// its panel is sized as modelled.
#[test]
fn later_layer_panels_size_to_their_rows_and_pack_sliders_to_fit() {
    for size in [(390.0_f32, 844.0_f32), (360.0, 640.0)] {
        // A layer's panel covers the tool row, so it may take that row's room too.
        let cap = (size.1 / 3.0).floor() + crate::TOOL_ROW_H;
        let mut rt = opened_at(size);
        add(&mut rt, "builtin.mask.linear");
        for tool in ["builtin.mask.brush", "builtin.mask.radial"] {
            let id = add_layer_of(&mut rt, tool);
            rt.frame(1.0);
            assert_ne!(layer_ids(&rt.state)[0], id, "not the first layer");
            // Sized and packed as modelled, scrolling what doesn't fit.
            crate::tests::panel_fits(
                &rt,
                &format!("panel-layer-{}", id.0),
                &layer_sliders(&rt.state, id),
                cap,
            );
            adjust(&mut rt);
        }
    }
}

/// A packed slider's hit area reaches past its track zone but never takes a touch from the
/// control above it: the centre of the Erase switch and of each combine button, and a point
/// 2 pt above each one's bottom edge, land on that control, in packed panels and full-size ones.
#[test]
fn packed_sliders_leave_the_controls_above_them_their_touches() {
    for size in [(390.0_f32, 844.0_f32), (360.0, 640.0)] {
        let mut rt = opened_at(size);
        let first = add(&mut rt, "builtin.mask.brush");
        rt.frame(1.0);
        let mut layers = vec![(first, true)];
        for tool in ["builtin.mask.brush", "builtin.mask.radial"] {
            adjust(&mut rt);
            layers.push((add_layer_of(&mut rt, tool), false));
        }
        for (id, is_first) in layers {
            rt.update(|s, _| select_layer(s, id));
            settled(&mut rt);
            rt.frame(1.0);
            assert_eq!(rt.state.masks.open_layer(), Some(id));
            let track_h = crate::slider_track_h(&rt.state);
            let mut keys = Vec::new();
            // Brush's Brush | Erase segments.
            for n in 0..2 {
                let mode = format!("{}-{n}", crate::param_key(id, &[Seg::Key("mode".into())]));
                if has(&rt, &mode) {
                    keys.push(mode);
                }
            }
            if !is_first {
                keys.extend(
                    ["Add", "Subtract", "Intersect"].map(|c| format!("combine-{}-{c}", id.0)),
                );
            }
            for key in keys {
                let r = element_rect(&rt, &key);
                let x = r[0] + r[2] * 0.5;
                for y in [r[1] + r[3] * 0.5, r[1] + r[3] - 2.0] {
                    let hit = crate::tests::hit_key(&rt, x, y);
                    eprintln!(
                        "{size:?} layer {} track {track_h}: {key} at {y} -> {hit:?}",
                        id.0
                    );
                    assert_eq!(
                        hit.as_deref(),
                        Some(key.as_str()),
                        "{size:?} track {track_h}"
                    );
                }
            }
        }
    }
}

/// The accessibility label of element `key`.
fn thumb_label(rt: &Rt, key: &str) -> String {
    rt.elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(key) && !e.exiting)
        .and_then(|e| e.label)
        .unwrap_or_else(|| panic!("no label on {key}"))
}

/// The mask rail spans the window's width, and ends at its bottom.
fn assert_rail_spans_the_window(rt: &Rt) {
    let app = element_rect(rt, "app");
    let rail = element_rect(rt, "mask-rail-host");
    assert!(
        (rail[0] - app[0]).abs() < 0.5
            && (app[0] + app[2] - rail[0] - rail[2]).abs() < 0.5
            && (app[1] + app[3] - rail[1] - rail[3]).abs() < 0.5,
        "{rail:?} in {app:?}"
    );
}

/// On a wide window with many masks the rail still spans the window.
#[test]
fn the_rail_spans_a_wide_window_with_many_masks() {
    let mut rt = opened_at((1200.0, 800.0));
    for _ in 0..8 {
        add(&mut rt, "builtin.mask.radial");
    }
    rt.frame(1.0);
    assert_rail_spans_the_window(&rt);
}

/// The rail runs through the bottom safe-area inset, its controls above it; the tool row sits
/// on the rail, and a layer's panel, covering the row, on the rail too.
#[test]
fn the_rail_runs_through_the_bottom_inset_under_the_tool_row() {
    let mut rt = opened_at((390.0, 844.0));
    let inset = 24.0;
    rt.set_safe_area([0.0, 0.0, inset, 0.0]);
    add(&mut rt, "builtin.mask.brush");
    settled(&mut rt);
    rt.frame(1.0);
    assert!(rt.state.masks.layer_selected());
    let host = element_rect(&rt, "mask-rail-host");
    let rail = element_rect(&rt, "mask-rail");
    let shell = element_rect(&rt, "panel-shell");
    assert!((host[1] + host[3] - 844.0).abs() < 0.5, "{host:?}");
    assert!((rail[1] + rail[3] - (844.0 - inset)).abs() < 0.5, "{rail:?}");
    assert!((shell[1] + shell[3] - host[1]).abs() < 0.5, "{shell:?} {host:?}");
    adjust(&mut rt);
    settled(&mut rt);
    rt.frame(1.0);
    let row = element_rect(&rt, "tool-row");
    assert!((row[3] - crate::TOOL_ROW_H).abs() < 0.5, "no inset in the row: {row:?}");
    assert!((row[1] + row[3] - host[1]).abs() < 0.5, "{row:?} {host:?}");
}

/// Each layer row in the Layers panel has its own ×: one step, undone like any other, and
/// with no confirmation.
#[test]
fn a_layer_rows_x_deletes_it_and_undo_brings_it_back() {
    let mut rt = opened();
    let first = add(&mut rt, "builtin.mask.radial");
    let second = add_layer_of(&mut rt, "builtin.mask.linear");
    adjust(&mut rt);
    let before = steps(&rt.state);
    tap(&mut rt, &format!("mask-layer-delete-{}", second.0));
    settled(&mut rt);
    assert_eq!(layer_ids(&rt.state), [first]);
    assert!(rt.state.masks.confirm.is_none() && view_of(&rt.state).menu.is_none());
    assert_eq!(steps(&rt.state), before + 1, "one step");
    tap(&mut rt, "undo");
    settled(&mut rt);
    assert_eq!(layer_ids(&rt.state), [first, second]);
    // A selected layer's own × leaves its mask selected. (Past the row's entrance.)
    rt.frame(1.0);
    tap_off_name(&mut rt, &format!("mask-layer-open-{}", second.0));
    assert_eq!(rt.state.masks.open_layer(), Some(second));
    tap(&mut rt, &format!("mask-layer-delete-{}", second.0));
    settled(&mut rt);
    assert_eq!(layer_ids(&rt.state), [first]);
    assert_eq!(rt.state.masks.open_layer(), None);
}

/// Hide / Show, Invert and the Feather switch head the Layers panel. The switch turns the
/// feather on (adding it, at its default amount, the first time) and off, keeping its amount;
/// the Feather name and amount open the feather's panel, whose back button returns to Layers.
#[test]
fn the_layers_panel_hides_inverts_and_feathers_the_selected_mask() {
    let mut rt = opened();
    add(&mut rt, "builtin.mask.radial");
    let mask = adjust(&mut rt);
    open_layers(&mut rt);
    assert_eq!(crate::panel_view(&rt.state), PanelView::MaskLayers(mask));
    let label = |rt: &Rt, key: &str| {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key) && !e.exiting)
            .and_then(|e| e.label.or(e.text))
            .unwrap_or_default()
    };
    assert_eq!(label(&rt, "mask-hide"), "Hide");
    tap(&mut rt, "mask-hide");
    assert!(!mask_of(&rt.state).enabled);
    assert_eq!(label(&rt, "mask-hide"), "Show");
    tap(&mut rt, "mask-hide");
    assert!(mask_of(&rt.state).enabled);
    tap(&mut rt, "mask-invert");
    assert!(mask_of(&rt.state).mask.invert);
    tap(&mut rt, "mask-invert");
    assert!(!mask_of(&rt.state).mask.invert);

    // Feather is a plain button here: no switch in the Layers panel. It opens the feather's
    // panel, adding the feather (on) as one step when the mask has none.
    assert!(!has(&rt, "mask-feather-switch"), "the switch is the feather panel's");
    let before = steps(&rt.state);
    tap(&mut rt, "mask-feather");
    settled(&mut rt);
    assert_eq!(steps(&rt.state), before + 1);
    assert_eq!(mask_of(&rt.state).mask.modifiers.len(), 1);
    let feather = mask_of(&rt.state).mask.modifiers[0].id;
    assert!(mask_of(&rt.state).mask.modifiers[0].enabled);
    assert_eq!(
        crate::panel_view(&rt.state),
        PanelView::MaskFeather(feather)
    );
    let radius = crate::param_key(feather, &[Seg::Key("radius".into())]);
    element_rect(&rt, &radius);
    rt.update(|s, _| {
        crate::set_param(
            s,
            feather,
            &[Seg::Key("radius".into())],
            0.3,
            Quality::Final,
        )
    });
    settled(&mut rt);
    let amount = |rt: &Rt| {
        let rec = rt.state.rec.as_ref().unwrap();
        let f = &find_stack(&rec.stack, mask).unwrap().mask.modifiers[0];
        (f.enabled, f.params.clone())
    };
    let (on, params) = amount(&rt);
    assert!(on);
    // The feather panel's switch turns it off and on; the amount stays.
    let switch_on = |rt: &Rt| {
        let track = element_rect(rt, "mask-feather-switch-track");
        let knob = element_rect(rt, "mask-feather-switch-knob");
        knob[0] + knob[2] * 0.5 > track[0] + track[2] * 0.5
    };
    rt.frame(1.0);
    assert!(switch_on(&rt));
    tap(&mut rt, "mask-feather-switch");
    rt.frame(1.0);
    assert!(!switch_on(&rt));
    assert_eq!(amount(&rt), (false, params.clone()), "its amount kept");
    tap(&mut rt, "mask-feather-switch");
    assert_eq!(amount(&rt), (true, params.clone()));
    // Back: the Layers panel again, where Feather opens the same feather (no second).
    tap(&mut rt, "mask-feather-back");
    assert_eq!(crate::panel_view(&rt.state), PanelView::MaskLayers(mask));
    assert!(!has(&rt, "mask-feather-switch"));
    tap(&mut rt, "mask-feather");
    assert_eq!(
        crate::panel_view(&rt.state),
        PanelView::MaskFeather(feather)
    );
    assert_eq!(mask_of(&rt.state).mask.modifiers.len(), 1, "no second");
    // The selected mask on the rail, lit for both, goes back to Layers, then closes it.
    assert!(layers_open(&rt.state));
    tap(&mut rt, CURRENT);
    assert_eq!(crate::panel_view(&rt.state), PanelView::MaskLayers(mask));
    tap(&mut rt, CURRENT);
    assert_eq!(crate::panel_view(&rt.state), PanelView::Hidden);
    tap(&mut rt, CURRENT);
    assert_eq!(crate::panel_view(&rt.state), PanelView::MaskLayers(mask));
}

/// Pressing and holding the photo in Mask mode shows it with the selected mask and everything
/// above it turned off, and every edit below kept: not the original photo.
#[test]
fn holding_the_photo_in_mask_mode_turns_the_mask_and_what_is_above_off() {
    let mut rt = opened();
    // An edit below the mask, which the hold keeps, and one above it, which it drops.
    let mut above = None;
    for x in [-1.0, 0.6] {
        rt.update(|s, _| {
            crate::add_tool(s, &ToolId::new("builtin.tone"));
            let id = s.selected.unwrap();
            crate::set_param(s, id, &exposure(), x, Quality::Final);
            above = Some(id);
        });
        settled(&mut rt);
    }
    let above = above.unwrap();
    add(&mut rt, "builtin.mask.radial");
    let mask = adjust(&mut rt);
    // New entries go on top: move the mask below the second Tone.
    rt.update(|s, _| {
        s.edit(Quality::Final, |rec| {
            let m = rec.stack.iter().position(|e| e.id() == mask).unwrap();
            let e = rec.stack.remove(m);
            let t = rec.stack.iter().position(|e| e.id() == above).unwrap();
            rec.stack.insert(t, e);
        });
    });
    settled(&mut rt);
    rt.update(|s, _| {
        crate::add_tool(s, &ToolId::new("builtin.tone"));
        let id = s.selected.unwrap();
        crate::set_param(s, id, &exposure(), 2.0, Quality::Final);
        crate::close_panels(s);
    });
    settled(&mut rt);
    let preview = |rt: &Rt| rt.state.preview.with_rgba(|_, _, b| b.to_vec()).unwrap();
    let edited = preview(&rt);
    let set_above = |rt: &mut Rt, on: bool| {
        rt.update(|s, _| {
            s.edit(Quality::Final, |rec| {
                if let Some(i) = rec.find_mut(above) {
                    i.enabled = on;
                }
            });
        });
        settled(rt);
    };
    tap(&mut rt, "mask-hide");
    settled(&mut rt);
    set_above(&mut rt, false);
    let hidden = preview(&rt);
    set_above(&mut rt, true);
    tap(&mut rt, "mask-hide");
    settled(&mut rt);
    rt.frame(FLASH_SECS + 0.1);
    settled(&mut rt);
    assert_ne!(edited, hidden);
    let rec_before = rt.state.rec.clone();

    let p = on_photo(&rt, [0.1, 0.9]);
    rt.frame(1.0);
    rt.pointer_down(p.0, p.1);
    for _ in 0..25 {
        rt.frame(1.0 / 60.0);
    }
    assert!(rt.state.holding_original, "the hold began");
    settle(&mut rt, "the held image", |s| {
        s.original_fit_fresh() && idle(s)
    });
    rt.frame(1.0 / 60.0);
    let o = rt.state.original_fit.as_ref().unwrap();
    assert_eq!(o.without, Some((mask, rt.state.edit_rev)));
    let held = o.pixels.with_rgba(|_, _, b| b.to_vec()).unwrap();
    assert_eq!(held.len(), hidden.len());
    let worst = held
        .iter()
        .zip(&hidden)
        .map(|(a, b)| a.abs_diff(*b))
        .max()
        .unwrap();
    assert!(
        worst <= 2,
        "the held image is the edit below the mask: {worst}"
    );
    let badge = rt
        .elements()
        .into_iter()
        .filter(|e| e.text.is_some())
        .any(|e| e.text.as_deref() == Some("Mask off"));
    assert!(badge, "the pill says the mask is off");
    assert!(!has(&rt, "mask-overlay"), "no overlay over it");
    rt.pointer_up(p.0, p.1);
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.holding_original);
    assert_eq!(rt.state.rec, rec_before, "the record is untouched");
    assert!(mask_of(&rt.state).enabled);
    assert!(
        rt.state
            .original_fit
            .as_ref()
            .is_none_or(|o| o.without.is_none()),
        "the hold's image serves that hold only"
    );

    // A press that becomes a tap starts no render of it.
    let generation = rt.state.original_gen.load(Ordering::SeqCst);
    rt.frame(1.0);
    tap_at(&mut rt, p);
    rt.frame(crate::DOUBLE_TAP_WINDOW_SECS + 0.1);
    assert_eq!(rt.state.original_gen.load(Ordering::SeqCst), generation);
    assert!(rt.state.original_in_flight.is_none());
    rt.frame(1.0);
    tap_at(&mut rt, p);
    rt.frame(crate::DOUBLE_TAP_WINDOW_SECS + 0.1);
    settled(&mut rt);

    // Leaving Mask mode after a hold leaves the true original to the next hold.
    rt.frame(1.0);
    rt.pointer_down(p.0, p.1);
    for _ in 0..25 {
        rt.frame(1.0 / 60.0);
    }
    settle(&mut rt, "the held image", |s| {
        s.original_fit_fresh() && idle(s)
    });
    rt.update(|s, _| assert!(leave(s)));
    rt.pointer_up(p.0, p.1);
    rt.frame(1.0 / 60.0);
    settled(&mut rt);
    assert!(
        rt.state
            .original_fit
            .as_ref()
            .is_none_or(|o| o.without.is_none()),
        "no mask-off image after leaving"
    );
}

/// The header's overlay toggle has its own icon, rasterized like the other ui icons.
#[test]
fn the_overlay_toggle_has_its_own_icon() {
    let mut rt = opened();
    add(&mut rt, "builtin.mask.radial");
    assert!(rt.state.icons.contains_key("ui:mask-overlay"));
    assert!(rt.state.icons.contains_key("ui:chevron-up"));
    let svg = include_str!("../assets/ui/mask-overlay.svg");
    assert!(svg.contains(r#"stroke-width="2""#) && svg.contains(r#"viewBox="0 0 24 24""#));
    element_rect(&rt, "mask-overlay-toggle");
}

/// The overlay is keyed on what the mask selects, not on every edit: hiding the mask, or an
/// adjustment with the overlay pinned on, reuses the overlay on screen, so hiding flashes it at
/// once. A change to what it selects renders a rough overlay first, so its flash shows soon,
/// then the full one.
#[test]
fn hiding_a_mask_reuses_its_overlay_and_a_changed_one_renders_roughly_first() {
    let mut rt = opened();
    add(&mut rt, "builtin.mask.luminance");
    adjust(&mut rt);
    settled(&mut rt);
    rt.frame(FLASH_SECS + 0.1);
    settled(&mut rt);
    assert_eq!(view_of(&rt.state).flash, Flash::Off);
    let full = rt.state.masks.shown.expect("the selection flash's overlay");
    assert_eq!(full.long_edge, PREVIEW_LONG_EDGE as u32);

    // Hiding the mask leaves what it selects alone: the flash shows in the same frame, from the
    // overlay already rendered.
    tap(&mut rt, "mask-hide");
    assert!(!mask_of(&rt.state).enabled);
    assert!(matches!(view_of(&rt.state).flash, Flash::Until(_)));
    assert!(
        !rt.state.masks.overlay_req.is_pending(),
        "nothing to render"
    );
    assert_eq!(rt.state.masks.shown, wanted_overlay(&rt.state));
    assert!(has(&rt, "mask-overlay"));
    rt.frame(FLASH_SECS + 0.1);
    settled(&mut rt);
    // Undo and redo of the hide reuse it too.
    for key in ["undo", "redo", "undo"] {
        tap(&mut rt, key);
        assert!(matches!(view_of(&rt.state).flash, Flash::Until(_)), "{key}");
        assert!(
            !rt.state.masks.overlay_req.is_pending(),
            "{key}: nothing to render"
        );
        assert!(has(&rt, "mask-overlay"), "{key}");
        settled(&mut rt);
        rt.frame(FLASH_SECS + 0.1);
        settled(&mut rt);
    }
    assert!(mask_of(&rt.state).enabled);

    // Showing or hiding a layer changes the mask: a rough overlay first, then the full one.
    let layer = layer_ids(&rt.state)[0];
    tap(&mut rt, &format!("toggle-{}", layer.0));
    let (asked, _) = rt.state.masks.requested.expect("an overlay render started");
    assert_eq!(asked.long_edge, QUICK_LONG_EDGE as u32);
    // The flash's clock stands still meanwhile, so the full size lands before it ends however
    // slow the render.
    settle_still(&mut rt, "the rough overlay", |s| {
        s.masks
            .shown
            .is_some_and(|k| k.long_edge == QUICK_LONG_EDGE as u32)
    });
    settle_still(&mut rt, "then the full one", |s| {
        s.masks
            .shown
            .is_some_and(|k| k.long_edge == PREVIEW_LONG_EDGE as u32)
    });
    settled(&mut rt);

    // Pinned on, an adjustment of the mask renders no overlay again.
    rt.frame(FLASH_SECS + 0.1);
    tap(&mut rt, "mask-overlay-toggle");
    settled(&mut rt);
    let shown = rt.state.masks.shown;
    rt.update(|s, _| {
        crate::add_tool(s, &ToolId::new("builtin.tone"));
        let id = s.selected.unwrap();
        crate::set_param(s, id, &exposure(), 1.0, Quality::Final);
    });
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.masks.overlay_req.is_pending());
    settled(&mut rt);
    assert_eq!(rt.state.masks.shown, shown);
}

/// A flash of a mask whose selection changed never shows the mask as it was: nothing until the
/// rough image of the new mask lands, then that.
#[test]
fn a_flash_never_shows_the_mask_as_it_was() {
    let mut rt = opened();
    add(&mut rt, "builtin.mask.radial");
    let mask = adjust(&mut rt);
    settled(&mut rt);
    rt.frame(FLASH_SECS + 0.1);
    settled(&mut rt);
    let layer = layer_ids(&rt.state)[0];
    for key in [
        format!("toggle-{}", layer.0),
        format!("toggle-{}", layer.0),
        "mask-invert".to_string(),
        "mask-invert".to_string(),
        "mask-feather".to_string(),
        "mask-feather-switch".to_string(),
        "mask-feather-switch".to_string(),
    ] {
        assert!(
            rt.state.masks.shown.is_some(),
            "{key}: an old image is stored"
        );
        tap(&mut rt, &key);
        assert!(!has(&rt, "mask-overlay"), "{key}: not the old mask");
        settle(&mut rt, "the new mask's overlay", |s| {
            s.masks
                .shown
                .is_some_and(|k| Some(k.content) == content_of(s, mask))
        });
        rt.frame(1.0 / 60.0);
        assert!(has(&rt, "mask-overlay"), "{key}: then the new one");
        settled(&mut rt);
        rt.frame(FLASH_SECS + 0.1);
        settled(&mut rt);
    }
}

/// Undoing the feather's adding closes its panel (back to Layers); one tap on Feather opens it
/// again.
#[test]
fn feather_after_undo_opens_with_one_tap() {
    let mut rt = opened();
    add(&mut rt, "builtin.mask.radial");
    adjust(&mut rt);
    tap(&mut rt, "mask-feather");
    settled(&mut rt);
    assert!(matches!(
        crate::panel_view(&rt.state),
        PanelView::MaskFeather(_)
    ));
    tap(&mut rt, "undo");
    settled(&mut rt);
    assert!(mask_of(&rt.state).mask.modifiers.is_empty());
    assert!(!view_of(&rt.state).feather, "the panel closed with it");
    tap(&mut rt, "redo");
    settled(&mut rt);
    assert!(
        matches!(crate::panel_view(&rt.state), PanelView::MaskLayers(_)),
        "redo opens nothing by itself: the Layers panel it was reached from shows"
    );
    tap(&mut rt, "undo");
    settled(&mut rt);
    tap(&mut rt, "mask-feather");
    settled(&mut rt);
    let feather = mask_of(&rt.state).mask.modifiers[0].id;
    assert_eq!(
        crate::panel_view(&rt.state),
        PanelView::MaskFeather(feather)
    );
}

/// Dragging the feather's radius keeps a pinned overlay up: it edits the mask itself.
#[test]
fn dragging_the_feather_keeps_the_pinned_overlay() {
    let mut rt = opened();
    add(&mut rt, "builtin.mask.radial");
    adjust(&mut rt);
    tap(&mut rt, "mask-overlay-toggle");
    tap(&mut rt, "mask-feather");
    settled(&mut rt);
    let feather = mask_of(&rt.state).mask.modifiers[0].id;
    let k = element_rect(
        &rt,
        &crate::param_key(feather, &[Seg::Key("radius".into())]),
    );
    let y = k[1] + k[3] * 0.5;
    rt.pointer_down(k[0] + k[2] * 0.5, y);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(k[0] + k[2] * 0.8, y);
    rt.frame(1.0 / 60.0);
    rt.frame(1.0 / 60.0);
    assert!(rt.state.history.in_gesture());
    assert!(has(&rt, "mask-overlay"), "up during the drag");
    rt.pointer_up(k[0] + k[2] * 0.8, y);
    rt.frame(1.0 / 60.0);
}

/// A row's × never asks: when a Subtract layer becomes the first, a toast says it now adds.
#[test]
fn a_rows_x_never_asks_and_says_when_a_layer_now_adds() {
    let mut rt = opened();
    let ids = subtracting_second_layer(&mut rt);
    adjust(&mut rt);
    tap(&mut rt, &format!("mask-layer-delete-{}", ids[0].0));
    settled(&mut rt);
    assert!(rt.state.masks.confirm.is_none(), "no warning dialog");
    assert_eq!(layer_ids(&rt.state), [ids[1]]);
    assert_eq!(mask_of(&rt.state).mask.layers[0].combine, Combine::Add);
    assert!(
        toast_text(&rt.state).ends_with(" now acts as Add"),
        "{}",
        toast_text(&rt.state)
    );
}

/// Zoomed in, a hold in Mask mode shows the edit with the selected mask off, tile by tile.
#[test]
fn a_zoomed_hold_in_mask_mode_turns_only_the_selected_mask_off() {
    use crate::tiles::TileNamespace;
    let mut rt = opened();
    add(&mut rt, "builtin.mask.radial");
    adjust(&mut rt);
    rt.update(|s, _| {
        crate::add_tool(s, &ToolId::new("builtin.tone"));
        let id = s.selected.unwrap();
        crate::set_param(s, id, &exposure(), 2.0, Quality::Final);
        crate::close_panels(s);
    });
    settled(&mut rt);
    rt.update(|s, _| {
        let aspect = s.preview_aspect();
        s.zoom.zoom_at(2.0, [195.0, 300.0], aspect, s.frame_px);
        s.schedule_zoom_tiles(Quality::Final);
    });
    let tiles = |rt: &mut Rt, ns: TileNamespace| {
        settle(rt, "tiles", |s| idle(s) && s.visible_tiles_fresh(ns));
        let slots = crate::tests::current_visible_tiles(&rt.state, ns);
        assert!(!slots.is_empty());
        slots
            .iter()
            .map(|slot| {
                let t = rt.state.tile_cache.get(slot).unwrap();
                t.pixels.with_rgba(|_, _, b| b.to_vec()).unwrap()
            })
            .collect::<Vec<_>>()
    };
    let edited = tiles(&mut rt, TileNamespace::Edited);
    tap(&mut rt, "mask-hide");
    settled(&mut rt);
    let hidden = tiles(&mut rt, TileNamespace::Edited);
    assert_ne!(edited, hidden);
    tap(&mut rt, "mask-hide");
    settled(&mut rt);
    rt.frame(FLASH_SECS + 0.1);
    settled(&mut rt);
    tiles(&mut rt, TileNamespace::Edited);

    // Low on the photo, above the stack button in its corner.
    let p = element_rect(&rt, "preview");
    let at = (p[0] + 30.0, p[1] + p[3] - 90.0);
    rt.frame(1.0);
    rt.pointer_down(at.0, at.1);
    for _ in 0..25 {
        rt.frame(1.0 / 60.0);
    }
    assert!(rt.state.holding_original, "the hold began");
    let held = tiles(&mut rt, TileNamespace::Original);
    assert_eq!(held.len(), hidden.len());
    for (h, w) in held.iter().zip(&hidden) {
        let worst = h.iter().zip(w).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
        assert!(
            worst <= 2,
            "a held tile is the edit without the mask: {worst}"
        );
    }
    rt.pointer_up(at.0, at.1);
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.holding_original);
}

/// Layers is no tool-row cell: Stack leads a mask's tool row, as it does the editor's, and
/// Layers is the selected mask on the rail. With no mask there is neither tool row nor
/// selected mask.
#[test]
fn stack_leads_a_masks_tool_row_and_layers_is_the_rails() {
    let mut rt = opened_at((390.0, 844.0));
    rt.set_safe_area([0.0, 0.0, 24.0, 0.0]);
    enter_mode(&mut rt);
    for key in ["tool-layers", CURRENT, "tool-row", "stack"] {
        assert!(!has(&rt, key), "no mask: no {key}");
    }
    add(&mut rt, "builtin.mask.radial");
    adjust(&mut rt);
    rt.frame(1.0);
    assert!(!has(&rt, "tool-layers"));
    let stack = element_rect(&rt, "stack");
    let row = element_rect(&rt, "tool-row");
    assert!(stack[0] - row[0] < 12.0, "{stack:?} leads {row:?}");
    let cells: Vec<(String, [f32; 4])> = rt
        .elements()
        .into_iter()
        .filter(|e| !e.exiting && e.rect[1] >= row[1] - 1.0 && e.rect[1] < row[1] + row[3])
        .filter_map(|e| Some((e.key?, e.rect)))
        .filter(|(k, _)| k.starts_with("tool-") && k != "tool-row")
        .collect();
    assert!(!cells.is_empty());
    for (key, r) in cells {
        assert!(r[0] >= stack[0] + stack[2] - 0.5, "{key} {r:?} before Stack");
    }
    let current = element_rect(&rt, CURRENT);
    assert!(current[1] > row[1] + row[3] - 0.5, "Layers is on the rail");
    assert!(!has(&rt, "mask-layers-button"), "no Layers button");
}

/// Only one panel shows at a time: Layers gives way to any tool, the stack or All tools (their
/// cells back once the selected mask on the rail closes it) and takes their place again from
/// it, which also closes it; the feather's panel goes with it. The rail has nothing to expand,
/// and a tap on the photo hides an open Layers panel with the controls, as it does any panel.
#[test]
fn only_one_panel_shows_at_a_time_and_the_selected_mask_toggles_layers() {
    let mut rt = opened();
    add(&mut rt, "builtin.mask.radial");
    let mask = adjust(&mut rt);
    open_layers(&mut rt);
    assert_eq!(crate::panel_view(&rt.state), PanelView::MaskLayers(mask));
    assert!(layers_open(&rt.state));
    assert!(!has(&rt, "mask-expand"), "no expansion left");

    tap(&mut rt, "tool-builtin.tone");
    settled(&mut rt);
    assert!(matches!(crate::panel_view(&rt.state), PanelView::Tool(_)));
    assert!(!layers_open(&rt.state) && !has(&rt, "mask-layers-header"));
    tap(&mut rt, CURRENT);
    assert_eq!(crate::panel_view(&rt.state), PanelView::MaskLayers(mask));
    assert!(rt.state.pending.is_none() && rt.state.selected.is_none());
    for (cell, view) in [("stack", PanelView::Stack), ("tool-all", PanelView::Tools)] {
        if cell == "stack" {
            toggle_stack(&mut rt);
        } else {
            tap(&mut rt, cell);
        }
        assert_eq!(crate::panel_view(&rt.state), view, "{cell}");
        assert!(!layers_open(&rt.state), "{cell}");
        tap(&mut rt, CURRENT);
        assert_eq!(crate::panel_view(&rt.state), PanelView::MaskLayers(mask));
        assert!(!rt.state.show_stack && !rt.state.tools_open, "{cell}");
    }
    tap(&mut rt, CURRENT);
    assert_eq!(crate::panel_view(&rt.state), PanelView::Hidden);

    // The feather's panel, reached from Layers, gives way to a tool too.
    tap(&mut rt, CURRENT);
    tap(&mut rt, "mask-feather");
    settled(&mut rt);
    assert!(matches!(
        crate::panel_view(&rt.state),
        PanelView::MaskFeather(_)
    ));
    tap(&mut rt, "tool-builtin.tone");
    settled(&mut rt);
    assert!(matches!(crate::panel_view(&rt.state), PanelView::Tool(_)));
    assert!(!layers_open(&rt.state));

    // A tap on the photo, away from the pins, closes the open panel; with none open, the
    // next hides the controls.
    tap(&mut rt, CURRENT);
    settled(&mut rt);
    let p = on_photo(&rt, [0.1, 0.9]);
    tap_at(&mut rt, p);
    rt.frame(crate::DOUBLE_TAP_WINDOW_SECS + 0.05);
    assert_eq!(crate::panel_view(&rt.state), PanelView::Hidden);
    assert!(!rt.state.chrome_hidden);
    settled(&mut rt);
    let p = on_photo(&rt, [0.1, 0.9]);
    tap_at(&mut rt, p);
    rt.frame(crate::DOUBLE_TAP_WINDOW_SECS + 0.05);
    rt.frame(1.0 / 60.0);
    assert!(rt.state.chrome_hidden);
    assert!(!has(&rt, "mask-layers-header") && !has(&rt, "mask-rail"));
}

/// A layer row's edit button opens that layer's panel, over the tool row as Layers was;
/// Android's Back shows the Layers panel it came from. Another mask's thumbnail keeps the
/// Layers panel open, on that mask.
#[test]
fn a_layer_rows_edit_button_opens_its_panel_and_back_returns_to_layers() {
    let mut rt = opened();
    let first = add(&mut rt, "builtin.mask.radial");
    let second = add_layer_of(&mut rt, "builtin.mask.linear");
    let mask = adjust(&mut rt);
    open_layers(&mut rt);
    assert_eq!(crate::panel_view(&rt.state), PanelView::MaskLayers(mask));
    tap(&mut rt, &format!("mask-layer-edit-{}", first.0));
    assert_eq!(crate::panel_view(&rt.state), PanelView::Layer(first));
    assert_eq!(rt.state.masks.open_layer(), Some(first));
    assert!(!has(&rt, "tool-row"), "the layer's panel covers the tool row");
    assert!(has(&rt, "mask-rail"), "over the rail");
    escape(&mut rt);
    assert_eq!(crate::panel_view(&rt.state), PanelView::MaskLayers(mask));
    tap(&mut rt, &format!("mask-layer-edit-{}", second.0));
    assert_eq!(crate::panel_view(&rt.state), PanelView::Layer(second));
    rt.update(|s, _| assert!(back_to_mask(s)));
    assert_eq!(crate::panel_view(&rt.state), PanelView::MaskLayers(mask));

    // Another mask: its layer is selected first; back on the first mask, Layers shows it.
    add(&mut rt, "builtin.mask.brush");
    let other = adjust(&mut rt);
    open_layers(&mut rt);
    assert_eq!(crate::panel_view(&rt.state), PanelView::MaskLayers(other));
    tap(&mut rt, &format!("mask-thumb-{}", mask.0));
    assert_eq!(crate::panel_view(&rt.state), PanelView::MaskLayers(mask));
    tap(&mut rt, &format!("mask-thumb-{}", other.0));
    assert_eq!(crate::panel_view(&rt.state), PanelView::MaskLayers(other));
}

/// "Add layer" stays in view under the Layers panel's list however many layers the mask has:
/// the list scrolls, Add does not.
#[test]
fn add_layer_stays_in_view_under_a_long_layer_list() {
    let mut rt = opened_at((320.0, 700.0));
    add(&mut rt, "builtin.mask.radial");
    for _ in 0..5 {
        add_layer_of(&mut rt, "builtin.mask.linear");
    }
    adjust(&mut rt);
    open_layers(&mut rt);
    rt.frame(1.0);
    let panel = element_rect(&rt, "panel");
    let add_row = element_rect(&rt, "mask-add-layer");
    assert!(
        add_row[1] >= panel[1] - 0.5 && add_row[1] + add_row[3] <= panel[1] + panel[3] + 0.5,
        "{add_row:?} in {panel:?}"
    );
    let list = element_rect(&rt, "mask-layers");
    assert!(
        list[1] + list[3] <= add_row[1] + 0.5,
        "{list:?} above {add_row:?}"
    );
    // The panel is no taller than its content needs, and the list is what scrolls: its last
    // row is reachable, and Add stays where it was.
    let last = *layer_ids(&rt.state).last().unwrap();
    tap(&mut rt, &format!("mask-layer-edit-{}", last.0));
    assert_eq!(crate::panel_view(&rt.state), PanelView::Layer(last));
    escape(&mut rt);
    rt.frame(1.0);
    assert_eq!(element_rect(&rt, "mask-add-layer"), add_row);

    // A short list: the panel fits its content exactly.
    let mut rt = opened_at((390.0, 844.0));
    add(&mut rt, "builtin.mask.radial");
    adjust(&mut rt);
    open_layers(&mut rt);
    rt.frame(1.0);
    let shell = element_rect(&rt, "panel-shell");
    let add_row = element_rect(&rt, "mask-add-layer");
    assert!(
        (shell[1] + shell[3] - crate::PANEL_PAD_B - (add_row[1] + add_row[3])).abs() < 0.5,
        "{add_row:?} ends the {shell:?}"
    );
}

/// Android's Back: from a selected layer or the feather's panel to the Layers panel, which it
/// closes next; with nothing open, out of Mask mode.
#[test]
fn back_returns_to_layers_closes_them_then_leaves_the_mode() {
    let mut rt = opened();
    add(&mut rt, "builtin.mask.radial");
    let mask = rt.state.masks.open_mask().unwrap();
    escape(&mut rt);
    assert_eq!(crate::panel_view(&rt.state), PanelView::MaskLayers(mask));
    tap(&mut rt, "mask-feather");
    settled(&mut rt);
    assert!(matches!(
        crate::panel_view(&rt.state),
        PanelView::MaskFeather(_)
    ));
    escape(&mut rt);
    assert_eq!(crate::panel_view(&rt.state), PanelView::MaskLayers(mask));
    assert!(rt.state.masks.open());
    escape(&mut rt);
    assert_eq!(crate::panel_view(&rt.state), PanelView::Hidden, "Back closes Layers");
    assert!(rt.state.masks.open());
    escape(&mut rt);
    assert!(!rt.state.masks.open(), "with nothing open Back leaves the mode");
}

/// The row's Masks cell carries the in-use dot while the photo holds a mask.
#[test]
fn the_masks_cell_has_a_dot_while_a_mask_exists() {
    let mut rt = opened();
    rt.frame(1.0 / 60.0);
    assert!(has(&rt, "tool-masks") && !has(&rt, "in-stack-masks"));
    new_mask(&mut rt);
    leave(&mut rt.state);
    settled(&mut rt);
    rt.frame(1.0 / 60.0);
    assert!(has(&rt, "in-stack-masks"));
}

/// The selected mask on the rail is its icon and name, with no layers glyph or menu button
/// beside them: a tap still toggles Layers, and a long press opens its actions.
#[test]
fn the_selected_mask_has_no_glyph_or_menu_button_and_a_long_press_opens_its_actions() {
    let mut rt = opened();
    add(&mut rt, "builtin.mask.radial");
    let mask = rt.state.masks.open_mask().unwrap();
    let elements = rt.elements();
    let path_of = |key: &str| {
        let e = elements.iter().find(|e| e.key.as_deref() == Some(key) && !e.exiting);
        e.unwrap_or_else(|| panic!("no `{key}`")).path.clone()
    };
    let chip = path_of(&format!("mask-thumb-{}", mask.0));
    let body = path_of(CURRENT);
    let looks = [
        path_of(&format!("mask-thumb-icon-{}", mask.0)),
        path_of(&format!("mask-current-name-{}", mask.0)),
    ];
    let within = |p: &str, of: &str| p == of || p.starts_with(&format!("{of}/"));
    let extra: Vec<&str> = elements
        .iter()
        .filter(|e| !e.exiting && within(&e.path, &chip) && e.path != chip && e.path != body)
        .map(|e| e.path.as_str())
        .filter(|p| !looks.iter().any(|l| within(p, l)))
        .collect();
    assert!(extra.is_empty(), "only the icon and the name: {extra:?}");
    assert!(!has(&rt, "mask-current-menu"));

    long_press(&mut rt, CURRENT);
    assert_eq!(view_of(&rt.state).menu, Some(mask));
    escape(&mut rt);
    assert_eq!(view_of(&rt.state).menu, None);
    // From the selected layer: back to Layers, then closed.
    tap(&mut rt, CURRENT);
    assert!(layers_open(&rt.state));
    tap(&mut rt, CURRENT);
    assert_eq!(crate::panel_view(&rt.state), PanelView::Hidden);
}

/// With Layers closed and no adjustment open, a pull up on the mask's tool row opens Layers,
/// the row holding under the finger until it lets go; short of halfway it drops back.
#[test]
fn a_pull_up_on_a_masks_tool_row_opens_layers() {
    let mut rt = opened();
    add(&mut rt, "builtin.mask.radial");
    adjust(&mut rt);
    assert_eq!(crate::panel_view(&rt.state), PanelView::Hidden);
    let short: Vec<f32> = (1..=10).map(|i| 3.0 * i as f32).collect();
    pull_up(&mut rt, "stack", &short, 0.3);
    assert_eq!(crate::panel_view(&rt.state), PanelView::Hidden, "drops back");
    settled(&mut rt);
    assert!(has(&rt, "tool-row"));

    let (x, y) = rt.find("stack").unwrap();
    rt.frame(1.0);
    rt.pointer_down(x, y);
    rt.frame(1.0 / 60.0);
    for i in 1..=40 {
        rt.pointer_move(x, y - 8.0 * i as f32);
        rt.frame(1.0 / 60.0);
    }
    assert!(layers_open(&rt.state), "Layers opens under the finger");
    assert!(has(&rt, "tool-row"), "the row holds while the finger does");
    rt.frame(0.3);
    rt.pointer_up(x, y - 320.0);
    rt.frame(1.0 / 60.0);
    assert!(layers_open(&rt.state));
    settled(&mut rt);
    assert!(!has(&rt, "tool-row"), "Layers covers the row");
}

/// A layer whose tool is missing is named so in the Layers panel, as a stack row is; the mask
/// renders without it, and opening it explains instead of opening its panel.
#[test]
fn a_layer_of_a_missing_tool_is_named_and_explains() {
    let mut rt = opened();
    add(&mut rt, "builtin.mask.radial");
    let gone = add_layer_of(&mut rt, "builtin.mask.linear");
    adjust(&mut rt);
    rt.update(move |s, _| {
        s.edit(Quality::Final, |rec| {
            rec.find_mut(gone).unwrap().tool = prism_core::tool::ToolId::new("acme.gone");
        });
    });
    settled(&mut rt);
    let s = &rt.state;
    assert_eq!(s.engine.as_ref().unwrap().skipped(s.rec.as_ref().unwrap()).len(), 1);
    open_layers(&mut rt);
    let texts = crate::tests::texts(&rt);
    assert!(texts.iter().any(|t| t == "acme.gone (missing)"), "{texts:?}");
    tap(&mut rt, &format!("mask-layer-edit-{}", gone.0));
    assert!(has(&rt, "missing-dialog"));
    assert_ne!(rt.state.masks.open_layer(), Some(gone));
}
