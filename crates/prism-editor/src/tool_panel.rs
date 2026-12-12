use crate::document::DrawnVersion;
use prism_core::tool::Caller;
use prism_core::util::ContentHash;
use crate::{add_tool, col, Ctx, delete_instance, EditRecord, el, El, Engine, entries_rendered_before, entry_button, entry_name, entry_row, eyedropper, Field, guided_panel, guides_tab_open, HashMap, HasPopup, icon, icon_segment_button, InputKind, Instance, instance_guides, instance_icon_id, InstanceId, instance_name, Kit, leave_guided, mask_path, masks, modal_layers, open_guided, option_icon_id, panel_button, PANEL_HEADER_H, PanelParts, panel_room, panel_view, PanelView, panel_width, param_key, ParamKind, ParamPath, ParamSpec, ParamUnit, ParamValue, PathSeg, pending_guides, pill_button, place, Progress, reset_entry, row, ScrollSpec, SECTION_H, segment_button, segmented_control, set_param_value, siblings, stack_at, STACK_ROW_GAP, STACK_ROW_H, State, switch_instance, takes_presses, text, toggle_entry, tok, ToolDef, ToolId, ToolKind, ToolOutput, Transition, type_, white_balance, widgets};

pub(crate) type CachedToolCtx = (crate::state::ToolInputKey, Ctx);

pub(crate) type RowsKey = (PanelView, u32, DrawnVersion, u64, crate::state::EngineEpoch);

pub(crate) type CachedPrefixSig = ((crate::session::SessionId, DrawnVersion, InstanceId, ToolId), u64);

type PickedIn = HashMap<(InstanceId, String), usize>;

#[derive(Default)]
pub(crate) struct ToolPicks {
    wheels: PickedIn,
    curves: PickedIn,
    bands: PickedIn,
    tabs: HashMap<InstanceId, usize>,
}

fn picked(picks: &PickedIn, id: InstanceId, group: &str, count: usize) -> usize {
    picks.get(&(id, group.to_string())).copied().unwrap_or(0).min(count.saturating_sub(1))
}

impl ToolPicks {
    pub(crate) fn wheel_pick(&self, id: InstanceId, group: &str, count: usize) -> usize {
        picked(&self.wheels, id, group, count)
    }

    pub(crate) fn select_wheel(&mut self, id: InstanceId, group: &str, index: usize) {
        self.wheels.insert((id, group.to_string()), index);
    }

    pub(crate) fn curve_pick(&self, id: InstanceId, group: &str, count: usize) -> usize {
        picked(&self.curves, id, group, count)
    }

    pub(crate) fn select_curve(&mut self, id: InstanceId, group: &str, index: usize) {
        self.curves.insert((id, group.to_string()), index);
    }

    pub(crate) fn band_pick(&self, id: InstanceId, group: &str, count: usize) -> usize {
        picked(&self.bands, id, group, count)
    }

    pub(crate) fn select_band(&mut self, id: InstanceId, group: &str, index: usize) {
        self.bands.insert((id, group.to_string()), index);
    }

    pub(crate) fn tab(&self, id: InstanceId) -> Option<usize> {
        self.tabs.get(&id).copied()
    }

    pub(crate) fn open_tab(&mut self, id: InstanceId, tab: usize) {
        self.tabs.insert(id, tab);
    }

    pub(crate) fn forget(&mut self, id: InstanceId) {
        for picks in [&mut self.wheels, &mut self.curves, &mut self.bands] {
            picks.retain(|(instance, _), _| *instance != id);
        }
        self.tabs.remove(&id);
    }

    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.wheels.is_empty() && self.curves.is_empty() && self.bands.is_empty() && self.tabs.is_empty()
    }
}

pub(crate) fn unit_text(v: f32, unit: ParamUnit) -> String {
    match unit {
        ParamUnit::Stops => format!("{v:+.2} EV"),
        ParamUnit::Kelvin => format!("{v:.0} K"),
        ParamUnit::Degrees => format!("{v:.1}°"),
        ParamUnit::Percent => format!("{v:.0}%"),
        ParamUnit::SourcePixels => format!("{v:.1} px"),
        _ => format!("{v:.2}"),
    }
}

const WHOLE_NUMBER_RANGE_MIN_SPAN: f32 = 10.0;

pub(crate) fn slider_text(v: f32, unit: ParamUnit, range: (f32, f32), step: f32) -> String {
    let whole_step = step >= 1.0 && step.fract() == 0.0;
    let whole_range = (range.1 - range.0) >= WHOLE_NUMBER_RANGE_MIN_SPAN
        && range.0.fract() == 0.0 && range.1.fract() == 0.0;
    match unit {
        u if u.shown_as_a_plain_number() && (whole_step || whole_range) => format!("{v:.0}"),
        _ => unit_text(v, unit),
    }
}

pub(crate) struct Ctl<'a> {
    pub(crate) k: &'a Kit,
    pub(crate) id: InstanceId,
    pub(crate) width: f32,
    pub(crate) scale: f32,
    pub(crate) fit: widgets::SliderFit,
    pub(crate) state: &'a State,
}

impl Ctl<'_> {
    pub(crate) fn group(&self, label: &str, items: Vec<El>) -> El {
        let t = tok::theme(true);
        let mut c = col().w_full().child(
            text(label.to_string())
                .font(type_::SECTION)
                .color(t.text_secondary)
                .h(SECTION_H),
        );
        for i in items {
            c = c.child(i);
        }
        c
    }

    pub(crate) fn guided_row(&self, inst: &Instance) -> El {
        let id = self.id;
        let t = tok::theme(true);
        let guides = instance_guides(self.state, inst);
        let shown = guides.iter().filter(|g| g.enabled).count();
        let detail = match (guides.len(), shown) {
            (0, _) => "Draw lines that should be straight".to_string(),
            (1, 1) => "1 guide".to_string(),
            (n, m) if n == m => format!("{n} guides"),
            (n, m) => format!("{n} guides, {} hidden", n - m),
        };
        row()
            .key(format!("guides-open-{}", id.number()))
            .w_full()
            .h(STACK_ROW_H)
            .px(4.0)
            .gap(10.0)
            .center_y()
            .radius(12.0)
            .hover(t.hover)
            .press(t.press)
            .role("button")
            .label(format!("Guided Upright, {detail}"))
            .child(icon(self.state, "ui:edit", 20.0).a11y_hidden())
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .a11y_hidden()
                    .child(
                        row()
                            .gap(6.0)
                            .center_y()
                            .child(text("Guided Upright").font(type_::BODY).color(t.text))
                            .children((!guides.is_empty()).then(|| {
                                el().key(format!("guides-dot-{}", id.number()))
                                    .size(8.0, 8.0)
                                    .radius(4.0)
                                    .fill(tok::accent(0, true))
                            })),
                    )
                    .child(
                        text(detail)
                            .font(type_::LABEL)
                            .color(t.text_secondary)
                            .truncate(),
                    ),
            )
            .on_press(move |s: &mut State| open_guided(s, id))
    }

    pub(crate) fn tool_params(&self, def: &ToolDef, inst: &Instance) -> Vec<El> {
        if let Some(tab) = active_tab(self.state, self.id, def)
            && let ParamKind::Struct { fields } = &tab.kind
        {
            let map = match inst.params().at(&prism_core::ParamPath::key(&tab.key)) {
                Some(ParamValue::Struct(m)) => m.clone(),
                _ => Default::default(),
            };
            let items = fields
                .iter()
                .filter(|f| !f.hidden)
                .map(|f| {
                    let v = map
                        .get(&f.key)
                        .cloned()
                        .unwrap_or_else(|| f.kind.default_value());
                    let path = ParamPath::key(&tab.key).field(&f.key);
                    (f.label.clone(), f.kind.clone(), v, path)
                })
                .collect();
            let mut out = self.children(Some(&ParamPath::key(&tab.key)), items);
            if def.line_guides().is_some_and(|g| g.lines.top_key() == tab.key) {
                out.insert(0, self.guided_row(inst));
            }
            return out;
        }
        let shown = self.state.shown_params(self.id);
        let params = shown.as_deref().unwrap_or(inst.params());
        let wb_ctx = white_balance::is_white_balance(inst.tool())
            .then(|| self.state.instance_ctx(self.id))
            .flatten();
        let items = def
            .params
            .iter()
            .filter(|spec| !spec.hidden)
            .map(|spec| {
                let v = params
                    .at(&prism_core::ParamPath::key(&spec.key))
                    .cloned()
                    .unwrap_or_else(|| spec.kind.default_value());
                let mut kind = spec.kind.clone();
                if let (Some(ctx), ParamKind::Float { default, .. }) = (&wb_ctx, &mut kind)
                    && let Some(d) = white_balance::slider_default(def, ctx, &spec.key)
                {
                    *default = d;
                }
                (
                    spec.label.clone(),
                    kind,
                    v,
                    ParamPath::key(&spec.key),
                )
            })
            .collect();
        self.children(None, items)
    }

    pub(crate) fn children(
        &self,
        parent: Option<&ParamPath>,
        items: Vec<(String, ParamKind, ParamValue, ParamPath)>,
    ) -> Vec<El> {
        let t = tok::theme(true);
        let mut wheels: Vec<widgets::WheelEntry> = items
            .iter()
            .filter_map(|(label, kind, value, path)| {
                let ParamKind::Wheel { default } = kind else {
                    return None;
                };
                let ParamValue::Wheel(w) = value else {
                    return None;
                };
                Some(widgets::WheelEntry {
                    label: label.clone(),
                    value: *w,
                    default: *default,
                    path: path.clone(),
                })
            })
            .collect();
        widgets::order_wheels(&mut wheels);
        let curves: Vec<widgets::CurveEntry> = items
            .iter()
            .filter_map(|(label, kind, value, path)| {
                let ParamKind::Curve { default, periodic } = kind else {
                    return None;
                };
                let ParamValue::Curve(c) = value else {
                    return None;
                };
                let key = match path.segments().last() {
                    Some(PathSeg::Key(k)) => k.clone(),
                    _ => label.clone(),
                };
                Some(widgets::CurveEntry {
                    key,
                    label: label.clone(),
                    value: c.clone(),
                    default: default.clone(),
                    periodic: *periodic,
                    path: path.clone(),
                })
            })
            .collect();
        let mut out = Vec::new();
        if wheels.len() >= 2 {
            out.push(widgets::wheel_group(
                self.state,
                self.id,
                parent,
                &wheels,
                self.width,
                self.scale,
                panel_room(self.state),
            ));
        }
        if curves.len() >= 2 {
            out.push(widgets::curve_group(
                self.state,
                self.id,
                parent,
                &curves,
                self.width,
                self.scale,
                panel_room(self.state),
            ));
        }
        let crop_aspect_pair = self
            .state
            .cropping_tool(self.id)
            .and_then(|def| def.crop_controls())
            .and_then(|c| known_options_at(&items, &c.aspect).zip(known_options_at(&items, &c.orientation)));
        for (label, kind, value, path) in items {
            if wheels.len() >= 2 && matches!(kind, ParamKind::Wheel { .. }) {
                continue;
            }
            if curves.len() >= 2 && matches!(kind, ParamKind::Curve { .. }) {
                continue;
            }
            if let Some((aspects, orientations)) = &crop_aspect_pair {
                if path == aspects.path {
                    out.push(widgets::aspect_picker(self.state, self.id, aspects, orientations));
                    continue;
                }
                if path == orientations.path {
                    continue;
                }
            }
            if matches!(kind, ParamKind::Struct { .. }) && !out.is_empty() {
                out.push(
                    el().key(format!("divider-{}-{}", self.id.number(), path))
                        .w_full()
                        .h(1.0)
                        .fill(t.separator)
                        .a11y_hidden(),
                );
            }
            out.push(self.value(&label, &kind, &value, path));
        }
        out
    }

    pub(crate) fn value(&self, label: &str, kind: &ParamKind, v: &ParamValue, path: ParamPath) -> El {
        use ParamKind as K;
        use ParamValue as V;
        let t = tok::theme(true);
        let id = self.id;
        match (kind, v) {
            (
                K::Float {
                    default,
                    min,
                    max,
                    unit,
                    ..
                },
                V::Float(x),
            ) => widgets::slider_picking(
                id,
                &Field::param(path.clone()),
                label,
                *x,
                *default,
                (*min, *max),
                0.0,
                *unit,
                self.width,
                self.eyedropper(label, kind, &path, eyedropper::Size::Label),
                self.fit,
            ),
            (K::Int { default, min, max }, V::Int(x)) => widgets::slider(
                id,
                &Field::param(path),
                label,
                *x as f32,
                *default as f32,
                (*min as f32, *max as f32),
                1.0,
                ParamUnit::Plain,
                self.width,
                self.fit,
            ),
            (K::Bool { .. }, V::Bool(b)) => {
                if let Some(toggle) = fill_toggle(self.state, id, &path, label)
                {
                    toggle
                } else {
                    widgets::toggle(id, &path, label, *b, false, None)
                }
            }
            (K::Enum { options, icons, .. }, V::Enum(chosen)) if !icons.is_empty() => {
                let tool = self.state.find_instance(id).map(|inst| inst.tool().0.clone());
                let buttons = options
                    .iter()
                    .zip(icons)
                    .enumerate()
                    .map(|(n, (o, file))| {
                        let p = path.clone();
                        let key = format!("{}-{n}", param_key(id, &path));
                        let icon_id = option_icon_id(tool.as_deref().unwrap_or(""), file);
                        let option = ParamValue::Enum(o.key.clone());
                        icon_segment_button(self.state, key, &icon_id, &o.label, o.key == *chosen).on_press(
                            move |s: &mut State| set_param_value(s, id, &p, option.clone(), Progress::Completed),
                        )
                    })
                    .collect();
                segmented_control(buttons)
            }
            (K::Enum { options, .. }, V::Enum(chosen)) => {
                let compact_bar =
                    options.len() <= 4 && options.iter().all(|o| o.label.len() <= 12);
                let control = if compact_bar {
                    let buttons = options
                        .iter()
                        .enumerate()
                        .map(|(n, o)| {
                            let (id, p) = (self.id, path.clone());
                            let key = format!("{}-{n}", param_key(self.id, &path));
                            let option = ParamValue::Enum(o.key.clone());
                            segment_button(key, &o.label, o.key == *chosen).on_press(move |s: &mut State| {
                                set_param_value(s, id, &p, option.clone(), Progress::Completed)
                            })
                        })
                        .collect();
                    segmented_control(buttons)
                } else {
                    let mut r = row().gap(8.0);
                    for (n, o) in options.iter().enumerate() {
                        let (id, p) = (self.id, path.clone());
                        let key = format!("{}-{n}", param_key(self.id, &path));
                        let option = ParamValue::Enum(o.key.clone());
                        r = r.child(pill_button(key, &o.label, o.key == *chosen).on_press(move |s: &mut State| {
                            set_param_value(s, id, &p, option.clone(), Progress::Completed)
                        }));
                    }
                    r.scroll_x()
                };
                self.group(label, vec![control])
            }
            (K::Range { default, .. }, V::Range(r)) => {
                let pick = self.eyedropper(label, kind, &path, eyedropper::Size::Label);
                widgets::range(id, &path, label, *r, *default, self.width, pick, self.fit)
            }
            (K::Wheel { default }, V::Wheel(w)) => widgets::wheel(
                id, &path, label, *w, *default, self.width, self.scale, self.fit,
            ),
            (K::Curve { default, periodic }, V::Curve(c)) => widgets::curve(
                self.state, id, &path, label, c, default, *periodic, self.width, self.scale,
            ),
            (K::Color { default, .. }, V::Color(c)) => {
                let pick = self.eyedropper(label, kind, &path, eyedropper::Size::Row);
                widgets::color(self.k, id, &path, label, *c, *default, self.width, pick)
            }
            (K::Point { .. }, V::Point(_)) | (K::Rect { .. }, V::Rect(_)) => self.group(
                label,
                vec![
                    text("Drag the handles on the photo.")
                        .font(type_::LABEL)
                        .color(t.text_secondary)
                        .pb(6.0)
                        .wrap(),
                ],
            ),
            (K::Matrix3 { default }, V::Matrix3(m)) => {
                widgets::matrix3(id, &path, label, *m, *default, self.width)
            }
            (K::Struct { fields }, V::Struct(map)) => {
                let items = fields
                    .iter()
                    .filter(|f| !f.hidden)
                    .filter_map(|f| {
                        let fv = map.get(&f.key)?.clone();
                        Some((f.label.clone(), f.kind.clone(), fv, path.clone().field(&f.key)))
                    })
                    .collect();
                self.group(label, self.children(Some(&path), items))
            }
            (K::List { item, .. }, V::List(items)) => {
                let names = list_item_names(label, items.len());
                if items.len() >= 2
                    && let K::Struct { fields } = item.as_ref()
                    && all_shown_fields_are_floats(fields)
                {
                    widgets::band_group(
                        self.state, id, &path, &names, fields, items, self.width, self.scale,
                    )
                } else {
                    let items = items
                        .iter()
                        .enumerate()
                        .map(|(i, iv)| {
                            (names[i].clone(), (**item).clone(), iv.clone(), path.clone().index(i))
                        })
                        .collect();
                    self.group(label, self.children(Some(&path), items))
                }
            }
            _ => text(format!("{label}: not editable on mobile yet"))
                .font(type_::LABEL)
                .color(t.text_secondary),
        }
    }
}

pub(crate) fn list_item_names(label: &str, n: usize) -> Vec<String> {
    const BANDS: [&str; 8] = [
        "Red", "Orange", "Yellow", "Green", "Aqua", "Blue", "Purple", "Magenta",
    ];
    (0..n)
        .map(|i| {
            if label == "Bands" && n == 8 {
                BANDS[i].to_string()
            } else {
                format!("Item {}", i + 1)
            }
        })
        .collect()
}

pub(crate) fn editable(kind: &ParamKind) -> bool {
    use ParamKind as K;
    match kind {
        K::Gradient { .. } | K::Strokes | K::Lut3d | K::Blob | K::Text { .. } => false,
        K::Struct { fields } => fields.iter().any(|f| !f.hidden && editable(&f.kind)),
        K::List { item, .. } => editable(item),
        _ => true,
    }
}

pub(crate) fn addable(def: &ToolDef) -> bool {
    def.input == InputKind::Rgb
        && def.output == ToolOutput::Image
        && matches!(
            def.kind,
            ToolKind::Pixel { .. } | ToolKind::Filter(_) | ToolKind::Geometry(_)
        )
        && def.params.iter().any(|p| !p.hidden && editable(&p.kind))
}

pub(crate) fn tabbed(def: &ToolDef) -> bool {
    if !matches!(def.kind, ToolKind::Geometry(_)) {
        return false;
    }
    let mut visible = def.params.iter().filter(|p| !p.hidden);
    let (Some(first), Some(second), None) = (visible.next(), visible.next(), visible.next()) else {
        return false;
    };
    matches!(first.kind, ParamKind::Struct { .. })
        && matches!(second.kind, ParamKind::Struct { .. })
}

pub(crate) fn active_tab<'a>(s: &State, id: InstanceId, def: &'a ToolDef) -> Option<&'a ParamSpec> {
    if !tabbed(def) {
        return None;
    }
    let default = def.params.iter().position(|p| !p.hidden).unwrap_or(0);
    let i = s.session.picks.tab(id).unwrap_or(default);
    def.params
        .get(i.min(def.params.len() - 1))
        .filter(|p| !p.hidden)
}

pub(crate) fn visible_specs<'a>(s: &State, id: InstanceId, def: &'a ToolDef) -> &'a [ParamSpec] {
    match active_tab(s, id, def) {
        Some(tab) => std::slice::from_ref(tab),
        None => &def.params,
    }
}

pub(crate) fn kind_has_rect(kind: &ParamKind) -> bool {
    match kind {
        ParamKind::Rect { .. } => true,
        ParamKind::Struct { fields } => fields.iter().any(|f| !f.hidden && kind_has_rect(&f.kind)),
        ParamKind::List { item, .. } => kind_has_rect(item),
        _ => false,
    }
}

pub(crate) fn has_canvas_targets(specs: &[ParamSpec]) -> bool {
    fn kind_has(kind: &ParamKind) -> bool {
        match kind {
            ParamKind::Point { .. } | ParamKind::Rect { .. } => true,
            ParamKind::Struct { fields } => fields.iter().any(|f| !f.hidden && kind_has(&f.kind)),
            ParamKind::List { item, .. } => kind_has(item),
            _ => false,
        }
    }
    specs.iter().any(|p| !p.hidden && kind_has(&p.kind))
}

pub(crate) fn instance_menu(s: &State) -> Option<[El; 2]> {
    let (Some(eng), Some(rec)) = (s.engine.get(), s.session.doc.rec()) else {
        return None;
    };
    let (open, order, holder) = match panel_view(s) {
        PanelView::Tool(id) => (id, "runs bottom to top", "stack"),
        PanelView::Layer(id) => (id, "applies top to bottom", "mask"),
        _ => return None,
    };
    if !s.instance_menu {
        return None;
    }
    let inst = s.find_instance(open)?;
    let def = eng.registry().tool(inst.tool())?;
    let mut instances = siblings(rec, place(s), inst);
    if instances.is_empty() {
        return None;
    }
    if holder == "stack" {
        instances.reverse();
    }
    let t = tok::theme(true);
    let current = (s.session.doc.pending().is_none()).then_some(open);
    let mut list = col()
        .key("instance-list")
        .w_full()
        .gap(STACK_ROW_GAP)
        .role("radiogroup")
        .label(format!("{} instances", def.name));
    for (pos, inst) in instances {
        let id = inst.id();
        let name = instance_name(eng, rec, inst);
        let is_current = current == Some(id);
        let option = row()
            .key(format!("instance-option-{}", id.number()))
            .grow(1.0)
            .min_w(0.0)
            .h(STACK_ROW_H)
            .pl(8.0)
            .gap(2.0)
            .center_y()
            .radius(12.0)
            .hover(t.hover)
            .press(t.press)
            .role("radio")
            .checked(is_current)
            .label(format!(
                "{name}, position {pos} in the {holder}{}",
                if inst.enabled() { "" } else { ", disabled" }
            ))
            .child(icon(s, &inst.tool().0, 20.0).a11y_hidden())
            .child(entry_name(name.clone(), inst.enabled()).a11y_hidden())
            .child(
                text(format!("#{pos}"))
                    .font(type_::LABEL)
                    .color(t.text_secondary)
                    .pr(4.0)
                    .a11y_hidden(),
            )
            .on_press(move |s: &mut State| switch_instance(s, id));
        list = list.child(
            entry_row(format!("instance-row-{}", id.number()), is_current)
                .child(option)
                .child(
                    entry_button(
                        s,
                        format!("instance-delete-{}", id.number()),
                        "ui:remove",
                        &format!("Delete {name}"),
                    )
                    .on_press(move |s: &mut State| delete_instance(s, id)),
                ),
        );
    }
    let card = takes_presses(col())
        .key("instance-menu")
        .role("dialog")
        .label(format!("{} instances", def.name))
        .w_full()
        .max_w(420.0)
        .max_h(480.0)
        .padding(12.0)
        .gap(8.0)
        .radius(20.0)
        .fill(t.card)
        .border(1.0, t.card_border)
        .modal(true, |s: &mut State| s.instance_menu = false)
        .child(
            text(format!("{} · {order}", def.name))
                .font(type_::SECTION)
                .color(t.text_secondary)
                .px(4.0),
        )
        .child(
            col()
                .w_full()
                .shrink()
                .min_h(0.0)
                .child(list)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                }),
        );
    Some(modal_layers(crate::Look::of(s), "instance-menu", 0.45, card, [0.0; 2]))
}

pub(crate) fn instance_header(s: &State, def: &ToolDef, inst: &Instance) -> El {
    let t = tok::theme(true);
    let id = inst.id();
    let is_pending = s.session.doc.pending().is_some_and(|p| p.id() == id);
    let is_layer = panel_view(s) == PanelView::Layer(id);
    let tool_id = inst.tool().clone();
    let committed = s
        .session.doc
        .rec()
        .map_or(0, |rec| siblings(rec, place(s), inst).len());
    let title_text = match (s.session.doc.rec(), s.engine.get()) {
        (Some(rec), Some(eng)) if !is_pending => instance_name(eng, rec, inst),
        _ => def.name.clone(),
    };
    let title = text(title_text.clone())
        .key(format!("tool-header-title-{}", id.number()))
        .font(type_::TITLE)
        .color(t.text)
        .min_w(0.0)
        .shrink()
        .nowrap();
    let title = if committed > 0 {
        row()
            .key(format!("instance-dropdown-{}", inst.tool().0))
            .h(PANEL_HEADER_H)
            .min_w(0.0)
            .shrink()
            .pl(6.0)
            .pr(4.0)
            .gap(2.0)
            .center_y()
            .radius(12.0)
            .hover(t.hover)
            .press(t.press)
            .role("button")
            .has_popup(HasPopup::Dialog)
            .expanded(s.instance_menu)
            .label(format!(
                "{title_text}, {committed} {} in the {}",
                if committed == 1 {
                    "instance"
                } else {
                    "instances"
                },
                if is_layer { "mask" } else { "stack" }
            ))
            .child(title.a11y_hidden())
            .child(icon(s, "ui:chevron", 18.0).a11y_hidden())
            .on_press(|s: &mut State| s.instance_menu = !s.instance_menu)
    } else {
        title.pl(6.0)
    };
    row()
        .key(format!("tool-header-{}", id.number()))
        .w_full()
        .h(PANEL_HEADER_H)
        .gap(2.0)
        .center_y()
        .child(
            icon(s, &instance_icon_id(def, inst), 24.0)
                .key(format!("tool-header-icon-{}", id.number()))
                .transition(Transition::none()),
        )
        .child(row().grow(1.0).min_w(0.0).center_y().child(title))
        .child(
            panel_button(
                s,
                format!("add-instance-{}", id.number()),
                "ui:add",
                &format!("Add another {}", def.name),
            )
            .on_press(move |s: &mut State| {
                s.instance_menu = false;
                if is_layer {
                    masks::add_layer(s, &tool_id, prism_core::edit::Combine::Add);
                } else {
                    add_tool(s, &tool_id);
                }
            }),
        )
        .child(
            panel_button(s, format!("reset-{}", id.number()), "ui:reset", "Reset")
                .opacity(if is_pending { 0.38 } else { 1.0 })
                .on_press(move |s: &mut State| reset_entry(s, id)),
        )
        .child(
            panel_button(
                s,
                format!("toggle-tool-{}", id.number()),
                if inst.enabled() { "ui:on" } else { "ui:off" },
                "Enable or disable",
            )
            .opacity(if is_pending { 0.38 } else { 1.0 })
            .on_press(move |s: &mut State| toggle_entry(s, id)),
        )
}

pub(crate) fn tool_panel(
    s: &State,
    eng: &Engine,
    id: InstanceId,
    k: &Kit,
    width: f32,
    scale: f32,
) -> PanelParts {
    let Some(inst) = s.find_instance(id) else {
        return PanelParts::body(col());
    };
    let Some(def) = eng.registry().tool(inst.tool()) else {
        return PanelParts::body(col());
    };
    if s.session.guides.open_instance() == Some(id) && guides_tab_open(s, id, def) {
        return guided_panel(s, inst);
    }
    let ctl = Ctl {
        k,
        id,
        width,
        scale,
        fit: slider_fit(s),
        state: s,
    };
    let mut c = col().key(format!("panel-tool-{}", id.number())).w_full();
    if white_balance::is_white_balance(inst.tool()) {
        c = c.child(white_balance::rows(s, def, id, width));
    }
    c = c.children(crate::bakes::status(s, def, id));

    if tabbed(def) {
        let open = active_tab(s, id, def).map(|t| t.key.clone());
        let buttons = def
            .params
            .iter()
            .enumerate()
            .filter(|(_, spec)| !spec.hidden)
            .map(|(n, spec)| {
                let selected = open.as_deref() == Some(spec.key.as_str());
                segment_button(format!("tab-{}-{}", id.number(), spec.key), &spec.label, selected)
                    .on_press(move |s: &mut State| {
                        pending_guides::after_settled(s, move |s| {
                            s.session.picks.open_tab(id, n);
                            leave_guided(s);
                        });
                    })
            })
            .collect();
        c = c.child(segmented_control(buttons));
    }
    for child in ctl.tool_params(def, inst) {
        c = c.child(child);
    }
    PanelParts::new(instance_header(s, def, inst), c.children(packed_tail(s)))
}

fn known_options_at(
    items: &[(String, ParamKind, ParamValue, ParamPath)],
    at: &ParamPath,
) -> Option<widgets::KnownOptions> {
    items.iter().find_map(|(_, kind, value, path)| match (kind, value) {
        (ParamKind::Enum { options, .. }, ParamValue::Enum(chosen)) if path == at => Some(widgets::KnownOptions {
            path: path.clone(),
            options: options.clone(),
            chosen: chosen.clone(),
        }),
        _ => None,
    })
}

pub(crate) fn fill_path(s: &State, id: InstanceId) -> Option<ParamPath> {
    s.cropping_tool(id)?.crop_controls()?.fill.clone()
}

pub(crate) fn fill_toggle(s: &State, id: InstanceId, path: &ParamPath, label: &str) -> Option<El> {
    (fill_path(s, id).as_ref() == Some(path)).then_some(())?;
    let inst = s.find_instance(id)?;
    let def = s.cropping_tool(id)?;
    let on = inst.params().at_as::<bool>(path).unwrap_or(false);
    let blocked = s
        .engine
        .get()
        .zip(s.session.doc.rec())
        .and_then(|(eng, _)| {
            let ctx = s.tool_ctx_cached(eng, inst)?;
            s.hook_value(def, def.callbacks.fill_blocked(Caller::Gesture, inst.params(), &ctx))
        })
        .flatten();
    Some(widgets::toggle(id, path, label, on, blocked.is_some(), blocked.as_deref()))
}

pub(crate) fn wheel_group(kinds: &[&ParamKind]) -> bool {
    let wheels = kinds
        .iter()
        .filter(|k| matches!(k, ParamKind::Wheel { .. }))
        .count();
    wheels >= 2 || kinds.iter().any(|k| kind_has_wheel_group(k))
}

pub(crate) fn kind_has_wheel_group(kind: &ParamKind) -> bool {
    match kind {
        ParamKind::Struct { fields } => wheel_group(
            &fields
                .iter()
                .filter(|f| !f.hidden)
                .map(|f| &f.kind)
                .collect::<Vec<_>>(),
        ),
        ParamKind::List { item, .. } => kind_has_wheel_group(item),
        _ => false,
    }
}

pub(crate) fn has_curve_group(kinds: &[&ParamKind]) -> bool {
    let curves = kinds
        .iter()
        .filter(|k| matches!(k, ParamKind::Curve { .. }))
        .count();
    curves >= 2 || kinds.iter().any(|k| kind_has_curve_group(k))
}

pub(crate) fn kind_has_curve_group(kind: &ParamKind) -> bool {
    match kind {
        ParamKind::Struct { fields } => has_curve_group(
            &fields
                .iter()
                .filter(|f| !f.hidden)
                .map(|f| &f.kind)
                .collect::<Vec<_>>(),
        ),
        ParamKind::List { item, .. } => kind_has_curve_group(item),
        _ => false,
    }
}

pub(crate) fn has_band_group(kinds: &[&ParamKind]) -> bool {
    kinds.iter().any(|k| kind_has_band_group(k))
}

pub(crate) fn all_shown_fields_are_floats(fields: &[ParamSpec]) -> bool {
    fields.iter().any(|f| !f.hidden)
        && fields
            .iter()
            .filter(|f| !f.hidden)
            .all(|f| matches!(f.kind, ParamKind::Float { .. }))
}

pub(crate) fn kind_has_band_group(kind: &ParamKind) -> bool {
    match kind {
        ParamKind::List { item, default_len, .. } => {
            *default_len >= 2
                && matches!(item.as_ref(), ParamKind::Struct { fields } if all_shown_fields_are_floats(fields))
        }
        ParamKind::Struct { fields } => fields
            .iter()
            .any(|f| !f.hidden && kind_has_band_group(&f.kind)),
        _ => false,
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Rows {
    pub(crate) fixed: f32,
    pub(crate) sliders: u16,
    pub(crate) last_slider: bool,
}

impl Rows {
    pub(crate) fn fixed(h: f32) -> Self {
        Rows {
            fixed: h,
            sliders: 0,
            last_slider: false,
        }
    }

    pub(crate) fn sliders(n: u16) -> Self {
        Rows {
            fixed: 0.0,
            sliders: n,
            last_slider: n > 0,
        }
    }

    pub(crate) fn height(self) -> f32 {
        self.fixed + f32::from(self.sliders) * widgets::SLIDER_ROW_H
    }

    pub(crate) fn tail(self, track_h: f32) -> f32 {
        if self.last_slider {
            (widgets::SLIDER_TRACK_H - track_h).max(0.0) * 0.5
        } else {
            0.0
        }
    }

    pub(crate) fn track_h(self, room: f32) -> f32 {
        if self.sliders == 0 || self.height() <= room {
            return widgets::SLIDER_TRACK_H;
        }
        let n = f32::from(self.sliders);
        let last = if self.last_slider { 1.0 } else { 0.0 };
        let track_h = (room
            - self.fixed
            - n * widgets::CONTROL_LABEL_H
            - last * widgets::SLIDER_TRACK_H * 0.5)
            / (n - last * 0.5);
        if track_h >= widgets::SLIDER_TRACK_MIN {
            debug_assert!(
                (self.fixed + n * (widgets::CONTROL_LABEL_H + track_h) + self.tail(track_h) - room)
                    .abs()
                    < 0.01,
                "track_h solves fixed + n·(label + track) + tail(track) = room"
            );
            track_h.min(widgets::SLIDER_TRACK_H)
        } else {
            widgets::SLIDER_TRACK_H
        }
    }
}

impl std::ops::Add for Rows {
    type Output = Rows;
    fn add(self, o: Rows) -> Rows {
        let empty = o.sliders == 0 && o.fixed == 0.0;
        Rows {
            fixed: self.fixed + o.fixed,
            sliders: self.sliders + o.sliders,
            last_slider: if empty {
                self.last_slider
            } else {
                o.last_slider
            },
        }
    }
}

pub(crate) fn control_rows(kind: &ParamKind, width: f32) -> Option<Rows> {
    use ParamKind as K;
    match kind {
        K::Float { .. } | K::Int { .. } => Some(Rows::sliders(1)),
        K::Bool { .. } => Some(Rows::fixed(widgets::SWITCH_ROW_H)),
        K::Matrix3 { .. } => Some(Rows::fixed(widgets::MATRIX_H)),
        K::Color { .. } => Some(Rows::fixed(widgets::color_height(width))),
        K::Range { .. } => Some(Rows::fixed(widgets::RANGE_H)),
        _ => None,
    }
}

pub(crate) fn panel_rows(s: &State, view: PanelView) -> Option<Rows> {
    let key = (view, panel_width().to_bits(), s.session.doc.drawn_version(), s.bakes.rev, s.engine.with_epoch().1);
    if let Some((k, rows)) = s.rows_cache.get()
        && k == key
    {
        return rows;
    }
    let rows = model_rows(s, view, panel_width());
    s.rows_cache.set(Some((key, rows)));
    rows
}

pub(crate) fn model_rows(s: &State, view: PanelView, width: f32) -> Option<Rows> {
    let id = match view {
        PanelView::Layer(id) => return masks::layer_rows(s, id, width),
        PanelView::Tool(id) | PanelView::MaskFeather(id) => id,
        _ => return None,
    };
    let inst = s.find_instance(id)?;
    let def = s.engine.get()?.registry().tool(inst.tool())?;
    let kinds = shown_kinds(def);
    if wheel_group(&kinds) || has_curve_group(&kinds) || has_band_group(&kinds) || tabbed(def) {
        return None;
    }
    let wb = if white_balance::is_white_balance(&def.id) {
        white_balance::rows_height(s, id)
    } else {
        0.0
    } + crate::bakes::status_h(s, def, id);
    kinds.iter().try_fold(Rows::fixed(wb), |rows, k| {
        Some(rows + control_rows(k, width)?)
    })
}

pub(crate) fn shown_kinds(def: &ToolDef) -> Vec<&ParamKind> {
    def.params
        .iter()
        .filter(|p| !p.hidden)
        .map(|p| &p.kind)
        .collect()
}

pub(crate) fn packed_rows(s: &State) -> Option<(Rows, f32)> {
    if !s.phone() {
        return None;
    }
    let rows = panel_rows(s, panel_view(s))?;
    Some((rows, rows.track_h(panel_room(s))))
}

pub(crate) fn slider_fit(s: &State) -> widgets::SliderFit {
    if !s.phone() {
        return widgets::SliderFit::Pointer;
    }
    widgets::SliderFit::Touch {
        track_h: slider_track_h(s),
    }
}

pub(crate) fn slider_track_h(s: &State) -> f32 {
    packed_rows(s).map_or(widgets::SLIDER_TRACK_H, |(_, track_h)| track_h)
}

pub(crate) fn packed_tail(s: &State) -> Option<El> {
    let h = packed_rows(s).map_or(0.0, |(rows, track_h)| rows.tail(track_h));
    (h > 0.0).then(|| el().key("panel-tail").w_full().h(h).a11y_hidden())
}

pub(crate) fn tool_ctx_for(eng: &Engine, rec: &EditRecord, inst: &Instance) -> Option<Ctx> {
    eng.tool_ctx(Caller::Gesture, rec, inst.id()).ok()
}

pub(crate) fn tool_prefix_sig(rec: &EditRecord, inst: &Instance) -> u64 {
    let enclosing_masks: Vec<_> = (mask_path(rec, inst).into_iter())
        .map(|level| {
            let m = stack_at(level);
            (m.id(), m.enabled, m.opacity, &m.mask)
        })
        .collect();
    (
        &rec.source().id,
        &rec.raw(),
        entries_rendered_before(rec, inst),
        enclosing_masks,
    )
        .content_hash()
}

impl State {
    pub(crate) fn open_record_prefix_sig(&self, rec: &EditRecord, inst: &Instance) -> u64 {
        let key = (
            self.session.id(),
            self.session.doc.drawn_version(),
            inst.id(),
            inst.tool().clone(),
        );
        if let Some((k, sig)) = &*self.prefix_sig_cache.borrow()
            && *k == key
        {
            return *sig;
        }
        let sig = tool_prefix_sig(rec, inst);
        *self.prefix_sig_cache.borrow_mut() = Some((key, sig));
        sig
    }

    pub(crate) fn tool_ctx_cached(&self, eng: &Engine, inst: &Instance) -> Option<Ctx> {
        let rec = self.session.doc.rec_with_pending(eng.registry())?;
        let key = crate::state::ToolInputKey {
            session_id: self.session.id(),
            id: inst.id(),
            prefix_sig: self.open_record_prefix_sig(rec, inst),
            engine_epoch: self.engine.with_epoch().1,
        };
        if let Some((cached, ctx)) = &*self.session.tool_ctx.borrow()
            && *cached == key
        {
            return Some(ctx.clone());
        }
        let ctx = tool_ctx_for(eng, rec, inst)?;
        self.session.tool_ctx.replace(Some((key, ctx.clone())));
        Some(ctx)
    }
}
