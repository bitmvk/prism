use super::*;

pub(crate) type CachedToolCtx = (crate::state::ToolInputKey, Ctx);

pub(crate) type RowsKey = (PanelView, u32, u64);

pub(crate) type CachedPrefixSig = ((u64, u64, InstanceId, Option<Place>, ToolId), u64);

impl State {
    pub(crate) fn wheel_pick(&self, id: InstanceId, group: &str, count: usize) -> usize {
        self.wheel_selection
            .get(&(id, group.to_string()))
            .copied()
            .unwrap_or(0)
            .min(count.saturating_sub(1))
    }

    pub(crate) fn select_wheel(&mut self, id: InstanceId, group: &str, index: usize) {
        self.wheel_selection.insert((id, group.to_string()), index);
    }

    pub(crate) fn curve_pick(&self, id: InstanceId, group: &str, count: usize) -> usize {
        self.curve_selection
            .get(&(id, group.to_string()))
            .copied()
            .unwrap_or(0)
            .min(count.saturating_sub(1))
    }

    pub(crate) fn select_curve(&mut self, id: InstanceId, group: &str, index: usize) {
        self.curve_selection.insert((id, group.to_string()), index);
    }

    pub(crate) fn band_pick(&self, id: InstanceId, group: &str, count: usize) -> usize {
        self.band_selection
            .get(&(id, group.to_string()))
            .copied()
            .unwrap_or(0)
            .min(count.saturating_sub(1))
    }

    pub(crate) fn select_band(&mut self, id: InstanceId, group: &str, index: usize) {
        self.band_selection.insert((id, group.to_string()), index);
    }
}

pub(crate) fn unit_text(v: f32, unit: Unit) -> String {
    match unit {
        Unit::Stops => format!("{v:+.2} EV"),
        Unit::Kelvin => format!("{v:.0} K"),
        Unit::Degrees => format!("{v:.1}°"),
        Unit::Percent => format!("{v:.0}%"),
        Unit::SourcePixels => format!("{v:.1} px"),
        Unit::None => format!("{v:.2}"),
    }
}

const WHOLE_NUMBER_RANGE_MIN_SPAN: f32 = 10.0;

pub(crate) fn slider_text(v: f32, unit: Unit, range: (f32, f32), step: f32) -> String {
    let whole_step = step >= 1.0 && step.fract() == 0.0;
    let whole_range = (range.1 - range.0) >= WHOLE_NUMBER_RANGE_MIN_SPAN
        && range.0.fract() == 0.0 && range.1.fract() == 0.0;
    match unit {
        Unit::None if whole_step || whole_range => format!("{v:.0}"),
        _ => unit_text(v, unit),
    }
}

pub(crate) struct Ctl<'a> {
    pub(crate) k: &'a Kit,
    pub(crate) id: InstanceId,
    pub(crate) width: f32,
    pub(crate) scale: f32,
    pub(crate) track_h: f32,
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
        let guides = instance_guides(inst);
        let shown = guides.iter().filter(|g| g.enabled).count();
        let detail = match (guides.len(), shown) {
            (0, _) => "Draw lines that should be straight".to_string(),
            (1, 1) => "1 guide".to_string(),
            (n, m) if n == m => format!("{n} guides"),
            (n, m) => format!("{n} guides, {} hidden", n - m),
        };
        row()
            .key(format!("guides-open-{}", id.0))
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
                                el().key(format!("guides-dot-{}", id.0))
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
            let map = match inst.params.value(&tab.key) {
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
                    let path = vec![Seg::Key(tab.key.clone()), Seg::Key(f.key.clone())];
                    (f.label.clone(), f.kind.clone(), v, path)
                })
                .collect();
            let mut out = self.children(&[Seg::Key(tab.key.clone())], items);
            if tab.key == "geometry" {
                out.insert(0, self.guided_row(inst));
            }
            return out;
        }
        let shown = self.state.shown_params(self.id);
        let params = shown.as_deref().unwrap_or(&inst.params);
        let wb_ctx = white_balance::is_white_balance(&inst.tool)
            .then(|| self.state.instance_ctx(self.id))
            .flatten();
        let items = def
            .params
            .iter()
            .filter(|spec| !spec.hidden)
            .map(|spec| {
                let v = params
                    .value(&spec.key)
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
                    vec![Seg::Key(spec.key.clone())],
                )
            })
            .collect();
        self.children(&[], items)
    }

    pub(crate) fn children(
        &self,
        parent: &[Seg],
        items: Vec<(String, ParamKind, ParamValue, Vec<Seg>)>,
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
                let key = match path.last() {
                    Some(Seg::Key(k)) => k.clone(),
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
        let crop_aspect_pair = if matches!(parent, [Seg::Key(k)] if k == "crop") {
            let aspect = items.iter().find_map(|(_, kind, value, path)| {
                if matches!(path.last(), Some(Seg::Key(k)) if k == "aspect")
                    && let (ParamKind::Enum { options, .. }, ParamValue::Enum(i)) = (kind, value)
                {
                    Some((path.clone(), options.clone(), *i))
                } else {
                    None
                }
            });
            let orient = items.iter().find_map(|(_, kind, value, path)| {
                if matches!(path.last(), Some(Seg::Key(k)) if k == "orientation")
                    && let (ParamKind::Enum { options, .. }, ParamValue::Enum(i)) = (kind, value)
                {
                    Some((path.clone(), options.clone(), *i))
                } else {
                    None
                }
            });
            aspect.zip(orient)
        } else {
            None
        };
        for (label, kind, value, path) in items {
            if wheels.len() >= 2 && matches!(kind, ParamKind::Wheel { .. }) {
                continue;
            }
            if curves.len() >= 2 && matches!(kind, ParamKind::Curve { .. }) {
                continue;
            }
            if let Some(((ap, ao, ai), (op, oo, oi))) = &crop_aspect_pair {
                if matches!(path.last(), Some(Seg::Key(k)) if k == "aspect") {
                    out.push(widgets::aspect_picker(
                        self.state, self.id, ap, ao, *ai, op, oo, *oi,
                    ));
                    continue;
                }
                if matches!(path.last(), Some(Seg::Key(k)) if k == "orientation") {
                    continue;
                }
            }
            if matches!(kind, ParamKind::Struct { .. }) && !out.is_empty() {
                out.push(
                    el().key(format!("divider-{}-{}", self.id.0, seg_path(&path)))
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

    pub(crate) fn value(&self, label: &str, kind: &ParamKind, v: &ParamValue, path: Vec<Seg>) -> El {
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
                &path,
                label,
                *x,
                *default,
                (*min, *max),
                0.0,
                *unit,
                self.width,
                self.neutral_eyedropper(&path),
                self.track_h,
            ),
            (K::Angle { default }, V::Float(x)) => widgets::slider(
                id,
                &path,
                label,
                *x,
                *default,
                (-180.0, 180.0),
                0.0,
                Unit::Degrees,
                self.width,
                self.track_h,
            ),
            (K::Int { default, min, max }, V::Int(x)) => widgets::slider(
                id,
                &path,
                label,
                *x as f32,
                *default as f32,
                (*min as f32, *max as f32),
                1.0,
                Unit::None,
                self.width,
                self.track_h,
            ),
            (K::Bool { .. }, V::Bool(b)) => {
                if path == constrain_path() {
                    constrain_toggle(self.state, id, label)
                } else {
                    widgets::toggle(id, &path, label, *b, false, None)
                }
            }
            (K::Enum { options, icons, .. }, V::Enum(i)) if !icons.is_empty() => {
                let tool = self.state.find_instance(id).map(|inst| inst.tool.0.clone());
                let buttons = options
                    .iter()
                    .zip(icons)
                    .enumerate()
                    .map(|(n, (o, file))| {
                        let p = path.clone();
                        let key = format!("{}-{n}", param_key(id, &path));
                        let icon_id = option_icon_id(tool.as_deref().unwrap_or(""), file);
                        icon_segment_button(self.state, key, &icon_id, o, n == *i).on_press(
                            move |s: &mut State| set_param(s, id, &p, n as f32, Quality::Final),
                        )
                    })
                    .collect();
                segmented_control(buttons)
            }
            (K::Enum { options, .. }, V::Enum(i)) => {
                let compact_bar = options.len() <= 4 && options.iter().all(|o| o.len() <= 12);
                let control = if compact_bar {
                    let buttons = options
                        .iter()
                        .enumerate()
                        .map(|(n, o)| {
                            let (id, p) = (self.id, path.clone());
                            let key = format!("{}-{n}", param_key(self.id, &path));
                            segment_button(key, o, n == *i).on_press(move |s: &mut State| {
                                set_param(s, id, &p, n as f32, Quality::Final)
                            })
                        })
                        .collect();
                    segmented_control(buttons)
                } else {
                    let mut r = row().gap(8.0);
                    for (n, o) in options.iter().enumerate() {
                        let (id, p) = (self.id, path.clone());
                        let key = format!("{}-{n}", param_key(self.id, &path));
                        r = r.child(pill_button(key, o, n == *i).on_press(move |s: &mut State| {
                            set_param(s, id, &p, n as f32, Quality::Final)
                        }));
                    }
                    r.scroll_x()
                };
                self.group(label, vec![control])
            }
            (K::Range { default }, V::Range(r)) => {
                let pick = self.eyedropper(label, kind, &path, eyedropper::Size::Label);
                widgets::range(id, &path, label, *r, *default, self.width, pick)
            }
            (K::Wheel { default }, V::Wheel(w)) => {
                widgets::wheel(id, &path, label, *w, *default, self.width, self.scale)
            }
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
                        let mut p = path.clone();
                        p.push(Seg::Key(f.key.clone()));
                        Some((f.label.clone(), f.kind.clone(), fv, p))
                    })
                    .collect();
                self.group(label, self.children(&path, items))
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
                            let mut p = path.clone();
                            p.push(Seg::Index(i));
                            (names[i].clone(), (**item).clone(), iv.clone(), p)
                        })
                        .collect();
                    self.group(label, self.children(&path, items))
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
        K::Gradient { .. } | K::Path | K::Strokes | K::Lut3d | K::Blob | K::Text { .. } => false,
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
    let i = s.tabs.get(&id).copied().unwrap_or(default);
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

pub(crate) fn frame_sensitive(def: &ToolDef) -> bool {
    const READS: [&str; 5] = [
        "ctx.pos",
        "ctx.frame",
        "core_globals.frame",
        "core_globals.origin",
        "core_globals.probe",
    ];
    let reads = |wgsl: &str| READS.iter().any(|r| wgsl.contains(r));
    def.changes_frame()
        || def.callbacks.frame_probe.is_some()
        || match &def.kind {
            ToolKind::Pixel { wgsl, .. } => reads(wgsl),
            ToolKind::Filter(g) | ToolKind::MaskModifier(g) => {
                g.passes.iter().any(|p| reads(&p.wgsl))
                    || g.pixel_wgsl.as_deref().is_some_and(reads)
            }
            _ => true,
        }
}

pub(crate) fn instance_menu(s: &State) -> Option<[El; 2]> {
    let (Some(eng), Some(rec)) = (&s.engine, &s.rec) else {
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
    let def = eng.registry().tool(&inst.tool)?;
    let mut instances = siblings(rec, place(s), inst);
    if instances.is_empty() {
        return None;
    }
    if holder == "stack" {
        instances.reverse();
    }
    let t = tok::theme(true);
    let current = (s.pending.is_none()).then_some(open);
    let mut list = col()
        .key("instance-list")
        .w_full()
        .gap(STACK_ROW_GAP)
        .role("radiogroup")
        .label(format!("{} instances", def.name));
    for (pos, inst) in instances {
        let id = inst.id;
        let name = instance_name(eng, rec, inst);
        let is_current = current == Some(id);
        let option = row()
            .key(format!("instance-option-{}", id.0))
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
                if inst.enabled { "" } else { ", disabled" }
            ))
            .child(icon(s, &inst.tool.0, 20.0).a11y_hidden())
            .child(entry_name(name.clone(), inst.enabled).a11y_hidden())
            .child(
                text(format!("#{pos}"))
                    .font(type_::LABEL)
                    .color(t.text_secondary)
                    .pr(4.0)
                    .a11y_hidden(),
            )
            .on_press(move |s: &mut State| switch_instance(s, id));
        list = list.child(
            entry_row(format!("instance-row-{}", id.0), is_current)
                .child(option)
                .child(
                    entry_button(
                        s,
                        format!("instance-delete-{}", id.0),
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
    Some(modal_layers("instance-menu", 0.45, card, [0.0; 2]))
}

pub(crate) fn instance_header(s: &State, def: &ToolDef, inst: &Instance) -> El {
    let t = tok::theme(true);
    let id = inst.id;
    let is_pending = s.pending.as_ref().is_some_and(|p| p.id == id);
    let is_layer = panel_view(s) == PanelView::Layer(id);
    let tool_id = inst.tool.clone();
    let committed = s
        .rec
        .as_ref()
        .map_or(0, |rec| siblings(rec, place(s), inst).len());
    let title_text = match (&s.rec, &s.engine) {
        (Some(rec), Some(eng)) if !is_pending => instance_name(eng, rec, inst),
        _ => def.name.clone(),
    };
    let title = text(title_text.clone())
        .key(format!("tool-header-title-{}", id.0))
        .font(type_::TITLE)
        .color(t.text)
        .min_w(0.0)
        .shrink()
        .nowrap();
    let title = if committed > 0 {
        row()
            .key(format!("instance-dropdown-{}", inst.tool.0))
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
        .key(format!("tool-header-{}", id.0))
        .w_full()
        .h(PANEL_HEADER_H)
        .gap(2.0)
        .center_y()
        .child(
            icon(s, &instance_icon_id(def, inst), 24.0)
                .key(format!("tool-header-icon-{}", id.0))
                .transition(Transition::none()),
        )
        .child(row().grow(1.0).min_w(0.0).center_y().child(title))
        .child(
            panel_button(
                s,
                format!("add-instance-{}", id.0),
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
            panel_button(s, format!("reset-{}", id.0), "ui:reset", "Reset")
                .opacity(if is_pending { 0.38 } else { 1.0 })
                .on_press(move |s: &mut State| reset_entry(s, id)),
        )
        .child(
            panel_button(
                s,
                format!("toggle-tool-{}", id.0),
                if inst.enabled { "ui:on" } else { "ui:off" },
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
    let Some(def) = eng.registry().tool(&inst.tool) else {
        return PanelParts::body(col());
    };
    if s.guided_open == Some(id) && active_tab(s, id, def).is_some_and(|t| t.key == "geometry") {
        return guided_panel(s, inst);
    }
    let ctl = Ctl {
        k,
        id,
        width,
        scale,
        track_h: slider_track_h(s),
        state: s,
    };
    let mut c = col().key(format!("panel-tool-{}", id.0)).w_full();
    if white_balance::is_white_balance(&inst.tool) {
        c = c.child(white_balance::rows(s, def, id, width));
    }

    if tabbed(def) {
        let open = active_tab(s, id, def).map(|t| t.key.clone());
        let buttons = def
            .params
            .iter()
            .enumerate()
            .filter(|(_, spec)| !spec.hidden)
            .map(|(n, spec)| {
                let selected = open.as_deref() == Some(spec.key.as_str());
                segment_button(format!("tab-{}-{}", id.0, spec.key), &spec.label, selected)
                    .on_press(move |s: &mut State| {
                        pending_guides::after_settled(s, move |s| {
                            s.tabs.insert(id, n);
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

pub(crate) fn constrain_path() -> Vec<Seg> {
    vec![Seg::Key("geometry".into()), Seg::Key("constrain".into())]
}

pub(crate) fn constrain_toggle(s: &State, id: InstanceId, label: &str) -> El {
    let Some(inst) = s.find_instance(id) else {
        return el();
    };
    let p = &inst.params;
    let on = prism_tools::geometry_constrain(p);
    let cannot_cover = !on
        && s.engine
            .as_ref()
            .zip(s.rec.as_ref())
            .and_then(|(eng, rec)| {
                let ctx = s.tool_ctx_cached(eng, rec, inst, s.pending_place(id))?;
                Some(!prism_tools::geometry_can_constrain(p, &ctx))
            })
            .unwrap_or(false);
    let hint = cannot_cover.then_some("Can't fill the crop at these settings");
    widgets::toggle(id, &constrain_path(), label, on, cannot_cover, hint)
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
        ParamKind::List { item, default_len } => {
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
        K::Float { .. } | K::Int { .. } | K::Angle { .. } => Some(Rows::sliders(1)),
        K::Bool { .. } => Some(Rows::fixed(widgets::SWITCH_ROW_H)),
        K::Matrix3 { .. } => Some(Rows::fixed(widgets::MATRIX_H)),
        K::Color { .. } => Some(Rows::fixed(widgets::color_height(width))),
        K::Range { .. } => Some(Rows::fixed(widgets::RANGE_H)),
        _ => None,
    }
}

pub(crate) fn panel_rows(s: &State, view: PanelView) -> Option<Rows> {
    let key = (view, panel_width().to_bits(), s.edit_rev);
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
    let def = s.engine.as_ref()?.registry().tool(&inst.tool)?;
    let kinds = shown_kinds(def);
    if wheel_group(&kinds) || has_curve_group(&kinds) || has_band_group(&kinds) || tabbed(def) {
        return None;
    }
    let wb = if white_balance::is_white_balance(&def.id) {
        white_balance::rows_height(s, id)
    } else {
        0.0
    };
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
    let rows = panel_rows(s, panel_view(s))?;
    Some((rows, rows.track_h(panel_room(s))))
}

pub(crate) fn slider_track_h(s: &State) -> f32 {
    packed_rows(s).map_or(widgets::SLIDER_TRACK_H, |(_, track_h)| track_h)
}

pub(crate) fn packed_tail(s: &State) -> Option<El> {
    let h = packed_rows(s).map_or(0.0, |(rows, track_h)| rows.tail(track_h));
    (h > 0.0).then(|| el().key("panel-tail").w_full().h(h).a11y_hidden())
}

pub(crate) fn tool_ctx_for(
    eng: &Engine,
    rec: &EditRecord,
    inst: &Instance,
    pending: Option<Place>,
) -> Option<Ctx> {
    let Some(place) = pending else {
        return eng.tool_ctx(rec, inst.id).ok();
    };
    let mut tmp = rec.clone();
    place.insert(&mut tmp, inst.clone());
    eng.tool_ctx(&tmp, inst.id).ok()
}

pub(crate) fn tool_prefix_sig(rec: &EditRecord, inst: &Instance, pending: Option<Place>) -> u64 {
    use std::hash::{Hash, Hasher};

    fn hash_f32(h: &mut impl Hasher, x: f32) {
        (if x == 0.0 { 0.0f32 } else { x }).to_bits().hash(h);
    }
    fn hash_val(h: &mut impl Hasher, v: &ParamValue) {
        std::mem::discriminant(v).hash(h);
        match v {
            ParamValue::Float(x) => hash_f32(h, *x),
            ParamValue::Int(i) => i.hash(h),
            ParamValue::Bool(b) => b.hash(h),
            ParamValue::Enum(e) => e.hash(h),
            ParamValue::Range(r) => {
                hash_f32(h, r.lo);
                hash_f32(h, r.hi);
                hash_f32(h, r.feather);
            }
            ParamValue::Color(c) => {
                for &x in c {
                    hash_f32(h, x);
                }
            }
            ParamValue::Wheel(w) => {
                hash_f32(h, w.hue);
                hash_f32(h, w.sat);
                hash_f32(h, w.lum);
            }
            ParamValue::Curve(c) => {
                c.points.len().hash(h);
                for p in &c.points {
                    hash_f32(h, p.x);
                    hash_f32(h, p.y);
                }
            }
            ParamValue::Point(p) => {
                hash_f32(h, p.x);
                hash_f32(h, p.y);
            }
            ParamValue::Rect(r) => {
                hash_f32(h, r.min.x);
                hash_f32(h, r.min.y);
                hash_f32(h, r.max.x);
                hash_f32(h, r.max.y);
            }
            ParamValue::Struct(m) => {
                m.len().hash(h);
                for (k, val) in m {
                    k.hash(h);
                    hash_val(h, val);
                }
            }
            ParamValue::List(items) => {
                items.len().hash(h);
                for val in items {
                    hash_val(h, val);
                }
            }
            ParamValue::Gradient(ramp) => {
                ramp.stops.len().hash(h);
                for stop in &ramp.stops {
                    hash_f32(h, stop.pos);
                    for &x in &stop.color {
                        hash_f32(h, x);
                    }
                }
            }
            ParamValue::Matrix3(m) => {
                for x in m.0.iter().flatten() {
                    (if *x == 0.0 { 0.0f64 } else { *x }).to_bits().hash(h);
                }
            }
            ParamValue::Path(path) => {
                path.closed.hash(h);
                path.points.len().hash(h);
                for p in &path.points {
                    for pt in [p.at, p.handle_in, p.handle_out] {
                        hash_f32(h, pt.x);
                        hash_f32(h, pt.y);
                    }
                }
            }
            ParamValue::Strokes(strokes) => {
                strokes.len().hash(h);
                for st in strokes {
                    hash_f32(h, st.radius);
                    hash_f32(h, st.hardness);
                    hash_f32(h, st.flow);
                    st.erase.hash(h);
                    st.points.len().hash(h);
                    for p in &st.points {
                        hash_f32(h, p.at.x);
                        hash_f32(h, p.at.y);
                        hash_f32(h, p.pressure);
                    }
                }
            }
            ParamValue::Lut3d(blob) | ParamValue::Blob(blob) => blob.hash(h),
            ParamValue::Text(t) => t.hash(h),
        }
    }
    fn hash_inst(h: &mut impl Hasher, inst: &Instance) {
        inst.id.0.hash(h);
        inst.tool.0.hash(h);
        inst.enabled.hash(h);
        inst.params.0.len().hash(h);
        for (k, v) in &inst.params.0 {
            k.hash(h);
            hash_val(h, v);
        }
    }

    fn hash_stack_mask(h: &mut impl Hasher, m: &MaskStack) {
        m.id.0.hash(h);
        m.enabled.hash(h);
        hash_f32(h, m.opacity);
        m.mask.invert.hash(h);
        m.mask.layers.len().hash(h);
        for l in &m.mask.layers {
            hash_inst(h, &l.source);
            std::mem::discriminant(&l.combine).hash(h);
            hash_f32(h, l.density);
            l.invert.hash(h);
        }
        m.mask.modifiers.len().hash(h);
        for i in &m.mask.modifiers {
            hash_inst(h, i);
        }
    }

    fn hash_entries<'a>(
        h: &mut impl Hasher,
        entries: impl ExactSizeIterator<Item = &'a StackEntry>,
    ) {
        entries.len().hash(h);
        for e in entries {
            match e {
                StackEntry::Tool(i) => {
                    1u8.hash(h);
                    hash_inst(h, i);
                }
                StackEntry::Masked(m) => {
                    2u8.hash(h);
                    hash_stack_mask(h, m);
                    hash_entries(h, m.entries.iter());
                }
            }
        }
    }

    let mut h = std::collections::hash_map::DefaultHasher::new();
    rec.source.id.0.hash(&mut h);
    if let Some(raw) = &rec.raw {
        1u8.hash(&mut h);
        hash_inst(&mut h, &raw.demosaic);
        raw.tools.len().hash(&mut h);
        for t in &raw.tools {
            hash_inst(&mut h, t);
        }
    } else {
        0u8.hash(&mut h);
    }
    hash_entries(&mut h, entries_before(rec, inst, pending).into_iter());
    let path = mask_path(rec, inst, pending);
    path.len().hash(&mut h);
    for level in path {
        hash_stack_mask(&mut h, stack_at(level));
    }
    h.finish()
}

impl State {
    pub(crate) fn open_record_prefix_sig(
        &self,
        rec: &EditRecord,
        inst: &Instance,
        pending: Option<Place>,
    ) -> u64 {
        let key = (
            self.open_gen.load(Ordering::SeqCst),
            self.edit_rev,
            inst.id,
            pending,
            inst.tool.clone(),
        );
        if let Some((k, sig)) = &*self.prefix_sig_cache.borrow()
            && *k == key
        {
            return *sig;
        }
        let sig = tool_prefix_sig(rec, inst, pending);
        *self.prefix_sig_cache.borrow_mut() = Some((key, sig));
        sig
    }

    pub(crate) fn tool_ctx_cached(
        &self,
        eng: &Engine,
        rec: &EditRecord,
        inst: &Instance,
        pending: Option<Place>,
    ) -> Option<Ctx> {
        let key = crate::state::ToolInputKey {
            open_gen: self.open_gen.load(Ordering::SeqCst),
            id: inst.id,
            pending: pending.is_some(),
            prefix_sig: self.open_record_prefix_sig(rec, inst, pending),
        };
        if let Some((cached, ctx)) = &*self.cached_tool_ctx.borrow()
            && *cached == key
        {
            return Some(ctx.clone());
        }
        let ctx = tool_ctx_for(eng, rec, inst, pending)?;
        self.cached_tool_ctx.replace(Some((key, ctx.clone())));
        Some(ctx)
    }
}
