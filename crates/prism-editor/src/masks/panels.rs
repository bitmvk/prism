//! Mask mode's views: the mask rail, the Layers panel and the layer panels, the dialogs and menus.

use super::*;

// ── view ────────────────────────────────────────────────────────────

/// The accents masks take, by id: a mask keeps its colour whatever else changes.
const MASK_ACCENTS: [usize; 5] = [1, 2, 3, 4, 0];

/// Mask `id`'s colour: its thumbnail dot and its pin.
fn mask_colour(id: InstanceId) -> Color {
    tok::accent(
        MASK_ACCENTS[(id.0 % MASK_ACCENTS.len() as u64) as usize],
        true,
    )
}

/// Mask mode's header, in place of the editor's and never like it: an accent fill, "Masks",
/// undo and redo, the overlay toggle ([`toggle_overlay`]), and ✓ to leave.
pub(crate) fn header(s: &State) -> El {
    let t = tok::theme(true);
    let overlay = overlay_pinned(s);
    let r = row()
        .key("mask-header")
        .w_full()
        .px(4.0)
        .h(HEADER_H)
        .center_y()
        .fill(tok::accent(0, true).alpha(0.32))
        .child(
            text("Masks")
                .key("mask-title")
                .font(type_::TITLE)
                .color(t.text)
                .grow(1.0)
                .min_w(0.0)
                .px(4.0)
                .truncate()
                .role("heading"),
        )
        .children(history::buttons(s))
        .child(
            header_button(
                s,
                "mask-overlay-toggle",
                "ui:mask-overlay",
                "Show the mask overlay",
                overlay,
            )
            .role("switch")
            .checked(overlay)
            .on_press(toggle_overlay),
        );
    r.child(
        header_button(s, "mask-done", "ui:check", "Done", false).on_press(|s: &mut State| {
            leave(s);
        }),
    )
}

/// The mask rail at the very bottom, under the tool row, above the `bottom` safe-area inset.
/// With a mask selected: every top-level mask in the stack's order, which selecting never
/// changes, in a strip that scrolls ([`RAIL_LIST`]), then + making a new mask, right after the
/// last mask or, once the strip is full, at the rail's right end. The selected mask is
/// expanded in place ([`current_item`]); the others are thumbnails ([`thumb`]). A nested mask
/// (selected from the stack) shows expanded right after the top-level mask holding it. The
/// selected mask is scrolled into view, easing, when it changes ([`reveal_current`]); otherwise
/// the strip stays where the finger left it. With no mask, a "New mask" chip is all it holds.
/// It takes every press inside it.
pub(crate) fn rail(s: &State, bottom: f32) -> Option<El> {
    let v = s.masks.view.as_ref()?;
    let (eng, rec) = (s.engine.as_ref()?, s.rec.as_ref()?);
    let t = tok::theme(true);
    let names = shown_names(rec, None);
    let name_of = |id: InstanceId| {
        names
            .iter()
            .find_map(|(m, n)| (*m == id).then_some(n.as_str()))
            .unwrap_or_default()
    };
    let mut r = row()
        .key("mask-rail")
        .w_full()
        .h(RAIL_H)
        .px(BAR_PAD)
        .gap(RAIL_GAP)
        .center_y();
    match v.mask.and_then(|id| find_stack(&rec.stack, id)) {
        Some(sel) => {
            // A nested mask goes after the top-level mask holding it.
            let holder = mask_path(&rec.stack, sel.id)
                .first()
                .map(|&i| rec.stack[i].id());
            let open = v.menu == Some(sel.id);
            let mut items = Vec::new();
            for m in top_masks(rec) {
                if m.id == sel.id {
                    items.push(current_item(s, eng, m, name_of(m.id), open, items.len()));
                    continue;
                }
                items.push(thumb(s, eng, m, name_of(m.id)));
                if holder == Some(m.id) {
                    items.push(current_item(s, eng, sel, name_of(sel.id), open, items.len()));
                }
            }
            let list = row()
                .key("mask-thumb-list")
                .gap(RAIL_GAP)
                .center_y()
                .children(items);
            r = r
                .child(
                    row()
                        .key(RAIL_LIST)
                        .shrink()
                        .min_w(0.0)
                        .child(list)
                        .scroll_x(),
                )
                .child(new_button(s, None));
        }
        None => r = r.child(new_button(s, Some("New mask"))),
    }
    Some(
        crate::takes_presses(col())
            .key("mask-rail-host")
            .w_full()
            .h(RAIL_H + bottom)
            .pb(bottom)
            .fill(t.card)
            .child(r)
            .child(
                el().absolute(0.0, 0.0)
                    .w_full()
                    .h(1.0)
                    .fill(t.separator)
                    .a11y_hidden(),
            ),
    )
}

/// The rail's strip of masks, the scroll viewport.
pub(crate) const RAIL_LIST: &str = "mask-thumbs";
/// Room between the rail's masks.
const RAIL_GAP: f32 = 4.0;

/// The button making a new mask from the type sheet (+), with its `label` beside it when there
/// is one: the rail's only control while there is no mask.
fn new_button(s: &State, label: Option<&str>) -> El {
    let t = tok::theme(true);
    row()
        .key("mask-new")
        .h(THUMB)
        .min_w(THUMB)
        .px(if label.is_some() { 12.0 } else { 0.0 })
        .gap(6.0)
        .radius(10.0)
        .center()
        .border(1.0, t.card_border)
        .hover(t.hover)
        .press(t.press)
        .role("button")
        .has_popup(HasPopup::Dialog)
        .label("New mask")
        .child(icon(s, "ui:add", 22.0).a11y_hidden())
        .children(label.map(|l| {
            text(l.to_string())
                .font(type_::BODY)
                .color(t.text)
                .nowrap()
                .a11y_hidden()
        }))
        .on_press(|s: &mut State| open_picker(s, Picker::Create))
}

/// A thumbnail's size in points.
pub(crate) const THUMB: f32 = 48.0;
/// The selected mask's ring. It is drawn inside its own box (a border takes no room), so
/// nothing around it can clip one side of it.
pub(crate) const RING: f32 = 2.0;
/// Room between the rail's edges and what it holds, the same above and below.
pub(super) const BAR_PAD: f32 = 4.0;
/// The rail's height, without the safe-area inset under it.
pub(crate) const RAIL_H: f32 = THUMB + 2.0 * BAR_PAD;
/// The widest the selected mask's name gets before it truncates.
const CURRENT_NAME_W: f32 = 96.0;
/// The width of the selected mask's ▾, a touch target.
pub(crate) const MENU_HIT_W: f32 = 44.0;

/// The icon of mask `m`'s first layer's tool.
fn first_icon(eng: &Engine, m: &MaskStack) -> String {
    m.mask
        .layers
        .first()
        .and_then(|l| eng.registry().tool(&l.source.tool))
        .map_or_else(|| "ui:mask".to_string(), |d| d.id.0.clone())
}

/// Mask `m`'s look: its first layer's icon with the mask's colour dot, `size` points.
fn mask_icon(s: &State, eng: &Engine, m: &MaskStack, size: f32) -> El {
    let dot = el()
        .key(format!("mask-dot-{}", m.id.0))
        .absolute(size - 5.0, 0.0)
        .size(8.0, 8.0)
        .radius(4.0)
        .fill(mask_colour(m.id))
        .a11y_hidden();
    el().key(format!("mask-thumb-icon-{}", m.id.0))
        .size(size, size)
        .a11y_hidden()
        .child(icon(s, &first_icon(eng, m), size))
        .child(dot)
}

/// The selected mask `m`, expanded in place on the rail (keyed as its thumbnail is, so it
/// keeps its place): filled and ringed in the accent, its icon, its name and a small layers
/// glyph ([`CURRENT`], which toggles its Layers panel, [`tap_layers`], lit while a panel of
/// the Layers level shows), then ▾ (▴ while its actions menu is `open`), which opens the
/// mask's actions ([`menu`]); a long press anywhere on it opens them too. It is the `index`th
/// item of the strip: every item before it is a thumbnail, which [`reveal_current`] counts on.
fn current_item(
    s: &State,
    eng: &Engine,
    m: &MaskStack,
    name: &str,
    open: bool,
    index: usize,
) -> El {
    let t = tok::theme(true);
    let accent = tok::accent(0, true);
    let hidden = if m.enabled { "" } else { ", hidden" };
    let id = m.id;
    let lit = covers_tools(s);
    let body = row()
        .key(CURRENT)
        .h_full()
        .pl(10.0)
        .pr(4.0)
        .gap(6.0)
        .center_y()
        .corners([10.0, 0.0, 0.0, 10.0])
        .fill(if lit {
            accent.alpha(0.3)
        } else {
            Color::TRANSPARENT
        })
        .hover(t.hover)
        .press(t.press)
        .role("switch")
        .checked(lit)
        .label(format!("{name}{hidden}, layers"))
        .child(mask_icon(s, eng, m, 20.0))
        .child(
            text(name.to_string())
                .key(format!("mask-current-name-{}", id.0))
                .font(type_::BODY)
                .color(t.text)
                .max_w(CURRENT_NAME_W)
                .truncate()
                .a11y_hidden(),
        )
        .child(icon(s, "ui:mask-layers", 16.0).a11y_hidden())
        .on_press(tap_layers)
        .on_secondary_press(move |s: &mut State, _, _| set_menu(s, Some(id)));
    let more = el()
        .key(CURRENT_MENU)
        .size(MENU_HIT_W, THUMB)
        .center()
        .corners([0.0, 10.0, 10.0, 0.0])
        .hover(t.hover)
        .press(t.press)
        .role("button")
        .has_popup(HasPopup::Menu)
        .expanded(open)
        .label(format!("{name} actions"))
        .child(icon(s, if open { "ui:chevron-up" } else { "ui:chevron" }, 16.0).a11y_hidden())
        .on_press(move |s: &mut State| set_menu(s, Some(id)))
        .on_secondary_press(move |s: &mut State, _, _| set_menu(s, Some(id)));
    row()
        .key(format!("mask-thumb-{}", id.0))
        .h(THUMB)
        .radius(10.0)
        .center_y()
        .fill(t.control_off)
        .border(RING, accent)
        .opacity(if m.enabled { 1.0 } else { 0.5 })
        .child(body)
        .child(more)
        .on_layout_tx(move |s: &mut State, at, tx| reveal_current(s, id, index, at, tx))
}

/// The selected mask's body on the rail: its Layers toggle.
pub(crate) const CURRENT: &str = "mask-current";
/// The selected mask's ▾ on the rail: its actions.
pub(crate) const CURRENT_MENU: &str = "mask-current-menu";

/// Scrolls the rail's strip, easing, just far enough to show the selected mask `id` (laid out
/// `at`, the `index`th item) the first time it is laid out since it was selected; every later
/// layout (a scroll by the finger, a panel moving the rail) leaves the strip alone.
fn reveal_current(s: &mut State, id: InstanceId, index: usize, at: [f32; 4], tx: &mut Tx) {
    tx.live_only();
    let Some(v) = &mut s.masks.view else { return };
    if v.revealed == Some(id) {
        return;
    }
    v.revealed = Some(id);
    tx.read_layout(RAIL_LIST, move |_: &mut State, strip, tx| {
        let Some(strip) = strip else { return };
        // Every item before it is a thumbnail: where it starts in the strip's content.
        let start = index as f32 * (THUMB + RAIL_GAP);
        let offset = strip[0] + start - at[0];
        let to = if at[0] < strip[0] {
            start - BAR_PAD
        } else if at[0] + at[2] > strip[0] + strip[2] {
            start + at[2] - strip[2] + BAR_PAD
        } else {
            return;
        };
        if (to - offset).abs() > 0.5 {
            tx.scroll_to(RAIL_LIST, to.max(0.0), 0.0);
        }
    });
}

/// Another mask `m`'s thumbnail: its icon with the mask's colour; its name is its label.
/// Tapping it selects the mask, which expands in place; a long press opens its actions.
fn thumb(s: &State, eng: &Engine, m: &MaskStack, name: &str) -> El {
    let t = tok::theme(true);
    let id = m.id;
    let hidden = if m.enabled { "" } else { ", hidden" };
    el().key(format!("mask-thumb-{}", id.0))
        .size(THUMB, THUMB)
        .radius(10.0)
        .center()
        .hover(t.hover)
        .press(t.press)
        .role("button")
        .label(format!("{name}{hidden}"))
        .opacity(if m.enabled { 1.0 } else { 0.5 })
        .child(mask_icon(s, eng, m, 24.0))
        .on_press(move |s: &mut State| press_mask(s, id))
        .on_secondary_press(move |s: &mut State, _, _| set_menu(s, Some(id)))
}

/// Mask mode's rows under the panel: the editor's tool `row` while it shows (built by
/// [`crate::tool_row::tool_bar`] without an inset, untouched; [`crate::tool_row_shown`]),
/// then the [`rail`] above the `bottom` inset. A panel of the Layers level covering the row
/// takes its place at once, as the panel's shell grows into it, so the row has no exit. The
/// rail moves at once with this column, which the stage motion places: on its own spring it
/// would slide by the row's height each time the row comes or goes, dropping off the screen
/// as Layers opens and jumping up as it closes.
pub(crate) fn bottom_bar(s: &State, row_: Option<El>, bottom: f32) -> El {
    col()
        .key("mask-bottom")
        .w_full()
        .children(row_.map(|r| r.transition(Transition::none())))
        .children(rail(s, bottom).map(|r| r.frame_motion(rune::Anim::INSTANT)))
}

/// The Layers panel's header: the selected mask's Hide / Show, Invert and Feather (filled
/// while the feather is on; it opens the feather's panel, whose switch turns it on and off),
/// and its actions.
fn layers_header(s: &State, m: &MaskStack) -> El {
    let t = tok::theme(true);
    let mask = m.id;
    // A button of the mask, its icon over its name (so all fit a narrow phone), filled while
    // `on`.
    let button = |key: &str, ic: &str, label: &str, on: bool| {
        col()
            .key(key.to_string())
            .h(LAYERS_HEADER_H)
            .min_w(48.0)
            .px(4.0)
            .items_center()
            .justify_center()
            .radius(10.0)
            .fill(if on {
                t.control_off
            } else {
                Color::TRANSPARENT
            })
            .hover(t.hover)
            .press(t.press)
            .role("button")
            .label(label.to_string())
            .child(icon(s, ic, 18.0).a11y_hidden())
            .child(
                text(label.to_string())
                    .font(type_::LABEL)
                    .color(t.text)
                    .nowrap()
                    .a11y_hidden(),
            )
    };
    let (hide_icon, hide_label) = if m.enabled {
        ("ui:on", "Hide")
    } else {
        ("ui:off", "Show")
    };
    let feather = feather_of(m).is_some_and(|f| f.enabled);
    row()
        .key("mask-layers-header")
        .w_full()
        .h(LAYERS_HEADER_H)
        .gap(2.0)
        .center_y()
        .child(
            button("mask-hide", hide_icon, hide_label, false)
                .on_press(move |s: &mut State| crate::toggle_entry(s, mask)),
        )
        .child(
            button("mask-invert", "ui:invert", "Invert", m.mask.invert)
                .role("switch")
                .checked(m.mask.invert)
                .on_press(move |s: &mut State| {
                    edit_mask_of(s, mask, Quality::Final, |m| m.mask.invert = !m.mask.invert);
                }),
        )
        .child(
            button("mask-feather", "ui:mask", "Feather", feather)
                .has_popup(HasPopup::Dialog)
                .on_press(move |s: &mut State| open_feather(s, mask)),
        )
        .child(el().grow(1.0))
        .child(
            entry_button(s, "mask-actions".into(), "ui:more", "Mask actions")
                .has_popup(HasPopup::Menu)
                .on_press(move |s: &mut State| set_menu(s, Some(mask))),
        )
}

/// The Feather switch, `on` while the mask's feather is.
fn feather_switch(on: bool) -> El {
    el().key("mask-feather-switch")
        .size(56.0, 48.0)
        .center()
        .role("switch")
        .label("Feather")
        .checked(on)
        .child(widgets::switch_track("mask-feather-switch", on))
}

/// The Layers panel's header height.
const LAYERS_HEADER_H: f32 = 48.0;
/// The Layers panel's "Add layer" row.
const ADD_ROW_H: f32 = 48.0;

/// The Layers panel of mask `id` (the selected one): its header ([`layers_header`]), then its
/// layers in the order they apply, each with its reorder handle, show / hide, edit (opening the
/// layer's panel) and delete, scrolling when they don't fit, and under them "Add layer" (the
/// type dialog), always in view.
pub(crate) fn layers_panel(s: &State, id: InstanceId) -> PanelParts {
    let (Some(eng), Some(rec)) = (s.engine.as_ref(), s.rec.as_ref()) else {
        return PanelParts::body(col());
    };
    let Some(m) = current(s).filter(|m| m.id == id) else {
        return PanelParts::body(col());
    };
    let t = tok::theme(true);
    let drag = s.stack_drag;
    let n = m.mask.layers.len();
    let mut list = col()
        .key(format!("panel-mask-layers-{}", id.0))
        .w_full()
        .gap(STACK_ROW_GAP);
    for (i, l) in m.mask.layers.iter().enumerate() {
        let id = l.source.id;
        let name = instance_name(eng, rec, &l.source);
        let handle = reorder_handle(
            drag,
            id,
            i,
            n - 1,
            crate::uniform_pitches(n),
            &name,
            move |s, to| move_layer(s, i, to),
        );
        let r = entry_row(format!("mask-layer-{}", id.0), false)
            .child(handle)
            .child(
                row_main(
                    s,
                    &l.source.tool.0,
                    name.clone(),
                    combine_name(l.combine),
                    l.source.enabled,
                    id,
                )
                .key(format!("mask-layer-open-{}", id.0))
                .on_press(move |s: &mut State| select_layer(s, id)),
            )
            .child(toggle_button(
                s,
                id,
                l.source.enabled,
                &format!("Show or hide {name}"),
            ))
            .child(
                // The pencil beside the name renames; edit shows what it opens, as the stack's
                // rows do.
                entry_button(
                    s,
                    format!("mask-layer-edit-{}", id.0),
                    "ui:raw",
                    &format!("Edit {name}"),
                )
                .on_press(move |s: &mut State| select_layer(s, id)),
            )
            .child(
                entry_button(
                    s,
                    format!("mask-layer-delete-{}", id.0),
                    "ui:close",
                    &format!("Delete {name}"),
                )
                .on_press(move |s: &mut State| delete_layer_now(s, id)),
            );
        list = list.child(reorder_row(drag, id, i, n, r));
    }
    let add = row()
        .key("mask-add-layer")
        .w_full()
        .h(ADD_ROW_H)
        .px(12.0)
        .gap(12.0)
        .center_y()
        .radius(12.0)
        .hover(t.hover)
        .press(t.press)
        .role("button")
        .has_popup(HasPopup::Dialog)
        .label("Add a layer")
        .child(icon(s, "ui:add", 20.0).a11y_hidden())
        .child(
            text("Add layer")
                .font(type_::BODY)
                .color(t.text)
                .a11y_hidden(),
        )
        .on_press(|s: &mut State| open_picker(s, Picker::Join));
    // The body takes exactly the room under the header, so only the list scrolls.
    let room =
        crate::panel_height(s, PanelView::MaskLayers(m.id)) - LAYERS_HEADER_H - crate::PANEL_PAD_B;
    PanelParts::new(
        layers_header(s, m),
        col()
            .key("mask-layers-body")
            .w_full()
            .h(room.max(ADD_ROW_H))
            .gap(STACK_ROW_GAP)
            .child(
                col()
                    .key("mask-layers")
                    .w_full()
                    .grow(1.0)
                    .min_h(0.0)
                    .child(list)
                    .scroll(ScrollSpec {
                        stick_bottom: false,
                    }),
            )
            .child(add),
    )
}

/// The Layers panel's height for the selected mask: its header, every layer row and "Add
/// layer" (capped like any panel's, its list scrolling beyond).
pub(crate) fn layers_height(s: &State) -> f32 {
    let n = current(s).map_or(0, |m| m.mask.layers.len()) as f32;
    LAYERS_HEADER_H + n * (STACK_ROW_H + STACK_ROW_GAP) + ADD_ROW_H + crate::PANEL_PAD_B
}

/// Mask mode's layers over the photo: the overlay and the pins, then the selected layer's
/// drawing and input, or with the mask selected its open adjustment's.
pub(crate) fn canvas(s: &State, lay: &StageLayout, showing_original: bool) -> Option<(El, El)> {
    let v = s.masks.view.as_ref()?;
    // Until the photo shows the final crop, nothing on it maps right.
    if s.base_crop_view != crate::crop_view(s) {
        return Some((full(el()), full(el())));
    }
    let visuals = full(el().key("mask-visuals")).child(overlay_layer(s, lay));
    let (visuals, input) = match v.selected {
        // An open adjustment's own handles take the photo, as in the editor.
        Selected::Mask => {
            let (drawn, input) = crate::tool_canvas(s, lay, showing_original)
                .unwrap_or_else(|| (full(el()), full(el())));
            (visuals.child(drawn), input)
        }
        Selected::Layer(_) => layer_canvas(s, v, visuals, lay, showing_original),
    };
    Some((visuals, input.child(pins(s, lay))))
}

/// The selected layer's drawing over the photo and its input: a brush paints, a gradient's
/// handles drag.
fn layer_canvas(
    s: &State,
    v: &View,
    mut visuals: El,
    lay: &StageLayout,
    showing_original: bool,
) -> (El, El) {
    let aspect = lay.aspect;
    let input = full(el().key("mask-input")).a11y_hidden();
    let Some((_, l, def)) = current_layer(s) else {
        return (visuals, full(el()));
    };
    let input = if def.callbacks.stroke.is_some() {
        input
            .touch_drags_at_once()
            .on_drag(move |s: &mut State, d: &mut Drag, tx| paint(s, d, aspect, tx))
            .child(brush_circle(s, v, l, lay))
    } else if def.callbacks.drag.is_some() {
        if l.source.enabled
            && !showing_original
            && let Some(map) = layer_mapping(s)
            && let Some(eng) = &s.engine
        {
            visuals = visuals.child(gradient_layer(s, map, eng.clone(), lay));
        }
        input.on_drag(move |s: &mut State, d: &mut Drag, tx| drag_handles(s, d, aspect, tx))
    } else {
        full(el())
    };
    (visuals, input)
}

/// A pin's touch target and dot, in points.
const PIN_HIT: f32 = 44.0;
const PIN_DOT: f32 = 14.0;

/// The top-level masks' pins on the photo while they show ([`pins_visible`]): one at each
/// mask's centre, tapping it selects the mask. A selected layer owns the photo (a brush paints
/// where its pin would be), so they hide then.
fn pins(s: &State, lay: &StageLayout) -> El {
    let mut host = full(el().key("mask-pins"));
    let Some(rec) = s.rec.as_ref() else {
        return host;
    };
    if !pins_visible(s) {
        return host;
    }
    let img = lay.baked.image_rect(lay.size[0], lay.size[1], lay.aspect);
    let selected = s.masks.open_mask();
    let names = shown_names(rec, None);
    for m in top_masks(rec) {
        let id = m.id;
        let Some(at) = pin_at(s, id) else { continue };
        let name = names
            .iter()
            .find_map(|(m, n)| (*m == id).then_some(n.as_str()))
            .unwrap_or_default();
        let (x, y) = (img[0] + at[0] * img[2], img[1] + at[1] * img[3]);
        let on = selected == Some(id);
        let dot = el()
            .size(PIN_DOT, PIN_DOT)
            .radius(PIN_DOT * 0.5)
            .fill(if on {
                mask_colour(id)
            } else {
                Color::BLACK.alpha(0.35)
            })
            .border(2.0, if on { Color::WHITE } else { mask_colour(id) })
            .a11y_hidden();
        host = host.child(
            el().key(format!("mask-pin-{}", id.0))
                .absolute(x - PIN_HIT * 0.5, y - PIN_HIT * 0.5)
                .size(PIN_HIT, PIN_HIT)
                .center()
                .role("button")
                .label(format!("Select {name}"))
                .transition(Transition::none())
                .child(dot)
                .on_press(move |s: &mut State| press_mask(s, id)),
        );
    }
    host
}

/// Fills the stage.
pub(crate) fn full(e: El) -> El {
    e.absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .transition(Transition::none())
}

/// The overlay image to show now: a pick's preview (overlay on or off), or the mask's own.
fn overlay_shown(s: &State) -> Option<&Pixels> {
    if let Some(p) = s.masks.preview
        && s.masks.open_mask() == Some(p.mask)
        && !s.holding_original
    {
        return Some(&s.masks.preview_px);
    }
    let mask = overlay_mask(s).filter(|_| overlay_on(s))?;
    let shown = s.masks.shown.filter(|k| k.mask == mask)?;
    // A stale image stays only while the overlay was up already (turned on); a flash shows
    // nothing until the mask as it is now lands, never the mask as it was.
    let current = wanted_overlay(s).is_some_and(|w| shown.same(w));
    (current || overlay_up(s)).then_some(&s.masks.overlay_px)
}

/// [`overlay_shown`] as RGBA.
#[cfg(test)]
pub(crate) fn overlay_rgba(s: &State) -> Option<(u32, u32, Vec<u8>)> {
    overlay_shown(s)?.to_rgba()
}

/// The mask in red, on the photo's own rectangle.
fn overlay_layer(s: &State, lay: &StageLayout) -> El {
    let host = full(el().key("mask-overlay-host")).a11y_hidden();
    let Some(px) = overlay_shown(s) else {
        return host;
    };
    let [x, y, w, h] = lay.baked.image_rect(lay.size[0], lay.size[1], lay.aspect);
    host.child(
        el().key("mask-overlay")
            .absolute(x, y)
            .size(w, h)
            .pixels(px)
            .transition(Transition::none())
            .a11y_hidden(),
    )
}

/// A gradient's lines ([`widgets::photo_lines`]) and its handles ([`widgets::handle_el`]),
/// both laid out for `lay` and keeping their size on screen while the photo scales live.
fn gradient_layer(s: &State, map: Mapping, eng: Arc<Engine>, lay: &StageLayout) -> El {
    let lines = s.line_layer(lay);
    let unit = map.handles(&eng, [0.0, 0.0, 1.0, 1.0]);
    let place = move |img: [f32; 4]| -> Vec<(String, [f32; 2])> {
        unit.iter()
            .map(|(id, p)| {
                let at = [img[0] + p[0] * img[2], img[1] + p[1] * img[3]];
                (id.clone(), at)
            })
            .collect()
    };
    let mut dots = place(lines.img);
    // The center is drawn last: at 100 % feather it covers the feather handle it beats.
    dots.sort_by_key(|(id, _)| id == "center");
    let mut layer = full(el().key("mask-handles"))
        .a11y_hidden()
        .child(widgets::photo_lines(
            "mask-gradient-lines".into(),
            &lines,
            move |img, _, _| gradient_shape(&place(img), img[2].hypot(img[3])),
        ));
    for (id, at) in dots {
        layer = layer.child(widgets::handle_el(
            format!("mask-handle-{id}"),
            at,
            &lines.counter,
        ));
    }
    layer
}

/// The brush: its circle at the finger while painting. While a brush slider is dragged
/// (Size, Feather, Flow or Layer strength) it shows in the middle with one dab inside, in
/// the mask overlay's red, as the slider values would paint it ([`dab_shape`]).
fn brush_circle(s: &State, v: &View, l: &MaskLayer, lay: &StageLayout) -> El {
    let r = brush_radius(&l.source.params, &lay.baked, lay.size, lay.aspect);
    let id = l.source.id;
    let adjusting = [
        vec![Seg::Key("size".into())],
        vec![Seg::Key("feather".into())],
        vec![Seg::Key("flow".into())],
        vec![Seg::Density],
    ]
    .iter()
    .any(|path| s.drag_moved.contains(&crate::param_key(id, path)));
    let host = full(el().key("brush-circle-host"))
        .clip_soft(0.0)
        .a11y_hidden();
    if v.stroke.is_none() && !adjusting {
        return host;
    }
    let p = &l.source.params;
    let dab = adjusting.then(|| {
        (
            1.0 - p.get::<f32>("feather").unwrap_or(50.0) / 100.0,
            p.get::<f32>("flow").unwrap_or(100.0) / 100.0 * l.density,
        )
    });
    let circle = el()
        .key("brush-circle")
        .absolute(0.0, 0.0)
        .size(r * 2.0, r * 2.0)
        .shape_with(move |_, _| {
            let s = match dab {
                Some((hardness, strength)) => dab_shape(r, hardness, strength),
                None => Shape::new(),
            };
            let outline = |s: Shape, inset: f32, color| {
                let mut pts = widgets::circle([r, r], (r - inset).max(0.5));
                pts.extend(pts.first().copied());
                s.stroke(pts, 1.5, color)
            };
            let s = outline(s, 0.0, Color::BLACK.alpha(0.55));
            outline(s, 1.5, Color::WHITE)
        })
        .transition(Transition::none())
        .a11y_hidden();
    host.child(if adjusting {
        circle.offset(lay.size[0] * 0.5 - r, lay.size[1] * 0.5 - r)
    } else {
        circle.live_offset(&s.masks.cursor)
    })
}

/// One brush dab of radius `r` centred in a `2r` square, in the mask overlay's red: the
/// coverage a dab paints at distance `d` (0 centre, 1 edge) is
/// `strength · (1 − smoothstep(hardness, 1, d))`, as the brush shader paints it (`strength`
/// is Flow times Layer strength), shown at the overlay's opacity. Drawn as nested discs from
/// the edge in, each with the alpha that brings the stack's opacity to the coverage at its
/// radius.
fn dab_shape(r: f32, hardness: f32, strength: f32) -> Shape {
    const RINGS: usize = 24;
    let [cr, cg, cb] = crate::masks::OVERLAY_RGB;
    let red = Color {
        r: cr as f32 / 255.0,
        g: cg as f32 / 255.0,
        b: cb as f32 / 255.0,
        a: 1.0,
    };
    let smoothstep = |e0: f32, e1: f32, x: f32| {
        let t = ((x - e0) / (e1 - e0).max(1e-6)).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    };
    let opacity = |d: f32| {
        crate::masks::OVERLAY_ALPHA
            * strength.clamp(0.0, 1.0)
            * (1.0 - smoothstep(hardness.clamp(0.0, 1.0), 1.0, d))
    };
    let mut s = Shape::new();
    let mut below = 0.0f32;
    for k in 0..RINGS {
        // Each disc covers the ring from its radius in; sample the ring's outer half.
        let d = 1.0 - k as f32 / RINGS as f32;
        let target = opacity(d - 0.5 / RINGS as f32);
        if target <= below {
            continue;
        }
        let a = 1.0 - (1.0 - target) / (1.0 - below).max(1e-6);
        s = s.fill(widgets::circle([r, r], r * d), red.alpha(a));
        below = target;
    }
    s
}

// ── panels ──────────────────────────────────────────────────────────

/// A row's main part: icon, name and a small second line, pressable.
/// The name of `renames` is a [`crate::rename::name_button`]: tapping it renames `renames`
/// rather than pressing the row.
fn row_main(
    s: &State,
    icon_id: &str,
    name: String,
    detail: &str,
    enabled: bool,
    renames: InstanceId,
) -> El {
    let t = tok::theme(true);
    // Room for a layer's name before the row's buttons take it.
    let mut names = col().grow(1.0).min_w(NAME_MIN_W).justify_center().child(
        row()
            .w_full()
            .child(crate::rename::name_button(s, renames, name.clone(), enabled).h(NAME_LINE_H)),
    );
    if !detail.is_empty() {
        names = names.child(
            text(detail.to_string())
                .font(type_::LABEL)
                .color(t.text_secondary)
                .pl(4.0)
                .truncate(),
        );
    }
    let r = row()
        .grow(1.0)
        .min_w(0.0)
        .h(STACK_ROW_H)
        .gap(2.0)
        .center_y()
        .child(icon(s, icon_id, 20.0));
    // The name stays reachable for accessibility: it is its own (rename) button.
    r.radius(12.0)
        .hover(t.hover)
        .press(t.press)
        .role("button")
        .label(if detail.is_empty() {
            name
        } else {
            format!("{name}, {detail}")
        })
        .child(names)
}

/// The least width a layer row gives its name: what is left on a 320 pt phone beside the
/// row's handle and its eye, edit and × (it grows on wider ones).
pub(super) const NAME_MIN_W: f32 = 72.0;

/// The name line of a two-line row, its rename button's height.
const NAME_LINE_H: f32 = 26.0;

/// An icon button that is on or off, filled while on.
fn switch_button(s: &State, key: String, icon_id: &str, label: &str, on: bool) -> El {
    entry_button(s, key, icon_id, label)
        .role("switch")
        .checked(on)
        .fill(if on {
            tok::theme(true).control_off
        } else {
            Color::TRANSPARENT
        })
}

fn toggle_button(s: &State, id: InstanceId, enabled: bool, label: &str) -> El {
    entry_button(
        s,
        format!("toggle-{}", id.0),
        if enabled { "ui:on" } else { "ui:off" },
        label,
    )
    .on_press(move |s: &mut State| crate::toggle_entry(s, id))
}

fn combine_name(c: Combine) -> &'static str {
    match c {
        Combine::Add => "Add",
        Combine::Subtract => "Subtract",
        Combine::Intersect => "Intersect",
    }
}

const COMBINES: [Combine; 3] = [Combine::Add, Combine::Subtract, Combine::Intersect];

/// The Add / Subtract / Intersect choice. The first layer's is fixed to Add and inert.
fn combine_control(
    key: &str,
    value: Combine,
    fixed: bool,
    set: impl Fn(&mut State, Combine) + Clone + 'static,
) -> El {
    let buttons = COMBINES
        .into_iter()
        .map(|c| {
            let name = combine_name(c);
            let set = set.clone();
            let b = segment_button(format!("{key}-{name}"), name, c == value);
            if fixed {
                b.disabled(true)
            } else {
                b.on_press(move |s: &mut State| set(s, c))
            }
        })
        .collect();
    segmented_control(buttons).opacity(if fixed { 0.45 } else { 1.0 })
}

/// The button inverting a layer.
fn invert_button(s: &State, l: &MaskLayer, name: &str) -> El {
    let id = l.source.id;
    let label = format!("Invert {name}");
    switch_button(
        s,
        format!("layer-invert-{}", id.0),
        "ui:invert",
        &label,
        l.invert,
    )
    .on_press(move |s: &mut State| {
        edit_layer(s, id, Quality::Final, |l| l.invert = !l.invert);
    })
}

/// The panel of the open layer: the editor's tool panel on its source (its header pinned),
/// with how the layer joins the mask.
pub(crate) fn layer_panel(
    s: &State,
    id: InstanceId,
    k: &Kit,
    width: f32,
    scale: f32,
) -> PanelParts {
    let Some((m, l, def)) = current_layer(s).filter(|(_, l, _)| l.source.id == id) else {
        return PanelParts::body(col());
    };
    let first = is_first(m, id);
    let ctl = Ctl {
        k,
        id,
        width,
        scale,
        track_h: crate::slider_track_h(s),
        state: s,
    };
    let header = instance_header(s, def, &l.source);
    let mut c = col().key(format!("panel-layer-{}", id.0)).w_full().child(
        row()
            .w_full()
            .gap(4.0)
            .child(el().grow(1.0).min_w(0.0).child(combine_control(
                &format!("combine-{}", id.0),
                l.combine,
                first,
                move |s, combine| {
                    edit_layer(s, id, Quality::Final, |l| l.combine = combine);
                },
            )))
            .child(invert_button(s, l, &def.name)),
    );
    if first {
        c = c.child(
            row().w_full().h(HINT_H).center_y().child(
                text("The first layer always adds.")
                    .font(type_::LABEL)
                    .color(tok::theme(true).text_secondary),
            ),
        );
    }
    if def.id.0 == crate::ai_masks::SUBJECT {
        c = c.child(crate::ai_masks::layer_status(s, id));
    }
    for spec in layer_specs(def) {
        let path = vec![Seg::Key(spec.key.clone())];
        let value = l.source.params.value(&spec.key).cloned();
        let value = value.unwrap_or_else(|| spec.kind.default_value());
        c = c.child(match (&spec.kind, &value) {
            // A share of the photo's long edge: percent, with a decimal for small brushes.
            (
                ParamKind::Float {
                    default, min, max, ..
                },
                ParamValue::Float(x),
            ) if def.callbacks.stroke.is_some() && spec.key == "size" => {
                widgets::slider_with_track(
                    id,
                    &path,
                    &spec.label,
                    *x,
                    *default,
                    (*min, *max),
                    0.0,
                    format!("{:.1}%", x * 100.0),
                    value_entry::Units {
                        unit: Unit::Percent,
                        scale: 100.0,
                        decimals: 1,
                    },
                    width,
                    widgets::SliderTrack::Standard,
                    None,
                    ctl.track_h,
                )
            }
            _ => ctl.value(&spec.label, &spec.kind, &value, path),
        });
    }
    c = c.child(widgets::percent_slider(
        id,
        &[Seg::Density],
        "Layer strength",
        l.density,
        1.0,
        width,
        ctl.track_h,
    ));
    PanelParts::new(header, c.children(crate::packed_tail(s)))
}

/// The "first layer always adds" line's height.
const HINT_H: f32 = 20.0;

/// Whether layer `id` is `m`'s first, whose combine is fixed to Add.
fn is_first(m: &MaskStack, id: InstanceId) -> bool {
    let layers = &m.mask.layers;
    let at = layers.iter().position(|l| l.source.id == id);
    at.is_some_and(|i| always_adds(layers, i))
}

/// The parameters a layer panel shows, in its order. Positions are dragged on the photo and
/// strokes painted there, so neither shows. A mode picked while painting (Brush's Brush |
/// Erase icons) comes first; the color picker is tall, so last.
fn layer_specs(def: &ToolDef) -> Vec<&ParamSpec> {
    let mut specs: Vec<_> = def
        .params
        .iter()
        .filter(|p| !p.hidden && !matches!(p.kind, ParamKind::Point { .. } | ParamKind::Strokes))
        .collect();
    specs.sort_by_key(|p| match &p.kind {
        ParamKind::Bool { .. } => 0,
        ParamKind::Enum { icons, .. } if !icons.is_empty() => 0,
        ParamKind::Color { .. } => 2,
        _ => 1,
    });
    specs
}

/// The rows of layer `id`'s panel under its header, as [`layer_panel`] lays them out `width`
/// wide: the combine row, the first layer's hint, an AI layer's status row, its controls and
/// Layer strength.
pub(crate) fn layer_rows(s: &State, id: InstanceId, width: f32) -> Option<crate::Rows> {
    use crate::Rows;
    let (m, _, def) = current_layer(s).filter(|(_, l, _)| l.source.id == id)?;
    let head = crate::SEGMENTED_H
        + if is_first(m, id) { HINT_H } else { 0.0 }
        + if def.id.0 == crate::ai_masks::SUBJECT {
            crate::ai_masks::status_h(s, id)
        } else {
            0.0
        };
    let controls = layer_specs(def)
        .into_iter()
        .try_fold(Rows::fixed(head), |rows, spec| {
            Some(rows + crate::control_rows(&spec.kind, width)?)
        })?;
    Some(controls + Rows::sliders(1))
}

/// The type sheet, while open: a cell per layer type (the drawn and range types, then the
/// AI ones), rising from the rail ([`above_rail`]) over a scrim that closes it. The choice
/// makes a new mask holding it, or adds a layer of it to the selected mask.
pub(crate) fn picker_dialog(s: &State) -> Option<[El; 2]> {
    let picker = s.masks.view.as_ref()?.picker?;
    let (eng, rec) = (s.engine.as_ref()?, s.rec.as_ref()?);
    let t = tok::theme(true);
    let title = match picker {
        Picker::Create => "New mask".to_string(),
        Picker::Join => format!("Add to {}", mask_title(rec, current(s)?.id)),
    };
    const GAP: f32 = 4.0;
    /// Cells per row: every type alike, sharing the card's width (room for "Background"), in
    /// rows that fit a narrow phone.
    const PER_ROW: usize = 4;
    let inner =
        rune::memo::layout_size("app").map_or(MENU_W, |[w, _]| w).min(MENU_W) - 2.0 * DIALOG_PAD;
    let cell_w = (inner - GAP * (PER_ROW as f32 - 1.0)) / PER_ROW as f32;
    let mut cells = Vec::new();
    for tool in LAYER_TOOLS {
        let Some(def) = eng.registry().tool(&ToolId::new(tool)) else {
            continue;
        };
        cells.push(
            crate::tool_cell_w(
                s,
                format!("mask-type-{}", def.id),
                &def.id.0,
                tool_label(def),
                &def.name,
                false,
                cell_w,
            )
            .on_press(move |s: &mut State| pick(s, &ToolId::new(tool))),
        );
    }
    for ty in AI_LAYER_TYPES {
        if eng.registry().tool(&ToolId::new(ty.tool)).is_none() {
            continue;
        }
        cells.push(
            crate::tool_cell_w(s, format!("mask-type-{}", ty.key), ty.icon, ty.name, ty.name, false, cell_w)
                .on_press(move |s: &mut State| pick_ai(s, ty)),
        );
    }
    let mut grid = col().key("mask-types").w_full().gap(GAP);
    let mut cells = cells.into_iter().peekable();
    while cells.peek().is_some() {
        grid = grid.child(row().w_full().gap(GAP).children(cells.by_ref().take(PER_ROW)));
    }
    let card = col()
        .key("mask-picker")
        .role("dialog")
        .label(title.clone())
        .w_full()
        .max_w(MENU_W)
        .padding(DIALOG_PAD)
        .gap(8.0)
        .corners([20.0, 20.0, 0.0, 0.0])
        .fill(t.card)
        .border(1.0, t.card_border)
        .transition(Transition::move_edge(Edge::Bottom))
        .modal(true, |s: &mut State| {
            close_picker(s);
        })
        .child(
            text(title)
                .key("mask-picker-title")
                .font(type_::SECTION)
                .color(t.text_secondary)
                .px(4.0)
                .truncate(),
        )
        .child(grid);
    Some(above_rail(s, "mask-picker", card, 0.0))
}

/// A modal's scrim and the layer holding `card` `gap` points above the rail, centred across:
/// the rail's type sheet and the mask's actions. The layer ends at that gap, and clips, so a
/// sheet sliding in from its bottom edge rises out of the rail.
fn above_rail(s: &State, key: &str, card: El, gap: f32) -> [El; 2] {
    let scrim = el()
        .key(format!("{key}-scrim"))
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .fill(Color::BLACK.alpha(0.45))
        .a11y_hidden();
    let layer = col()
        .key(format!("{key}-layer"))
        .pin(
            Some(0.0),
            Some(8.0),
            Some(0.0),
            Some(RAIL_H + s.safe_bottom.get() + gap),
        )
        .items_center()
        .justify_end()
        .clip_soft(0.0)
        .child(card);
    [scrim, layer]
}

/// The type dialog's padding.
const DIALOG_PAD: f32 = 12.0;

/// The selected mask's whole feather `id`: a bottom panel like a tool's, in place of the Layers
/// panel it is reached from, so the mask's edge stays in sight while its radius is dragged.
/// Its header holds a back button to the Layers panel and the Feather switch (off keeps the
/// amount); its back button and the selected mask on the rail return to the Layers panel.
pub(crate) fn feather_panel(
    s: &State,
    id: InstanceId,
    k: &Kit,
    width: f32,
    scale: f32,
) -> PanelParts {
    let (Some(inst), Some(eng)) = (s.find_instance(id), s.engine.as_ref()) else {
        return PanelParts::body(col());
    };
    let Some(def) = eng.registry().tool(&inst.tool) else {
        return PanelParts::body(col());
    };
    let t = tok::theme(true);
    let header = row()
        .w_full()
        .h(PANEL_HEADER_H)
        .gap(2.0)
        .center_y()
        .child(
            entry_button(s, "mask-feather-back".into(), "ui:back", "Back to layers")
                .h(PANEL_HEADER_H)
                .on_press(feather_back),
        )
        .child(icon(s, &inst.tool.0, 24.0))
        .child(
            text(def.name.clone())
                .font(type_::TITLE)
                .color(t.text)
                .grow(1.0)
                .min_w(0.0)
                .pl(6.0)
                .truncate(),
        )
        .child(
            feather_switch(inst.enabled)
                .h(PANEL_HEADER_H)
                .on_press(|s: &mut State| {
                    if let Some(mask) = s.masks.open_mask() {
                        toggle_feather(s, mask);
                    }
                }),
        );
    let ctl = Ctl {
        k,
        id,
        width,
        scale,
        track_h: crate::slider_track_h(s),
        state: s,
    };
    PanelParts::new(
        header.key("mask-feather-header"),
        col()
            .key(format!("panel-mask-feather-{}", id.0))
            .w_full()
            .children(ctl.tool_params(def, inst))
            .children(crate::packed_tail(s)),
    )
}

// ── menus ───────────────────────────────────────────────────────────

pub(super) fn set_menu(s: &mut State, menu: Option<InstanceId>) {
    if let Some(v) = &mut s.masks.view {
        v.menu = menu;
    }
}

/// The actions of a mask (the selected mask's ▾ on the rail, a long press on any mask there,
/// or ⋯ in the Layers panel), while open, as a card just above the rail: rename, duplicate (a
/// top-level mask) and delete. Hide / Show, Invert and Feather are the Layers panel's
/// ([`layers_header`]).
pub(crate) fn menu(s: &State) -> Option<[El; 2]> {
    let id = s.masks.view.as_ref()?.menu?;
    let rec = s.rec.as_ref()?;
    find_stack(&rec.stack, id)?;
    let t = tok::theme(true);
    let title = mask_title(rec, id);
    let close = move |s: &mut State| set_menu(s, None);
    let top = rec.stack.iter().any(|e| e.id() == id);
    let mut items = vec![
        menu_item(s, "mask-rename", "ui:edit", "Rename").on_press_tx(move |s: &mut State, tx| {
            close(s);
            let now = tx.clock().max(s.clock);
            crate::rename::open(s, id, now);
        }),
    ];
    if top {
        items.push(
            menu_item(s, "mask-duplicate", "ui:add", "Duplicate").on_press(move |s: &mut State| {
                close(s);
                duplicate_mask(s, id);
            }),
        );
    }
    items.push(menu_item(s, "mask-delete", "ui:remove", "Delete").on_press(
        move |s: &mut State| {
            close(s);
            delete_mask(s, id);
        },
    ));
    let body = col().w_full().gap(2.0).children(items);
    let card = col()
        .key("mask-menu")
        .role("dialog")
        .label(title.clone())
        .w_full()
        .max_w(MENU_W)
        .max_h(560.0)
        .padding(12.0)
        .gap(8.0)
        .radius(20.0)
        .fill(t.card)
        .border(1.0, t.card_border)
        .modal(true, close)
        .child(
            text(title)
                .font(type_::SECTION)
                .color(t.text_secondary)
                .px(4.0),
        )
        .child(
            col()
                .w_full()
                .shrink()
                .min_h(0.0)
                .child(body)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                }),
        );
    let card = col().w_full().px(8.0).items_center().child(card);
    Some(above_rail(s, "mask-menu", card, 8.0))
}

/// The actions menu's width.
pub(crate) const MENU_W: f32 = 360.0;

pub(crate) fn menu_item(s: &State, key: &str, icon_id: &str, label: &str) -> El {
    let t = tok::theme(true);
    row()
        .key(key.to_string())
        .w_full()
        .h(48.0)
        .px(8.0)
        .gap(12.0)
        .center_y()
        .radius(12.0)
        .hover(t.hover)
        .press(t.press)
        .role("button")
        .label(label.to_string())
        .child(icon(s, icon_id, 22.0).a11y_hidden())
        .child(
            text(label.to_string())
                .font(type_::BODY)
                .color(t.text)
                .a11y_hidden(),
        )
}

/// The first-layer warning ([`Confirm`]), when a layer change waits for it: a modal card
/// saying which layer will act as Add, a "Don't show again" checkbox, and Cancel / OK.
pub(crate) fn first_layer_dialog(s: &State) -> Option<[El; 2]> {
    let c = s.masks.confirm.as_ref()?;
    let t = tok::theme(true);
    let accent = tok::accent(0, true);
    let title = "Layer will act as Add";
    let message = format!(
        "\u{201c}{}\u{201d} will act as Add because it becomes the first visible layer.",
        c.layer
    );
    let box_ = el()
        .size(22.0, 22.0)
        .radius(6.0)
        .center()
        .fill(if c.dont_show {
            accent
        } else {
            Color::TRANSPARENT
        })
        .border(
            2.0,
            if c.dont_show {
                accent
            } else {
                t.text_secondary
            },
        )
        .children(c.dont_show.then(|| icon(s, "ui:check", 16.0)))
        .a11y_hidden();
    let checkbox = row()
        .key("first-layer-dont-show")
        .h(48.0)
        .px(4.0)
        .gap(12.0)
        .center_y()
        .radius(12.0)
        .hover(t.hover)
        .press(t.press)
        .role("checkbox")
        .checked(c.dont_show)
        .label("Don't show again")
        .child(box_)
        .child(
            text("Don't show again")
                .font(type_::BODY)
                .color(t.text)
                .a11y_hidden(),
        )
        .on_press(|s: &mut State| {
            if let Some(c) = &mut s.masks.confirm {
                c.dont_show = !c.dont_show;
            }
        });
    let card = col()
        .key("first-layer-dialog")
        .role("dialog")
        .label(title)
        .w_full()
        .max_w(360.0)
        .padding(20.0)
        .gap(12.0)
        .radius(20.0)
        .fill(t.card)
        .border(1.0, t.card_border)
        .modal(true, |s: &mut State| {
            cancel_first_layer_dialog(s);
        })
        .child(text(title).font(type_::TITLE).color(t.text).role("heading"))
        .child(
            text(message)
                .key("first-layer-message")
                .font(type_::BODY)
                .color(t.text_secondary)
                .wrap(),
        )
        .child(checkbox)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .justify_end()
                .child(
                    value_entry::dialog_button("first-layer-cancel", "Cancel", false).on_press(
                        |s: &mut State| {
                            cancel_first_layer_dialog(s);
                        },
                    ),
                )
                .child(
                    value_entry::dialog_button("first-layer-ok", "OK", true)
                        .default_button()
                        .on_press(confirm_first_layer),
                ),
        );
    Some(crate::modal_layers("first-layer", 0.55, card, [0.0; 2]))
}
