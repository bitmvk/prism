use super::*;
use crate::IconId;
use crate::UiIcon;
use crate::document::Progress;
use crate::{Button, ButtonStyle};
use crate::{ButtonFeel, IntoButton};

const MASK_ACCENTS: [usize; 5] = [1, 2, 3, 4, 0];

fn mask_colour(id: InstanceId) -> Color {
    tok::accent(
        MASK_ACCENTS[(id.number() % MASK_ACCENTS.len() as u64) as usize],
        true,
    )
}

pub(crate) fn header(s: &State) -> El {
    let t = tok::theme(true);
    let overlay = overlay_pinned(s);
    let r = row()
        .key(crate::masks::keys::MASK_HEADER)
        .w_full()
        .px(4.0)
        .h(HEADER_H)
        .center_y()
        .fill(tok::accent(0, true).alpha(0.32))
        .child(
            text("Masks")
                .key(crate::masks::keys::MASK_TITLE)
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
                UiIcon::MaskOverlay,
                "Show the mask overlay",
                overlay,
            )
            .role("switch")
            .checked(overlay)
            .on_press(toggle_overlay),
        );
    r.child(
        header_button(s, "mask-done", UiIcon::Check, "Done", false).on_press(|s: &mut State| {
            leave(s);
        }),
    )
}

pub(crate) fn rail(s: &State, bottom: f32) -> Option<El> {
    let v = s.masks.view.as_ref()?;
    let (eng, rec) = (s.engine.get()?, s.session.doc.rec()?);
    let t = tok::theme(true);
    let names = s.mask_names();
    let name_of = |id: InstanceId| names.title(id);
    let mut r = row()
        .key(crate::masks::keys::MASK_RAIL)
        .w_full()
        .h(RAIL_H)
        .px(BAR_PAD)
        .gap(RAIL_GAP)
        .center_y();
    match v.mask.and_then(|id| rec.find_mask_stack(id)) {
        Some(sel) => {
            let holder = mask_path(rec.stack(), sel.id())
                .first()
                .map(|&i| rec.stack()[i].id());
            let mut items = Vec::new();
            for m in top_masks(rec) {
                if m.id() == sel.id() {
                    items.push(current_item(s, eng, m, name_of(m.id()), items.len()));
                    continue;
                }
                items.push(thumb(s, eng, m, name_of(m.id())));
                if holder == Some(m.id()) {
                    items.push(current_item(s, eng, sel, name_of(sel.id()), items.len()));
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
            .key(crate::masks::keys::MASK_RAIL_HOST)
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

pub(crate) const RAIL_LIST: &str = "mask-thumbs";
const RAIL_GAP: f32 = 4.0;

fn new_button(s: &State, label: Option<&str>) -> El {
    let t = tok::theme(true);
    row()
        .h(THUMB)
        .min_w(THUMB)
        .px(if label.is_some() { 12.0 } else { 0.0 })
        .gap(6.0)
        .radius(10.0)
        .center()
        .border(1.0, t.card_border)
        .hover(t.hover)
        .press(t.press)
        .into_button(crate::masks::keys::MASK_NEW, "New mask", ButtonFeel::Plain)
        .el()
        .has_popup(HasPopup::Dialog)
        .child(icon(s, UiIcon::Add, 22.0).a11y_hidden())
        .children(label.map(|l| {
            text(l.to_string())
                .font(type_::BODY)
                .color(t.text)
                .nowrap()
                .a11y_hidden()
        }))
        .on_press(|s: &mut State| open_picker(s, Picker::Create))
}

pub(crate) const THUMB: f32 = 48.0;
pub(crate) const RING: f32 = 2.0;
pub(super) const BAR_PAD: f32 = 4.0;
pub(crate) const RAIL_H: f32 = THUMB + 2.0 * BAR_PAD;
const CURRENT_NAME_W: f32 = 96.0;

fn first_icon<'a>(eng: &'a Engine, m: &MaskStack) -> IconId<'a> {
    m.mask
        .layers
        .first()
        .and_then(|l| eng.registry().tool(l.source.tool()))
        .map_or(IconId::Ui(UiIcon::Mask), |d| IconId::Tool(&d.id))
}

fn mask_icon(s: &State, eng: &Engine, m: &MaskStack, size: f32) -> El {
    let dot = el()
        .key(format!("mask-dot-{}", m.id().number()))
        .absolute(size - 5.0, 0.0)
        .size(8.0, 8.0)
        .radius(4.0)
        .fill(mask_colour(m.id()))
        .a11y_hidden();
    el().key(crate::masks::keys::mask_thumb_icon(m.id()))
        .size(size, size)
        .a11y_hidden()
        .child(icon(s, first_icon(eng, m), size))
        .child(dot)
}

fn current_item(s: &State, eng: &Engine, m: &MaskStack, name: &str, index: usize) -> El {
    let t = tok::theme(true);
    let accent = tok::accent(0, true);
    let hidden = if m.enabled { "" } else { ", hidden" };
    let id = m.id();
    let lit = covers_tools(s);
    let body = row()
        .key(CURRENT)
        .h_full()
        .px(10.0)
        .gap(6.0)
        .center_y()
        .radius(10.0)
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
                .key(crate::masks::keys::mask_current_name(id))
                .font(type_::BODY)
                .color(t.text)
                .max_w(CURRENT_NAME_W)
                .truncate()
                .a11y_hidden(),
        )
        .on_press(tap_layers)
        .on_secondary_press(move |s: &mut State, _, _| open_menu(s, id));
    row()
        .key(crate::masks::keys::mask_thumb(id))
        .h(THUMB)
        .radius(10.0)
        .center_y()
        .fill(t.control_off)
        .border(RING, accent)
        .opacity(if m.enabled { 1.0 } else { 0.5 })
        .child(body)
        .on_layout_tx(move |s: &mut State, at, tx| reveal_current(s, id, index, at, tx))
}

pub(crate) const CURRENT: &str = "mask-current";

fn reveal_current(s: &mut State, id: InstanceId, index: usize, at: [f32; 4], tx: &mut Tx) {
    tx.live_only();
    let Some(v) = &mut s.masks.view else { return };
    if v.revealed == Some(id) {
        return;
    }
    v.revealed = Some(id);
    tx.read_layout(RAIL_LIST, move |_: &mut State, strip, tx| {
        let Some(strip) = strip else { return };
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

fn thumb(s: &State, eng: &Engine, m: &MaskStack, name: &str) -> El {
    let t = tok::theme(true);
    let id = m.id();
    let hidden = if m.enabled { "" } else { ", hidden" };
    el().size(THUMB, THUMB)
        .radius(10.0)
        .center()
        .hover(t.hover)
        .press(t.press)
        .into_button(
            crate::masks::keys::mask_thumb(id),
            format!("{name}{hidden}"),
            ButtonFeel::Plain,
        )
        .el()
        .opacity(if m.enabled { 1.0 } else { 0.5 })
        .child(mask_icon(s, eng, m, 24.0))
        .on_press(move |s: &mut State| press_mask(s, id))
        .on_secondary_press(move |s: &mut State, _, _| open_menu(s, id))
}

pub(crate) fn bottom_bar(s: &State, row_: Option<El>, bottom: f32) -> El {
    col()
        .key("mask-bottom")
        .w_full()
        .children(row_.map(|r| r.transition(Transition::none())))
        .children(rail(s, bottom).map(|r| r.frame_motion(rune::Anim::INSTANT)))
}

fn layers_header(s: &State, m: &MaskStack) -> El {
    let t = tok::theme(true);
    let mask = m.id();
    let button = |key: &str, ic: UiIcon, label: &str, on: bool| {
        col()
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
            .into_button(key.to_string(), label.to_string(), ButtonFeel::Plain)
            .el()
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
        (UiIcon::On, "Hide")
    } else {
        (UiIcon::Off, "Show")
    };
    let feather = feather_of(m).is_some_and(|f| f.enabled());
    row()
        .key(crate::masks::keys::MASK_LAYERS_HEADER)
        .w_full()
        .h(LAYERS_HEADER_H)
        .gap(2.0)
        .center_y()
        .child(
            button("mask-hide", hide_icon, hide_label, false)
                .on_press(move |s: &mut State| crate::toggle_entry(s, mask)),
        )
        .child(
            button("mask-invert", UiIcon::Invert, "Invert", m.mask.invert)
                .role("switch")
                .checked(m.mask.invert)
                .on_press(move |s: &mut State| {
                    edit_mask_of(s, mask, Progress::Completed, |m| {
                        m.mask.invert = !m.mask.invert
                    });
                }),
        )
        .child(
            button("mask-feather", UiIcon::Mask, "Feather", feather)
                .has_popup(HasPopup::Dialog)
                .on_press(move |s: &mut State| open_feather(s, mask)),
        )
        .child(el().grow(1.0))
        .child(
            entry_button(s, "mask-actions".into(), UiIcon::More, "Mask actions")
                .has_popup(HasPopup::Menu)
                .on_press(move |s: &mut State| open_menu(s, mask)),
        )
}

fn feather_switch(on: bool) -> El {
    el().key(crate::masks::keys::MASK_FEATHER_SWITCH)
        .size(56.0, 48.0)
        .center()
        .role("switch")
        .label("Feather")
        .checked(on)
        .child(widgets::switch_track(
            crate::masks::keys::MASK_FEATHER_SWITCH,
            on,
        ))
}

const LAYERS_HEADER_H: f32 = 48.0;
const ADD_ROW_H: f32 = 48.0;

pub(crate) fn layers_panel(s: &State, id: InstanceId) -> Option<PanelParts> {
    let (Some(eng), Some(rec)) = (s.engine.get(), s.session.doc.rec()) else {
        return None;
    };
    let m = current(s).filter(|m| m.id() == id)?;
    let t = tok::theme(true);
    let drag = s.session.drags.stack;
    let n = m.mask.layers.len();
    let mut list = col()
        .key(format!("panel-mask-layers-{}", id.number()))
        .w_full()
        .gap(STACK_ROW_GAP);
    for (i, l) in m.mask.layers.iter().enumerate() {
        let id = l.source.id();
        let flag = crate::tool_sources_ui::row_flag(s, eng, &l.source);
        let missing = flag
            .as_ref()
            .is_some_and(crate::tool_sources_ui::RowFlag::skipped);
        let name = flag
            .map(crate::tool_sources_ui::RowFlag::into_label)
            .unwrap_or_else(|| instance_name(eng, rec, &l.source));
        let open = move |s: &mut State| {
            if missing {
                crate::tool_sources_ui::open_missing(s, id);
            } else {
                select_layer(s, id);
            }
        };
        let handle = reorder_handle(
            drag,
            crate::DragRow::Entry(id),
            i,
            n - 1,
            crate::uniform_pitches(n),
            &name,
            move |s, to| move_layer(s, i, to),
        );
        let r = entry_row(format!("mask-layer-{}", id.number()), false)
            .child(handle)
            .child(
                row_main(
                    s,
                    IconId::Tool(l.source.tool()),
                    name.clone(),
                    combine_name(l.combine),
                    l.source.enabled() && !missing,
                    missing,
                    id,
                )
                .on_press(open),
            )
            .child(toggle_button(
                s,
                id,
                l.source.enabled(),
                &format!("Show or hide {name}"),
            ))
            .child(
                entry_button(
                    s,
                    crate::masks::keys::mask_layer_edit(id),
                    UiIcon::Raw,
                    &format!("Edit {name}"),
                )
                .on_press(open),
            )
            .child(
                entry_button(
                    s,
                    crate::masks::keys::mask_layer_delete(id),
                    UiIcon::Close,
                    &format!("Delete {name}"),
                )
                .on_press(move |s: &mut State| delete_layer_now(s, id)),
            );
        list = list.child(reorder_row(drag, crate::DragRow::Entry(id), i, n, r));
    }
    let add = row()
        .w_full()
        .h(ADD_ROW_H)
        .px(12.0)
        .gap(12.0)
        .center_y()
        .radius(12.0)
        .hover(t.hover)
        .press(t.press)
        .into_button(
            crate::masks::keys::MASK_ADD_LAYER,
            "Add a layer",
            ButtonFeel::Plain,
        )
        .el()
        .has_popup(HasPopup::Dialog)
        .child(icon(s, UiIcon::Add, 20.0).a11y_hidden())
        .child(
            text("Add layer")
                .font(type_::BODY)
                .color(t.text)
                .a11y_hidden(),
        )
        .on_press(|s: &mut State| open_picker(s, Picker::Join));
    let room = crate::panel_height(s, PanelView::MaskLayers(m.id()))
        - LAYERS_HEADER_H
        - crate::PANEL_PAD_B;
    Some(PanelParts::new(
        layers_header(s, m),
        col()
            .key("mask-layers-body")
            .w_full()
            .h(room.max(ADD_ROW_H))
            .gap(STACK_ROW_GAP)
            .child(
                col()
                    .key(crate::masks::keys::MASK_LAYERS)
                    .w_full()
                    .grow(1.0)
                    .min_h(0.0)
                    .child(list)
                    .scroll(ScrollSpec {
                        stick_bottom: false,
                    }),
            )
            .child(add),
    ))
}

pub(crate) fn layers_height(s: &State) -> f32 {
    let n = current(s).map_or(0, |m| m.mask.layers.len()) as f32;
    LAYERS_HEADER_H + n * (STACK_ROW_H + STACK_ROW_GAP) + ADD_ROW_H + crate::PANEL_PAD_B
}

pub(crate) fn canvas(s: &State, lay: &StageLayout, showing_original: bool) -> Option<(El, El)> {
    let v = s.masks.view.as_ref()?;
    if s.session.shown.fit.crop_view() != crate::crop_view(s) {
        return Some((full(el()), full(el())));
    }
    let visuals = full(el().key("mask-visuals")).child(overlay_layer(s, lay));
    let (visuals, input) = match v.selected {
        Selected::Mask => {
            let (drawn, input) = crate::tool_canvas(s, lay, showing_original)
                .unwrap_or_else(|| (full(el()), full(el())));
            (visuals.child(drawn), input)
        }
        Selected::Layer(_) => layer_canvas(s, v, visuals, lay, showing_original),
    };
    Some((visuals, input.child(pins(s, lay))))
}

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
    let input = if def.callbacks.defines(Hook::Stroke) {
        input
            .touch_drags_at_once()
            .on_drag(move |s: &mut State, d: &mut Drag, tx| paint(s, d, aspect, tx))
            .child(brush_circle(s, v, l, lay))
    } else if def.callbacks.defines(Hook::Drag) {
        if l.source.enabled()
            && !showing_original
            && let Some(map) = layer_mapping(s)
            && let Some(eng) = s.engine.get()
        {
            visuals = visuals.child(gradient_layer(s, map, eng.clone(), lay));
        }
        input.on_drag(move |s: &mut State, d: &mut Drag, tx| drag_handles(s, d, aspect, tx))
    } else {
        full(el())
    };
    (visuals, input)
}

const PIN_HIT: f32 = 44.0;
const PIN_DOT: f32 = 14.0;

fn pins(s: &State, lay: &StageLayout) -> El {
    let mut host = full(el().key("mask-pins"));
    let Some(rec) = s.session.doc.rec() else {
        return host;
    };
    if !pins_visible(s) {
        return host;
    }
    let img = lay.baked.image_rect(lay.size, lay.aspect);
    let selected = s.masks.open_mask();
    let names = s.mask_names();
    for m in top_masks(rec) {
        let id = m.id();
        let Some(at) = pin_at(s, id) else { continue };
        let name = names.title(id);
        let crate::geometry::StagePt { x, y } = img.at_uv(at);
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
            el().absolute(x - PIN_HIT * 0.5, y - PIN_HIT * 0.5)
                .size(PIN_HIT, PIN_HIT)
                .center()
                .into_button(
                    crate::masks::keys::mask_pin(id),
                    format!("Select {name}"),
                    ButtonFeel::Plain,
                )
                .el()
                .transition(Transition::none())
                .child(dot)
                .on_press(move |s: &mut State| press_mask(s, id)),
        );
    }
    host
}

pub(crate) fn full(e: El) -> El {
    e.absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .transition(Transition::none())
}

pub(crate) fn overlay_shown(s: &State) -> Option<&GpuImage> {
    if let Some(p) = s.masks.preview
        && s.masks.open_mask() == Some(p.mask)
        && !s.session.original.holding()
    {
        return Some(&s.masks.preview_overlay);
    }
    let mask = overlay_mask(s).filter(|_| overlay_on(s))?;
    let shown = s.masks.shown.filter(|k| k.mask == mask)?;
    let current = wanted_overlay(s).is_some_and(|w| shown.same(w));
    (current || overlay_up(s)).then_some(&s.masks.overlay)
}

#[cfg(test)]
pub(crate) fn overlay_rgba(s: &State) -> Option<(u32, u32, Vec<u8>)> {
    overlay_shown(s)?.to_rgba(&crate::readback::OffTheUiThread::checked_by_a_test())
}

fn overlay_layer(s: &State, lay: &StageLayout) -> El {
    let host = full(el().key("mask-overlay-host")).a11y_hidden();
    let Some(px) = overlay_shown(s) else {
        return host;
    };
    let [x, y, w, h] = lay.baked.image_rect(lay.size, lay.aspect).to_xywh();
    host.child(
        px.paint_over(
            el().key(crate::masks::keys::MASK_OVERLAY)
                .absolute(x, y)
                .size(w, h)
                .transition(Transition::none())
                .a11y_hidden(),
        ),
    )
}

fn gradient_layer(s: &State, map: Mapping, eng: Arc<Engine>, lay: &StageLayout) -> El {
    let lines = s.line_layer(lay);
    let unit = map.handles_uv(&eng);
    let place = move |img: crate::geometry::StageRect| -> Vec<(String, crate::geometry::StagePt)> {
        unit.iter()
            .map(|(id, p)| (id.clone(), img.at_uv(*p)))
            .collect()
    };
    let mut dots = place(lines.img);
    dots.sort_by_key(|(id, _)| id == "center");
    let mut layer = full(el().key("mask-handles"))
        .a11y_hidden()
        .child(widgets::photo_lines(
            "mask-gradient-lines".into(),
            &lines,
            move |img, _, _| gradient_shape(&place(img), img.size.width.hypot(img.size.height)),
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

fn brush_circle(s: &State, v: &View, l: &MaskLayer, lay: &StageLayout) -> El {
    let r = brush_radius_pt(l.source.params(), &lay.baked, lay.size, lay.aspect);
    let id = l.source.id();
    let adjusting = [
        Field::from(param_path!("size")),
        Field::from(param_path!("feather")),
        Field::from(param_path!("flow")),
        Field::Density,
    ]
    .iter()
    .any(|path| s.drag_moved.contains(&crate::param_key(id, path)));
    let host = full(el().key("brush-circle-host"))
        .clip_soft(0.0)
        .a11y_hidden();
    if v.stroke.is_none() && !adjusting {
        return host;
    }
    let p = l.source.params();
    let dab = adjusting.then(|| {
        (
            1.0 - p.at_as::<f32>(param_path!("feather")).unwrap_or(50.0) / 100.0,
            p.at_as::<f32>(param_path!("flow")).unwrap_or(100.0) / 100.0 * l.density,
        )
    });
    let circle = el()
        .key(crate::masks::keys::BRUSH_CIRCLE)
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
        circle.offset(lay.size.width * 0.5 - r, lay.size.height * 0.5 - r)
    } else {
        circle.live_offset(&s.masks.cursor)
    })
}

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
    let brush_shader_coverage =
        |d: f32| strength.clamp(0.0, 1.0) * (1.0 - smoothstep(hardness.clamp(0.0, 1.0), 1.0, d));
    let overlay_opacity = |d: f32| crate::masks::OVERLAY_ALPHA * brush_shader_coverage(d);
    let mut s = Shape::new();
    let mut below = 0.0f32;
    for k in 0..RINGS {
        let d = 1.0 - k as f32 / RINGS as f32;
        let ring_sample_d = d - 0.5 / RINGS as f32;
        let target = overlay_opacity(ring_sample_d);
        if target <= below {
            continue;
        }
        let a = 1.0 - (1.0 - target) / (1.0 - below).max(1e-6);
        s = s.fill(widgets::circle([r, r], r * d), red.alpha(a));
        below = target;
    }
    s
}

fn row_main(
    s: &State,
    icon_id: IconId,
    name: String,
    detail: &str,
    enabled: bool,
    missing: bool,
    renames: InstanceId,
) -> El {
    let t = tok::theme(true);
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
        .child(icon(s, icon_id, 20.0).opacity(if missing { 0.4 } else { 1.0 }));
    let label = if detail.is_empty() {
        name
    } else {
        format!("{name}, {detail}")
    };
    r.radius(12.0)
        .hover(t.hover)
        .press(t.press)
        .into_button(
            crate::masks::keys::mask_layer_open(renames),
            label,
            ButtonFeel::Plain,
        )
        .el()
        .child(names)
}

pub(super) const NAME_MIN_W: f32 = 72.0;

const NAME_LINE_H: f32 = 26.0;

fn switch_button<'i>(
    s: &State,
    key: String,
    icon_id: impl Into<IconId<'i>>,
    label: &str,
    on: bool,
) -> El {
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
        crate::stack_panel::keys::toggle(id),
        if enabled { UiIcon::On } else { UiIcon::Off },
        label,
    )
    .on_press(move |s: &mut State| crate::toggle_entry(s, id))
}

pub(in crate::masks) fn combine_name(c: Combine) -> &'static str {
    match c {
        Combine::Add => "Add",
        Combine::Subtract => "Subtract",
        Combine::Intersect => "Intersect",
    }
}

const COMBINES: [Combine; 3] = [Combine::Add, Combine::Subtract, Combine::Intersect];

fn combine_control(
    id: InstanceId,
    value: Combine,
    fixed: bool,
    set: impl Fn(&mut State, Combine) + Clone + 'static,
) -> El {
    let buttons = COMBINES
        .into_iter()
        .map(|c| {
            let name = combine_name(c);
            let set = set.clone();
            let b = segment_button(crate::masks::keys::combine(id, c), name, c == value);
            if fixed {
                b.disabled(true)
            } else {
                b.on_press(move |s: &mut State| set(s, c))
            }
        })
        .collect();
    segmented_control(buttons).opacity(if fixed { 0.45 } else { 1.0 })
}

fn invert_button(s: &State, l: &MaskLayer, name: &str) -> El {
    let id = l.source.id();
    let label = format!("Invert {name}");
    switch_button(
        s,
        crate::masks::keys::layer_invert(id),
        UiIcon::Invert,
        &label,
        l.invert,
    )
    .on_press(move |s: &mut State| {
        edit_layer(s, id, Progress::Completed, |l| l.invert = !l.invert);
    })
}

pub(crate) fn layer_panel(
    s: &State,
    id: InstanceId,
    k: &Kit,
    width: f32,
    scale: f32,
) -> Option<PanelParts> {
    let (m, l, def) = current_layer(s).filter(|(_, l, _)| l.source.id() == id)?;
    let first = is_first(m, id);
    let ctl = Ctl::new(k, id, width, scale, s);
    let header = instance_header(s, def, &l.source);
    let mut c = col()
        .key(crate::masks::keys::panel_layer(id))
        .w_full()
        .child(
            row()
                .w_full()
                .gap(4.0)
                .child(el().grow(1.0).min_w(0.0).child(combine_control(
                    id,
                    l.combine,
                    first,
                    move |s, combine| {
                        edit_layer(s, id, Progress::Completed, |l| l.combine = combine);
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
    } else {
        c = c.children(crate::bakes::status(s, def, id));
    }
    for spec in layer_specs(def) {
        let path = ParamPath::key(&spec.key);
        let item = crate::ParamItem::of_spec(spec, l.source.params().at(&path), path);
        c = c.child(match (item.kind, item.value.as_ref()) {
            (
                ParamKind::Float {
                    default, min, max, ..
                },
                ParamValue::Float(x),
            ) if def.callbacks.defines(Hook::Stroke) && spec.key == "size" => {
                ctl.slider(crate::ParamSlider {
                    path: &Field::param(item.path.clone()),
                    label: &spec.label,
                    value: *x,
                    default: *default,
                    range: (*min, *max),
                    step: 0.0,
                    format: crate::value_format::ValueFormat::TENTH_PERCENT_OF_ONE,
                    pick: None,
                })
            }
            _ => ctl.value(&item),
        });
    }
    c = c.child(ctl.slider(crate::ParamSlider {
        path: &Field::Density,
        label: "Layer strength",
        value: l.density,
        default: FULL_LAYER_STRENGTH,
        range: (0.0, FULL_LAYER_STRENGTH),
        step: 0.0,
        format: crate::value_format::ValueFormat::WHOLE_PERCENT_OF_ONE,
        pick: None,
    }));
    Some(PanelParts::new(header, c.children(crate::packed_tail(s))))
}

const HINT_H: f32 = 20.0;
const FULL_LAYER_STRENGTH: f32 = 1.0;

fn is_first(m: &MaskStack, id: InstanceId) -> bool {
    let layers = &m.mask.layers;
    let at = layers.iter().position(|l| l.source.id() == id);
    at.is_some_and(|i| is_first_enabled_layer(layers, i))
}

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

pub(crate) fn layer_rows(s: &State, id: InstanceId, width: f32) -> Option<crate::Rows> {
    use crate::Rows;
    let (m, _, def) = current_layer(s).filter(|(_, l, _)| l.source.id() == id)?;
    let head = crate::SEGMENTED_H
        + if is_first(m, id) { HINT_H } else { 0.0 }
        + if def.id.0 == crate::ai_masks::SUBJECT {
            crate::ai_masks::status_h(s, id)
        } else {
            crate::bakes::status_h(s, def, id)
        };
    let controls = layer_specs(def)
        .into_iter()
        .try_fold(Rows::fixed(head), |rows, spec| {
            Some(rows + crate::control_rows(&spec.kind, width)?)
        })?;
    Some(controls + Rows::sliders(1))
}

pub(crate) fn picker_dialog(s: &State) -> Option<[El; 2]> {
    let picker = s.masks.view.as_ref()?.picker()?;
    let eng = s.engine.get()?;
    let t = tok::theme(true);
    let title = match picker {
        Picker::Create => "New mask".to_string(),
        Picker::Join => format!("Add to {}", s.mask_names().title(current(s)?.id())),
    };
    const GAP: f32 = 4.0;
    const PER_ROW: usize = 4;
    let inner = rune::memo::layout_size("app")
        .map_or(MENU_W, |[w, _]| w)
        .min(MENU_W)
        - 2.0 * DIALOG_PAD;
    let cell_w = (inner - GAP * (PER_ROW as f32 - 1.0)) / PER_ROW as f32;
    let mut cells = Vec::new();
    for def in layer_tools(eng) {
        let tool = def.id.clone();
        cells.push(
            crate::tool_cell_w(
                s,
                crate::masks::keys::mask_type(&def.id),
                &def.id,
                tool_label(def),
                &def.name,
                false,
                cell_w,
            )
            .on_press(move |s: &mut State| pick(s, &tool)),
        );
    }
    for ty in AI_LAYER_TYPES {
        let Some(def) = eng.registry().tool(&ToolId::new(ty.tool)) else {
            continue;
        };
        cells.push(
            crate::tool_cell_w(
                s,
                crate::masks::keys::mask_type(&ty.key),
                ty.icon(&def.id),
                ty.name,
                ty.name,
                false,
                cell_w,
            )
            .on_press(move |s: &mut State| pick_ai(s, ty)),
        );
    }
    let mut grid = col().key("mask-types").w_full().gap(GAP);
    let mut cells = cells.into_iter().peekable();
    while cells.peek().is_some() {
        grid = grid.child(
            row()
                .w_full()
                .gap(GAP)
                .children(cells.by_ref().take(PER_ROW)),
        );
    }
    let card = col()
        .key(crate::masks::keys::MASK_PICKER)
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
                .key(crate::masks::keys::MASK_PICKER_TITLE)
                .font(type_::SECTION)
                .color(t.text_secondary)
                .px(4.0)
                .truncate(),
        )
        .child(grid);
    Some(above_rail(s, crate::masks::keys::MASK_PICKER, card, 0.0))
}

fn above_rail(s: &State, key: &str, card: El, gap: f32) -> [El; 2] {
    let scrim = crate::scrim(crate::Look::of(s), key, crate::Scrim::Sheet);
    let layer = col()
        .key(crate::chrome::keys::layer(key))
        .pin(
            Some(0.0),
            Some(8.0),
            Some(0.0),
            Some(RAIL_H + s.safe_bottom_pt() + gap),
        )
        .items_center()
        .justify_end()
        .clip_soft(0.0)
        .child(card);
    [scrim, layer]
}

const DIALOG_PAD: f32 = 12.0;

pub(crate) fn feather_panel(
    s: &State,
    id: InstanceId,
    k: &Kit,
    width: f32,
    scale: f32,
) -> Option<PanelParts> {
    let (Some(inst), Some(eng)) = (s.find_instance(id), s.engine.get()) else {
        return None;
    };
    let def = eng.registry().tool(inst.tool())?;
    let t = tok::theme(true);
    let header = row()
        .w_full()
        .h(PANEL_HEADER_H)
        .gap(2.0)
        .center_y()
        .child(
            entry_button(
                s,
                "mask-feather-back".into(),
                UiIcon::Back,
                "Back to layers",
            )
            .h(PANEL_HEADER_H)
            .on_press(feather_back),
        )
        .child(icon(s, inst.tool(), 24.0))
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
            feather_switch(inst.enabled())
                .h(PANEL_HEADER_H)
                .on_press(|s: &mut State| {
                    if let Some(mask) = s.masks.open_mask() {
                        toggle_feather(s, mask);
                    }
                }),
        );
    let ctl = Ctl::new(k, id, width, scale, s);
    Some(PanelParts::new(
        header.key(crate::masks::keys::MASK_FEATHER_HEADER),
        col()
            .key(format!("panel-mask-feather-{}", id.number()))
            .w_full()
            .children(ctl.tool_params(def, inst))
            .children(crate::packed_tail(s)),
    ))
}

pub(super) fn open_menu(s: &mut State, mask: InstanceId) {
    if let Some(v) = &mut s.masks.view {
        v.modal = Modal::Menu(mask);
    }
}

pub(crate) fn menu(s: &State) -> Option<[El; 2]> {
    let id = s.masks.view.as_ref()?.menu()?;
    let rec = s.session.doc.rec()?;
    rec.find_mask_stack(id)?;
    let t = tok::theme(true);
    let title = s.mask_names().title(id).to_string();
    let close = |s: &mut State| {
        close_menu(s);
    };
    let top = rec.stack().iter().any(|e| e.id() == id);
    let mut items = vec![
        menu_item(s, "mask-rename", UiIcon::Edit, "Rename").on_press(
            move |s: &mut State, tx: &mut Tx| {
                close(s);
                let now = tx.clock().max(s.clock);
                crate::rename::open(s, id, now);
            },
        ),
    ];
    if top {
        items.push(
            menu_item(s, "mask-duplicate", UiIcon::Add, "Duplicate").on_press(
                move |s: &mut State| {
                    close(s);
                    duplicate_mask(s, id);
                },
            ),
        );
    }
    items.push(
        menu_item(s, "mask-delete", UiIcon::Remove, "Delete").on_press(move |s: &mut State| {
            close(s);
            delete_mask(s, id);
        }),
    );
    let body = col().w_full().gap(2.0).children(items);
    let card = col()
        .key(crate::masks::keys::MASK_MENU)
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
    Some(above_rail(s, crate::masks::keys::MASK_MENU, card, 8.0))
}

pub(crate) const MENU_W: f32 = 360.0;

pub(crate) fn menu_item<'i>(
    s: &State,
    key: &str,
    icon_id: impl Into<IconId<'i>>,
    label: &str,
) -> El {
    Button::new(key, label, ButtonStyle::MenuItem)
        .icon(s, icon_id)
        .el()
}

pub(crate) fn first_layer_dialog(s: &State) -> Option<[El; 2]> {
    let c = s.masks.view.as_ref()?.first_layer_confirm()?;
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
        .children(c.dont_show.then(|| icon(s, UiIcon::Check, 16.0)))
        .a11y_hidden();
    let checkbox = row()
        .key(crate::masks::keys::FIRST_LAYER_DONT_SHOW)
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
            if let Some(View {
                modal: Modal::FirstLayerConfirm(c),
                ..
            }) = &mut s.masks.view
            {
                c.dont_show = !c.dont_show;
            }
        });
    let card = col()
        .key(crate::masks::keys::FIRST_LAYER_DIALOG)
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
                .key(crate::masks::keys::FIRST_LAYER_MESSAGE)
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
                    value_entry::dialog_button(
                        crate::Look::of(s),
                        "first-layer-cancel",
                        "Cancel",
                        false,
                    )
                    .on_press(|s: &mut State| {
                        cancel_first_layer_dialog(s);
                    }),
                )
                .child(
                    value_entry::dialog_button(crate::Look::of(s), "first-layer-ok", "OK", true)
                        .default_button()
                        .on_press(confirm_first_layer),
                ),
        );
    Some(crate::modal_layers(
        crate::Look::of(s),
        "first-layer",
        crate::Scrim::Dialog,
        card,
        [0.0; 2],
    ))
}
