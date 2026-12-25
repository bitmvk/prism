use super::*;
use crate::app_tests::{
    element_rect, idle, open_via, opened, opened_at, photo_png2, pull_up, reveal_in_layers, settle,
    settle_still, tap, toast_text, toggle_stack,
};
use crate::geometry::StagePt;
use crate::geometry::StageRect;
use crate::history::Dir;
use crate::render::PREVIEW_LONG_EDGE;
use crate::{Change, Progress};
use prism_core::RenderScale;
use prism_core::render::{Coverage, Render};
use prism_core::tool::Caller;
use rune::{Key, KeyEvent, Runtime, TouchPhase};

pub(crate) type Rt = Runtime<State>;

fn view_of(s: &State) -> &View {
    s.masks.view.as_ref().expect("Mask mode is open")
}

fn mask_of(s: &State) -> &MaskStack {
    current(s).expect("a mask is selected")
}

fn layer_of(s: &State) -> InstanceId {
    s.masks.open_layer().expect("a layer is selected")
}

fn layer_tool_ids(s: &State) -> Vec<String> {
    layer_tools(s.engine.get().unwrap())
        .into_iter()
        .map(|d| d.id.0.clone())
        .collect()
}

pub(crate) fn layer_ids(s: &State) -> Vec<InstanceId> {
    mask_of(s)
        .mask
        .layers
        .iter()
        .map(|l| l.source.id())
        .collect()
}

pub(crate) fn settled(rt: &mut Rt) {
    let quiet = |s: &State| idle(s) && (s.masks.shown == wanted_overlay(s) || !overlay_on(s));
    for i in 0..12 {
        settle(rt, "masks idle", quiet);
        rt.frame(1.0 / 60.0);
        if i > 0 && quiet(&rt.state) {
            break;
        }
    }
}

pub(crate) fn tap_off_name(rt: &mut Rt, key: &str) {
    rt.frame(0.0);
    crate::app_tests::past_stage_motion(rt);
    reveal_in_layers(rt, key);
    let row = element_rect(rt, key);
    let (x, y) = (row[0] + row[2] - 8.0, row[1] + row[3] - 6.0);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.rename.is_open(), "{key}: the tap missed the name");
    crate::app_tests::past_stage_motion(rt);
}

pub(crate) fn enter_mode(rt: &mut Rt) {
    if !rt.state.masks.open() {
        tap(rt, crate::tool_row::keys::MASKS_TOOL);
    }
    settled(rt);
}

pub(crate) fn done(rt: &mut Rt) {
    tap(rt, "mask-done");
    settled(rt);
}

fn confirm_of(s: &State) -> Option<&Confirm> {
    s.masks.view.as_ref()?.first_layer_confirm()
}

fn picker(s: &State) -> Option<Picker> {
    s.masks.view.as_ref()?.picker()
}

pub(crate) fn add(rt: &mut Rt, tool: &str) -> InstanceId {
    enter_mode(rt);
    if picker(&rt.state) != Some(Picker::Create) {
        tap(rt, crate::masks::keys::MASK_NEW);
        settled(rt);
    }
    tap(rt, &crate::masks::keys::mask_type(&tool));
    settled(rt);
    layer_of(&rt.state)
}

pub(crate) fn add_picking(rt: &mut Rt, tool: &str) -> InstanceId {
    let id = add(rt, tool);
    let key = if tool.ends_with("color") {
        "color"
    } else {
        "range"
    };
    tap(rt, &crate::eyedropper::keys::button(id, key));
    assert!(
        eyedropper::any_armed(&rt.state),
        "{tool}: its button arms the eyedropper"
    );
    id
}

pub(crate) fn new_mask(rt: &mut Rt) -> InstanceId {
    add(rt, "bitmvk.mask.radial");
    rt.state.masks.open_mask().unwrap()
}

pub(crate) fn add_layer_of(rt: &mut Rt, tool: &str) -> InstanceId {
    settled(rt);
    tap(rt, crate::masks::keys::MASK_ADD_LAYER);
    settled(rt);
    tap(rt, &crate::masks::keys::mask_type(&tool));
    settled(rt);
    layer_of(&rt.state)
}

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
    s.session.doc.history().len(Dir::Undo)
}

fn mapping_of(s: &State) -> Mapping {
    layer_mapping(s).expect("a layer is selected")
}

pub(crate) fn photo_rect(rt: &Rt) -> [f32; 4] {
    let [x, y, w, h] = element_rect(rt, crate::stage::keys::PREVIEW);
    let img = rt.state.zoom().image_rect(
        crate::geometry::StageSize::new(w, h),
        rt.state.preview_aspect(),
    );
    [
        x + img.origin.x,
        y + img.origin.y,
        img.size.width,
        img.size.height,
    ]
}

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

fn strokes(s: &State) -> Vec<prism_core::shared::Shared<Stroke>> {
    let id = layer_of(s);
    s.find_instance(id)
        .unwrap()
        .params()
        .at_as(param_path!("strokes"))
        .unwrap()
}

pub(crate) fn handle_at(rt: &Rt, id: &str) -> (f32, f32) {
    let s = &rt.state;
    let handles = mapping_of(s).handles(
        s,
        s.engine.get().unwrap(),
        StageRect::of_xywh(photo_rect(rt)),
    );
    let p = handles
        .into_iter()
        .find(|(h, _)| h == id)
        .expect("handle")
        .1;
    (p.x, p.y)
}

fn centre_handle(rt: &Rt, id: InstanceId) -> (f32, f32) {
    let s = &rt.state;
    let eng = s.engine.get().unwrap();
    let map = Mapping::new(eng, s.session.doc.snapshot().unwrap(), id).unwrap();
    let p = map
        .handles(s, eng, StageRect::of_xywh(photo_rect(rt)))
        .into_iter()
        .find(|(h, _)| h == "center")
        .expect("handle")
        .1;
    (p.x, p.y)
}

fn centre_of(rt: &Rt, key: &str) -> (f32, f32) {
    let r = element_rect(rt, key);
    (r[0] + r[2] * 0.5, r[1] + r[3] * 0.5)
}

pub(crate) fn rotate_photo(rt: &mut Rt) {
    rt.update(|s, _| {
        let eng = s.engine.cloned().unwrap();
        crate::add_tool(s, &ToolId::new("bitmvk.geometry"));
        let id = s.open_committed_tool().unwrap();
        s.apply(Change::COMPLETED, |rec| {
            crate::choose_in_record(
                &eng,
                rec,
                id,
                param_path!("crop.straighten"),
                ParamValue::Float(12.0),
            )
            .unwrap();
        });
        s.close_the_tool();
    });
    settled(rt);
}

pub(crate) fn raise_geometry(rt: &mut Rt) {
    rt.update(|s, _| {
        s.apply(Change::COMPLETED, |rec| {
            let at = rec
                .stack()
                .iter()
                .position(|e| matches!(e, StackEntry::Tool(i) if i.tool().0 == "bitmvk.geometry"));
            if let Some(at) = at {
                let e = rec.remove(Place::Stack, at).unwrap();
                rec.push(Place::Stack, e);
            }
        });
    });
    settled(rt);
}

fn exposure() -> ParamPath {
    param_path!("tone.exposure").clone()
}

#[test]
fn entering_without_masks_shows_only_the_rail_and_its_new_mask_makes_a_mask_from_the_sheet() {
    let mut rt = opened();
    tap(&mut rt, "tool-bitmvk.tone");
    tap(&mut rt, crate::tool_row::keys::MASKS_TOOL);
    settled(&mut rt);
    assert!(rt.state.masks.open());
    assert!(
        rt.state.session.doc.pending().is_none(),
        "the editor's panel closed"
    );
    assert_eq!(
        picker(&rt.state),
        None,
        "no mask: the rail with its \"New mask\" and nothing else. No tool row, selected mask, hint, panel or dialog"
    );
    assert_eq!(crate::panel_view(&rt.state), PanelView::Hidden);
    assert!(!crate::tool_row_shown(&rt.state));
    for key in [
        "tool-bitmvk.tone",
        crate::tool_row::keys::TOOL_ROW,
        CURRENT,
        "mask-thumbs",
        "mask-row",
        "mask-row-hint",
        "mask-expand",
        "mask-card",
        crate::masks::keys::MASK_PICKER,
        "panel-inset",
    ] {
        assert!(!has(&rt, key), "{key}");
    }
    element_rect(&rt, crate::masks::keys::MASK_NEW);
    assert_eq!(steps(&rt.state), 0);
    assert!(rt.state.session.doc.rec().unwrap().stack().is_empty());

    tap(&mut rt, crate::masks::keys::MASK_NEW);
    assert_eq!(picker(&rt.state), Some(Picker::Create));
    element_rect(&rt, crate::masks::keys::MASK_PICKER);
    for tool in layer_tool_ids(&rt.state) {
        element_rect(&rt, &crate::masks::keys::mask_type(&tool));
    }
    escape(&mut rt);
    assert_eq!(picker(&rt.state), None);
    assert!(rt.state.masks.open(), "Back closed only the dialog");
    assert_eq!(steps(&rt.state), 0);

    tap(&mut rt, crate::masks::keys::MASK_NEW);
    tap(&mut rt, "mask-type-bitmvk.mask.brush");
    settled(&mut rt);
    assert!(!has(&rt, crate::masks::keys::MASK_PICKER));
    let rec = rt.state.session.doc.rec().unwrap();
    let m = top_masks(rec).last().expect("a mask");
    assert_eq!(m.mask.layers.len(), 1, "made with its first layer");
    assert_eq!(m.mask.layers[0].source.tool().0, "bitmvk.mask.brush");
    assert_eq!(steps(&rt.state), 1, "as one step");
    assert_eq!(
        rt.state.masks.open_mask(),
        Some(m.id()),
        "the new mask is selected"
    );
    assert_eq!(
        rt.state.masks.open_layer(),
        Some(m.mask.layers[0].source.id()),
        "with its layer selected, to draw at once"
    );
    assert_eq!(picker(&rt.state), None);
    assert_eq!(
        crate::panel_view(&rt.state),
        PanelView::Layer(m.mask.layers[0].source.id())
    );
    element_rect(&rt, CURRENT);
    element_rect(&rt, &crate::masks::keys::mask_thumb(m.id()));
    assert!(!has(&rt, crate::tool_row::keys::TOOL_ROW));
    adjust(&mut rt);
    assert!(crate::tool_row_shown(&rt.state));
    element_rect(&rt, "tool-bitmvk.tone");

    done(&mut rt);
    let id = new_mask(&mut rt);
    done(&mut rt);
    tap(&mut rt, crate::tool_row::keys::MASKS_TOOL);
    settled(&mut rt);
    assert_eq!(rt.state.masks.open_mask(), Some(id));
    assert_eq!(rt.state.masks.adjusted(), Some(id));
    assert_eq!(picker(&rt.state), None);
}

#[test]
fn the_layer_types_come_from_the_manifests() {
    let luma = prism_tools::builtin("bitmvk.mask.luminance").def();
    let copy = |id: &str, name: &str| {
        let mut d = (**luma).clone();
        d.id = ToolId::new(id);
        d.name = name.into();
        d
    };
    let mut hidden = copy("test.hidden", "Hidden");
    hidden.category = None;
    let extra = vec![
        copy("test.spot", "Spot"),
        copy("test.aardvark", "Aardvark"),
        hidden,
    ];
    let mut rt = crate::app_tests::opened_with((390.0, 844.0), extra);
    assert_eq!(
        layer_tool_ids(&rt.state),
        [
            "bitmvk.mask.brush",
            "bitmvk.mask.linear",
            "bitmvk.mask.radial",
            "bitmvk.mask.color",
            "bitmvk.mask.luminance",
            "test.aardvark",
            "test.spot",
        ]
    );
    let eng = rt.state.engine.cloned().unwrap();
    assert!(
        eng.registry()
            .tool(&ToolId::new(prism_core::registry::BITMAP_MASK))
            .is_some()
    );
    enter_mode(&mut rt);
    tap(&mut rt, crate::masks::keys::MASK_NEW);
    element_rect(&rt, "mask-type-test.aardvark");
    assert!(!has(&rt, "mask-type-test.hidden"));
    assert_eq!(
        crate::tool_label(eng.registry().tool(&ToolId::new("test.spot")).unwrap()),
        "Spot"
    );
    tap(&mut rt, "mask-type-test.spot");
    settled(&mut rt);
    assert_eq!(
        mask_of(&rt.state).mask.layers[0].source.tool().0,
        "test.spot"
    );
}

#[test]
fn every_type_creates_an_add_mask_on_top_with_an_overlay() {
    let mut rt = opened();
    rotate_photo(&mut rt);
    for (i, tool) in layer_tool_ids(&rt.state).iter().enumerate() {
        add(&mut rt, tool);
        assert!(
            !eyedropper::any_armed(&rt.state),
            "{tool}: the eyedropper starts off"
        );
        let s = &rt.state;
        let m = mask_of(s);
        assert_eq!(m.name, None, "a new mask is unnamed");
        assert_eq!(
            s.mask_names().title(m.id()).to_string(),
            format!("Mask {}", i + 1)
        );
        assert_eq!(m.mask.layers.len(), 1);
        assert_eq!(m.mask.layers[0].source.tool().0, *tool);
        assert_eq!(m.mask.layers[0].combine, Combine::Add);
        assert_eq!(layer_of(s), m.mask.layers[0].source.id());
        assert_eq!(
            crate::panel_view(s),
            PanelView::Layer(m.mask.layers[0].source.id())
        );
        rt.frame(1.0 / 60.0);
        settled(&mut rt);
        element_rect(&rt, crate::masks::keys::MASK_OVERLAY);
    }
    let rec = rt.state.session.doc.rec().unwrap();
    let first = rec.stack().first().unwrap();
    assert!(
        matches!(first, StackEntry::Tool(i) if i.tool().0 == "bitmvk.geometry"),
        "each mask went on top of the geometry"
    );
    assert_eq!(top_masks(rec).rev().count(), 5);
    let eng = rt.state.engine.cloned().unwrap();
    assert!(
        eng.validate(rec)
            .iter()
            .all(|i| !matches!(i, prism_core::Issue::Error { .. }))
    );
}

#[test]
fn plus_adds_a_layer_from_the_dialog_and_the_layer_panel_changes_its_combine() {
    let mut rt = opened();
    let first = add(&mut rt, "bitmvk.mask.radial");
    let before = steps(&rt.state);
    reveal_in_layers(&mut rt, crate::masks::keys::MASK_ADD_LAYER);
    assert!(!has(&rt, "mask-join-add") && !has(&rt, "mask-join-subtract"));
    tap(&mut rt, crate::masks::keys::MASK_ADD_LAYER);
    let title = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(crate::masks::keys::MASK_PICKER_TITLE))
        .and_then(|e| e.text);
    assert_eq!(title.as_deref(), Some("Add to Mask 1"));
    assert_eq!(picker(&rt.state), Some(Picker::Join));
    tap(&mut rt, "mask-type-bitmvk.mask.linear");
    settled(&mut rt);
    let second = layer_of(&rt.state);
    assert_eq!(steps(&rt.state), before + 1, "one step");
    let added = add_layer_of(&mut rt, "bitmvk.mask.brush");
    let combines = |rt: &Rt| -> Vec<_> {
        mask_of(&rt.state)
            .mask
            .layers
            .iter()
            .map(|l| (l.source.id(), l.combine))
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
    tap(
        &mut rt,
        &crate::masks::keys::combine(added, Combine::Subtract),
    );
    tap(
        &mut rt,
        &crate::masks::keys::combine(added, Combine::Intersect),
    );
    assert_eq!(combines(&rt)[2], (added, Combine::Intersect));
}

#[test]
fn layers_reorder_combine_and_keep_the_first_adding() {
    let mut rt = opened();
    add(&mut rt, "bitmvk.mask.radial");
    add_layer_of(&mut rt, "bitmvk.mask.linear");
    let ids = layer_ids(&rt.state);
    assert_eq!(mask_of(&rt.state).mask.layers[1].combine, Combine::Add);
    assert_eq!(layer_of(&rt.state), ids[1], "the new layer is selected");
    rt.update(|s, _| {
        edit_layer(s, ids[1], Progress::Completed, |l| {
            l.combine = Combine::Subtract
        })
    });

    reveal_in_layers(&mut rt, &crate::stack_panel::keys::drag(ids[1]));
    let h = element_rect(&rt, &crate::stack_panel::keys::drag(ids[1]));
    let c = (h[0] + h[2] * 0.5, h[1] + h[3] * 0.5);
    drag(&mut rt, c, (c.0, c.1 - crate::STACK_ROW_PITCH));
    assert_eq!(layer_ids(&rt.state), ids, "not before the answer");
    tap(&mut rt, "first-layer-ok");
    settled(&mut rt);
    assert_eq!(layer_ids(&rt.state), [ids[1], ids[0]]);
    assert_eq!(mask_of(&rt.state).mask.layers[0].combine, Combine::Add);

    rt.update(|s, _| {
        edit_layer(s, ids[1], Progress::Completed, |l| {
            l.combine = Combine::Intersect
        })
    });
    assert_eq!(mask_of(&rt.state).mask.layers[0].combine, Combine::Add);
    rt.update(|s, _| {
        edit_layer(s, ids[0], Progress::Completed, |l| {
            l.combine = Combine::Intersect
        })
    });
    assert_eq!(
        mask_of(&rt.state).mask.layers[1].combine,
        Combine::Intersect
    );

    rt.update(|s, _| crate::set_param(s, ids[0], &Field::Density, 0.4, Progress::Completed));
    assert_eq!(
        crate::current_scalar(&rt.state, ids[0], &Field::Density),
        Some(0.4)
    );
    tap_off_name(&mut rt, &crate::masks::keys::mask_layer_open(ids[0]));
    assert_eq!(layer_of(&rt.state), ids[0]);
    tap(&mut rt, &crate::masks::keys::layer_invert(ids[0]));
    assert!(mask_of(&rt.state).mask.layers[1].invert);
    tap(&mut rt, &crate::stack_panel::keys::toggle(ids[0]));
    assert!(!mask_of(&rt.state).mask.layers[1].source.enabled());
    tap(&mut rt, &crate::stack_panel::keys::toggle(ids[0]));
    tap(&mut rt, &crate::stack_panel::keys::toggle(ids[1]));
    tap(&mut rt, "first-layer-ok");
    assert_eq!(mask_of(&rt.state).mask.layers[1].combine, Combine::Add);
    tap(&mut rt, &crate::stack_panel::keys::toggle(ids[1]));
    tap(&mut rt, &crate::stack_panel::keys::toggle(ids[0]));

    tap(&mut rt, &crate::masks::keys::mask_layer_edit(ids[0]));
    settled(&mut rt);
    tap(&mut rt, "instance-dropdown-bitmvk.mask.radial");
    settled(&mut rt);
    tap(&mut rt, &crate::tool_panel::keys::instance_delete(ids[0]));
    settled(&mut rt);
    assert_eq!(layer_ids(&rt.state), [ids[1]]);
    assert_eq!(mask_of(&rt.state).mask.layers[0].combine, Combine::Add);
    assert_eq!(rt.state.masks.open_layer(), None, "its mask is selected");
    assert!(!rt.state.instance_menu);

    let mask = mask_of(&rt.state).id();
    rt.update(|s, _| delete_layer(s, ids[1]));
    settled(&mut rt);
    assert!(
        rt.state
            .session
            .doc
            .rec()
            .unwrap()
            .find_mask_stack(mask)
            .is_none()
    );
    assert_eq!(rt.state.masks.open_mask(), None);
    assert_eq!(picker(&rt.state), None);
    assert_eq!(
        toast_text(&rt.state),
        "Last layer deleted \u{2014} mask removed"
    );
    tap(&mut rt, "undo");
    settled(&mut rt);
    assert!(
        rt.state
            .session
            .doc
            .rec()
            .unwrap()
            .find_mask_stack(mask)
            .is_some()
    );
}

#[test]
fn a_long_press_or_the_layers_panel_opens_the_actions_rename_duplicate_delete() {
    let mut rt = opened();
    add(&mut rt, "bitmvk.mask.radial");
    let original = rt.state.masks.open_mask().unwrap();
    long_press(&mut rt, CURRENT);
    assert_eq!(view_of(&rt.state).menu(), Some(original));
    settled(&mut rt);
    let card = element_rect(&rt, crate::masks::keys::MASK_MENU);
    let rail = element_rect(&rt, crate::masks::keys::MASK_RAIL);
    let gap = rail[1] - (card[1] + card[3]);
    assert!(
        (0.0..=16.0).contains(&gap),
        "the card sits on the rail: {card:?} {rail:?}"
    );
    assert!(
        rt.state.masks.layer_selected(),
        "the long press didn't toggle Layers"
    );
    tap(&mut rt, "mask-rename");
    assert_eq!(view_of(&rt.state).menu(), None);
    assert_eq!(rt.state.rename.of(), Some(original));
    rt.update(|s, _| s.rename.type_name("Face"));
    tap(&mut rt, "rename-ok");
    assert_eq!(mask_of(&rt.state).name.as_deref(), Some("Face"));
    assert_eq!(
        thumb_label(&rt, CURRENT),
        "Face, layers",
        "the selected mask shows the name, and says what it opens"
    );
    long_press(&mut rt, CURRENT);
    assert_eq!(view_of(&rt.state).menu(), Some(original));
    escape(&mut rt);
    assert_eq!(view_of(&rt.state).menu(), None);

    adjust(&mut rt);
    rt.update(|s, _| crate::add_tool(s, &ToolId::new("bitmvk.tone")));
    tap(&mut rt, "mask-actions");
    assert_eq!(view_of(&rt.state).menu(), Some(original));
    let menu = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(crate::masks::keys::MASK_MENU) && !e.exiting)
        .expect("the menu");
    let items: Vec<String> = rt
        .elements()
        .into_iter()
        .filter(|e| !e.exiting && e.path.starts_with(&format!("{}/", menu.path)))
        .filter_map(|e| e.key)
        .filter(|k| k.starts_with("mask-") && !k.starts_with(crate::masks::keys::MASK_MENU))
        .collect();
    assert_eq!(
        items,
        ["mask-rename", "mask-duplicate", "mask-delete"],
        "{items:?}"
    );

    tap(&mut rt, "mask-duplicate");
    settled(&mut rt);
    assert_eq!(view_of(&rt.state).menu(), None);
    let rec = rt.state.session.doc.rec().unwrap();
    assert_ne!(mask_of(&rt.state).id(), original);
    assert_eq!(mask_of(&rt.state).name.as_deref(), Some("Face copy 1"));
    let mut ids: Vec<u64> = rec.instances().iter().map(|i| i.id().number()).collect();
    ids.extend(top_masks(rec).rev().map(|m| m.id().number()));
    let n = ids.len();
    assert_eq!(rec.check_ids(), Ok(()));
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), n, "every id is unique");
    assert_eq!(n, 6);

    long_press(&mut rt, &crate::masks::keys::mask_thumb(original));
    assert_eq!(view_of(&rt.state).menu(), Some(original));
    escape(&mut rt);
    assert_eq!(view_of(&rt.state).menu(), None);

    long_press(&mut rt, CURRENT);
    tap(&mut rt, "mask-delete");
    settled(&mut rt);
    let rec = rt.state.session.doc.rec().unwrap();
    assert_eq!(
        top_masks(rec).rev().map(|m| m.id()).collect::<Vec<_>>(),
        [original]
    );
    assert_eq!(rt.state.masks.open_mask(), Some(original));
    assert_eq!(
        steps(&rt.state),
        5,
        "delete, duplicate, add tool, rename, create"
    );
    long_press(&mut rt, CURRENT);
    tap(&mut rt, "mask-delete");
    settled(&mut rt);
    assert_eq!(rt.state.masks.open_mask(), None);
    assert_eq!(picker(&rt.state), None, "no dialog opens by itself");
    assert!(rt.state.masks.open(), "still in the mode");
    assert!(has(&rt, crate::masks::keys::MASK_NEW));
}

#[test]
fn the_brush_paints_erases_and_two_fingers_cancel_it() {
    let mut rt = opened();
    add(&mut rt, "bitmvk.mask.brush");
    let before_steps = steps(&rt.state);
    let (a, b) = (on_photo(&rt, [0.3, 0.5]), on_photo(&rt, [0.7, 0.5]));
    rt.pointer_down(a.0, a.1);
    rt.frame(1.0 / 60.0);
    for i in 1..=20 {
        rt.pointer_move(a.0 + (b.0 - a.0) * i as f32 / 20.0, a.1);
        crate::app_tests::frame_and_let_jobs_land(&mut rt, 1.0 / 60.0);
    }
    element_rect(&rt, crate::masks::keys::BRUSH_CIRCLE);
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
    let (first, last) = (st[0].points[0].at, st[0].points.last().unwrap().at);
    assert!(first.dist(Pt::new(0.3, 0.3125)) < 0.01, "{first:?}");
    assert!(last.dist(Pt::new(0.7, 0.3125)) < 0.01, "{last:?}");
    assert!(
        (st[0].radius - 0.03).abs() < 1e-3,
        "at fit the size is the parameter's"
    );

    let id = layer_of(&rt.state);
    rt.update(|s, _| {
        crate::set_param_value(
            s,
            id,
            param_path!("mode"),
            prism_core::ParamValue::Enum("erase".into()),
            Progress::Completed,
        )
    });
    let p = on_photo(&rt, [0.5, 0.5]);
    tap_at(&mut rt, p);
    settled(&mut rt);
    let st = strokes(&rt.state);
    assert!(st.len() == 2 && st[1].erase, "a tap paints one erasing dab");

    let before = rt.state.session.doc.rec().unwrap().stack().to_vec();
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
    assert_eq!(rt.state.session.doc.rec().unwrap().stack(), before);
    assert_eq!(steps(&rt.state), before_steps);
    assert!(rt.state.zoom().is_zoomed(), "the two fingers zoomed");

    let z = rt.state.zoom().zoom;
    let p = element_rect(&rt, crate::stage::keys::PREVIEW);
    tap_at(&mut rt, (p[0] + p[2] * 0.5, p[1] + p[3] * 0.5));
    settled(&mut rt);
    let r = strokes(&rt.state)[2].radius;
    assert!((r * z - 0.03).abs() < 2e-3, "{r} at zoom {z}");
}

#[test]
fn a_brush_too_small_for_the_zoom_paints_at_the_smallest_size_it_has() {
    const SMALL_AT_FIT: f32 = 0.005;
    const SMALLEST: f32 = 0.001;
    let mut rt = opened();
    let id = add(&mut rt, "bitmvk.mask.brush");
    rt.update(|s, _| {
        crate::set_param_value(
            s,
            id,
            param_path!("size"),
            prism_core::ParamValue::Float(SMALL_AT_FIT),
            Progress::Completed,
        );
        let (aspect, frame) = (s.preview_aspect(), s.session.shown.frame_px);
        let mut by_hand = s.zoom();
        by_hand.zoom_at(8.0, by_hand.stage_size().centre(), aspect, frame);
        s.set_view(
            by_hand.transform(),
            crate::session::view::How::ComesToRestAndRenders,
        );
    });
    settled(&mut rt);
    let zoom = rt.state.zoom().zoom;
    assert!(
        SMALL_AT_FIT / zoom < SMALLEST,
        "zoom {zoom} asks for less than the smallest size"
    );
    let preview = element_rect(&rt, crate::stage::keys::PREVIEW);
    let centre = (preview[0] + preview[2] * 0.5, preview[1] + preview[3] * 0.5);
    tap_at(&mut rt, centre);
    settled(&mut rt);
    assert_eq!(strokes(&rt.state)[0].radius, SMALLEST);
}

pub(crate) fn tap_at(rt: &mut Rt, p: (f32, f32)) {
    rt.pointer_down(p.0, p.1);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(p.0, p.1);
    rt.frame(1.0 / 60.0);
}

#[cfg(debug_assertions)]
use prism_core::cost::{Cost, paid_by_this_thread as paid};

#[cfg(debug_assertions)]
fn a_brush_layer_holding(strokes: usize, saved: impl FnOnce(&mut Params)) -> (Rt, InstanceId) {
    let mut rt = opened();
    add(&mut rt, "bitmvk.mask.brush");
    let layer = layer_of(&rt.state);
    let held: Vec<Stroke> = (0..strokes)
        .map(|k| Stroke {
            points: vec![prism_core::params::StrokePoint {
                at: Pt::new(0.9, k as f32 / strokes as f32),
                pressure: 1.0,
            }],
            radius: 0.01,
            hardness: 0.5,
            flow: 1.0,
            erase: false,
        })
        .collect();
    rt.update(|s, _| {
        crate::app_tests::edit_behind_the_apps_back(
            s.session.doc.record_behind_the_apps_back(),
            |rec| {
                let inst = rec.find_mut(layer).unwrap();
                *inst = inst.with_saved_params(|p| {
                    p.set("strokes", held);
                    saved(p);
                });
            },
        )
    });
    settled(&mut rt);
    (rt, layer)
}

#[cfg(debug_assertions)]
#[test]
fn a_completed_edit_beside_brush_masks_copies_the_record_once_and_none_of_its_layers_or_strokes() {
    const MASKS: usize = 3;
    const STROKES: usize = 40;
    let mut rt = opened();
    for _ in 0..MASKS {
        let layer = add(&mut rt, "bitmvk.mask.brush");
        let held: Vec<Stroke> = (0..STROKES)
            .map(|k| Stroke {
                points: (0..20)
                    .map(|i| prism_core::params::StrokePoint {
                        at: Pt::new(i as f32 / 20.0, k as f32 / STROKES as f32),
                        pressure: 1.0,
                    })
                    .collect(),
                radius: 0.01,
                hardness: 0.5,
                flow: 1.0,
                erase: false,
            })
            .collect();
        rt.update(|s, _| {
            crate::app_tests::edit_behind_the_apps_back(
                s.session.doc.record_behind_the_apps_back(),
                |rec| {
                    let inst = rec.find_mut(layer).unwrap();
                    *inst = inst.with_saved_params(|p| p.set("strokes", held));
                },
            )
        });
        settled(&mut rt);
    }
    let stacks: Vec<InstanceId> = top_masks(rt.state.session.doc.rec().unwrap())
        .map(|m| m.id())
        .collect();
    assert_eq!(stacks.len(), MASKS);
    let costs = [
        Cost::RecordCopiedOnWrite,
        Cost::InstanceCopiedOnWrite,
        Cost::ParamsCopiedOnWrite,
        Cost::StrokeCopiedOnWrite,
        Cost::BlobsCopiedOnWrite,
    ];
    let before = costs.map(paid);
    rt.update(|s, _| {
        s.apply(Change::COMPLETED, |rec| {
            rec.find_mask_stack_mut(stacks[0]).unwrap().opacity = 0.5
        });
    });
    let copied = std::array::from_fn::<u64, 5, _>(|i| paid(costs[i]) - before[i]);
    assert_eq!(
        copied,
        [1, 0, 0, 0, 0],
        "one shallow copy of the record: its layers, strokes and blobs stay shared"
    );
    settled(&mut rt);
}

#[cfg(debug_assertions)]
fn paint_across(rt: &mut Rt, moves: usize, mut each_move: impl FnMut(&mut State)) {
    let (a, b) = (on_photo(rt, [0.3, 0.5]), on_photo(rt, [0.7, 0.5]));
    rt.pointer_down(a.0, a.1);
    rt.frame(1.0 / 60.0);
    for i in 1..=moves {
        rt.pointer_move(a.0 + (b.0 - a.0) * i as f32 / moves as f32, a.1);
        rt.update(|s, _| each_move(s));
        crate::app_tests::frame_and_let_jobs_land(rt, 1.0 / 60.0);
    }
    rt.pointer_up(b.0, b.1);
    rt.frame(1.0 / 60.0);
    settled(rt);
}

#[cfg(debug_assertions)]
#[test]
fn a_brush_step_copies_only_the_stroke_being_drawn_while_renders_hold_snapshots() {
    const HELD_STROKES: usize = 200;
    const MOVES: usize = 20;
    let (mut rt, _) = a_brush_layer_holding(HELD_STROKES, |_| {});
    let mut held_by_renders = Vec::new();
    let copied_before = paid(Cost::StrokeCopiedOnWrite);
    paint_across(&mut rt, MOVES, |s| {
        held_by_renders.push(s.session.doc.snapshot());
        held_by_renders.push(s.preview_record());
    });
    let copied = paid(Cost::StrokeCopiedOnWrite) - copied_before;
    assert_eq!(strokes(&rt.state).len(), HELD_STROKES + 1);
    assert!(
        copied <= MOVES as u64,
        "only the stroke being drawn is copied, at most once a move: {copied} copies"
    );
    drop(held_by_renders);
}

#[cfg(debug_assertions)]
#[test]
fn a_brush_step_copies_only_the_brushed_layer_while_renders_hold_snapshots() {
    const STEPS: u64 = 10;
    let mut rt = opened();
    for tool in ["bitmvk.tone", "bitmvk.white_balance"] {
        rt.update(|s, _| crate::add_tool(s, &ToolId::new(tool)));
    }
    add(&mut rt, "bitmvk.mask.brush");
    settled(&mut rt);
    let layer = layer_of(&rt.state);
    let base = strokes(&rt.state).len();
    let instances_before = paid(Cost::InstanceCopiedOnWrite);
    for step in 1..=STEPS {
        rt.update(|s, _| {
            let held_by_a_render = s.session.doc.snapshot();
            let eng = s.engine.cloned().expect("an engine");
            let points = (0..step)
                .map(|k| prism_core::params::StrokePoint {
                    at: Pt::new(0.1 * k as f32, 0.5),
                    pressure: 1.0,
                })
                .collect();
            let live = [prism_core::shared::Shared::new(Stroke {
                points,
                radius: 0.01,
                hardness: 0.5,
                flow: 1.0,
                erase: false,
            })];
            let mut written = Ok(());
            edit_layer_live(s, layer, |rec| {
                written = write_strokes(&eng, rec, layer, base, &live)
            });
            written.expect("the brush step is written");
            drop(held_by_a_render);
        });
    }
    assert_eq!(
        paid(Cost::InstanceCopiedOnWrite) - instances_before,
        STEPS,
        "each brush step copies the brushed layer, nothing else"
    );
    rt.update(|s, _| crate::history::gesture_settled(s));
}

fn replace_a_tool(rt: &mut Rt, tool: prism_core::tool::ToolDef) {
    let open = rt.state.engine.cloned().expect("an engine");
    let mut registry = prism_core::registry::Registry::new(open.registry().limits());
    registry.install(&prism_tools::Builtins).unwrap();
    registry.replace_tool(tool).unwrap();
    crate::app_tests::land_a_tool_reload(rt, open.with_registry(registry));
}

fn a_brush_whose_stroke_hook_draws_a_stroke_of_no_size() -> prism_core::tool::ToolDef {
    let mut brush = crate::app_tests::builtin_variant("bitmvk.mask.brush");
    brush
        .callbacks
        .set_stroke(std::sync::Arc::new(|_, params, _, ev| {
            let of_no_size = Stroke {
                points: vec![prism_core::params::StrokePoint {
                    at: ev.at,
                    pressure: 1.0,
                }],
                radius: f32::NAN,
                hardness: 0.5,
                flow: 1.0,
                erase: false,
            };
            params.set("strokes", vec![of_no_size]);
            Ok(())
        }));
    brush
}

#[test]
fn a_refused_stroke_write_ends_the_stroke_with_one_toast_and_puts_the_layer_back() {
    let mut rt = opened();
    replace_a_tool(
        &mut rt,
        a_brush_whose_stroke_hook_draws_a_stroke_of_no_size(),
    );
    add(&mut rt, "bitmvk.mask.brush");
    settled(&mut rt);
    let layer = layer_of(&rt.state);
    let at_start = rt.state.find_instance(layer).unwrap().clone();
    let steps_before = rt.state.session.doc.history().len(Dir::Undo);
    let (a, b) = (on_photo(&rt, [0.3, 0.5]), on_photo(&rt, [0.7, 0.5]));
    rt.pointer_down(a.0, a.1);
    rt.frame(1.0 / 60.0);
    let mut refusals_seen = 0;
    let mut count_and_dismiss = |rt: &mut Rt| {
        if rt.state.toasts.shown().is_some() {
            refusals_seen += 1;
            rt.update(|s, _| s.toasts.dismiss_all());
        }
    };
    for i in 1..=12 {
        rt.pointer_move(a.0 + (b.0 - a.0) * i as f32 / 12.0, a.1);
        crate::app_tests::frame_and_let_jobs_land(&mut rt, 1.0 / 60.0);
        count_and_dismiss(&mut rt);
    }
    rt.pointer_up(b.0, b.1);
    rt.frame(1.0 / 60.0);
    count_and_dismiss(&mut rt);
    settled(&mut rt);
    count_and_dismiss(&mut rt);
    assert_eq!(
        refusals_seen, 1,
        "the refusal is told once and ends the stroke"
    );
    assert!(
        !gesture_live(&rt.state),
        "no stroke is live after the refusal"
    );
    assert_eq!(
        rt.state.find_instance(layer),
        Some(&at_start),
        "the layer is back at its params from the stroke's start"
    );
    assert_eq!(
        rt.state.session.doc.history().len(Dir::Undo),
        steps_before,
        "a refused stroke leaves no undo step"
    );
}

#[test]
fn a_stroke_hook_that_fails_halfway_puts_the_layer_back_and_leaves_no_gesture_open() {
    const STEPS: usize = 12;
    let far_along = 0.5;
    let mut brush = crate::app_tests::builtin_variant("bitmvk.mask.brush");
    brush
        .callbacks
        .set_stroke(std::sync::Arc::new(move |_, params, _, ev| {
            if ev.at.x > far_along {
                return Err("no paint left".to_string().into());
            }
            let painted = Stroke {
                points: vec![prism_core::params::StrokePoint {
                    at: ev.at,
                    pressure: 1.0,
                }],
                radius: 0.05,
                hardness: 0.5,
                flow: 1.0,
                erase: false,
            };
            params.set("strokes", vec![painted]);
            Ok(())
        }));
    let mut rt = opened();
    replace_a_tool(&mut rt, brush);
    add(&mut rt, "bitmvk.mask.brush");
    settled(&mut rt);
    let layer = layer_of(&rt.state);
    let at_start = rt.state.find_instance(layer).unwrap().clone();
    let steps_before = rt.state.session.doc.history().len(Dir::Undo);
    let (a, b) = (on_photo(&rt, [0.2, 0.5]), on_photo(&rt, [0.9, 0.5]));
    let mut painted_before_the_failure = false;
    rt.pointer_down(a.0, a.1);
    rt.frame(1.0 / 60.0);
    for i in 1..=STEPS {
        rt.pointer_move(a.0 + (b.0 - a.0) * i as f32 / STEPS as f32, a.1);
        crate::app_tests::frame_and_let_jobs_land(&mut rt, 1.0 / 60.0);
        painted_before_the_failure |= rt.state.find_instance(layer) != Some(&at_start);
    }
    rt.pointer_up(b.0, b.1);
    rt.frame(1.0 / 60.0);
    settled(&mut rt);
    assert!(
        painted_before_the_failure,
        "the first half of the stroke is painted"
    );
    assert_eq!(
        rt.state.find_instance(layer),
        Some(&at_start),
        "the layer is back at its params from the stroke's start"
    );
    assert!(
        !rt.state.session.doc.history().in_gesture(),
        "the next edit is a step of its own"
    );
    assert_eq!(
        rt.state.session.doc.history().len(Dir::Undo),
        steps_before,
        "a failed stroke leaves no undo step"
    );
}

#[test]
fn a_gradient_whose_handles_hook_fails_says_so() {
    let mut gradient = crate::app_tests::builtin_variant("bitmvk.mask.linear");
    gradient
        .callbacks
        .set_handles(std::sync::Arc::new(|_, _, _| {
            Err("no idea where they are".to_string().into())
        }));
    let mut rt = opened();
    replace_a_tool(&mut rt, gradient);
    add(&mut rt, "bitmvk.mask.linear");
    settled(&mut rt);
    let reason = (rt.state.hook_failures.borrow())
        .latest_reason(
            &ToolId::new("bitmvk.mask.linear"),
            Hook::Handles,
            prism_core::tool::HookFault::Errored,
        )
        .map(str::to_string);
    assert!(
        reason.is_some_and(|r| r.contains("no idea where they are")),
        "the failure is reported"
    );
}

#[cfg(debug_assertions)]
#[test]
fn a_slider_drag_on_a_brush_layer_copies_none_of_its_strokes() {
    const HELD_STROKES: usize = 200;
    const DRAG_FRAMES: u8 = 10;
    let (mut rt, layer) = a_brush_layer_holding(HELD_STROKES, |_| {});
    let (strokes_before, params_before) = (
        paid(Cost::StrokeCopiedOnWrite),
        paid(Cost::ParamsCopiedOnWrite),
    );
    for frame in 1..=DRAG_FRAMES {
        rt.update(|s, _| {
            let held_by_a_render = s.session.doc.snapshot();
            let feather = ParamValue::Float(f32::from(frame));
            crate::params::set_param_value(
                s,
                layer,
                param_path!("feather"),
                feather,
                Progress::GestureStep,
            );
            drop(held_by_a_render);
        });
    }
    assert_eq!(
        paid(Cost::StrokeCopiedOnWrite) - strokes_before,
        0,
        "no stroke is copied"
    );
    assert_eq!(
        paid(Cost::ParamsCopiedOnWrite) - params_before,
        u64::from(DRAG_FRAMES),
        "one params copy a frame: a list of stroke pointers"
    );
}

#[cfg(debug_assertions)]
#[test]
fn a_brush_layer_holding_an_out_of_range_size_paints_and_checks_only_its_live_stroke() {
    const HELD_STROKES: usize = 200;
    const MOVES: usize = 20;
    const OUT_OF_RANGE_SIZE: f32 = 0.5;
    let (mut rt, layer) = a_brush_layer_holding(HELD_STROKES, |p| p.set("size", OUT_OF_RANGE_SIZE));
    let checked_before = paid(Cost::StrokeChecked);
    paint_across(&mut rt, MOVES, |_| {});
    let checked = paid(Cost::StrokeChecked) - checked_before;
    assert_eq!(
        strokes(&rt.state).len(),
        HELD_STROKES + 1,
        "the new stroke lands beside the held ones"
    );
    assert_eq!(
        rt.state
            .find_instance(layer)
            .unwrap()
            .params()
            .at_as::<f32>(param_path!("size")),
        Some(OUT_OF_RANGE_SIZE),
        "the held size stays as loaded"
    );
    assert!(
        checked <= MOVES as u64 + 2,
        "each flush checks the live stroke, not the {HELD_STROKES} held: {checked} checked"
    );
}

#[test]
fn painting_under_rotation_and_zoom_lands_under_the_finger() {
    let mut rt = opened();
    rotate_photo(&mut rt);
    add(&mut rt, "bitmvk.mask.brush");
    raise_geometry(&mut rt);
    rt.update(|s, _| {
        let aspect = s.preview_aspect();
        {
            let mut by_hand = s.zoom();
            by_hand.zoom_at(
                2.5,
                StagePt::new(150.0, 160.0),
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
    let at = [p[2] * 0.4, p[3] * 0.45];
    tap_at(&mut rt, (p[0] + at[0], p[1] + at[1]));
    settled(&mut rt);
    let dab = strokes(&rt.state)[0].points[0].at;
    let s = &rt.state;
    let img = s.zoom().image_rect(
        crate::geometry::StageSize::new(p[2], p[3]),
        s.preview_aspect(),
    );
    let uv = [
        (at[0] - img.origin.x) / img.size.width,
        (at[1] - img.origin.y) / img.size.height,
    ];
    let alpha = |u: f32, v: f32| {
        s.masks
            .overlay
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
    let plain = Pt::new(
        uv[0] * mapping_of(s).frame_pt.width(),
        uv[1] * mapping_of(s).frame_pt.height(),
    );
    assert!(dab.dist(plain) > 0.01, "{dab:?} {plain:?}");
}

#[test]
fn gradient_handles_follow_the_finger_under_rotation_and_zoom() {
    let mut rt = opened();
    rotate_photo(&mut rt);
    add(&mut rt, "bitmvk.mask.radial");
    rt.update(|s, _| {
        s.masks.view.as_mut().unwrap().place = None;
        let aspect = s.preview_aspect();
        {
            let mut by_hand = s.zoom();
            by_hand.zoom_at(
                1.6,
                StagePt::new(180.0, 180.0),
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
    let before_steps = steps(&rt.state);
    for id in ["center", "width", "rotation", "feather"] {
        let from = handle_at(&rt, id);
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
        assert!(
            off < if id == "rotation" { 8.0 } else { 1.5 },
            "{id}: {off}"
        );
    }
    assert_eq!(steps(&rt.state), before_steps + 4);
    tap(&mut rt, "undo");
    assert_eq!(steps(&rt.state), before_steps + 3);

    let id = layer_of(&rt.state);
    rt.update(|s, _| crate::set_param(s, id, param_path!("feather"), 100.0, Progress::Completed));
    settled(&mut rt);
    let from = handle_at(&rt, "center");
    drag(&mut rt, from, (from.0 - 20.0, from.1 + 20.0));
    let inst = rt.state.find_instance(id).unwrap();
    assert_eq!(
        inst.params().at_as::<f32>(param_path!("feather")),
        Some(100.0)
    );

    let pan = rt.state.zoom().pan;
    let p = element_rect(&rt, crate::stage::keys::PREVIEW);
    let from = (p[0] + p[2] - 12.0, p[1] + p[3] - 12.0);
    drag(&mut rt, from, (from.0 - 30.0, from.1 - 20.0));
    settled(&mut rt);
    assert_ne!(rt.state.zoom().pan, pan);
}

#[test]
fn a_second_finger_cancels_a_handle_drag_on_a_layer_holding_an_out_of_range_param_and_puts_its_params_back()
 {
    const OUT_OF_RANGE_FEATHER: f32 = 250.0;
    let mut rt = opened();
    add(&mut rt, "bitmvk.mask.radial");
    rt.update(|s, _| s.masks.view.as_mut().unwrap().place = None);
    let layer = layer_of(&rt.state);
    rt.update(|s, _| {
        crate::app_tests::edit_behind_the_apps_back(
            s.session.doc.record_behind_the_apps_back(),
            |rec| {
                let inst = rec.find_mut(layer).unwrap();
                *inst = inst.with_saved_params(|p| p.set("feather", OUT_OF_RANGE_FEATHER));
            },
        )
    });
    settled(&mut rt);
    let params = |rt: &Rt| rt.state.find_instance(layer).unwrap().params().clone();
    let before = params(&rt);
    let from = handle_at(&rt, "center");
    rt.touch(1, TouchPhase::Started, from.0, from.1, 0.0);
    rt.frame(1.0 / 60.0);
    for i in 1..=4 {
        rt.touch(
            1,
            TouchPhase::Moved,
            from.0 + 10.0 * i as f32,
            from.1,
            0.02 * f64::from(i),
        );
        crate::app_tests::frame_and_let_jobs_land(&mut rt, 1.0 / 60.0);
    }
    assert_ne!(
        params(&rt),
        before,
        "the centre moved while the feather stayed out of range"
    );
    rt.touch(2, TouchPhase::Started, from.0 + 100.0, from.1 + 100.0, 0.1);
    rt.frame(1.0 / 60.0);
    rt.touch(2, TouchPhase::Ended, from.0 + 100.0, from.1 + 100.0, 0.12);
    rt.touch(1, TouchPhase::Ended, from.0 + 40.0, from.1, 0.14);
    rt.frame(1.0 / 60.0);
    settled(&mut rt);
    assert_eq!(
        params(&rt),
        before,
        "the cancelled drag puts back the params as loaded"
    );
}

#[test]
fn a_tool_reload_during_a_handle_drag_ends_the_drag_as_one_undo_step_with_the_new_versions_params()
{
    let mut rt = opened();
    add(&mut rt, "bitmvk.mask.radial");
    rt.update(|s, _| s.masks.view.as_mut().unwrap().place = None);
    let layer = layer_of(&rt.state);
    settled(&mut rt);
    let steps_before = rt.state.session.doc.history().len(Dir::Undo);
    let from = handle_at(&rt, "center");
    rt.touch(1, TouchPhase::Started, from.0, from.1, 0.0);
    rt.frame(1.0 / 60.0);
    for i in 1..=4 {
        rt.touch(
            1,
            TouchPhase::Moved,
            from.0 + 10.0 * i as f32,
            from.1,
            0.02 * f64::from(i),
        );
        crate::app_tests::frame_and_let_jobs_land(&mut rt, 1.0 / 60.0);
    }
    let mut newer = crate::app_tests::builtin_variant("bitmvk.mask.radial");
    newer.version += 1;
    newer.callbacks.set_migrate(prism_core::tool::Migrations {
        steps_from: (1..newer.version).collect(),
        run: std::sync::Arc::new(|_, params| Ok(params)),
    });
    let version = newer.version;
    let open = rt.state.engine.cloned().expect("an engine");
    let mut registry = prism_core::registry::Registry::new(open.registry().limits());
    registry.install(&prism_tools::Builtins).unwrap();
    registry.replace_tool(newer).unwrap();
    crate::app_tests::land_a_tool_reload(&mut rt, open.with_registry(registry));
    assert!(!gesture_live(&rt.state), "the reload ended the handle drag");
    let at_reload = rt.state.find_instance(layer).unwrap().clone();
    assert_eq!(
        at_reload.tool_version(),
        version,
        "the layer is at the new version"
    );
    rt.touch(1, TouchPhase::Moved, from.0 + 60.0, from.1, 0.2);
    rt.frame(1.0 / 60.0);
    rt.touch(1, TouchPhase::Cancelled, from.0 + 60.0, from.1, 0.22);
    rt.frame(1.0 / 60.0);
    settled(&mut rt);
    assert!(rt.state.toasts.shown().is_none(), "nothing was refused");
    assert_eq!(
        rt.state.find_instance(layer),
        Some(&at_reload),
        "the ended drag puts back nothing"
    );
    assert_eq!(
        rt.state.session.doc.history().len(Dir::Undo),
        steps_before + 1,
        "the drag is one undo step"
    );
}

#[test]
fn a_drag_places_a_gradient_just_added() {
    let mut rt = opened();
    add(&mut rt, "bitmvk.mask.linear");
    let (a, b) = (on_photo(&rt, [0.1, 0.8]), on_photo(&rt, [0.4, 0.9]));
    drag(&mut rt, a, b);
    settled(&mut rt);
    let id = layer_of(&rt.state);
    let p = rt.state.find_instance(id).unwrap().params();
    let (start, end) = (
        p.at_as::<Pt>(param_path!("start")).unwrap(),
        p.at_as::<Pt>(param_path!("end")).unwrap(),
    );
    assert!(start.dist(Pt::new(0.1, 0.5)) < 0.01, "{start:?}");
    assert!(end.dist(Pt::new(0.4, 0.5625)) < 0.01, "{end:?}");
    assert_eq!(view_of(&rt.state).place, None, "only once");
}

fn overlay_landed(rt: &mut Rt) {
    settle_still(rt, "the overlay", |s| {
        !s.masks.overlay_req.is_pending() && s.masks.shown == wanted_overlay(s)
    });
    rt.frame(0.0);
}

#[test]
fn the_overlay_flashes_after_selecting_a_mask_or_changing_what_it_selects_not_adjusting_it() {
    let mut rt = opened();
    add(&mut rt, "bitmvk.mask.radial");
    assert!(
        has(&rt, crate::masks::keys::MASK_OVERLAY),
        "on while a layer is selected"
    );
    rt.frame(FLASH_SECS + 0.5);
    assert!(has(&rt, crate::masks::keys::MASK_OVERLAY), "and it stays");

    escape(&mut rt);
    settled(&mut rt);
    let mask = rt.state.masks.adjusted().expect("the mask is selected");
    overlay_landed(&mut rt);
    assert!(has(&rt, crate::masks::keys::MASK_OVERLAY), "it flashes");
    rt.frame(FLASH_SECS + 0.05);
    rt.frame(1.0 / 60.0);
    assert!(!has(&rt, crate::masks::keys::MASK_OVERLAY), "then fades");

    tap(&mut rt, "tool-bitmvk.tone");
    settled(&mut rt);
    assert!(
        !has(&rt, crate::masks::keys::MASK_OVERLAY),
        "opening a tool is no edit"
    );
    let id = rt.state.session.doc.pending().unwrap().id();
    let key = crate::param_key(id, &exposure());
    let k = element_rect(&rt, &key);
    let y = k[1] + k[3] * 0.5;
    rt.pointer_down(k[0] + k[2] * 0.5, y);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(k[0] + k[2] * 0.7, y);
    rt.frame(1.0 / 60.0);
    rt.frame(1.0 / 60.0);
    assert!(
        !has(&rt, crate::masks::keys::MASK_OVERLAY),
        "not during the drag"
    );
    rt.pointer_up(k[0] + k[2] * 0.7, y);
    rt.frame(1.0 / 60.0);
    settled(&mut rt);
    assert!(!has(&rt, crate::masks::keys::MASK_OVERLAY), "nor after it");
    assert_eq!(
        rt.state
            .session
            .doc
            .rec()
            .unwrap()
            .find_mask_stack(mask)
            .unwrap()
            .entries()
            .len(),
        1
    );
    rt.update(|s, _| crate::set_param(s, id, &exposure(), 0.7, Progress::Completed));
    rt.frame(1.0 / 60.0);
    settled(&mut rt);
    assert!(!has(&rt, crate::masks::keys::MASK_OVERLAY));
    let before = crate::current_scalar(&rt.state, id, &exposure());
    let p = on_photo(&rt, [0.3, 0.75]);
    drag(&mut rt, p, (p.0 + 80.0, p.1));
    assert_ne!(crate::current_scalar(&rt.state, id, &exposure()), before);
    settled(&mut rt);
    assert!(
        !has(&rt, crate::masks::keys::MASK_OVERLAY),
        "nor after a drag on the photo"
    );

    let layer = layer_ids(&rt.state)[0];
    for key in [
        crate::stack_panel::keys::toggle(layer),
        crate::stack_panel::keys::toggle(layer),
        "mask-hide".to_string(),
        "mask-hide".to_string(),
        "mask-invert".to_string(),
        "mask-invert".to_string(),
    ] {
        tap(&mut rt, &key);
        overlay_landed(&mut rt);
        assert!(
            has(&rt, crate::masks::keys::MASK_OVERLAY),
            "{key} flashes it"
        );
        rt.frame(FLASH_SECS + 0.05);
        rt.frame(1.0 / 60.0);
        assert!(
            !has(&rt, crate::masks::keys::MASK_OVERLAY),
            "{key}: then it fades"
        );
    }

    tap(&mut rt, "tool-bitmvk.tone");
    settled(&mut rt);
    let k = element_rect(&rt, &key);
    let y = k[1] + k[3] * 0.5;
    tap(&mut rt, "mask-overlay-toggle");
    settled(&mut rt);
    rt.frame(FLASH_SECS + 0.5);
    assert!(has(&rt, crate::masks::keys::MASK_OVERLAY));
    rt.pointer_down(k[0] + k[2] * 0.5, y);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(k[0] + k[2] * 0.3, y);
    rt.frame(1.0 / 60.0);
    rt.frame(1.0 / 60.0);
    assert!(
        !has(&rt, crate::masks::keys::MASK_OVERLAY),
        "hidden during the drag"
    );
    rt.pointer_up(k[0] + k[2] * 0.3, y);
    rt.frame(1.0 / 60.0);
    settled(&mut rt);
    rt.frame(FLASH_SECS + 0.5);
    assert!(has(&rt, crate::masks::keys::MASK_OVERLAY), "pinned");
    tap(&mut rt, "mask-overlay-toggle");
    rt.frame(FLASH_SECS + 0.5);
    assert!(!has(&rt, crate::masks::keys::MASK_OVERLAY));

    let previous = rt.state.masks.shown.unwrap();
    assert_eq!(previous.mask, mask);
    add(&mut rt, "bitmvk.mask.linear");
    let shown = rt.state.masks.shown;
    let old = OverlayKey {
        epoch: rt.state.masks.epoch.load(Ordering::SeqCst),
        ..previous
    };
    let out = OverlayOut {
        key: old,
        edit_rev: crate::document::DrawnVersion::default(),
        img: crate::gpu_image::GpuImage::new(),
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
    add(&mut rt, "bitmvk.mask.radial");
    assert!(
        !has(&rt, "tool-bitmvk.tone") && has(&rt, CURRENT),
        "A layer selected: its panel covers the tool row, over the rail"
    );
    adjust(&mut rt);
    assert!(has(&rt, "tool-bitmvk.tone"));
    let mask = rt.state.masks.adjusted().expect("the mask is selected");
    for key in [
        "tool-bitmvk.geometry",
        crate::tool_row::keys::MASKS_TOOL,
        crate::tool_row::keys::RAW_TOOL,
    ] {
        assert!(!has(&rt, key), "{key}");
    }
    let entries = |rt: &Rt| {
        rt.state
            .session
            .doc
            .rec()
            .unwrap()
            .find_mask_stack(mask)
            .unwrap()
            .entries()
            .to_vec()
    };
    assert_eq!(crate::place(&rt.state), Place::Mask(mask));

    tap(&mut rt, "tool-bitmvk.tone");
    tap(&mut rt, "tool-bitmvk.tone");
    assert!(entries(&rt).is_empty() && rt.state.session.doc.pending().is_none());
    tap(&mut rt, "tool-bitmvk.tone");
    let id = rt.state.session.doc.pending().unwrap().id();
    rt.update(|s, _| crate::set_param(s, id, &exposure(), 1.0, Progress::Completed));
    settled(&mut rt);
    assert_eq!(entries(&rt).len(), 1);
    assert_eq!(rt.state.session.doc.rec().unwrap().stack().len(), 1);
    assert_eq!(crate::panel_view(&rt.state), PanelView::Tool(id));

    assert!(
        !has(&rt, "mask-chip-text"),
        "no \"Mask 1 ▸ Tone\" label over the panel: the rail's selected mask and the header say where edits land"
    );
    assert!(
        !rt.elements()
            .iter()
            .any(|e| !e.exiting && e.text.as_deref().is_some_and(|t| t.contains('▸'))),
        "no breadcrumb"
    );
    element_rect(&rt, &crate::tool_panel::keys::tool_header(id));

    tap(&mut rt, &crate::tool_panel::keys::add_instance(id));
    settled(&mut rt);
    let second = rt.state.open_committed_tool().unwrap();
    assert_eq!(entries(&rt).len(), 2);
    let (eng, rec) = (
        rt.state.engine.cloned().unwrap(),
        rt.state.session.doc.rec().cloned().unwrap(),
    );
    assert_eq!(
        instance_name(&eng, &rec, rec.find(second).unwrap()),
        "Tone · 2"
    );
    tap(&mut rt, "instance-dropdown-bitmvk.tone");
    settled(&mut rt);
    tap(&mut rt, &crate::tool_panel::keys::instance_option(id));
    assert_eq!(rt.state.open_committed_tool(), Some(id));

    settled(&mut rt);
    toggle_stack(&mut rt);
    settled(&mut rt);
    assert!(
        !has(&rt, &crate::stack_panel::keys::entry(mask)),
        "not the photo's stack"
    );
    let h = element_rect(&rt, &crate::stack_panel::keys::drag(second));
    let c = (h[0] + h[2] * 0.5, h[1] + h[3] * 0.5);
    drag(&mut rt, c, (c.0, c.1 + crate::STACK_ROW_PITCH));
    settled(&mut rt);
    let order: Vec<InstanceId> = entries(&rt).iter().map(|e| e.id()).collect();
    assert_eq!(order, [second, id]);
    tap(&mut rt, &crate::stack_panel::keys::toggle(second));
    assert!(!rt.state.find_instance(second).unwrap().enabled());
    tap(&mut rt, &crate::stack_panel::keys::remove(second));
    assert_eq!(entries(&rt).len(), 1);
    settled(&mut rt);
    tap(&mut rt, &crate::stack_panel::keys::stack_edit(id));
    assert_eq!(crate::panel_view(&rt.state), PanelView::Tool(id));

    let before = crate::current_scalar(&rt.state, id, &exposure()).unwrap();
    let p = element_rect(&rt, crate::stage::keys::PREVIEW);
    let c = (p[0] + p[2] * 0.5, p[1] + p[3] * 0.85);
    drag(&mut rt, c, (c.0 + 60.0, c.1));
    settled(&mut rt);
    let after = crate::current_scalar(&rt.state, id, &exposure()).unwrap();
    assert!(after > before, "{before} -> {after}");
    rt.state.settings.photo_drag = crate::settings::PhotoDrag::AdjustWhenNotZoomed;
    rt.update(|s, _| {
        let aspect = s.preview_aspect();
        {
            let mut by_hand = s.zoom();
            by_hand.zoom_at(
                3.0,
                StagePt::new(180.0, 180.0),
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
    let pan = rt.state.zoom().pan;
    let off_pin = (p[0] + p[2] * 0.3, c.1);
    drag(&mut rt, off_pin, (off_pin.0 + 30.0, off_pin.1));
    settled(&mut rt);
    assert_ne!(rt.state.zoom().pan, pan);

    rt.state.settings.photo_drag = crate::settings::PhotoDrag::Adjust;
    rt.frame(1.0);
    tap_at(&mut rt, c);
    rt.frame(crate::DOUBLE_TAP_WINDOW_SECS + 0.1);
    assert_eq!(crate::panel_view(&rt.state), PanelView::Hidden);
    assert!(!rt.state.session.stage.chrome_hidden);
    settled(&mut rt);
    rt.frame(1.0);
    tap_at(&mut rt, c);
    rt.frame(crate::DOUBLE_TAP_WINDOW_SECS + 0.1);
    rt.frame(1.0 / 60.0);
    assert!(rt.state.session.stage.chrome_hidden);
    assert!(!has(&rt, crate::masks::keys::MASK_RAIL) && !has(&rt, crate::masks::keys::MASK_HEADER));
    assert!(!has(&rt, &crate::masks::keys::mask_pin(mask)));
    rt.frame(1.0);
    tap_at(&mut rt, c);
    rt.frame(crate::DOUBLE_TAP_WINDOW_SECS + 0.1);
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.session.stage.chrome_hidden);
    element_rect(&rt, crate::masks::keys::MASK_RAIL);

    tap(&mut rt, "tool-bitmvk.tone");
    settled(&mut rt);
    assert!(matches!(crate::panel_view(&rt.state), PanelView::Tool(_)));
    rt.update(|s, _| crate::delete_instance(s, id));
    assert!(entries(&rt).is_empty());
    assert_eq!(
        rt.state.session.doc.pending().unwrap().tool().0,
        "bitmvk.tone"
    );
    done(&mut rt);
    assert!(rt.state.session.doc.pending().is_none());
}

#[test]
fn a_selected_layer_owns_the_photo_with_its_overlay_on() {
    let mut rt = opened();
    add(&mut rt, "bitmvk.mask.brush");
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

    rt.frame(1.0);
    let p = on_photo(&rt, [0.5, 0.8]);
    tap_at(&mut rt, p);
    rt.frame(crate::DOUBLE_TAP_WINDOW_SECS + 0.1);
    settled(&mut rt);
    assert!(!rt.state.session.stage.chrome_hidden);
    assert_eq!(strokes(&rt.state).len(), 1);
    drag(&mut rt, p, (p.0 + 60.0, p.1));
    settled(&mut rt);
    assert_eq!(strokes(&rt.state).len(), 2);
    assert!(!crate::photo_adjust::active(&rt.state));

    let radial = add_layer_of(&mut rt, "bitmvk.mask.radial");
    assert_eq!(crate::panel_view(&rt.state), PanelView::Layer(radial));
    rt.update(|s, _| s.masks.view.as_mut().unwrap().place = None);
    let from = handle_at(&rt, "center");
    drag(&mut rt, from, (from.0 + 20.0, from.1 + 10.0));
    settled(&mut rt);
    let now = handle_at(&rt, "center");
    assert!((now.0 - from.0 - 20.0).abs() < 1.5, "{from:?} {now:?}");
}

#[test]
fn the_overlay_toggle_turns_a_selected_layers_overlay_off_and_on() {
    let mut rt = opened();
    let layer = add(&mut rt, "bitmvk.mask.radial");
    rt.update(|s, _| s.masks.view.as_mut().unwrap().place = None);
    settled(&mut rt);
    assert!(overlay_pinned(&rt.state) && has(&rt, crate::masks::keys::MASK_OVERLAY));
    let toggle = |rt: &mut Rt| {
        tap(rt, "mask-overlay-toggle");
        settled(rt);
        rt.frame(FLASH_SECS + 0.5);
    };
    toggle(&mut rt);
    assert_eq!(
        rt.state.masks.open_layer(),
        Some(layer),
        "the layer stays selected"
    );
    assert!(!overlay_pinned(&rt.state) && !overlay_on(&rt.state));
    assert!(!has(&rt, crate::masks::keys::MASK_OVERLAY), "off");
    toggle(&mut rt);
    assert!(
        overlay_pinned(&rt.state) && has(&rt, crate::masks::keys::MASK_OVERLAY),
        "on again"
    );
    toggle(&mut rt);
    assert!(!has(&rt, crate::masks::keys::MASK_OVERLAY));

    adjust(&mut rt);
    rt.frame(FLASH_SECS + 0.5);
    settled(&mut rt);
    assert!(!overlay_pinned(&rt.state) && !has(&rt, crate::masks::keys::MASK_OVERLAY));
    toggle(&mut rt);
    assert!(view_of(&rt.state).overlay);
    rt.update(|s, _| select_layer(s, layer));
    settled(&mut rt);
    assert!(overlay_pinned(&rt.state) && has(&rt, crate::masks::keys::MASK_OVERLAY));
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
    let radial = add(&mut rt, "bitmvk.mask.radial");
    let radial_mask = rt.state.masks.open_mask().unwrap();
    let pin_key = |id: InstanceId| crate::masks::keys::mask_pin(id);
    assert!(
        !has(&rt, &pin_key(radial_mask)),
        "a selected layer owns the photo: no pins"
    );
    adjust(&mut rt);
    let handle = centre_handle(&rt, radial);
    let pin = centre_of(&rt, &pin_key(radial_mask));
    assert!(
        (pin.0 - handle.0).hypot(pin.1 - handle.1) < 1.0,
        "{pin:?} {handle:?}"
    );

    add(&mut rt, "bitmvk.mask.brush");
    let brush_mask = rt.state.masks.open_mask().unwrap();
    adjust(&mut rt);
    assert!(
        !has(&rt, &pin_key(brush_mask)),
        "a mask that selects nothing has none"
    );
    element_rect(&rt, &pin_key(radial_mask));
    let brush = layer_ids(&rt.state)[0];
    tap_off_name(&mut rt, &crate::masks::keys::mask_layer_open(brush));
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
    settle(&mut rt, "the brush mask's pin", |s| {
        s.masks
            .pins
            .get(&brush_mask)
            .is_some_and(|p| p.at.is_some())
    });
    rt.frame(1.0 / 60.0);
    let pin = centre_of(&rt, &pin_key(brush_mask));
    let mid = on_photo(&rt, [0.75, 0.75]);
    let r = photo_rect(&rt);
    assert!(
        (pin.0 - mid.0).abs() < r[2] * 0.03 && (pin.1 - mid.1).abs() < r[3] * 0.03,
        "{pin:?} {mid:?}"
    );
    let pins = rt
        .elements()
        .iter()
        .filter(|e| !e.exiting && e.key.as_deref().is_some_and(|k| k.starts_with("mask-pin-")))
        .count();
    assert_eq!(pins, 2);

    let r = element_rect(&rt, &pin_key(radial_mask));
    assert!(r[2] >= 44.0 && r[3] >= 44.0, "{r:?}");

    tap(&mut rt, &pin_key(radial_mask));
    settled(&mut rt);
    assert_eq!(rt.state.masks.adjusted(), Some(radial_mask));

    tap_off_name(&mut rt, &crate::masks::keys::mask_layer_open(radial));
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
    add(&mut rt, "bitmvk.mask.radial");
    let mask = adjust(&mut rt);
    rt.update(|s, _| {
        let aspect = s.preview_aspect();
        {
            let mut by_hand = s.zoom();
            by_hand.zoom_at(
                2.0,
                StagePt::new(100.0, 100.0),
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
    let zoom = (rt.state.zoom().zoom, rt.state.zoom().pan);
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
    assert_eq!(
        (rt.state.zoom().zoom, rt.state.zoom().pan.x),
        (zoom.0, zoom.1.x),
        "the same zoom and sideways pan; vertically the photo re-centres in the stage the rail no longer shortens"
    );
    element_rect(&rt, "library");

    enter_mode(&mut rt);
    assert_eq!(rt.state.masks.open_mask(), Some(mask));
    tap(&mut rt, "mask-actions");
    escape(&mut rt);
    assert_eq!(view_of(&rt.state).menu(), None);
    assert!(layers_open(&rt.state));
    escape(&mut rt);
    assert!(rt.state.masks.open() && !layers_open(&rt.state));
    escape(&mut rt);
    assert!(!rt.state.masks.open());
    rt.frame(1.0);

    enter_mode(&mut rt);
    let second = add_layer_of(&mut rt, "bitmvk.mask.linear");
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
    add(&mut rt, "bitmvk.mask.radial");
    let mask = adjust(&mut rt);
    let inner = |rt: &Rt| -> Vec<InstanceId> {
        let rec = rt.state.session.doc.rec().unwrap();
        rec.find_mask_stack(mask)
            .unwrap()
            .entries()
            .iter()
            .map(|e| e.id())
            .collect()
    };
    rt.update(|s, _| {
        crate::add_tool(s, &ToolId::new("bitmvk.tone"));
        crate::add_tool(s, &ToolId::new("bitmvk.vignette"));
        s.close_the_tool();
    });
    let [a, b] = inner(&rt)[..] else {
        panic!("two adjustments")
    };
    done(&mut rt);
    tap(&mut rt, "tool-bitmvk.tone");
    let id = rt.state.session.doc.pending().unwrap().id();
    rt.update(|s, _| crate::set_param(s, id, &exposure(), 0.5, Progress::Completed));
    settled(&mut rt);
    toggle_stack(&mut rt);
    settled(&mut rt);

    let row = |rt: &Rt, id: InstanceId| element_rect(rt, &crate::stack_panel::keys::entry(id));
    let (m, ra, rb) = (row(&rt, mask), row(&rt, a), row(&rt, b));
    assert!(
        ra[0] > m[0] + 16.0 && rb[0] > m[0] + 16.0,
        "indented: {m:?} {ra:?}"
    );
    assert!(m[1] < rb[1] && rb[1] < ra[1], "{m:?} {rb:?} {ra:?}");

    tap(&mut rt, &crate::stack_panel::keys::toggle(a));
    assert!(!rt.state.find_instance(a).unwrap().enabled());
    tap(&mut rt, &crate::stack_panel::keys::toggle(a));

    let top = rt
        .state
        .session
        .doc
        .rec()
        .unwrap()
        .stack()
        .iter()
        .map(|e| e.id())
        .collect::<Vec<_>>();
    let h = element_rect(&rt, &crate::stack_panel::keys::drag(b));
    let c = (h[0] + h[2] * 0.5, h[1] + h[3] * 0.5);
    drag(&mut rt, c, (c.0, c.1 + crate::STACK_ROW_PITCH));
    settled(&mut rt);
    assert_eq!(inner(&rt), [b, a]);
    let after: Vec<_> = rt
        .state
        .session
        .doc
        .rec()
        .unwrap()
        .stack()
        .iter()
        .map(|e| e.id())
        .collect();
    assert_eq!(after, top, "the photo's stack is as it was");

    tap(&mut rt, &crate::stack_panel::keys::stack_edit(mask));
    settled(&mut rt);
    assert!(rt.state.masks.open());
    assert_eq!(rt.state.masks.adjusted(), Some(mask));
    done(&mut rt);

    toggle_stack(&mut rt);
    settled(&mut rt);
    tap(&mut rt, &crate::stack_panel::keys::stack_edit(a));
    settled(&mut rt);
    assert_eq!(rt.state.masks.adjusted(), Some(mask));
    assert_eq!(crate::panel_view(&rt.state), PanelView::Tool(a));
    done(&mut rt);
    toggle_stack(&mut rt);
    settled(&mut rt);
    tap(&mut rt, &crate::stack_panel::keys::remove(a));
    assert_eq!(inner(&rt), [b]);
    tap(&mut rt, &crate::stack_panel::keys::remove(mask));
    assert_eq!(rt.state.session.doc.rec().unwrap().stack().len(), 1);
}

#[test]
fn a_masked_curves_histogram_reads_what_the_mask_sees() {
    let mut rt = opened();
    add(&mut rt, "bitmvk.mask.radial");
    adjust(&mut rt);
    rt.update(|s, _| crate::tap_tool(s, &ToolId::new("bitmvk.tone_curve")));
    let id = rt.state.session.doc.pending().unwrap().id();
    settle(&mut rt, "histogram", |s| {
        s.curve_histogram_for(id).is_some()
    });
    let s = &rt.state;
    let rec = s
        .session
        .doc
        .rec_with(id, s.engine.get().unwrap().registry())
        .unwrap();
    let before = crate::entries_rendered_before(rec, id);
    assert!(before.is_empty(), "neither its own mask nor anything above");
}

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
    add(&mut rt, "bitmvk.mask.radial");
    let mask = adjust(&mut rt);
    rt.update(|s, _| crate::tap_tool(s, &ToolId::new("bitmvk.tone_curve")));
    let id = rt.state.session.doc.pending().unwrap().id();
    settle(&mut rt, "histogram", |s| {
        s.curve_histogram_for(id).is_some()
    });
    let reference = |rt: &Rt| {
        let s = &rt.state;
        let eng = s.engine.get().unwrap();
        let rec = s.session.doc.rec_with(id, eng.registry()).unwrap();
        let input = prism_core::render::InputInItsFrame(id);
        let long = eng
            .render_size_of(
                Caller::Plan,
                rec,
                RenderRequest::full(RenderScale::SOURCE),
                input,
            )
            .unwrap()
            .long_edge() as f32;
        let req = RenderRequest::full(RenderScale::new(
            (crate::curve_histograms::HISTOGRAM_LONG_EDGE / long).min(1.0),
        ))
        .develop_at(RenderScale::new((PREVIEW_LONG_EDGE / long).min(1.0)));
        let (px, _) = eng
            .render(
                rec,
                &Render::preview(req, prism_core::render::NEVER_STALE),
                input,
            )
            .unwrap();
        let ((_, m), _) = eng
            .render(
                rec,
                &Render::preview(req, prism_core::render::NEVER_STALE),
                Coverage(mask),
            )
            .unwrap();
        assert_eq!(m.len(), px.data.len());
        let whole = vec![1.0; m.len()];
        (
            weighted_luma(&px.data, &m, &rec.working()),
            weighted_luma(&px.data, &whole, &rec.working()),
        )
    };
    let hist = rt.state.curve_histogram_for(id).unwrap().luma.clone();
    let (masked, whole) = reference(&rt);
    assert!(
        distance(&hist, &masked) < 1e-3,
        "the mask-weighted histogram"
    );
    assert!(distance(&hist, &whole) > 1.0, "not the whole image's");

    rt.update(|s, _| {
        s.apply(Change::COMPLETED, |rec| {
            rec.find_mask_stack_mut(mask).unwrap().mask.invert = true;
        });
    });
    settle(&mut rt, "the inverted mask's histogram", |s| {
        idle(s) && s.curve_histogram_for(id).is_some_and(|h| h.luma != hist)
    });
    let inverted = rt.state.curve_histogram_for(id).unwrap().luma.clone();
    let (masked, _) = reference(&rt);
    assert!(distance(&inverted, &masked) < 1e-3);
    assert!(distance(&inverted, &hist) > 1.0);
}

fn radial(eng: &Engine, rec: &mut EditRecord, center: [f32; 2], r: f32) -> MaskLayer {
    let def = eng
        .registry()
        .tool(&ToolId::new("bitmvk.mask.radial"))
        .unwrap()
        .clone();
    let mut source = rec.instance(&def);
    let mut p = source.params_checked_on_drop(eng.registry());
    p.set("center", ParamValue::Point(Pt::new(center[0], center[1])));
    p.set("radius_x", ParamValue::Float(r));
    p.set("radius_y", ParamValue::Float(r));
    drop(p);
    MaskLayer {
        source,
        combine: Combine::Add,
        density: 1.0,
        invert: false,
    }
}

fn mask_of_layer(rec: &mut EditRecord, l: MaskLayer, entries: Vec<StackEntry>) -> MaskStack {
    rec.mask_stack(
        "Mask",
        Mask {
            layers: vec![l],
            ..Mask::default()
        },
    )
    .with_entries(entries)
}

fn masked_luma(
    eng: &Engine,
    rec: &EditRecord,
    curve: &Instance,
    masks: &[InstanceId],
) -> (Vec<f32>, Vec<f32>, Vec<f32>) {
    let hist = crate::curve_histograms::render_curve_histogram(
        eng,
        rec,
        curve,
        crate::fit_size::FitRoom::UNMEASURED,
        false,
        prism_core::render::NEVER_STALE,
        &crate::readback::OffTheUiThread::checked_by_a_test(),
    )
    .unwrap();
    let input = prism_core::render::InputInItsFrame(curve.id());
    let long = eng
        .render_size_of(
            Caller::Plan,
            rec,
            RenderRequest::full(RenderScale::SOURCE),
            input,
        )
        .unwrap()
        .long_edge() as f32;
    let req = RenderRequest::full(RenderScale::new(
        (crate::curve_histograms::HISTOGRAM_LONG_EDGE / long).min(1.0),
    ))
    .develop_at(RenderScale::new((PREVIEW_LONG_EDGE / long).min(1.0)));
    let (px, _) = eng
        .render(
            rec,
            &Render::preview(req, prism_core::render::NEVER_STALE),
            input,
        )
        .unwrap();
    let mut w = vec![1.0f32; px.data.len()];
    for &id in masks {
        let in_its_frame = prism_core::render::CoverageInItsFrame(id);
        let ((_, m), _) = eng
            .render(
                rec,
                &Render::preview(req, prism_core::render::NEVER_STALE),
                in_its_frame,
            )
            .unwrap();
        assert_eq!(m.len(), w.len());
        w.iter_mut().zip(&m).for_each(|(w, m)| *w *= m);
    }
    let whole = vec![1.0; w.len()];
    (
        hist.luma,
        weighted_luma(&px.data, &w, &rec.working()),
        weighted_luma(&px.data, &whole, &rec.working()),
    )
}

fn curve_instance(eng: &Engine, rec: &mut EditRecord) -> Instance {
    let def = eng
        .registry()
        .tool(&ToolId::new("bitmvk.tone_curve"))
        .unwrap()
        .clone();
    rec.instance(&def)
}

#[test]
fn nested_masks_weight_a_histogram_by_their_product() {
    let rt = opened();
    let eng = rt.state.engine.cloned().unwrap();
    let mut rec = rt.state.session.doc.rec().cloned().unwrap();
    let curve = curve_instance(&eng, &mut rec);
    let (a, b) = (
        radial(&eng, &mut rec, [0.35, 0.5], 0.4),
        radial(&eng, &mut rec, [0.65, 0.5], 0.4),
    );
    let inner = mask_of_layer(&mut rec, b, vec![StackEntry::Tool(curve.clone())]);
    let outer = mask_of_layer(&mut rec, a, vec![StackEntry::Masked(inner.clone())]);
    let (outer_id, inner_id) = (outer.id(), inner.id());
    rec.edit(eng.registry(), |rec| {
        rec.set_stack(vec![StackEntry::Masked(outer)])
    });
    let (hist, both, whole) = masked_luma(&eng, &rec, &curve, &[outer_id, inner_id]);
    assert!(distance(&hist, &both) < 1e-3, "the product of both masks");
    let (_, only_inner, _) = masked_luma(&eng, &rec, &curve, &[inner_id]);
    let (_, only_outer, _) = masked_luma(&eng, &rec, &curve, &[outer_id]);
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
    let eng = rt.state.engine.cloned().unwrap();
    let mut rec = rt.state.session.doc.rec().cloned().unwrap();
    let curve = curve_instance(&eng, &mut rec);
    let l = radial(&eng, &mut rec, [0.4, 0.5], 0.3);
    let m = mask_of_layer(&mut rec, l, vec![StackEntry::Tool(curve.clone())]);
    let mask = m.id();
    let def = eng
        .registry()
        .tool(&ToolId::new("bitmvk.geometry"))
        .unwrap()
        .clone();
    let geometry = rec.instance(&def);
    let gid = geometry.id();
    rec.edit(eng.registry(), |rec| {
        rec.set_stack(vec![StackEntry::Masked(m), StackEntry::Tool(geometry)])
    });
    eng.set_param(
        Caller::Gesture,
        &mut rec,
        gid,
        param_path!("crop.rect"),
        ParamValue::Rect(Rect::new(Pt::new(10.0, 10.0), Pt::new(70.0, 80.0))),
    )
    .unwrap();
    let (hist, masked, whole) = masked_luma(&eng, &rec, &curve, &[mask]);
    assert!(
        distance(&hist, &masked) < 1e-3,
        "weighted in the frame the curve sees"
    );
    assert!(distance(&hist, &whole) > 1.0);
    let req = RenderRequest::full(RenderScale::new(0.5));
    let cropped = eng
        .render(
            &rec,
            &Render::preview(req, prism_core::render::NEVER_STALE),
            Coverage(mask),
        )
        .unwrap()
        .0
        .0;
    let in_its_frame = prism_core::render::CoverageInItsFrame(mask);
    let uncropped = eng
        .render(
            &rec,
            &Render::preview(req, prism_core::render::NEVER_STALE),
            in_its_frame,
        )
        .unwrap()
        .0
        .0;
    assert_ne!((cropped.w, cropped.h), (uncropped.w, uncropped.h));
}

#[test]
fn a_frame_changing_tool_inside_a_mask_is_refused_so_no_mask_weight_reads_another_frame() {
    let rt = opened();
    let eng = rt.state.engine.cloned().unwrap();
    let mut rec = rt.state.session.doc.rec().cloned().unwrap();
    let curve = curve_instance(&eng, &mut rec);
    let def = eng
        .registry()
        .tool(&ToolId::new("bitmvk.geometry"))
        .unwrap()
        .clone();
    let geometry = rec.instance(&def);
    let (a, b) = (
        radial(&eng, &mut rec, [0.35, 0.5], 0.4),
        radial(&eng, &mut rec, [0.65, 0.5], 0.4),
    );
    let inner = mask_of_layer(&mut rec, b, vec![StackEntry::Tool(curve.clone())]);
    let outer = mask_of_layer(
        &mut rec,
        a,
        vec![StackEntry::Tool(geometry), StackEntry::Masked(inner)],
    );
    rec.edit(eng.registry(), |rec| {
        rec.set_stack(vec![StackEntry::Masked(outer)])
    });
    let refused = eng.validate(&rec).into_iter().any(|issue| {
        matches!(
            issue,
            prism_core::Issue::Error {
                problem: prism_core::Problem::ChangesFrameInMask(_),
                ..
            }
        )
    });
    assert!(refused, "geometry inside a mask is an error in the record");
    assert!(
        crate::curve_histograms::render_curve_histogram(
            &eng,
            &rec,
            &curve,
            crate::fit_size::FitRoom::UNMEASURED,
            false,
            prism_core::render::NEVER_STALE,
            &crate::readback::OffTheUiThread::checked_by_a_test()
        )
        .is_err()
    );
}

#[test]
fn a_disabled_mask_still_weights_its_histogram() {
    let rt = opened();
    let eng = rt.state.engine.cloned().unwrap();
    let mut rec = rt.state.session.doc.rec().cloned().unwrap();
    let curve = curve_instance(&eng, &mut rec);
    let l = radial(&eng, &mut rec, [0.4, 0.5], 0.3);
    let mut m = mask_of_layer(&mut rec, l, vec![StackEntry::Tool(curve.clone())]);
    m.enabled = false;
    let mask = m.id();
    rec.edit(eng.registry(), |rec| {
        rec.set_stack(vec![StackEntry::Masked(m)])
    });
    let (hist, masked, whole) = masked_luma(&eng, &rec, &curve, &[mask]);
    assert!(distance(&hist, &masked) < 1e-3);
    assert!(distance(&hist, &whole) > 1.0);
}

#[test]
fn another_photo_leaves_mask_mode() {
    let mut rt = opened();
    add(&mut rt, "bitmvk.mask.brush");
    let old = rt.state.masks.shown.unwrap();
    open_via(&mut rt, "other.png", photo_png2());
    settle(&mut rt, "second photo", |s| {
        s.has_preview && idle(s) && s.session.photo.name == "other.png"
    });
    assert!(rt.state.masks.view.is_none());
    assert!(rt.state.masks.pins.is_empty());
    assert_eq!(steps(&rt.state), 0, "a history of its own");
    assert!(rt.state.session.doc.rec().unwrap().stack().is_empty());
    add(&mut rt, "bitmvk.mask.radial");
    let out = OverlayOut {
        key: old,
        edit_rev: crate::document::DrawnVersion::default(),
        img: crate::gpu_image::GpuImage::new(),
    };
    rt.update(|s, _| assert!(!apply_overlay(s, out)));
}

#[test]
fn exports_include_the_mask() {
    let mut rt = opened();
    let eng = rt.state.engine.cloned().unwrap();
    let plain = jpeg_export(&eng, rt.state.session.doc.rec().unwrap());
    add(&mut rt, "bitmvk.mask.radial");
    adjust(&mut rt);
    rt.update(|s, _| {
        let eng = s.engine.cloned().unwrap();
        crate::add_tool(s, &ToolId::new("bitmvk.tone"));
        let id = s.open_committed_tool().unwrap();
        s.apply(Change::COMPLETED, |rec| {
            crate::choose_in_record(
                &eng,
                rec,
                id,
                param_path!("tone.exposure"),
                ParamValue::Float(2.0),
            )
            .unwrap();
        });
    });
    let masked = jpeg_export(&eng, rt.state.session.doc.rec().unwrap());
    let px = |jpeg: &[u8], x, y| {
        image::load_from_memory(jpeg)
            .unwrap()
            .to_rgb8()
            .get_pixel(x, y)
            .0
    };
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
    add(&mut rt, "bitmvk.mask.radial");
    let id = layer_of(&rt.state);
    tap(&mut rt, &crate::tool_panel::keys::toggle_tool(id));
    settled(&mut rt);
    let center = |rt: &Rt| -> Pt {
        rt.state
            .find_instance(id)
            .unwrap()
            .params()
            .at_as(param_path!("center"))
            .unwrap()
    };
    let before = center(&rt);
    let r = photo_rect(&rt);
    let eng = rt.state.engine.cloned().unwrap();
    let handles = mapping_of(&rt.state).handles(&rt.state, &eng, StageRect::of_xywh(r));
    let at = handles.iter().find(|(h, _)| h == "center").unwrap().1;
    drag(&mut rt, (at.x, at.y), (at.x + 40.0, at.y + 10.0));
    settled(&mut rt);
    assert_eq!(center(&rt), before);
}

#[test]
fn losing_the_engine_leaves_mask_mode_and_its_history() {
    let mut rt = opened();
    add_picking(&mut rt, "bitmvk.mask.color");
    assert!(
        has(&rt, crate::eyedropper::keys::INPUT) && steps(&rt.state) == 1,
        "the mask with its layer, as one step"
    );
    rt.update(|s, _| s.engine_lost());
    rt.frame(1.0 / 60.0);
    assert!(rt.state.masks.view.is_none());
    assert!(!has(&rt, crate::eyedropper::keys::INPUT));
    assert_eq!(steps(&rt.state), 0);
    settle(&mut rt, "a new engine", |s| s.engine.get().is_some());
    open_via(&mut rt, "other.png", photo_png2());
    settle(&mut rt, "reopened", |s| s.has_preview && idle(s));
    add(&mut rt, "bitmvk.mask.radial");
}

pub(crate) fn temp_app_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("prism-test-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn subtracting_second_layer(rt: &mut Rt) -> Vec<InstanceId> {
    add(rt, "bitmvk.mask.radial");
    let second = add_layer_of(rt, "bitmvk.mask.linear");
    tap(rt, &crate::masks::keys::combine(second, Combine::Subtract));
    settled(rt);
    layer_ids(&rt.state)
}

fn combines(s: &State) -> Vec<(InstanceId, bool, Combine)> {
    mask_of(s)
        .mask
        .layers
        .iter()
        .map(|l| (l.source.id(), l.source.enabled(), l.combine))
        .collect()
}

fn delete_from_dropdown(rt: &mut Rt, id: InstanceId) {
    tap_off_name(rt, &crate::masks::keys::mask_layer_open(id));
    settled(rt);
    let tool = rt.state.find_instance(id).unwrap().tool().0.clone();
    tap(rt, &crate::tool_panel::keys::instance_dropdown(&tool));
    settled(rt);
    tap(rt, &crate::tool_panel::keys::instance_delete(id));
}

#[test]
fn the_first_layer_warning_asks_before_a_layer_acts_as_add() {
    let mut rt = opened();
    let ids = subtracting_second_layer(&mut rt);
    let before = combines(&rt.state);
    assert_eq!(before[1].2, Combine::Subtract);
    let steps_before = steps(&rt.state);
    let dialog = |rt: &Rt| has(rt, crate::masks::keys::FIRST_LAYER_DIALOG);

    tap(&mut rt, &crate::stack_panel::keys::toggle(ids[1]));
    assert!(!dialog(&rt));
    assert!(!mask_of(&rt.state).mask.layers[1].source.enabled());
    tap(&mut rt, &crate::stack_panel::keys::toggle(ids[1]));
    let steps_before = steps_before + 2;
    assert_eq!(steps(&rt.state), steps_before);

    type Change<'a> = Box<dyn Fn(&mut Rt) + 'a>;
    let changes: [(&str, Change); 3] = [
        (
            "hide",
            Box::new(|rt: &mut Rt| tap(rt, &crate::stack_panel::keys::toggle(ids[0]))),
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
            rt.state.engine.get().unwrap(),
            rt.state.session.doc.rec().unwrap(),
            &mask_of(&rt.state).mask.layers[1].source,
        );
        let message = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(crate::masks::keys::FIRST_LAYER_MESSAGE))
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
        assert_eq!(role(crate::masks::keys::FIRST_LAYER_DIALOG), "dialog");
        assert_eq!(role(crate::masks::keys::FIRST_LAYER_DONT_SHOW), "checkbox");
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

    rt.update(|s, _| s.instance_menu = false);

    tap(&mut rt, &crate::stack_panel::keys::toggle(ids[0]));
    assert!(dialog(&rt));
    escape(&mut rt);
    assert!(!dialog(&rt));
    assert!(rt.state.masks.open(), "Escape only closed the dialog");
    assert_eq!(combines(&rt.state), before);

    for (what, change) in &changes {
        change(&mut rt);
        tap(&mut rt, "first-layer-ok");
        settled(&mut rt);
        assert!(!dialog(&rt));
        let m = mask_of(&rt.state);
        let first_visible = m.mask.layers.iter().find(|l| l.source.enabled()).unwrap();
        assert_eq!(first_visible.source.id(), ids[1], "{what}");
        assert_eq!(first_visible.combine, Combine::Add, "{what}: converted");
        assert_eq!(steps(&rt.state), steps_before + 1, "{what}: one step");
        tap(&mut rt, "undo");
        settled(&mut rt);
        assert_eq!(combines(&rt.state), before, "{what}: undone in one step");
    }
    assert!(!rt.state.app_data.hide_first_layer_warning());
}

#[test]
fn dont_show_again_turns_the_first_layer_warning_off_for_good() {
    let dir = temp_app_dir("first-layer-warning");
    let mut rt = opened();
    rt.update(|s, _| s.app_data = crate::app_data::AppData::load(Some(&dir), &s.wake));
    let ids = subtracting_second_layer(&mut rt);
    let before = combines(&rt.state);
    let checked = |rt: &Rt| confirm_of(&rt.state).map(|c| c.dont_show);

    tap(&mut rt, &crate::stack_panel::keys::toggle(ids[0]));
    assert_eq!(checked(&rt), Some(false));
    tap(&mut rt, crate::masks::keys::FIRST_LAYER_DONT_SHOW);
    assert_eq!(checked(&rt), Some(true));
    tap(&mut rt, crate::masks::keys::FIRST_LAYER_DONT_SHOW);
    assert_eq!(checked(&rt), Some(false), "it toggles");
    tap(&mut rt, crate::masks::keys::FIRST_LAYER_DONT_SHOW);
    tap(&mut rt, "first-layer-cancel");
    assert_eq!(combines(&rt.state), before);
    assert!(
        !rt.state.app_data.hide_first_layer_warning(),
        "Cancel keeps the warning"
    );

    tap(&mut rt, &crate::stack_panel::keys::toggle(ids[0]));
    assert_eq!(checked(&rt), Some(false), "the box starts unchecked");
    tap(&mut rt, crate::masks::keys::FIRST_LAYER_DONT_SHOW);
    tap(&mut rt, "first-layer-ok");
    settled(&mut rt);
    assert!(!mask_of(&rt.state).mask.layers[0].source.enabled());
    assert!(rt.state.app_data.hide_first_layer_warning());
    assert!(
        rt.state.data_on_disk().hide_first_layer_warning(),
        "persisted"
    );

    tap(&mut rt, "undo");
    settled(&mut rt);
    delete_from_dropdown(&mut rt, ids[0]);
    assert!(confirm_of(&rt.state).is_none());
    assert_eq!(layer_ids(&rt.state), [ids[1]]);
    assert_eq!(mask_of(&rt.state).mask.layers[0].combine, Combine::Add);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn first_layer_warning_tracks_only_new_first_enabled_layer() {
    let three = |rt: &mut Rt, combines: [Combine; 3]| -> Vec<InstanceId> {
        add(rt, "bitmvk.mask.brush");
        add_layer_of(rt, "bitmvk.mask.radial");
        add_layer_of(rt, "bitmvk.mask.linear");
        rt.update(|s, _| {
            let id = s.masks.open_mask().unwrap();
            crate::app_tests::edit_behind_the_apps_back(
                s.session.doc.record_behind_the_apps_back(),
                |rec| {
                    let m = rec.find_mask_stack_mut(id).unwrap();
                    m.mask.layers[0].source.set_enabled(false);
                    for (l, c) in m.mask.layers.iter_mut().zip(combines) {
                        l.combine = c;
                    }
                },
            );
        });
        settled(rt);
        layer_ids(&rt.state)
    };
    let mut rt = opened();
    let ids = three(&mut rt, [Combine::Subtract, Combine::Add, Combine::Add]);
    rt.update(|s, _| delete_layer(s, ids[1]));
    rt.frame(1.0 / 60.0);
    assert!(
        !has(&rt, crate::masks::keys::FIRST_LAYER_DIALOG),
        "next visible is already Add"
    );
    assert_eq!(layer_ids(&rt.state), [ids[0], ids[2]]);
    assert_eq!(
        mask_of(&rt.state).mask.layers[0].combine,
        Combine::Subtract,
        "hidden index-0 layer is left alone"
    );

    let mut rt = opened();
    let ids = three(
        &mut rt,
        [Combine::Subtract, Combine::Add, Combine::Subtract],
    );
    rt.update(|s, _| delete_layer(s, ids[1]));
    rt.frame(1.0 / 60.0);
    assert!(has(&rt, crate::masks::keys::FIRST_LAYER_DIALOG));
    assert_eq!(
        confirm_of(&rt.state).map(|c| c.layer.as_str()),
        Some("Linear Gradient")
    );
    tap(&mut rt, "first-layer-ok");
    settled(&mut rt);
    assert_eq!(layer_ids(&rt.state), [ids[0], ids[2]]);
    assert_eq!(mask_of(&rt.state).mask.layers[0].combine, Combine::Subtract);
    assert_eq!(mask_of(&rt.state).mask.layers[1].combine, Combine::Add);

    let mut rt = opened();
    add(&mut rt, "bitmvk.mask.radial");
    add_layer_of(&mut rt, "bitmvk.mask.linear");
    let ids = layer_ids(&rt.state);
    rt.update(|s, _| {
        let id = s.masks.open_mask().unwrap();
        crate::app_tests::edit_behind_the_apps_back(
            s.session.doc.record_behind_the_apps_back(),
            |rec| {
                let m = rec.find_mask_stack_mut(id).unwrap();
                m.mask.layers[0].combine = Combine::Subtract;
                m.mask.layers[1].combine = Combine::Add;
            },
        );
    });
    rt.update(|s, _| delete_layer(s, ids[1]));
    rt.frame(1.0 / 60.0);
    assert!(
        !has(&rt, crate::masks::keys::FIRST_LAYER_DIALOG),
        "first enabled layer did not change"
    );

    let mut rt = opened();
    let ids = subtracting_second_layer(&mut rt);
    tap(&mut rt, &crate::stack_panel::keys::toggle(ids[0]));
    assert!(confirm_of(&rt.state).is_some());
    rt.update(|s, _| {
        leave(s);
    });
    assert!(confirm_of(&rt.state).is_none());
}

#[test]
fn the_mask_header_is_its_own_and_fits_a_narrow_phone() {
    let mut rt = crate::app_tests::opened_at((320.0, 700.0));
    let editor = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("library"))
        .is_some();
    assert!(editor);
    add(&mut rt, "bitmvk.mask.radial");
    let title = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(crate::masks::keys::MASK_TITLE))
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
            if *key != crate::masks::keys::MASK_TITLE {
                assert!(w >= 48.0 && h >= 48.0, "{key} {w}×{h}");
            }
            right = x + w;
        }
        assert!(right <= 320.5, "{keys:?} end at {right}");
    };
    let keys = [
        crate::masks::keys::MASK_TITLE,
        "undo",
        "redo",
        "mask-overlay-toggle",
        "mask-done",
    ];
    check(&rt, &keys);
    adjust(&mut rt);
    rt.frame(1.0);
    check(
        &rt,
        &[
            crate::masks::keys::MASK_TITLE,
            "undo",
            "redo",
            "mask-overlay-toggle",
            "mask-done",
        ],
    );
    let b = element_rect(&rt, "stack");
    let row = element_rect(&rt, crate::tool_row::keys::TOOL_ROW);
    assert!(
        b[1] >= row[1] && b[0] >= 0.0 && b[0] + b[2] <= 320.5,
        "{b:?} in {row:?}"
    );
    assert!(
        element_rect(&rt, crate::masks::keys::MASK_HEADER)[1] < 0.5,
        "the header stays at the top; the rail spans the window under the tool row"
    );
    assert_rail_spans_the_window(&rt);
}

fn rail_rects(rt: &Rt, masks: &[InstanceId]) -> Vec<[f32; 4]> {
    masks
        .iter()
        .map(|m| crate::masks::keys::mask_thumb(*m))
        .chain([crate::masks::keys::MASK_NEW.to_string()])
        .map(|k| element_rect(rt, &k))
        .collect()
}

fn in_strip(rt: &Rt, id: InstanceId) -> bool {
    let strip = element_rect(rt, RAIL_LIST);
    let item = element_rect(rt, &crate::masks::keys::mask_thumb(id));
    item[0] >= strip[0] - 0.5 && item[0] + item[2] <= strip[0] + strip[2] + 0.5
}

fn until_in_strip(rt: &mut Rt, id: InstanceId) {
    for _ in 0..300 {
        if in_strip(rt, id) {
            return;
        }
        rt.frame(1.0 / 60.0);
    }
    panic!("mask {id:?} never scrolled into view");
}

#[test]
fn the_rail_sits_under_the_tool_row_and_the_layers_panel_covers_the_row() {
    for size in [(390.0, 844.0), (320.0, 700.0)] {
        let mut rt = opened_at(size);
        add(&mut rt, "bitmvk.mask.radial");
        for _ in 0..5 {
            add_layer_of(&mut rt, "bitmvk.mask.linear");
        }
        let mask = rt.state.masks.open_mask().unwrap();
        adjust(&mut rt);
        settled(&mut rt);
        rt.frame(1.0);
        let rail = element_rect(&rt, crate::masks::keys::MASK_RAIL_HOST);
        let row = element_rect(&rt, crate::tool_row::keys::TOOL_ROW);
        assert!((rail[3] - RAIL_H).abs() < 0.5, "{size:?}: {rail:?}");
        assert!(
            (row[1] + row[3] - rail[1]).abs() < 0.5,
            "{size:?}: {row:?} on {rail:?}"
        );
        assert!(
            (rail[1] + rail[3] - size.1).abs() < 0.5,
            "{size:?}: {rail:?}"
        );
        assert_rail_spans_the_window(&rt);
        assert!(
            !has(&rt, "mask-layers-button") && !has(&rt, "mask-layer-count"),
            "left to right: the selected mask, then +. No Layers button"
        );
        let item = element_rect(&rt, &crate::masks::keys::mask_thumb(mask));
        let body = element_rect(&rt, CURRENT);
        let new = element_rect(&rt, crate::masks::keys::MASK_NEW);
        let mut right = rail[0];
        for r in [body, new] {
            assert!(r[0] >= right - 0.5, "{size:?}: {r:?} overlaps");
            assert!(r[1] >= rail[1] - 0.5 && r[1] + r[3] <= rail[1] + rail[3] + 0.5);
            right = r[0] + r[2];
        }
        assert!(
            right <= rail[0] + rail[2] + 0.5,
            "{size:?}: + ends at {right}"
        );
        assert!(body[0] >= item[0] - 0.5 && body[0] + body[2] <= item[0] + item[2] + 0.5);
        assert!(body[2] >= 48.0 && body[3] >= 48.0, "{size:?}: {body:?}");
        assert_eq!(thumb_label(&rt, CURRENT), "Mask 1, layers");
        assert!(
            !has(&rt, "tool-layers"),
            "stack leads the tool row, Layers no longer in it"
        );
        let stack = element_rect(&rt, "stack");
        let cells: Vec<f32> = rt
            .elements()
            .into_iter()
            .filter(|e| !e.exiting && e.rect[1] >= row[1] - 1.0 && e.rect[1] < rail[1])
            .filter(|e| {
                e.key
                    .as_deref()
                    .is_some_and(|k| k.starts_with("tool-") && k != crate::tool_row::keys::TOOL_ROW)
            })
            .map(|e| e.rect[0])
            .collect();
        assert!(
            !cells.is_empty() && cells.iter().all(|x| *x > stack[0]),
            "{size:?}"
        );

        tap(&mut rt, CURRENT);
        settled(&mut rt);
        rt.frame(1.0);
        assert!(layers_open(&rt.state) && has(&rt, crate::masks::keys::MASK_LAYERS_HEADER));
        assert!(
            !has(&rt, crate::tool_row::keys::TOOL_ROW) && !has(&rt, "tool-bitmvk.tone"),
            "{size:?}"
        );
        assert_eq!(
            element_rect(&rt, crate::masks::keys::MASK_RAIL_HOST),
            rail,
            "{size:?}"
        );
        let shell = element_rect(&rt, crate::chrome::keys::PANEL_SHELL);
        assert!(
            (shell[1] + shell[3] - rail[1]).abs() < 0.5,
            "{size:?}: {shell:?}"
        );
        assert!(
            shell[3] <= (size.1 / 3.0).floor() + crate::TOOL_ROW_H + 0.5,
            "it may take the tool row's room on top of a panel's third of the window"
        );
        let panel = element_rect(&rt, crate::chrome::keys::PANEL);
        let first = layer_ids(&rt.state)[0];
        let name = element_rect(&rt, &crate::rename::keys::rename(first));
        assert!(name[2] >= NAME_MIN_W - 0.5, "{size:?}: {name:?}");
        let mut right = name[0] + name[2];
        for key in [
            crate::stack_panel::keys::toggle(first),
            crate::masks::keys::mask_layer_edit(first),
            crate::masks::keys::mask_layer_delete(first),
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
        let mut right = 0.0f32;
        for key in ["mask-hide", "mask-invert", "mask-feather", "mask-actions"] {
            let r = element_rect(&rt, key);
            assert!(r[3] >= 48.0 && r[2] >= 40.0, "{size:?}: {key} {r:?}");
            assert!(r[0] >= right - 0.5, "{size:?}: {key} overlaps");
            right = r[0] + r[2];
        }
        assert!(
            right <= panel[0] + panel[2] + 0.5,
            "{size:?}: buttons end at {right}"
        );
        let add_row = element_rect(&rt, crate::masks::keys::MASK_ADD_LAYER);
        assert!(add_row[3] >= 48.0, "{size:?}: {add_row:?}");

        tap(&mut rt, CURRENT);
        settled(&mut rt);
        rt.frame(1.0);
        assert_eq!(crate::panel_view(&rt.state), PanelView::Hidden);
        assert_eq!(
            element_rect(&rt, crate::tool_row::keys::TOOL_ROW),
            row,
            "{size:?}"
        );
    }

    let mut rt = opened_at((320.0, 700.0));
    let masks: Vec<InstanceId> = (0..6).map(|_| new_mask(&mut rt)).collect();
    adjust(&mut rt);
    settled(&mut rt);
    rt.frame(1.0);
    let strip = element_rect(&rt, RAIL_LIST);
    let rail = element_rect(&rt, crate::masks::keys::MASK_RAIL);
    let new = element_rect(&rt, crate::masks::keys::MASK_NEW);
    assert!(
        (new[0] + new[2] - (rail[0] + rail[2] - BAR_PAD)).abs() < 0.5,
        "{new:?}"
    );
    until_in_strip(&mut rt, masks[5]);
    let first = element_rect(&rt, &crate::masks::keys::mask_thumb(masks[0]));
    assert!(
        first[0] < strip[0] - 0.5,
        "the first ones scrolled off: {first:?}"
    );
    rt.wheel_xy(
        strip[0] + strip[2] * 0.5,
        strip[1] + strip[3] * 0.5,
        400.0,
        0.0,
    );
    rt.frame(1.0);
    let scrolled = element_rect(&rt, &crate::masks::keys::mask_thumb(masks[0]));
    assert!(
        scrolled[0] > first[0] + 10.0,
        "the strip scrolled: {first:?} {scrolled:?}"
    );
    assert_eq!(element_rect(&rt, crate::masks::keys::MASK_NEW), new);

    let before = rail_rects(&rt, &masks[..1]);
    tap(&mut rt, &crate::masks::keys::mask_thumb(masks[0]));
    settled(&mut rt);
    rt.frame(1.0);
    assert_eq!(rt.state.masks.open_mask(), Some(masks[0]));
    assert!((rail_rects(&rt, &masks[..1])[0][0] - before[0][0]).abs() < 0.5);
}

#[test]
fn selecting_a_mask_keeps_the_rails_order_and_expands_it_in_place() {
    for size in [(390.0, 844.0), (320.0, 700.0)] {
        let mut rt = opened_at(size);
        let masks: Vec<InstanceId> = (0..3).map(|_| new_mask(&mut rt)).collect();
        adjust(&mut rt);
        for &id in masks.iter().chain([&masks[0], &masks[2]]) {
            if rt.state.masks.open_mask() != Some(id) {
                tap(&mut rt, &crate::masks::keys::mask_thumb(id));
            }
            settled(&mut rt);
            rt.frame(1.0);
            assert_eq!(rt.state.masks.open_mask(), Some(id), "{size:?}");
            let order = rt.state.session.doc.rec().unwrap();
            let in_stack: Vec<InstanceId> = top_masks(order).map(|m| m.id()).collect();
            assert_eq!(in_stack, masks, "selecting moves nothing in the stack");
            let rects = rail_rects(&rt, &masks);
            for w in rects.windows(2) {
                assert!(w[1][0] >= w[0][0] + w[0][2] - 0.5, "{size:?}: {rects:?}");
            }
            let name = rt.state.mask_names().title(id).to_string();
            assert_eq!(thumb_label(&rt, CURRENT), format!("{name}, layers"));
            let rail = element_rect(&rt, crate::masks::keys::MASK_RAIL);
            let item = element_rect(&rt, &crate::masks::keys::mask_thumb(id));
            assert!((item[3] - THUMB).abs() < 0.5, "{item:?}");
            assert!(item[2] > THUMB, "{size:?}: expanded: {item:?}");
            let (above, below) = (item[1] - rail[1], rail[1] + rail[3] - item[1] - item[3]);
            assert!((above - BAR_PAD).abs() < 0.5, "{size:?}: {above}");
            assert!((above - below).abs() < 1.5, "{size:?}: {above} vs {below}");
            let drawn = rt
                .elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some(crate::masks::keys::mask_thumb(id).as_str()))
                .unwrap();
            assert!(
                drawn.fill.a > 0.0 && drawn.border_color.is_some(),
                "filled and ringed"
            );
            assert!(has(&rt, &crate::masks::keys::mask_current_name(id)));
            for &other in masks.iter().filter(|o| **o != id) {
                let t = element_rect(&rt, &crate::masks::keys::mask_thumb(other));
                assert!(
                    (t[2] - THUMB).abs() < 0.5 && (t[3] - THUMB).abs() < 0.5,
                    "{t:?}"
                );
                assert!(
                    (t[1] - item[1]).abs() < 0.5,
                    "{size:?}: level with the selected"
                );
                assert!(!has(&rt, &crate::masks::keys::mask_current_name(other)));
                let name = rt.state.mask_names().title(other).to_string();
                assert_eq!(
                    thumb_label(&rt, &crate::masks::keys::mask_thumb(other)),
                    name
                );
                let icon = element_rect(&rt, &crate::masks::keys::mask_thumb_icon(other));
                let (l, r) = (icon[0] - t[0], t[0] + t[2] - icon[0] - icon[2]);
                assert!((l - r).abs() < 0.5, "{size:?}: icon {l} vs {r}");
            }
        }
    }

    let mut rt = opened_at((320.0, 700.0));
    enter_mode(&mut rt);
    let tool = ToolId::new("bitmvk.mask.radial");
    rt.update(|s, _| {
        for _ in 0..12 {
            create_mask(s, &tool);
        }
    });
    settled(&mut rt);
    let ids: Vec<InstanceId> = top_masks(rt.state.session.doc.rec().unwrap())
        .map(|m| m.id())
        .collect();
    for (i, id) in ids.iter().enumerate() {
        rt.update(|s, _| select_mask(s, Some(*id)));
        rt.frame(1.0 / 60.0);
        rt.frame(1.0);
        let key = crate::masks::keys::mask_current_name(*id);
        let e = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key.as_str()) && !e.exiting)
            .expect("the name");
        assert_eq!(e.text.as_deref(), Some(format!("Mask {}", i + 1).as_str()));
        assert!(!e.text_cut, "Mask {} is cut", i + 1);
        until_in_strip(&mut rt, *id);
    }
}

#[test]
fn the_rail_never_moves_as_layers_opens_and_closes() {
    for size in [(390.0, 844.0), (320.0, 700.0)] {
        let mut rt = opened_at(size);
        let masks: Vec<InstanceId> = (0..5).map(|_| new_mask(&mut rt)).collect();
        tap(&mut rt, &crate::masks::keys::mask_thumb(masks[1]));
        adjust(&mut rt);
        settled(&mut rt);
        rt.frame(1.0);
        let xs = |rt: &Rt| -> Vec<[f32; 2]> {
            rail_rects(rt, &masks)
                .iter()
                .map(|r| [r[0], r[1]])
                .collect()
        };
        let still = xs(&rt);
        let same = |a: &[[f32; 2]], b: &[[f32; 2]]| {
            a.iter()
                .zip(b)
                .all(|(p, q)| (p[0] - q[0]).abs() < 0.5 && (p[1] - q[1]).abs() < 0.5)
        };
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
                if i > 2 && crate::app_tests::stage_settled(&rt.state) && idle(&rt.state) {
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
        press(
            &mut rt,
            &crate::masks::keys::mask_layer_edit(layer),
            "open a layer",
        );
        assert_eq!(crate::panel_view(&rt.state), PanelView::Layer(layer));
        press(&mut rt, CURRENT, "back to Layers");
        assert!(layers_open(&rt.state));
        press(&mut rt, "mask-feather", "open the feather");
        assert!(matches!(
            crate::panel_view(&rt.state),
            PanelView::MaskFeather(_)
        ));
        press(&mut rt, CURRENT, "feather back to Layers");
        assert!(layers_open(&rt.state));
        press(&mut rt, CURRENT, "close Layers");
        assert_eq!(crate::panel_view(&rt.state), PanelView::Hidden);
    }
}

#[test]
fn the_selected_mask_toggles_layers_and_goes_back_from_a_layer_first() {
    let mut rt = opened_at((390.0, 844.0));
    let layer = add(&mut rt, "bitmvk.mask.radial");
    assert_eq!(crate::panel_view(&rt.state), PanelView::Layer(layer));
    tap(&mut rt, CURRENT);
    assert!(
        layers_open(&rt.state),
        "from the layer: back to the Layers stack"
    );
    assert!(!rt.state.masks.layer_selected());
    tap(&mut rt, CURRENT);
    assert_eq!(
        crate::panel_view(&rt.state),
        PanelView::Hidden,
        "again: Layers closes"
    );
    tap(&mut rt, CURRENT);
    assert!(layers_open(&rt.state), "and opens");
    tap_off_name(&mut rt, &crate::masks::keys::mask_layer_open(layer));
    assert_eq!(crate::panel_view(&rt.state), PanelView::Layer(layer));
    escape(&mut rt);
    assert!(layers_open(&rt.state));
    tap(&mut rt, "mask-feather");
    assert!(matches!(
        crate::panel_view(&rt.state),
        PanelView::MaskFeather(_)
    ));
    tap(&mut rt, CURRENT);
    assert!(layers_open(&rt.state), "from the feather: back to Layers");
    long_press(&mut rt, CURRENT);
    assert!(view_of(&rt.state).menu().is_some() && layers_open(&rt.state));
    escape(&mut rt);
    assert!(view_of(&rt.state).menu().is_none() && layers_open(&rt.state));
    tap(&mut rt, CURRENT);
    assert_eq!(crate::panel_view(&rt.state), PanelView::Hidden);
    assert!(rt.state.masks.open());
}

#[test]
fn hiding_a_mask_takes_its_adjustments_off_the_photo() {
    let mut rt = opened();
    let eng = rt.state.engine.cloned().unwrap();
    let plain = jpeg_export(&eng, rt.state.session.doc.rec().unwrap());
    add(&mut rt, "bitmvk.mask.radial");
    adjust(&mut rt);
    rt.update(|s, _| {
        crate::add_tool(s, &ToolId::new("bitmvk.tone"));
        let id = s.open_committed_tool().unwrap();
        crate::set_param(s, id, &exposure(), 2.0, Progress::Completed);
    });
    settled(&mut rt);
    let px = |jpeg: &[u8]| {
        image::load_from_memory(jpeg)
            .unwrap()
            .to_rgb8()
            .get_pixel(160, 105)
            .0
    };
    let masked = jpeg_export(&eng, rt.state.session.doc.rec().unwrap());
    assert!(px(&masked)[1] > px(&plain)[1] + 30);
    tap(&mut rt, "mask-hide");
    settled(&mut rt);
    let hidden = jpeg_export(&eng, rt.state.session.doc.rec().unwrap());
    let (a, b) = (px(&plain), px(&hidden));
    assert!(
        a.iter().zip(b).all(|(a, b)| a.abs_diff(b) < 6),
        "{a:?} {b:?}"
    );
}

#[test]
fn the_type_dialog_fits_a_narrow_phone() {
    let mut rt = opened_at((320.0, 700.0));
    enter_mode(&mut rt);
    tap(&mut rt, crate::masks::keys::MASK_NEW);
    assert_eq!(picker(&rt.state), Some(Picker::Create));
    rt.frame(1.0);
    let keys = (layer_tool_ids(&rt.state).into_iter())
        .chain(AI_LAYER_TYPES.iter().map(|t| t.key.to_string()));
    let cells: Vec<[f32; 4]> = keys
        .map(|k| element_rect(&rt, &crate::masks::keys::mask_type(&k)))
        .collect();
    assert_eq!(cells.len(), 7);
    for (i, r) in cells.iter().enumerate() {
        assert!(r[0] >= 0.0 && r[0] + r[2] <= 320.0, "{r:?}");
        assert_eq!(r[2], cells[0][2], "every cell alike");
        assert_eq!(r[1], cells[i / 4 * 4][1], "{i}");
        assert_eq!(r[0], cells[i % 4][0], "{i}");
    }
    assert!(cells[4][1] > cells[0][1], "a second row");
}

#[test]
fn the_selected_mask_toggles_the_layers_level_without_a_flash() {
    let mut rt = opened_at((390.0, 844.0));
    let first = new_mask(&mut rt);
    let second = new_mask(&mut rt);
    let edits = steps(&rt.state);
    tap(&mut rt, &crate::masks::keys::mask_thumb(first));
    settled(&mut rt);
    assert_eq!(rt.state.masks.open_mask(), Some(first));
    rt.frame(FLASH_SECS + 0.5);
    settled(&mut rt);
    let no_flash = |rt: &Rt, what: &str| {
        assert!(view_of(&rt.state).flash == Flash::Off, "{what}");
        assert!(!overlay_on(&rt.state), "{what}");
    };
    let lit = |rt: &Rt| {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(CURRENT) && !e.exiting)
            .is_some_and(|e| e.fill.a > 0.0)
    };
    no_flash(&rt, "the selection's flash is over");
    assert!(
        layers_open(&rt.state) && lit(&rt),
        "another mask's selection keeps the Layers level it had: the layer's panel, as Layers"
    );
    tap(&mut rt, CURRENT);
    no_flash(&rt, "closing");
    settled(&mut rt);
    rt.frame(1.0);
    assert!(
        !layers_open(&rt.state) && !lit(&rt),
        "open: the tap closes Layers"
    );
    assert!(has(&rt, "tool-bitmvk.tone"), "the tools are back");
    tap(&mut rt, CURRENT);
    no_flash(&rt, "opening");
    settled(&mut rt);
    rt.frame(1.0);
    assert!(
        layers_open(&rt.state) && lit(&rt),
        "closed: the tap opens Layers"
    );

    long_press(&mut rt, CURRENT);
    assert_eq!(view_of(&rt.state).menu(), Some(first));
    assert!(layers_open(&rt.state));
    escape(&mut rt);
    rt.frame(1.0);

    tap(&mut rt, "tool-bitmvk.tone");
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
    assert!(
        !has(&rt, crate::tool_row::keys::TOOL_ROW),
        "a layer's panel covers the tools: {view:?}"
    );
    assert!(lit(&rt), "the mask is lit for a layer's panel: {view:?}");
    tap(&mut rt, CURRENT);
    assert!(layers_open(&rt.state), "from a layer: back to Layers");
    assert!(
        view_of(&rt.state).flash != Flash::Off,
        "back from a layer flashes, as Back"
    );
    overlay_landed(&mut rt);
    rt.frame(FLASH_SECS + 0.05);
    rt.frame(1.0 / 60.0);
    no_flash(&rt, "the flash from the layer is over");
    tap(&mut rt, CURRENT);
    assert_eq!(crate::panel_view(&rt.state), PanelView::Hidden);
    assert_eq!(rt.state.masks.adjusted(), Some(first));
    assert!(has(&rt, crate::tool_row::keys::TOOL_ROW));
    no_flash(&rt, "closing Layers");
    assert_eq!(steps(&rt.state), edits, "no edit");

    tap(&mut rt, &crate::masks::keys::mask_thumb(second));
    settled(&mut rt);
    assert_eq!(rt.state.masks.open_mask(), Some(second));
}

#[test]
fn a_selected_layers_panel_covers_the_tool_row_and_back_returns_to_its_mask() {
    let mut rt = opened_at((390.0, 844.0));
    add(&mut rt, "bitmvk.mask.brush");
    settled(&mut rt);
    rt.frame(1.0);
    assert!(rt.state.masks.layer_selected());
    assert!(!has(&rt, crate::tool_row::keys::TOOL_ROW) && has(&rt, CURRENT));
    assert_rail_spans_the_window(&rt);
    let id = layer_of(&rt.state);
    let panel = element_rect(&rt, &crate::masks::keys::panel_layer(id));
    let shell = element_rect(&rt, crate::chrome::keys::PANEL_SHELL);
    let rail = element_rect(&rt, crate::masks::keys::MASK_RAIL_HOST);
    assert!(
        shell[3] <= (844.0_f32 / 3.0).floor() + crate::TOOL_ROW_H + 0.5,
        "{shell:?}"
    );
    assert!(
        (shell[1] + shell[3] - rail[1]).abs() < 0.5,
        "{shell:?} {rail:?}"
    );
    assert!(panel[2] > 0.0);
    let mask = rt.state.masks.open_mask().expect("a mask");

    escape(&mut rt);
    settled(&mut rt);
    rt.frame(1.0);
    assert!(rt.state.masks.open(), "Back stays in Mask mode");
    assert_eq!(rt.state.masks.adjusted(), Some(mask));
    assert!(layers_open(&rt.state), "the Layers panel");
    assert!(
        !has(&rt, crate::tool_row::keys::TOOL_ROW),
        "Layers covers the tools too"
    );
    escape(&mut rt);
    settled(&mut rt);
    assert!(rt.state.masks.open(), "Back closes the Layers panel");
    assert_eq!(crate::panel_view(&rt.state), PanelView::Hidden);
    assert!(has(&rt, "tool-bitmvk.tone"), "the tool row is back");
    escape(&mut rt);
    assert!(!rt.state.masks.open(), "then Back leaves Mask mode");
}

#[test]
fn a_mask_mode_modal_replaces_the_one_open_before_it_and_keeps_the_panel_under_it() {
    let mut rt = opened_at((390.0, 844.0));
    let mask = new_mask(&mut rt);
    adjust(&mut rt);
    open_layers(&mut rt);
    rt.update(|s, _| open_menu(s, mask));
    rt.update(|s, _| open_picker(s, Picker::Join));
    rt.frame(1.0 / 60.0);
    assert_eq!(
        view_of(&rt.state).menu(),
        None,
        "the picker replaced the menu"
    );
    assert_eq!(picker(&rt.state), Some(Picker::Join));
    assert!(
        layers_open(&rt.state),
        "the Layers panel stays under the modal"
    );
    escape(&mut rt);
    settled(&mut rt);
    assert_eq!(picker(&rt.state), None);
    assert!(layers_open(&rt.state), "Escape closed only the modal");
}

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

    open_layers(&mut rt);
    rt.update(|s, _| open_menu(s, mask));
    rt.frame(1.0 / 60.0);
    assert!(has(&rt, crate::masks::keys::MASK_MENU));
    back(&mut rt, "menu");
    assert!(view_of(&rt.state).menu().is_none());
    assert!(layers_open(&rt.state), "the menu only");
    back(&mut rt, "Layers");
    assert_eq!(crate::panel_view(&rt.state), PanelView::Hidden);

    tap(&mut rt, crate::masks::keys::MASK_NEW);
    settled(&mut rt);
    assert!(view_of(&rt.state).picker().is_some());
    back(&mut rt, "type dialog");
    assert!(view_of(&rt.state).picker().is_none());
    assert_eq!(crate::panel_view(&rt.state), PanelView::Hidden);

    tap(&mut rt, "tool-bitmvk.tone");
    settled(&mut rt);
    rt.update(|s, _| s.instance_menu = true);
    back(&mut rt, "tool menu");
    assert!(!rt.state.instance_menu);
    assert!(matches!(crate::panel_view(&rt.state), PanelView::Tool(_)));
    back(&mut rt, "tool panel");
    assert_eq!(crate::panel_view(&rt.state), PanelView::Hidden);
    for (cell, view) in [
        ("stack", PanelView::Stack),
        (crate::tool_row::keys::ALL_TOOLS, PanelView::Tools),
    ] {
        tap(&mut rt, cell);
        settled(&mut rt);
        assert_eq!(crate::panel_view(&rt.state), view);
        back(&mut rt, cell);
        assert_eq!(crate::panel_view(&rt.state), PanelView::Hidden, "{cell}");
    }

    let layer = layer_ids(&rt.state)[0];
    rt.update(|s, _| select_layer(s, layer));
    settled(&mut rt);
    back(&mut rt, "layer");
    assert!(layers_open(&rt.state));
    back(&mut rt, "Layers");

    escape(&mut rt);
    assert!(!rt.state.masks.open(), "nothing open: Back leaves");
}

fn layer_sliders(s: &State, id: InstanceId) -> Vec<String> {
    let inst = s.find_instance(id).unwrap();
    let def = s
        .engine
        .get()
        .unwrap()
        .registry()
        .tool(inst.tool())
        .unwrap();
    def.params
        .iter()
        .filter(|p| !p.hidden && matches!(p.kind, ParamKind::Float { .. }))
        .map(|p| crate::param_key(id, &ParamPath::key(&p.key)))
        .chain([crate::param_key(id, &Field::Density)])
        .collect()
}

#[test]
fn layer_panels_size_to_their_rows_and_pack_sliders_to_fit() {
    let mut fitting = Vec::new();
    for size in [(390.0_f32, 844.0_f32), (360.0, 640.0), (320.0, 700.0)] {
        for tool in [
            "bitmvk.mask.brush",
            "bitmvk.mask.radial",
            "bitmvk.mask.linear",
            "bitmvk.mask.color",
        ] {
            let mut rt = opened_at(size);
            let id = add(&mut rt, tool);
            if layer_panel_fits(&mut rt, id, size) {
                fitting.push((size.1, tool));
            }
        }
    }
    assert_eq!(
        fitting,
        [
            (844.0, "bitmvk.mask.radial"),
            (844.0, "bitmvk.mask.linear"),
            (640.0, "bitmvk.mask.linear"),
            (700.0, "bitmvk.mask.linear"),
        ],
        "the panels whose rows all show without scrolling"
    );
}

#[test]
fn later_layer_panels_size_to_their_rows_and_pack_sliders_to_fit() {
    let mut fitting = Vec::new();
    for size in [(390.0_f32, 844.0_f32), (360.0, 640.0)] {
        let mut rt = opened_at(size);
        add(&mut rt, "bitmvk.mask.linear");
        for tool in ["bitmvk.mask.brush", "bitmvk.mask.radial"] {
            let id = add_layer_of(&mut rt, tool);
            assert_ne!(layer_ids(&rt.state)[0], id, "not the first layer");
            if layer_panel_fits(&mut rt, id, size) {
                fitting.push((size.1, tool));
            }
            adjust(&mut rt);
        }
    }
    assert_eq!(
        fitting,
        [(844.0, "bitmvk.mask.radial")],
        "the panels whose rows all show without scrolling"
    );
}

fn layer_panel_fits(rt: &mut Runtime<State>, id: InstanceId, window: (f32, f32)) -> bool {
    rt.frame(1.0);
    crate::app_tests::panel_fits(
        rt,
        &crate::masks::keys::panel_layer(id),
        &layer_sliders(&rt.state, id),
        (window.1 / 3.0).floor() + crate::TOOL_ROW_H,
    )
}

#[test]
fn packed_sliders_leave_the_controls_above_them_their_touches() {
    for size in [(390.0_f32, 844.0_f32), (360.0, 640.0)] {
        let mut rt = opened_at(size);
        let first = add(&mut rt, "bitmvk.mask.brush");
        rt.frame(1.0);
        let mut layers = vec![(first, true)];
        for tool in ["bitmvk.mask.brush", "bitmvk.mask.radial"] {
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
            for n in 0..2 {
                let mode = format!("{}-{n}", crate::param_key(id, param_path!("mode")));
                if has(&rt, &mode) {
                    keys.push(mode);
                }
            }
            if !is_first {
                keys.extend(
                    [Combine::Add, Combine::Subtract, Combine::Intersect]
                        .map(|c| crate::masks::keys::combine(id, c)),
                );
            }
            for key in keys {
                let r = element_rect(&rt, &key);
                let x = r[0] + r[2] * 0.5;
                for y in [r[1] + r[3] * 0.5, r[1] + r[3] - 2.0] {
                    let hit = crate::app_tests::hit_key(&rt, x, y);
                    eprintln!(
                        "{size:?} layer {} track {track_h}: {key} at {y} -> {hit:?}",
                        id.number()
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

fn thumb_label(rt: &Rt, key: &str) -> String {
    rt.elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(key) && !e.exiting)
        .and_then(|e| e.label)
        .unwrap_or_else(|| panic!("no label on {key}"))
}

fn assert_rail_spans_the_window(rt: &Rt) {
    let app = element_rect(rt, "app");
    let rail = element_rect(rt, crate::masks::keys::MASK_RAIL_HOST);
    assert!(
        (rail[0] - app[0]).abs() < 0.5
            && (app[0] + app[2] - rail[0] - rail[2]).abs() < 0.5
            && (app[1] + app[3] - rail[1] - rail[3]).abs() < 0.5,
        "{rail:?} in {app:?}"
    );
}

#[test]
fn the_rail_spans_a_wide_window_with_many_masks() {
    let mut rt = opened_at((1200.0, 800.0));
    for _ in 0..8 {
        add(&mut rt, "bitmvk.mask.radial");
    }
    rt.frame(1.0);
    assert_rail_spans_the_window(&rt);
}

#[test]
fn the_rail_runs_through_the_bottom_inset_under_the_tool_row() {
    let mut rt = opened_at((390.0, 844.0));
    let inset = 24.0;
    rt.set_safe_area([0.0, 0.0, inset, 0.0]);
    add(&mut rt, "bitmvk.mask.brush");
    settled(&mut rt);
    rt.frame(1.0);
    assert!(rt.state.masks.layer_selected());
    let host = element_rect(&rt, crate::masks::keys::MASK_RAIL_HOST);
    let rail = element_rect(&rt, crate::masks::keys::MASK_RAIL);
    let shell = element_rect(&rt, crate::chrome::keys::PANEL_SHELL);
    assert!((host[1] + host[3] - 844.0).abs() < 0.5, "{host:?}");
    assert!(
        (rail[1] + rail[3] - (844.0 - inset)).abs() < 0.5,
        "{rail:?}"
    );
    assert!(
        (shell[1] + shell[3] - host[1]).abs() < 0.5,
        "{shell:?} {host:?}"
    );
    adjust(&mut rt);
    settled(&mut rt);
    rt.frame(1.0);
    let row = element_rect(&rt, crate::tool_row::keys::TOOL_ROW);
    assert!(
        (row[3] - crate::TOOL_ROW_H).abs() < 0.5,
        "no inset in the row: {row:?}"
    );
    assert!((row[1] + row[3] - host[1]).abs() < 0.5, "{row:?} {host:?}");
}

#[test]
fn a_layer_rows_x_deletes_it_and_undo_brings_it_back() {
    let mut rt = opened();
    let first = add(&mut rt, "bitmvk.mask.radial");
    let second = add_layer_of(&mut rt, "bitmvk.mask.linear");
    adjust(&mut rt);
    let before = steps(&rt.state);
    tap(&mut rt, &crate::masks::keys::mask_layer_delete(second));
    settled(&mut rt);
    assert_eq!(layer_ids(&rt.state), [first]);
    assert!(confirm_of(&rt.state).is_none() && view_of(&rt.state).menu().is_none());
    assert_eq!(steps(&rt.state), before + 1, "one step");
    tap(&mut rt, "undo");
    settled(&mut rt);
    assert_eq!(layer_ids(&rt.state), [first, second]);
    rt.frame(1.0);
    tap_off_name(&mut rt, &crate::masks::keys::mask_layer_open(second));
    assert_eq!(rt.state.masks.open_layer(), Some(second));
    tap(&mut rt, &crate::masks::keys::mask_layer_delete(second));
    settled(&mut rt);
    assert_eq!(layer_ids(&rt.state), [first]);
    assert_eq!(rt.state.masks.open_layer(), None);
}

#[test]
fn the_layers_panel_hides_inverts_and_feathers_the_selected_mask() {
    let mut rt = opened();
    add(&mut rt, "bitmvk.mask.radial");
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

    assert!(
        !has(&rt, crate::masks::keys::MASK_FEATHER_SWITCH),
        "the switch is the feather panel's"
    );
    let before = steps(&rt.state);
    tap(&mut rt, "mask-feather");
    settled(&mut rt);
    assert_eq!(steps(&rt.state), before + 1);
    assert_eq!(mask_of(&rt.state).mask.modifiers.len(), 1);
    let feather = mask_of(&rt.state).mask.modifiers[0].id();
    assert!(mask_of(&rt.state).mask.modifiers[0].enabled());
    assert_eq!(
        crate::panel_view(&rt.state),
        PanelView::MaskFeather(feather)
    );
    let radius = crate::param_key(feather, param_path!("radius"));
    element_rect(&rt, &radius);
    rt.update(|s, _| crate::set_param(s, feather, param_path!("radius"), 0.3, Progress::Completed));
    settled(&mut rt);
    let amount = |rt: &Rt| {
        let rec = rt.state.session.doc.rec().unwrap();
        let f = &rec.find_mask_stack(mask).unwrap().mask.modifiers[0];
        (f.enabled(), f.params().clone())
    };
    let (on, params) = amount(&rt);
    assert!(on);
    let switch_on = |rt: &Rt| {
        let track = element_rect(rt, "mask-feather-switch-track");
        let knob = element_rect(rt, "mask-feather-switch-knob");
        knob[0] + knob[2] * 0.5 > track[0] + track[2] * 0.5
    };
    rt.frame(1.0);
    assert!(switch_on(&rt));
    tap(&mut rt, crate::masks::keys::MASK_FEATHER_SWITCH);
    rt.frame(1.0);
    assert!(!switch_on(&rt));
    assert_eq!(amount(&rt), (false, params.clone()), "its amount kept");
    tap(&mut rt, crate::masks::keys::MASK_FEATHER_SWITCH);
    assert_eq!(amount(&rt), (true, params.clone()));
    tap(&mut rt, "mask-feather-back");
    assert_eq!(crate::panel_view(&rt.state), PanelView::MaskLayers(mask));
    assert!(!has(&rt, crate::masks::keys::MASK_FEATHER_SWITCH));
    tap(&mut rt, "mask-feather");
    assert_eq!(
        crate::panel_view(&rt.state),
        PanelView::MaskFeather(feather)
    );
    assert_eq!(mask_of(&rt.state).mask.modifiers.len(), 1, "no second");
    assert!(
        layers_open(&rt.state),
        "the selected mask on the rail, lit for both, goes back to Layers, then closes it"
    );
    tap(&mut rt, CURRENT);
    assert_eq!(crate::panel_view(&rt.state), PanelView::MaskLayers(mask));
    tap(&mut rt, CURRENT);
    assert_eq!(crate::panel_view(&rt.state), PanelView::Hidden);
    tap(&mut rt, CURRENT);
    assert_eq!(crate::panel_view(&rt.state), PanelView::MaskLayers(mask));
}

#[test]
fn holding_the_photo_in_mask_mode_turns_the_mask_and_what_is_above_off() {
    let mut rt = opened();
    let mut above = None;
    for x in [-1.0, 0.6] {
        rt.update(|s, _| {
            crate::add_tool(s, &ToolId::new("bitmvk.tone"));
            let id = s.open_committed_tool().unwrap();
            crate::set_param(s, id, &exposure(), x, Progress::Completed);
            above = Some(id);
        });
        settled(&mut rt);
    }
    let above = above.unwrap();
    add(&mut rt, "bitmvk.mask.radial");
    let mask = adjust(&mut rt);
    rt.update(|s, _| {
        s.apply(Change::COMPLETED, |rec| {
            let e = rec.take(mask).unwrap();
            let t = prism_core::edit::index_of_entry(rec.stack(), above).unwrap();
            rec.insert(Place::Stack, t, e);
        });
    });
    settled(&mut rt);
    rt.update(|s, _| {
        crate::add_tool(s, &ToolId::new("bitmvk.tone"));
        let id = s.open_committed_tool().unwrap();
        crate::set_param(s, id, &exposure(), 2.0, Progress::Completed);
        s.close_panels();
    });
    settled(&mut rt);
    let preview = |rt: &Rt| rt.state.preview.with_rgba(|_, _, b| b.to_vec()).unwrap();
    let edited = preview(&rt);
    let set_above = |rt: &mut Rt, on: bool| {
        rt.update(|s, _| {
            s.apply(Change::COMPLETED, |rec| {
                if let Some(i) = rec.find_mut(above) {
                    i.set_enabled(on);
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
    let rec_before = rt.state.session.doc.rec().cloned();

    let p = on_photo(&rt, [0.1, 0.9]);
    rt.frame(1.0);
    rt.pointer_down(p.0, p.1);
    for _ in 0..25 {
        rt.frame(1.0 / 60.0);
    }
    assert!(rt.state.session.original.holding(), "the hold began");
    settle(&mut rt, "the held image", |s| {
        s.original_fit_fresh() && idle(s)
    });
    rt.frame(1.0 / 60.0);
    let o = rt.state.session.original.fit().unwrap();
    assert_eq!(
        o.without,
        Some((mask, rt.state.session.doc.drawn_version()))
    );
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
    assert!(
        !has(&rt, crate::masks::keys::MASK_OVERLAY),
        "no overlay over it"
    );
    rt.pointer_up(p.0, p.1);
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.session.original.holding());
    assert_eq!(
        rt.state.session.doc.rec().cloned(),
        rec_before,
        "the record is untouched"
    );
    assert!(mask_of(&rt.state).enabled);
    assert!(
        rt.state
            .session
            .original
            .fit()
            .is_none_or(|o| o.without.is_none()),
        "the hold's image serves that hold only"
    );

    let generation = rt.state.session.original.generation();
    rt.frame(1.0);
    tap_at(&mut rt, p);
    rt.frame(crate::DOUBLE_TAP_WINDOW_SECS + 0.1);
    assert_eq!(rt.state.session.original.generation(), generation);
    assert!(!rt.state.session.original.in_flight());
    rt.frame(1.0);
    tap_at(&mut rt, p);
    rt.frame(crate::DOUBLE_TAP_WINDOW_SECS + 0.1);
    settled(&mut rt);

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
            .session
            .original
            .fit()
            .is_none_or(|o| o.without.is_none()),
        "no mask-off image after leaving"
    );
}

#[test]
fn the_overlay_toggle_has_its_own_icon() {
    let mut rt = opened();
    add(&mut rt, "bitmvk.mask.radial");
    let svg = include_str!("../../assets/ui/mask-overlay.svg");
    assert!(svg.contains(r#"stroke-width="2""#) && svg.contains(r#"viewBox="0 0 24 24""#));
    element_rect(&rt, "mask-overlay-toggle");
}

#[test]
fn hiding_a_mask_reuses_its_overlay_and_a_changed_one_renders_roughly_first() {
    let mut rt = opened();
    add(&mut rt, "bitmvk.mask.luminance");
    adjust(&mut rt);
    settled(&mut rt);
    rt.frame(FLASH_SECS + 0.1);
    settled(&mut rt);
    assert_eq!(view_of(&rt.state).flash, Flash::Off);
    let full = rt.state.masks.shown.expect("the selection flash's overlay");
    assert_eq!(full.long_edge, PREVIEW_LONG_EDGE as u32);

    tap(&mut rt, "mask-hide");
    assert!(!mask_of(&rt.state).enabled);
    assert!(matches!(view_of(&rt.state).flash, Flash::Until(_)));
    assert!(
        !rt.state.masks.overlay_req.is_pending(),
        "nothing to render"
    );
    assert_eq!(rt.state.masks.shown, wanted_overlay(&rt.state));
    assert!(has(&rt, crate::masks::keys::MASK_OVERLAY));
    rt.frame(FLASH_SECS + 0.1);
    settled(&mut rt);
    for key in ["undo", "redo", "undo"] {
        tap(&mut rt, key);
        assert!(matches!(view_of(&rt.state).flash, Flash::Until(_)), "{key}");
        assert!(
            !rt.state.masks.overlay_req.is_pending(),
            "{key}: nothing to render"
        );
        assert!(has(&rt, crate::masks::keys::MASK_OVERLAY), "{key}");
        settled(&mut rt);
        rt.frame(FLASH_SECS + 0.1);
        settled(&mut rt);
    }
    assert!(mask_of(&rt.state).enabled);

    let layer = layer_ids(&rt.state)[0];
    tap(&mut rt, &crate::stack_panel::keys::toggle(layer));
    let (asked, _) = rt.state.masks.requested.expect("an overlay render started");
    assert_eq!(asked.long_edge, QUICK_LONG_EDGE as u32);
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

    rt.frame(FLASH_SECS + 0.1);
    tap(&mut rt, "mask-overlay-toggle");
    settled(&mut rt);
    let shown = rt.state.masks.shown;
    rt.update(|s, _| {
        crate::add_tool(s, &ToolId::new("bitmvk.tone"));
        let id = s.open_committed_tool().unwrap();
        crate::set_param(s, id, &exposure(), 1.0, Progress::Completed);
    });
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.masks.overlay_req.is_pending());
    settled(&mut rt);
    assert_eq!(rt.state.masks.shown, shown);
}

#[test]
fn a_flash_never_shows_the_mask_as_it_was() {
    let mut rt = opened();
    add(&mut rt, "bitmvk.mask.radial");
    let mask = adjust(&mut rt);
    settled(&mut rt);
    rt.frame(FLASH_SECS + 0.1);
    settled(&mut rt);
    let layer = layer_ids(&rt.state)[0];
    for key in [
        crate::stack_panel::keys::toggle(layer),
        crate::stack_panel::keys::toggle(layer),
        "mask-invert".to_string(),
        "mask-invert".to_string(),
        "mask-feather".to_string(),
        crate::masks::keys::MASK_FEATHER_SWITCH.to_string(),
        crate::masks::keys::MASK_FEATHER_SWITCH.to_string(),
    ] {
        assert!(
            rt.state.masks.shown.is_some(),
            "{key}: an old image is stored"
        );
        tap(&mut rt, &key);
        assert!(
            !has(&rt, crate::masks::keys::MASK_OVERLAY),
            "{key}: not the old mask"
        );
        settle(&mut rt, "the new mask's overlay", |s| {
            s.masks
                .shown
                .is_some_and(|k| Some(k.content) == content_of(s, mask))
        });
        rt.frame(1.0 / 60.0);
        assert!(
            has(&rt, crate::masks::keys::MASK_OVERLAY),
            "{key}: then the new one"
        );
        settled(&mut rt);
        rt.frame(FLASH_SECS + 0.1);
        settled(&mut rt);
    }
}

#[test]
fn feather_after_undo_opens_with_one_tap() {
    let mut rt = opened();
    add(&mut rt, "bitmvk.mask.radial");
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
    assert!(!feather_open(&rt.state), "the panel closed with it");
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
    let feather = mask_of(&rt.state).mask.modifiers[0].id();
    assert_eq!(
        crate::panel_view(&rt.state),
        PanelView::MaskFeather(feather)
    );
}

#[test]
fn dragging_the_feather_keeps_the_pinned_overlay() {
    let mut rt = opened();
    add(&mut rt, "bitmvk.mask.radial");
    adjust(&mut rt);
    tap(&mut rt, "mask-overlay-toggle");
    tap(&mut rt, "mask-feather");
    settled(&mut rt);
    let feather = mask_of(&rt.state).mask.modifiers[0].id();
    let k = element_rect(&rt, &crate::param_key(feather, param_path!("radius")));
    let y = k[1] + k[3] * 0.5;
    rt.pointer_down(k[0] + k[2] * 0.5, y);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(k[0] + k[2] * 0.8, y);
    rt.frame(1.0 / 60.0);
    rt.frame(1.0 / 60.0);
    assert!(rt.state.session.doc.history().in_gesture());
    assert!(
        has(&rt, crate::masks::keys::MASK_OVERLAY),
        "up during the drag"
    );
    rt.pointer_up(k[0] + k[2] * 0.8, y);
    rt.frame(1.0 / 60.0);
}

#[test]
fn a_rows_x_never_asks_and_says_when_a_layer_now_adds() {
    let mut rt = opened();
    let ids = subtracting_second_layer(&mut rt);
    adjust(&mut rt);
    tap(&mut rt, &crate::masks::keys::mask_layer_delete(ids[0]));
    settled(&mut rt);
    assert!(confirm_of(&rt.state).is_none(), "no warning dialog");
    assert_eq!(layer_ids(&rt.state), [ids[1]]);
    assert_eq!(mask_of(&rt.state).mask.layers[0].combine, Combine::Add);
    assert!(
        toast_text(&rt.state).ends_with(" now acts as Add"),
        "{}",
        toast_text(&rt.state)
    );
}

#[test]
fn a_zoomed_hold_in_mask_mode_turns_only_the_selected_mask_off() {
    use crate::tiles::TileNamespace;
    let mut rt = opened();
    add(&mut rt, "bitmvk.mask.radial");
    adjust(&mut rt);
    rt.update(|s, _| {
        crate::add_tool(s, &ToolId::new("bitmvk.tone"));
        let id = s.open_committed_tool().unwrap();
        crate::set_param(s, id, &exposure(), 2.0, Progress::Completed);
        s.close_panels();
    });
    settled(&mut rt);
    rt.update(|s, _| {
        let aspect = s.preview_aspect();
        {
            let mut by_hand = s.zoom();
            by_hand.zoom_at(
                2.0,
                StagePt::new(195.0, 300.0),
                aspect,
                s.session.shown.frame_px,
            );
            s.set_view(
                by_hand.transform(),
                crate::session::view::How::ComesToRestAndRenders,
            );
        }
    });
    let tiles = |rt: &mut Rt, ns: TileNamespace| {
        settle(rt, "tiles", |s| idle(s) && s.visible_tiles_fresh(ns));
        let slots = crate::app_tests::current_visible_tiles(&rt.state, ns);
        assert!(!slots.is_empty());
        slots
            .iter()
            .map(|slot| {
                let t = rt.state.session.rendered.tiles.get(slot).unwrap();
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

    let p = element_rect(&rt, crate::stage::keys::PREVIEW);
    let at = (p[0] + 30.0, p[1] + p[3] - 90.0);
    rt.frame(1.0);
    rt.pointer_down(at.0, at.1);
    for _ in 0..25 {
        rt.frame(1.0 / 60.0);
    }
    assert!(rt.state.session.original.holding(), "the hold began");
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
    assert!(!rt.state.session.original.holding());
}

#[test]
fn stack_leads_a_masks_tool_row_and_layers_is_the_rails() {
    let mut rt = opened_at((390.0, 844.0));
    rt.set_safe_area([0.0, 0.0, 24.0, 0.0]);
    enter_mode(&mut rt);
    for key in [
        "tool-layers",
        CURRENT,
        crate::tool_row::keys::TOOL_ROW,
        "stack",
    ] {
        assert!(!has(&rt, key), "no mask: no {key}");
    }
    add(&mut rt, "bitmvk.mask.radial");
    adjust(&mut rt);
    rt.frame(1.0);
    assert!(!has(&rt, "tool-layers"));
    let stack = element_rect(&rt, "stack");
    let row = element_rect(&rt, crate::tool_row::keys::TOOL_ROW);
    assert!(stack[0] - row[0] < 12.0, "{stack:?} leads {row:?}");
    let cells: Vec<(String, [f32; 4])> = rt
        .elements()
        .into_iter()
        .filter(|e| !e.exiting && e.rect[1] >= row[1] - 1.0 && e.rect[1] < row[1] + row[3])
        .filter_map(|e| Some((e.key?, e.rect)))
        .filter(|(k, _)| k.starts_with("tool-") && k != crate::tool_row::keys::TOOL_ROW)
        .collect();
    assert!(!cells.is_empty());
    for (key, r) in cells {
        assert!(
            r[0] >= stack[0] + stack[2] - 0.5,
            "{key} {r:?} before Stack"
        );
    }
    let current = element_rect(&rt, CURRENT);
    assert!(current[1] > row[1] + row[3] - 0.5, "Layers is on the rail");
    assert!(!has(&rt, "mask-layers-button"), "no Layers button");
}

#[test]
fn only_one_panel_shows_at_a_time_and_the_selected_mask_toggles_layers() {
    let mut rt = opened();
    add(&mut rt, "bitmvk.mask.radial");
    let mask = adjust(&mut rt);
    open_layers(&mut rt);
    assert_eq!(crate::panel_view(&rt.state), PanelView::MaskLayers(mask));
    assert!(layers_open(&rt.state));
    assert!(!has(&rt, "mask-expand"), "no expansion left");

    tap(&mut rt, "tool-bitmvk.tone");
    settled(&mut rt);
    assert!(matches!(crate::panel_view(&rt.state), PanelView::Tool(_)));
    assert!(!layers_open(&rt.state) && !has(&rt, crate::masks::keys::MASK_LAYERS_HEADER));
    tap(&mut rt, CURRENT);
    assert_eq!(crate::panel_view(&rt.state), PanelView::MaskLayers(mask));
    assert!(rt.state.session.doc.pending().is_none() && rt.state.open_committed_tool().is_none());
    for (cell, view) in [
        ("stack", PanelView::Stack),
        (crate::tool_row::keys::ALL_TOOLS, PanelView::Tools),
    ] {
        if cell == "stack" {
            toggle_stack(&mut rt);
        } else {
            tap(&mut rt, cell);
        }
        assert_eq!(crate::panel_view(&rt.state), view, "{cell}");
        assert!(!layers_open(&rt.state), "{cell}");
        tap(&mut rt, CURRENT);
        assert_eq!(crate::panel_view(&rt.state), PanelView::MaskLayers(mask));
        assert_eq!(rt.state.panel(), crate::EditorPanel::Closed, "{cell}");
    }
    tap(&mut rt, CURRENT);
    assert_eq!(crate::panel_view(&rt.state), PanelView::Hidden);

    tap(&mut rt, CURRENT);
    tap(&mut rt, "mask-feather");
    settled(&mut rt);
    assert!(matches!(
        crate::panel_view(&rt.state),
        PanelView::MaskFeather(_)
    ));
    tap(&mut rt, "tool-bitmvk.tone");
    settled(&mut rt);
    assert!(matches!(crate::panel_view(&rt.state), PanelView::Tool(_)));
    assert!(!layers_open(&rt.state));

    tap(&mut rt, CURRENT);
    settled(&mut rt);
    let p = on_photo(&rt, [0.1, 0.9]);
    tap_at(&mut rt, p);
    rt.frame(crate::DOUBLE_TAP_WINDOW_SECS + 0.05);
    assert_eq!(crate::panel_view(&rt.state), PanelView::Hidden);
    assert!(!rt.state.session.stage.chrome_hidden);
    settled(&mut rt);
    let p = on_photo(&rt, [0.1, 0.9]);
    tap_at(&mut rt, p);
    rt.frame(crate::DOUBLE_TAP_WINDOW_SECS + 0.05);
    rt.frame(1.0 / 60.0);
    assert!(rt.state.session.stage.chrome_hidden);
    assert!(
        !has(&rt, crate::masks::keys::MASK_LAYERS_HEADER)
            && !has(&rt, crate::masks::keys::MASK_RAIL)
    );
}

#[test]
fn a_layer_rows_edit_button_opens_its_panel_and_back_returns_to_layers() {
    let mut rt = opened();
    let first = add(&mut rt, "bitmvk.mask.radial");
    let second = add_layer_of(&mut rt, "bitmvk.mask.linear");
    let mask = adjust(&mut rt);
    open_layers(&mut rt);
    assert_eq!(crate::panel_view(&rt.state), PanelView::MaskLayers(mask));
    tap(&mut rt, &crate::masks::keys::mask_layer_edit(first));
    assert_eq!(crate::panel_view(&rt.state), PanelView::Layer(first));
    assert_eq!(rt.state.masks.open_layer(), Some(first));
    assert!(
        !has(&rt, crate::tool_row::keys::TOOL_ROW),
        "the layer's panel covers the tool row"
    );
    assert!(has(&rt, crate::masks::keys::MASK_RAIL), "over the rail");
    escape(&mut rt);
    assert_eq!(crate::panel_view(&rt.state), PanelView::MaskLayers(mask));
    tap(&mut rt, &crate::masks::keys::mask_layer_edit(second));
    assert_eq!(crate::panel_view(&rt.state), PanelView::Layer(second));
    rt.update(|s, _| assert!(back_to_mask(s)));
    assert_eq!(crate::panel_view(&rt.state), PanelView::MaskLayers(mask));

    add(&mut rt, "bitmvk.mask.brush");
    let other = adjust(&mut rt);
    open_layers(&mut rt);
    assert_eq!(crate::panel_view(&rt.state), PanelView::MaskLayers(other));
    tap(&mut rt, &crate::masks::keys::mask_thumb(mask));
    assert_eq!(crate::panel_view(&rt.state), PanelView::MaskLayers(mask));
    tap(&mut rt, &crate::masks::keys::mask_thumb(other));
    assert_eq!(crate::panel_view(&rt.state), PanelView::MaskLayers(other));
}

#[test]
fn add_layer_stays_in_view_under_a_long_layer_list() {
    let mut rt = opened_at((320.0, 700.0));
    add(&mut rt, "bitmvk.mask.radial");
    for _ in 0..5 {
        add_layer_of(&mut rt, "bitmvk.mask.linear");
    }
    adjust(&mut rt);
    open_layers(&mut rt);
    rt.frame(1.0);
    let panel = element_rect(&rt, crate::chrome::keys::PANEL);
    let add_row = element_rect(&rt, crate::masks::keys::MASK_ADD_LAYER);
    assert!(
        add_row[1] >= panel[1] - 0.5 && add_row[1] + add_row[3] <= panel[1] + panel[3] + 0.5,
        "{add_row:?} in {panel:?}"
    );
    let list = element_rect(&rt, crate::masks::keys::MASK_LAYERS);
    assert!(
        list[1] + list[3] <= add_row[1] + 0.5,
        "{list:?} above {add_row:?}"
    );
    let last = *layer_ids(&rt.state).last().unwrap();
    tap(&mut rt, &crate::masks::keys::mask_layer_edit(last));
    assert_eq!(crate::panel_view(&rt.state), PanelView::Layer(last));
    escape(&mut rt);
    rt.frame(1.0);
    assert_eq!(
        element_rect(&rt, crate::masks::keys::MASK_ADD_LAYER),
        add_row
    );

    let mut rt = opened_at((390.0, 844.0));
    add(&mut rt, "bitmvk.mask.radial");
    adjust(&mut rt);
    open_layers(&mut rt);
    rt.frame(1.0);
    let shell = element_rect(&rt, crate::chrome::keys::PANEL_SHELL);
    let add_row = element_rect(&rt, crate::masks::keys::MASK_ADD_LAYER);
    assert!(
        (shell[1] + shell[3] - crate::PANEL_PAD_B - (add_row[1] + add_row[3])).abs() < 0.5,
        "{add_row:?} ends the {shell:?}"
    );
}

#[test]
fn back_returns_to_layers_closes_them_then_leaves_the_mode() {
    let mut rt = opened();
    add(&mut rt, "bitmvk.mask.radial");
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
    assert_eq!(
        crate::panel_view(&rt.state),
        PanelView::Hidden,
        "Back closes Layers"
    );
    assert!(rt.state.masks.open());
    escape(&mut rt);
    assert!(
        !rt.state.masks.open(),
        "with nothing open Back leaves the mode"
    );
}

#[test]
fn the_masks_cell_has_a_dot_while_a_mask_exists() {
    let mut rt = opened();
    rt.frame(1.0 / 60.0);
    assert!(has(&rt, crate::tool_row::keys::MASKS_TOOL) && !has(&rt, "in-stack-masks"));
    new_mask(&mut rt);
    leave(&mut rt.state);
    settled(&mut rt);
    rt.frame(1.0 / 60.0);
    assert!(has(&rt, "in-stack-masks"));
}

#[test]
fn the_selected_mask_has_no_glyph_or_menu_button_and_a_long_press_opens_its_actions() {
    let mut rt = opened();
    add(&mut rt, "bitmvk.mask.radial");
    let mask = rt.state.masks.open_mask().unwrap();
    let elements = rt.elements();
    let path_of = |key: &str| {
        let e = elements
            .iter()
            .find(|e| e.key.as_deref() == Some(key) && !e.exiting);
        e.unwrap_or_else(|| panic!("no `{key}`")).path.clone()
    };
    let chip = path_of(&crate::masks::keys::mask_thumb(mask));
    let body = path_of(CURRENT);
    let looks = [
        path_of(&crate::masks::keys::mask_thumb_icon(mask)),
        path_of(&crate::masks::keys::mask_current_name(mask)),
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
    assert_eq!(view_of(&rt.state).menu(), Some(mask));
    escape(&mut rt);
    assert_eq!(view_of(&rt.state).menu(), None);
    tap(&mut rt, CURRENT);
    assert!(layers_open(&rt.state));
    tap(&mut rt, CURRENT);
    assert_eq!(crate::panel_view(&rt.state), PanelView::Hidden);
}

#[test]
fn a_pull_up_on_a_masks_tool_row_opens_layers() {
    let mut rt = opened();
    add(&mut rt, "bitmvk.mask.radial");
    adjust(&mut rt);
    assert_eq!(crate::panel_view(&rt.state), PanelView::Hidden);
    let short: Vec<f32> = (1..=10).map(|i| 3.0 * i as f32).collect();
    pull_up(&mut rt, "stack", &short, 0.3);
    assert_eq!(
        crate::panel_view(&rt.state),
        PanelView::Hidden,
        "drops back"
    );
    settled(&mut rt);
    assert!(has(&rt, crate::tool_row::keys::TOOL_ROW));

    let (x, y) = rt.find("stack").unwrap();
    rt.frame(1.0);
    rt.pointer_down(x, y);
    rt.frame(1.0 / 60.0);
    for i in 1..=40 {
        rt.pointer_move(x, y - 8.0 * i as f32);
        rt.frame(1.0 / 60.0);
    }
    assert!(layers_open(&rt.state), "Layers opens under the finger");
    assert!(
        has(&rt, crate::tool_row::keys::TOOL_ROW),
        "the row holds while the finger does"
    );
    rt.frame(0.3);
    rt.pointer_up(x, y - 320.0);
    rt.frame(1.0 / 60.0);
    assert!(layers_open(&rt.state));
    settled(&mut rt);
    assert!(
        !has(&rt, crate::tool_row::keys::TOOL_ROW),
        "Layers covers the row"
    );
}

#[test]
fn a_layer_of_a_missing_tool_is_named_and_explains() {
    let mut rt = opened();
    add(&mut rt, "bitmvk.mask.radial");
    let gone = add_layer_of(&mut rt, "bitmvk.mask.linear");
    adjust(&mut rt);
    rt.update(move |s, _| {
        s.apply(Change::COMPLETED, |rec| {
            let gone = rec.find_mut(gone).unwrap();
            *gone = gone.as_saved_for_tool(prism_core::tool::ToolId::new("acme.gone"));
        });
    });
    settled(&mut rt);
    let s = &rt.state;
    assert_eq!(
        s.engine
            .get()
            .unwrap()
            .skipped(s.session.doc.rec().unwrap())
            .len(),
        1
    );
    open_layers(&mut rt);
    let texts = crate::app_tests::texts(&rt);
    assert!(
        texts.iter().any(|t| t == "acme.gone (missing)"),
        "{texts:?}"
    );
    tap(&mut rt, &crate::masks::keys::mask_layer_edit(gone));
    assert!(has(&rt, "missing-dialog"));
    assert_ne!(rt.state.masks.open_layer(), Some(gone));
}

fn jpeg_export(eng: &prism_core::Engine, rec: &prism_core::edit::EditRecord) -> Vec<u8> {
    let img = eng
        .export_image(
            rec,
            prism_core::ExportDepth::Eight,
            prism_core::ExportSize::Original,
            None,
        )
        .expect("full-res export");
    prism_core::export::encode(&img, prism_core::ExportFormat::Jpeg { quality: 92 }, None).unwrap()
}

#[test]
fn the_overlay_is_a_gpu_texture_the_compositor_draws_over_the_photo() {
    let mut rt = opened();
    add(&mut rt, "bitmvk.mask.radial");
    overlay_landed(&mut rt);
    assert!(has(&rt, crate::masks::keys::MASK_OVERLAY));
    let shown = overlay_shown(&rt.state).expect("the overlay shows");
    assert!(crate::gpu_image::drawn_over_what_is_below(&rt.state, shown));
    assert!(
        !crate::gpu_image::drawn_over_what_is_below(&rt.state, &rt.state.preview),
        "the photo itself stays opaque"
    );
    let (_, _, rgba) = overlay_rgba(&rt.state).unwrap();
    let alphas: Vec<u8> = rgba.as_chunks::<4>().0.iter().map(|p| p[3]).collect();
    assert!(
        alphas.contains(&0) && alphas.iter().any(|a| *a > 100),
        "it covers part of the photo"
    );
}

#[test]
fn a_pin_whose_small_read_finds_no_coverage_reads_again_at_the_quick_size() {
    let mut asked = Vec::new();
    let at = first_covered_centroid(PIN_CENTROID_LONG_EDGES_PX, |long_edge| {
        asked.push(long_edge);
        let covered_only_when_larger = long_edge >= QUICK_LONG_EDGE;
        let mut coverage = vec![0.0; 16];
        coverage[5] = if covered_only_when_larger { 1.0 } else { 0.0 };
        Ok((4, coverage))
    })
    .unwrap();
    assert_eq!(asked, [128.0, QUICK_LONG_EDGE]);
    assert_eq!(
        at,
        Some(crate::geometry::UvPt::new(0.375, 0.375)),
        "the centroid of the one covered pixel"
    );
    let found_at_once =
        first_covered_centroid(PIN_CENTROID_LONG_EDGES_PX, |_| Ok((1, vec![1.0]))).unwrap();
    assert_eq!(found_at_once, Some(crate::geometry::UvPt::new(0.5, 0.5)));
}

pub(crate) fn overlay_is_on(s: &State) -> bool {
    overlay_on(s)
}

pub(crate) fn skip_placing(rt: &mut Rt) {
    rt.update(|s, _| s.masks.view.as_mut().expect("mask mode").place = None);
}

#[derive(Clone, Copy, PartialEq)]
enum DragShownBy {
    ThePhoto,
    TheOverlay,
}

#[test]
fn density_stroke_and_handle_drags_tell_the_renderer_which_layer_is_live() {
    which_layer_is_live_while_a_layer_drag_is_shown_by(DragShownBy::ThePhoto);
}

#[test]
fn a_layer_drag_that_only_the_overlay_shows_is_live_too() {
    which_layer_is_live_while_a_layer_drag_is_shown_by(DragShownBy::TheOverlay);
}

fn which_layer_is_live_while_a_layer_drag_is_shown_by(shown_by: DragShownBy) {
    fn live_edits_while_dragging(rt: &mut Rt, from: (f32, f32), to: (f32, f32)) -> InstanceId {
        rt.frame(0.0);
        rt.pointer_down(from.0, from.1);
        rt.frame(1.0 / 60.0);
        for step in 1..=8 {
            let t = step as f32 / 8.0;
            rt.pointer_move(from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t);
            crate::app_tests::frame_and_let_jobs_land(rt, 1.0 / 60.0);
        }
        let live = rt.state.session.doc.live_edit();
        rt.pointer_up(to.0, to.1);
        rt.frame(1.0 / 60.0);
        settled(rt);
        assert_eq!(
            rt.state.session.doc.live_edit(),
            None,
            "nothing is live after the drag"
        );
        live.expect("the dragged layer is live")
    }

    let show_the_drag = |rt: &mut Rt| {
        if shown_by == DragShownBy::ThePhoto {
            rt.update(|s, _| toggle_overlay(s));
        }
        settled(rt);
        assert_eq!(overlay_on(&rt.state), shown_by == DragShownBy::TheOverlay);
    };

    let mut rt = opened();
    let radial = add(&mut rt, "bitmvk.mask.radial");
    show_the_drag(&mut rt);

    rt.update(|s, _| set_density(s, radial, 0.5, Progress::GestureStep));
    assert_eq!(rt.state.session.doc.live_edit(), Some(radial));
    rt.update(|s, _| set_density(s, radial, 0.4, Progress::Completed));
    assert_eq!(rt.state.session.doc.live_edit(), None);

    let center = centre_handle(&rt, radial);
    let aside = (center.0 + 30.0, center.1 + 10.0);
    assert_eq!(live_edits_while_dragging(&mut rt, center, aside), radial);

    let brush = add_layer_of(&mut rt, "bitmvk.mask.brush");
    show_the_drag(&mut rt);
    let (from, to) = (on_photo(&rt, [0.3, 0.5]), on_photo(&rt, [0.7, 0.5]));
    assert_eq!(live_edits_while_dragging(&mut rt, from, to), brush);
}
