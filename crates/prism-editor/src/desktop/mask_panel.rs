use super::*;
use crate::masks::{self, AI_LAYER_TYPES, Picker, layer_tools};
use prism_core::edit::{Combine, MaskStack};
use rune::{Edge, GrowthSpec, Transition};

const ICON_BUTTON: f32 = 22.0;
const ICON: f32 = 14.0;
const CHEVRON: f32 = 12.0;
const SWATCH: f32 = 14.0;
const SUB_H: f32 = 24.0;
const MASK_ROW_H: f32 = ROW_H + 4.0;

pub(super) fn view(s: &State, k: &Kit, width: f32, scale: f32) -> El {
    let t = tok::theme(true);
    let Some(rec) = s.session.doc.rec() else {
        return col();
    };
    let head = row()
        .key("desk-masks-head")
        .w_full()
        .h(SECTION_H)
        .px(SIDE_PAD)
        .center_y()
        .child(
            text("MASKS")
                .font(SECTION_FONT)
                .color(t.text_secondary)
                .grow(1.0),
        )
        .child(
            icon_button(
                s,
                "desk-mask-overlay",
                "ui:mask-overlay",
                "Show overlay (O)",
            )
            .checked(masks::overlay_pinned(s))
            .opacity(if masks::overlay_pinned(s) { 1.0 } else { 0.55 })
            .on_press(masks::toggle_overlay),
        )
        .child(
            icon_button(s, "desk-mask-new", "ui:add", "New mask").on_press(|s: &mut State| {
                masks::create_empty_mask(s);
            }),
        );
    let list = masks::top_masks(rec).fold(
        col()
            .key("desk-mask-list")
            .w_full()
            .px(SIDE_PAD)
            .gap(6.0)
            .growth(GrowthSpec::default()),
        |c, m| c.child(mask_block(s, k, m, width, scale)),
    );
    let empty = masks::top_masks(rec).next().is_none();
    col()
        .key("desk-masks")
        .w_full()
        .pb(10.0)
        .child(head)
        .children(empty.then(|| {
            text("Click + to make a mask, then add parts to choose what it selects.")
                .font(ROW_FONT)
                .color(t.text_secondary)
                .px(SIDE_PAD)
                .py(6.0)
                .wrap()
        }))
        .child(list)
        .children(
            s.masks
                .open_mask()
                .map(|id| adjustments(s, k, id, width, scale)),
        )
}

fn adjustments(s: &State, k: &Kit, mask: InstanceId, width: f32, scale: f32) -> El {
    let t = tok::theme(true);
    let name = s
        .session.doc
        .rec()
        .map(|rec| masks::mask_title(rec, mask))
        .unwrap_or_default();
    col()
        .key("desk-mask-adjustments")
        .w_full()
        .mt(10.0)
        .child(el().w_full().h(1.0).fill(t.separator).a11y_hidden())
        .child(
            row()
                .w_full()
                .h(SECTION_H)
                .px(SIDE_PAD)
                .gap(6.0)
                .center_y()
                .child(
                    text("ADJUSTMENTS")
                        .font(SECTION_FONT)
                        .color(t.text_secondary),
                )
                .child(
                    text(format!("· {name}"))
                        .font(ROW_FONT)
                        .color(t.text_secondary)
                        .truncate()
                        .min_w(0.0),
                ),
        )
        .child(tool_list::list(s, k, width, scale))
}

fn icon_button(s: &State, key: &str, icon_id: &str, help: &str) -> El {
    el().key(key.to_string())
        .size(ICON_BUTTON, ICON_BUTTON)
        .radius(5.0)
        .center()
        .hover(hover_fill())
        .press(press_fill())
        .role("button")
        .label(help.to_string())
        .help(help.to_string())
        .child(icon(s, icon_id, ICON))
}

fn chevron(s: &State, open: bool) -> El {
    el().size(CHEVRON, CHEVRON)
        .center()
        .rotate(if open {
            0.0
        } else {
            -std::f32::consts::FRAC_PI_2
        })
        .opacity(0.7)
        .child(icon(s, "ui:chevron", CHEVRON))
        .a11y_hidden()
}

fn type_menu(s: &mut State, anchor: &str, picker: Picker, tx: &mut Tx) {
    let Some(eng) = s.engine.clone() else {
        return;
    };
    let mut menu = PopupMenu::new();
    for ty in AI_LAYER_TYPES {
        menu = menu.item(PopupItem::new(ty.key, ty.name));
    }
    menu = menu.separator();
    for def in layer_tools(&eng) {
        menu = menu.item(PopupItem::new(def.id.0.as_str(), def.name.as_str()));
    }
    tx.popup_menu(
        menu,
        anchor,
        move |s: &mut State, picked: Option<&str>, _: &mut Tx| {
            if let Some(key) = picked {
                masks::choose_type(s, picker, key);
            }
        },
    );
}

fn mask_block(s: &State, k: &Kit, m: &MaskStack, width: f32, scale: f32) -> El {
    let t = tok::theme(true);
    let id = m.id();
    let open = s.masks.open_mask() == Some(id);
    let name = s
        .session.doc
        .rec()
        .map(|rec| masks::mask_title(rec, id))
        .unwrap_or_default();
    let enabled = m.enabled;
    let head = row()
        .key(format!("desk-mask-{}", id.number()))
        .w_full()
        .h(MASK_ROW_H)
        .px(6.0)
        .gap(8.0)
        .center_y()
        .radius(5.0)
        .hover(hover_fill())
        .role("button")
        .expanded(open)
        .label(name.clone())
        .child(chevron(s, open))
        .child(
            el().size(SWATCH, SWATCH)
                .radius(3.0)
                .fill(Color {
                    r: 0.92,
                    g: 0.16,
                    b: 0.16,
                    a: if enabled { 0.85 } else { 0.3 },
                })
                .a11y_hidden(),
        )
        .child(
            row()
                .key(format!("desk-mask-name-{}", id.number()))
                .grow(1.0)
                .min_w(0.0)
                .h(MASK_ROW_H)
                .center_y()
                .child(
                    text(name)
                        .font(ROW_FONT)
                        .color(if enabled { t.text } else { t.text_secondary })
                        .min_w(0.0)
                        .truncate()
                        .a11y_hidden(),
                ),
        )
        .child(
            icon_button(
                s,
                &format!("desk-mask-eye-{}", id.number()),
                if enabled { "ui:on" } else { "ui:off" },
                if enabled {
                    "Hide this mask"
                } else {
                    "Show this mask"
                },
            )
            .on_press(move |s: &mut State| toggle_entry(s, id)),
        )
        .on_press(move |s: &mut State| {
            if open {
                masks::select_mask(s, None);
            } else {
                masks::press_mask(s, id);
            }
        })
        .on_secondary_press(move |s: &mut State, at: rune::PointerPress, tx: &mut Tx| {
            mask_menu(s, id, at, tx)
        });
    let mut block = col()
        .key(format!("desk-mask-block-{}", id.number()))
        .w_full()
        .radius(7.0)
        .fill(Color::WHITE.alpha(0.03))
        .border(1.0, Color::WHITE.alpha(0.06))
        .clip_rounded(7.0)
        .child(head);
    if open {
        block = block.child(
            col()
                .key(format!("desk-mask-body-{}", id.number()))
                .w_full()
                .pb(6.0)
                .transition(Transition::reveal(Edge::Bottom).fade_last(0.01))
                .child(sub_head(
                    s,
                    "Parts",
                    Some(
                        icon_button(
                            s,
                            &format!("desk-mask-add-{}", id.number()),
                            "ui:add",
                            "Add a part",
                        )
                        .on_press(move |s: &mut State, tx: &mut Tx| {
                            let key = format!("desk-mask-add-{}", id.number());
                            type_menu(s, &key, Picker::Join, tx)
                        }),
                    ),
                ))
                .child(parts(s, k, m, width, scale)),
        );
    }
    block
}

fn sub_head(s: &State, title: &str, action: Option<El>) -> El {
    let t = tok::theme(true);
    let _ = s;
    row()
        .w_full()
        .h(SUB_H)
        .pl(SIDE_PAD + 2.0)
        .pr(6.0)
        .center_y()
        .child(
            text(title.to_uppercase())
                .font(SECTION_FONT)
                .color(t.text_secondary.alpha(0.8))
                .grow(1.0),
        )
        .children(action)
}

fn parts(s: &State, k: &Kit, m: &MaskStack, width: f32, scale: f32) -> El {
    let selected = match panel_view(s) {
        PanelView::Layer(id) => Some(id),
        _ => None,
    };
    let mut c = col()
        .key(format!("desk-mask-parts-{}", m.id().number()))
        .w_full()
        .px(4.0)
        .growth(GrowthSpec::default());
    if m.mask.layers.is_empty() {
        c = c.child(
            text("No parts yet. Click + to choose what this mask selects.")
                .font(ROW_FONT)
                .color(tok::theme(true).text_secondary)
                .px(6.0)
                .py(4.0)
                .wrap(),
        );
    }
    for l in &m.mask.layers {
        let open = selected == Some(l.source.id());
        c = c.child(part(s, k, l, open, width, scale));
    }
    let mask = m.id();
    let feather_open = masks::feather_open(s);
    let feather = row()
        .key(format!("desk-mask-feather-{}", m.id().number()))
        .w_full()
        .h(ROW_H)
        .px(6.0)
        .gap(8.0)
        .center_y()
        .radius(5.0)
        .hover(hover_fill())
        .role("button")
        .expanded(feather_open)
        .label("Feather")
        .child(chevron(s, feather_open))
        .child(
            text("Feather")
                .font(ROW_FONT)
                .color(tok::theme(true).text)
                .grow(1.0)
                .a11y_hidden(),
        )
        .on_press(move |s: &mut State| {
            if masks::feather_open(s) {
                masks::close_panels_of_mode(s);
            } else {
                masks::open_feather(s, mask);
            }
        });
    let mut fb = col()
        .key(format!("desk-mask-feather-block-{}", m.id().number()))
        .w_full()
        .clip_rounded(0.0)
        .child(feather);
    if feather_open && let Some(f) = masks::feather_of(m) {
        let PanelParts { body, footer, .. } = masks::feather_panel(s, f.id(), k, width, scale);
        fb = fb.child(reveal(body, footer));
    }
    c.child(fb)
}

fn reveal(body: El, footer: Option<El>) -> El {
    col()
        .w_full()
        .pl(8.0)
        .pt(2.0)
        .pb(8.0)
        .transition(Transition::reveal(Edge::Bottom).fade_last(0.01))
        .child(body.transition(Transition::identity()))
        .children(footer.map(|f| f.transition(Transition::identity())))
}

fn part(
    s: &State,
    k: &Kit,
    l: &prism_core::edit::MaskLayer,
    open: bool,
    width: f32,
    scale: f32,
) -> El {
    let t = tok::theme(true);
    let id = l.source.id();
    let name = match (&s.engine, s.session.doc.rec()) {
        (Some(eng), Some(rec)) => instance_name(eng, rec, &l.source),
        _ => String::new(),
    };
    let icon_id = AI_LAYER_TYPES
        .iter()
        .find(|ty| l.source.name().as_deref() == Some(ty.name))
        .map_or(l.source.tool().0.clone(), |ty| ty.icon.to_string());
    let (glyph, how) = match l.combine {
        Combine::Add => ("+", "Adds"),
        Combine::Subtract => ("−", "Subtracts"),
        Combine::Intersect => ("∩", "Intersects"),
    };
    let head = row()
        .key(format!("desk-mask-part-{}", id.number()))
        .w_full()
        .h(ROW_H)
        .px(6.0)
        .gap(8.0)
        .center_y()
        .radius(5.0)
        .hover(hover_fill())
        .role("button")
        .expanded(open)
        .label(name.clone())
        .child(chevron(s, open))
        .child(
            el().size(16.0, 16.0)
                .radius(3.0)
                .center()
                .fill(press_fill())
                .help(how)
                .child(text(glyph).font(SECTION_FONT).color(t.text).a11y_hidden()),
        )
        .child(icon(s, &icon_id, ROW_ICON))
        .child(
            text(name)
                .font(ROW_FONT)
                .color(if l.source.enabled() {
                    t.text
                } else {
                    t.text_secondary
                })
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .a11y_hidden(),
        )
        .children(open.then(|| {
            icon_button(
                s,
                &format!("desk-mask-part-delete-{}", id.number()),
                "ui:remove",
                "Delete this part",
            )
            .on_press(move |s: &mut State| masks::delete_layer(s, id))
        }))
        .on_press(move |s: &mut State| {
            if open {
                masks::close_panels_of_mode(s);
            } else {
                masks::select_layer(s, id);
            }
        });
    let mut c = col()
        .key(format!("desk-mask-part-block-{}", id.number()))
        .w_full()
        .clip_rounded(0.0)
        .child(head);
    if open {
        let PanelParts { body, footer, .. } = masks::layer_panel(s, id, k, width - 12.0, scale);
        c = c.child(reveal(body, footer));
    }
    c
}

pub(super) fn rename_at(s: &State, id: InstanceId) -> Option<rename::InlineAt> {
    let is_mask = s
        .session.doc
        .rec()
        .is_some_and(|rec| masks::top_masks(rec).any(|m| m.id() == id));
    if !is_mask || !s.sides.shown(Side::Right) || tabs::Tab::of(s) != tabs::Tab::Masks {
        return None;
    }
    let lead = 6.0 + CHEVRON + 8.0 + SWATCH + 8.0;
    let trail = 8.0 + ICON_BUTTON + 6.0;
    Some(rename::InlineAt {
        anchor: format!("desk-mask-name-{}", id.number()),
        anchor_h: MASK_ROW_H,
        width: (s.sides.content_w(Side::Right) - 2.0 * SIDE_PAD - lead - trail).max(60.0),
    })
}

fn mask_menu(s: &mut State, id: InstanceId, at: rune::PointerPress, tx: &mut Tx) {
    let enabled = s.session.doc.rec().and_then(|rec| rec.find_mask_stack(id)).is_none_or(|m| m.enabled);
    let menu = context_menu([
        ("rename", "Rename…".to_string(), true),
        (
            "toggle",
            if enabled { "Hide" } else { "Show" }.to_string(),
            true,
        ),
        ("-", String::new(), true),
        ("delete", "Delete mask".to_string(), true),
    ]);
    tx.popup_menu(
        menu,
        at,
        move |s: &mut State, picked: Option<&str>, tx: &mut Tx| match picked {
            Some("rename") => match rename_at(s, id) {
                Some(at) => rename::open_inline(s, id, at, tx),
                None => rename::open(s, id, tx.clock().max(s.clock)),
            },
            Some("toggle") => toggle_entry(s, id),
            Some("delete") => remove_entry(s, id),
            _ => {}
        },
    );
}
