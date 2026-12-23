use crate::document::DrawnVersion;
use crate::picked_color::{PickedColor, PickedColorView};
use crate::shelf::ShelfKind;
use crate::value_format::ValueFormat;
use crate::widgets::wheel_hold::WheelPart;
use crate::{ButtonFeel, IntoButton};
use crate::{
    Ctx, EditRecord, El, Engine, Field, HasPopup, HashMap, InputKind, Instance, InstanceId, Kit,
    PANEL_HEADER_H, PanelParts, PanelView, ParamKind, ParamPath, ParamSpec, ParamUnit, ParamValue,
    PathSeg, Progress, SECTION_H, STACK_ROW_GAP, STACK_ROW_H, State, ToolDef, ToolId, ToolKind,
    ToolOutput, Transition, add_tool, col, delete_instance, el, entries_rendered_before,
    entry_button, entry_name, entry_row, eyedropper, guided_panel, guides_tab_open, icon,
    icon_segment_button, instance_guides, instance_name, leave_guided, mask_path, masks,
    modal_layers, open_guided, panel_button, panel_room, panel_view, panel_width, param_key,
    pending_guides, place, reset_entry, row, segment_button, segmented_control, set_param_value,
    siblings, stack_at, switch_instance, text, toggle_entry, tok, type_, white_balance, widgets,
};
use crate::{IconId, UiIcon};
use prism_core::tool::Caller;
use prism_core::util::ContentHash;
use std::borrow::Cow;
use std::collections::HashSet;

pub(crate) type CachedToolCtx = (crate::state::ToolInputKey, Ctx);

pub(crate) type RowsKey = (
    PanelView,
    u32,
    DrawnVersion,
    u64,
    crate::state::EngineEpoch,
    StripsWithTabs,
);
type StripsWithTabs = [bool; ShelfKind::ALL.len()];

pub(crate) type CachedPrefixSig = (
    (crate::session::SessionId, DrawnVersion, InstanceId, ToolId),
    u64,
);

type PickedIn = HashMap<(InstanceId, String), usize>;

#[derive(Clone, Default, PartialEq)]
pub(crate) struct ToolPicks {
    wheels: PickedIn,
    curves: PickedIn,
    bands: PickedIn,
    tabs: HashMap<InstanceId, usize>,
    wheel_locks: HashSet<(InstanceId, ParamPath, WheelPart)>,
    tone_ranges: HashSet<InstanceId>,
    picked_colors: HashMap<InstanceId, PickedColorView>,
}

fn picked(picks: &PickedIn, id: InstanceId, group: &str, count: usize) -> usize {
    picks
        .get(&(id, group.to_string()))
        .copied()
        .unwrap_or(0)
        .min(count.saturating_sub(1))
}

impl ToolPicks {
    pub(crate) fn wheel_pick(&self, id: InstanceId, group: &str, count: usize) -> usize {
        picked(&self.wheels, id, group, count)
    }

    pub(crate) fn select_wheel(&mut self, id: InstanceId, group: &str, index: usize) {
        self.wheels.insert((id, group.to_string()), index);
        self.tone_ranges.remove(&id);
    }

    pub(crate) fn tone_ranges_are_open(&self, id: InstanceId) -> bool {
        self.tone_ranges.contains(&id)
    }

    pub(crate) fn toggle_tone_ranges(&mut self, id: InstanceId) {
        if !self.tone_ranges.remove(&id) {
            self.tone_ranges.insert(id);
        }
    }

    pub(crate) fn wheel_is_locked(
        &self,
        id: InstanceId,
        path: &ParamPath,
        part: WheelPart,
    ) -> bool {
        self.wheel_locks.contains(&(id, path.clone(), part))
    }

    pub(crate) fn toggle_wheel_lock(&mut self, id: InstanceId, path: &ParamPath, part: WheelPart) {
        let lock = (id, path.clone(), part);
        if !self.wheel_locks.remove(&lock) {
            self.wheel_locks.insert(lock);
        }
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
        self.picked_colors.remove(&id);
    }

    pub(crate) fn picked_color(&self, id: InstanceId) -> Option<PickedColorView> {
        self.picked_colors.get(&id).copied()
    }

    pub(crate) fn open_picked_color(&mut self, id: InstanceId) {
        self.picked_colors.entry(id).or_default();
    }

    pub(crate) fn show_of_the_picked_color(&mut self, id: InstanceId, view: PickedColorView) {
        if let Some(shown) = self.picked_colors.get_mut(&id) {
            *shown = view;
        }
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
        self.wheel_locks.retain(|(instance, _, _)| *instance != id);
        self.tone_ranges.remove(&id);
        self.picked_colors.remove(&id);
    }

    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.wheels.is_empty()
            && self.curves.is_empty()
            && self.bands.is_empty()
            && self.tabs.is_empty()
            && self.wheel_locks.is_empty()
            && self.tone_ranges.is_empty()
            && self.picked_colors.is_empty()
    }
}

const INT_SLIDER_STEP: f32 = 1.0;

pub(crate) struct ParamItem<'a> {
    pub(crate) label: Cow<'a, str>,
    pub(crate) kind: &'a ParamKind,
    pub(crate) value: Cow<'a, ParamValue>,
    pub(crate) path: ParamPath,
    pub(crate) shown_default: Option<f32>,
}

impl<'a> ParamItem<'a> {
    pub(crate) fn of_spec(
        spec: &'a ParamSpec,
        value: Option<&'a ParamValue>,
        path: ParamPath,
    ) -> Self {
        Self::shown(spec, value.map(Cow::Borrowed), path)
    }

    fn shown(spec: &'a ParamSpec, value: Option<Cow<'a, ParamValue>>, path: ParamPath) -> Self {
        Self {
            label: Cow::Borrowed(&spec.label),
            kind: &spec.kind,
            value: value.unwrap_or_else(|| Cow::Owned(spec.kind.default_value())),
            path,
            shown_default: None,
        }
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

impl<'a> Ctl<'a> {
    pub(crate) fn new(
        k: &'a Kit,
        id: InstanceId,
        width: f32,
        scale: f32,
        state: &'a State,
    ) -> Self {
        Self {
            k,
            id,
            width,
            scale,
            fit: slider_fit(state),
            state,
        }
    }
}

pub(crate) struct ParamSlider<'a> {
    pub(crate) path: &'a Field,
    pub(crate) label: &'a str,
    pub(crate) value: f32,
    pub(crate) default: f32,
    pub(crate) range: (f32, f32),
    pub(crate) step: f32,
    pub(crate) format: ValueFormat,
    pub(crate) pick: Option<El>,
}

impl Ctl<'_> {
    pub(crate) fn sized(&self, width: f32, fit: widgets::SliderFit) -> Self {
        Self {
            width,
            fit,
            ..*self
        }
    }

    pub(crate) fn slider(&self, p: ParamSlider) -> El {
        widgets::slider(widgets::Slider {
            id: self.id,
            path: p.path,
            label: p.label,
            value: p.value,
            default: p.default,
            range: p.range,
            step: p.step,
            format: p.format,
            width: self.width,
            track: widgets::SliderTrack::Standard,
            lock: None,
            pick: p.pick,
            fit: self.fit,
        })
    }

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
            .w_full()
            .h(STACK_ROW_H)
            .px(4.0)
            .gap(10.0)
            .center_y()
            .radius(12.0)
            .hover(t.hover)
            .press(t.press)
            .into_button(
                keys::guides_open(id),
                format!("Guided Upright, {detail}"),
                ButtonFeel::Plain,
            )
            .el()
            .child(icon(self.state, UiIcon::Edit, 20.0).a11y_hidden())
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
                                el().key(keys::guides_dot(id))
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
            let tab_path = ParamPath::key(&tab.key);
            let map = match inst.params().at(&tab_path) {
                Some(ParamValue::Struct(m)) => Some(m),
                _ => None,
            };
            let items = fields
                .iter()
                .filter(|f| !f.hidden)
                .map(|f| {
                    ParamItem::of_spec(
                        f,
                        map.and_then(|m| m.get(&f.key)),
                        tab_path.clone().field(&f.key),
                    )
                })
                .collect();
            let mut out = self.children(Some(&tab_path), items);
            if def
                .line_guides()
                .is_some_and(|g| g.lines.top_key() == tab.key)
            {
                out.insert(0, self.guided_row(inst));
            }
            return out;
        }
        let wb_ctx = white_balance::is_white_balance(inst.tool())
            .then(|| self.state.instance_ctx(self.id))
            .flatten();
        let items = def
            .params
            .iter()
            .filter(|spec| !spec.hidden)
            .map(|spec| {
                let path = ParamPath::key(&spec.key);
                let mut item = ParamItem::shown(spec, self.state.shown_value(self.id, &path), path);
                if let Some(ctx) = &wb_ctx {
                    item.shown_default = white_balance::slider_default(def, ctx, &spec.key);
                }
                item
            })
            .collect();
        self.children(None, items)
    }

    pub(crate) fn children(
        &self,
        parent: Option<&ParamPath>,
        items: Vec<ParamItem<'_>>,
    ) -> Vec<El> {
        match widgets::HueZonesWheel::of(self, &items) {
            Some(wheel) => wheel.with_rows(|ctl| ctl.rows_of(parent, &items)),
            None => self.rows_of(parent, &items),
        }
    }

    fn rows_of(&self, parent: Option<&ParamPath>, items: &[ParamItem<'_>]) -> Vec<El> {
        let t = tok::theme(true);
        let mut wheels: Vec<widgets::WheelEntry> = items
            .iter()
            .filter_map(|item| {
                let (ParamKind::Wheel { default }, ParamValue::Wheel(w)) =
                    (item.kind, item.value.as_ref())
                else {
                    return None;
                };
                Some(widgets::WheelEntry {
                    label: &item.label,
                    value: *w,
                    default: *default,
                    path: &item.path,
                })
            })
            .collect();
        widgets::order_wheels(&mut wheels);
        let curves: Vec<widgets::CurveEntry> = items
            .iter()
            .filter_map(|item| {
                let (ParamKind::Curve { default, periodic }, ParamValue::Curve(c)) =
                    (item.kind, item.value.as_ref())
                else {
                    return None;
                };
                let key = match item.path.segments().last() {
                    Some(PathSeg::Key(k)) => k.as_str(),
                    _ => &item.label,
                };
                Some(widgets::CurveEntry {
                    key,
                    label: &item.label,
                    value: c,
                    default,
                    periodic: *periodic,
                    path: &item.path,
                })
            })
            .collect();
        let mut out = Vec::new();
        let wheel_panel =
            (wheels.len() >= 2).then(|| widgets::WheelPanel::of(self, parent, &wheels, items));
        let grouped_curves = curves.len() >= 2;
        let under_the_curves = |item: &ParamItem| {
            grouped_curves
                && crate::panel_room(self.state).is_finite()
                && matches!(item.kind, ParamKind::Enum { .. })
        };
        out.extend(wheel_panel.as_ref().map(widgets::WheelPanel::view));
        if grouped_curves {
            let dropdowns = (items.iter())
                .filter(|item| under_the_curves(item))
                .map(|item| {
                    crate::option_dropdown::pill(self.state, self.id, &item.path, &item.label)
                        .w(self.width)
                })
                .collect();
            out.push(widgets::curve_group(self, parent, &curves, dropdowns));
        }
        let crop_controls = self
            .state
            .cropping_tool(self.id)
            .and_then(|def| def.crop_controls());
        let crop_aspect_pair = crop_controls.and_then(|c| {
            known_options_at(items, &c.aspect).zip(known_options_at(items, &c.orientation))
        });
        let picked_color = (items.iter())
            .find_map(PickedColor::of)
            .filter(|_| items.iter().any(|item| is_a_band_list(item.kind)));
        for item in items {
            if let Some(picked) = &picked_color {
                if picked.is_at(&item.path) {
                    continue;
                }
                if is_a_band_list(item.kind) {
                    out.push(self.list(item, Some(picked)));
                    continue;
                }
            }
            if wheel_panel.as_ref().is_some_and(|p| p.shows(&item.path)) {
                continue;
            }
            if grouped_curves && matches!(item.kind, ParamKind::Curve { .. }) {
                continue;
            }
            if under_the_curves(item) {
                continue;
            }
            if let Some((aspects, orientations)) = &crop_aspect_pair {
                if item.path == *aspects.path {
                    out.push(widgets::aspect_picker(
                        self.state,
                        self.id,
                        aspects,
                        orientations,
                        crop_controls
                            .and_then(|c| c.perspective.as_ref())
                            .map(|p| &p.aspect_option),
                    ));
                    continue;
                }
                if item.path == *orientations.path {
                    continue;
                }
            }
            if matches!(item.kind, ParamKind::Struct { .. }) && !out.is_empty() {
                out.push(
                    el().key(format!("divider-{}-{}", self.id.number(), item.path))
                        .w_full()
                        .h(1.0)
                        .fill(t.separator)
                        .a11y_hidden(),
                );
            }
            out.push(self.value(item));
        }
        out
    }

    pub(crate) fn value(&self, item: &ParamItem<'_>) -> El {
        use ParamKind as K;
        use ParamValue as V;
        let t = tok::theme(true);
        let id = self.id;
        let (label, kind, path) = (item.label.as_ref(), item.kind, &item.path);
        match (kind, item.value.as_ref()) {
            (
                K::Float {
                    default,
                    min,
                    max,
                    unit,
                    ..
                },
                V::Float(x),
            ) => self.slider(ParamSlider {
                path: &Field::param(path.clone()),
                label,
                value: *x,
                default: item.shown_default.unwrap_or(*default),
                range: (*min, *max),
                step: 0.0,
                format: ValueFormat::of(*unit, (*min, *max), 0.0),
                pick: self.eyedropper(label, kind, path, eyedropper::Size::Label),
            }),
            (K::Int { default, min, max }, V::Int(x)) => {
                let range = (*min as f32, *max as f32);
                self.slider(ParamSlider {
                    path: &Field::param(path.clone()),
                    label,
                    value: *x as f32,
                    default: *default as f32,
                    range,
                    step: INT_SLIDER_STEP,
                    format: ValueFormat::of(ParamUnit::Plain, range, INT_SLIDER_STEP),
                    pick: None,
                })
            }
            (K::Bool { .. }, V::Bool(b)) => {
                if let Some(toggle) = fill_toggle(self.state, id, path, label) {
                    toggle
                } else {
                    widgets::toggle(id, path, label, *b, false, None)
                }
            }
            (K::Enum { options, icons, .. }, V::Enum(chosen)) if !icons.is_empty() => {
                let tool = self
                    .state
                    .find_instance(id)
                    .map(|inst| inst.tool())
                    .expect("a param row is drawn only for an instance the panel found");
                let buttons = options
                    .iter()
                    .zip(icons)
                    .enumerate()
                    .map(|(n, (o, file))| {
                        let p = path.clone();
                        let key = format!("{}-{n}", param_key(id, path));
                        let option = ParamValue::Enum(o.key.clone());
                        icon_segment_button(
                            self.state,
                            key,
                            IconId::ToolOption(tool, file),
                            &o.label,
                            o.key == *chosen,
                        )
                        .on_press(move |s: &mut State| {
                            set_param_value(s, id, &p, option.clone(), Progress::Completed)
                        })
                    })
                    .collect();
                segmented_control(buttons)
            }
            (K::Enum { options, .. }, V::Enum(chosen)) => {
                let fits_one_bar =
                    options.len() <= 4 && options.iter().all(|o| o.label.len() <= 12);
                if !fits_one_bar {
                    return crate::option_dropdown::control(
                        self.state, id, path, label, options, chosen,
                    );
                }
                let buttons = options
                    .iter()
                    .enumerate()
                    .map(|(n, o)| {
                        let p = path.clone();
                        let key = format!("{}-{n}", param_key(id, path));
                        let option = ParamValue::Enum(o.key.clone());
                        segment_button(key, &o.label, o.key == *chosen).on_press(
                            move |s: &mut State| {
                                set_param_value(s, id, &p, option.clone(), Progress::Completed)
                            },
                        )
                    })
                    .collect();
                self.group(label, vec![segmented_control(buttons)])
            }
            (K::Range { default, max, .. }, V::Range(r)) => {
                let pick = self.eyedropper(label, kind, path, eyedropper::Size::Label);
                widgets::range(
                    self,
                    widgets::Param {
                        path,
                        label,
                        value: *r,
                        default: *default,
                    },
                    *max,
                    pick,
                )
            }
            (K::Wheel { default }, V::Wheel(w)) => widgets::wheel(
                self,
                widgets::Param {
                    path,
                    label,
                    value: *w,
                    default: *default,
                },
            ),
            (K::HueZones { default }, V::HueZones(zones)) => widgets::hue_zones_rows(
                self,
                widgets::Param {
                    path,
                    label,
                    value: *zones,
                    default: *default,
                },
            ),
            (K::Curve { default, periodic }, V::Curve(c)) => widgets::curve(
                self,
                widgets::Param {
                    path,
                    label,
                    value: c,
                    default,
                },
                *periodic,
            ),
            (K::Color { default, .. }, V::Color(c)) => {
                let pick = self.eyedropper(label, kind, path, eyedropper::Size::Row);
                widgets::color(
                    self,
                    widgets::Param {
                        path,
                        label,
                        value: *c,
                        default: *default,
                    },
                    pick,
                )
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
            (K::Matrix3 { default }, V::Matrix3(m)) => widgets::matrix3(
                self,
                widgets::Param {
                    path,
                    label,
                    value: *m,
                    default: *default,
                },
            ),
            (K::Struct { fields }, V::Struct(map)) => {
                let items = fields
                    .iter()
                    .filter(|f| !f.hidden)
                    .filter_map(|f| {
                        Some(ParamItem::of_spec(
                            f,
                            Some(map.get(&f.key)?),
                            path.clone().field(&f.key),
                        ))
                    })
                    .collect();
                self.group(label, self.children(Some(path), items))
            }
            (K::List { .. }, V::List(_)) => self.list(item, None),
            (K::Lut3d, V::Lut3d(_)) => crate::luts_ui::lut_strip(self.state, self.id, path),
            _ => text(format!("{label}: not editable on mobile yet"))
                .font(type_::LABEL)
                .color(t.text_secondary),
        }
    }
}

impl Ctl<'_> {
    fn list(&self, list: &ParamItem<'_>, picked_color: Option<&PickedColor>) -> El {
        let (label, path) = (list.label.as_ref(), &list.path);
        let (ParamKind::List { item, .. }, ParamValue::List(items)) =
            (list.kind, list.value.as_ref())
        else {
            unreachable!("only a list is drawn as one");
        };
        let names = list_item_names(label, items.len());
        if items.len() >= 2
            && let ParamKind::Struct { fields } = item.as_ref()
            && all_shown_fields_are_floats(fields)
        {
            return widgets::band_group(
                self,
                widgets::Bands {
                    path,
                    names: &names,
                    fields,
                    items,
                    picked_color,
                },
            );
        }
        let items = names
            .into_iter()
            .zip(items)
            .enumerate()
            .map(|(i, (name, iv))| ParamItem {
                label: Cow::Owned(name),
                kind: item,
                value: Cow::Borrowed(iv),
                path: path.clone().index(i),
                shown_default: None,
            })
            .collect();
        self.group(label, self.children(Some(path), items))
    }
}

fn is_a_band_list(kind: &ParamKind) -> bool {
    matches!(kind, ParamKind::List { .. }) && kind_has_band_group(kind)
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
        K::Gradient { .. } | K::Strokes | K::Blob | K::Text { .. } => false,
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

pub(crate) fn instance_menu(s: &State, avoid: crate::layers::Avoid) -> Option<[El; 2]> {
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
    let current = (s.session.doc.pending().is_none()).then_some(open);
    if crate::dropdown::opens_anchored(s) {
        return Some(instance_dropdown(
            s, eng, rec, def, inst, instances, current, holder,
        ));
    }
    let t = tok::theme(true);
    let mut list = col()
        .key(crate::tool_panel::keys::INSTANCE_LIST)
        .w_full()
        .gap(STACK_ROW_GAP)
        .role("radiogroup")
        .label(format!("{} instances", def.name));
    for (pos, inst) in instances {
        let id = inst.id();
        let name = instance_name(eng, rec, inst);
        let is_current = current == Some(id);
        let option = row()
            .key(keys::instance_option(id))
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
            .child(icon(s, inst.tool(), 20.0).a11y_hidden())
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
                        keys::instance_delete(id),
                        UiIcon::Remove,
                        &format!("Delete {name}"),
                    )
                    .on_press(move |s: &mut State| delete_instance(s, id)),
                ),
        );
    }
    let card = crate::value_entry::popup_card(
        s,
        crate::tool_panel::keys::INSTANCE_MENU,
        format!("{} instances", def.name),
        format!("{} · {order}", def.name),
        |s: &mut State| s.instance_menu = false,
        list,
    );
    Some(modal_layers(
        crate::Look::of(s),
        crate::tool_panel::keys::INSTANCE_MENU,
        crate::Scrim::Sheet,
        card,
        avoid,
    ))
}

#[allow(clippy::too_many_arguments)]
fn instance_dropdown(
    s: &State,
    eng: &Engine,
    rec: &EditRecord,
    def: &ToolDef,
    open: &Instance,
    instances: Vec<(usize, &Instance)>,
    current: Option<InstanceId>,
    holder: &str,
) -> [El; 2] {
    use crate::dropdown;
    let mut list = col()
        .key(crate::tool_panel::keys::INSTANCE_LIST)
        .w_full()
        .role("radiogroup")
        .label(format!("{} instances", def.name));
    for (pos, inst) in instances {
        let id = inst.id();
        let name = instance_name(eng, rec, inst);
        let is_current = current == Some(id);
        let option = dropdown::row_body(keys::instance_option(id))
            .role("radio")
            .checked(is_current)
            .label(format!(
                "{name}, position {pos} in the {holder}{}",
                if inst.enabled() { "" } else { ", disabled" }
            ))
            .child(dropdown::mark(s, is_current))
            .child(icon(s, inst.tool(), 16.0).a11y_hidden())
            .child(dropdown::row_name(name.clone(), inst.enabled()))
            .child(dropdown::badge(&format!("#{pos}")))
            .on_press(move |s: &mut State| switch_instance(s, id));
        list = list.child(
            dropdown::row_shell(format!("instance-row-{}", id.number()), is_current)
                .child(option)
                .child(
                    dropdown::icon_button(
                        s,
                        keys::instance_delete(id),
                        UiIcon::Remove,
                        &format!("Delete {name}"),
                    )
                    .on_press(move |s: &mut State| delete_instance(s, id)),
                ),
        );
    }
    dropdown::layer(dropdown::card(
        crate::tool_panel::keys::INSTANCE_MENU,
        format!("{} instances", def.name),
        dropdown::Anchor::below_end(keys::instance_dropdown(&open.tool().0)),
        |s: &mut State| s.instance_menu = false,
        list,
    ))
}

pub(crate) fn shelf_of(def: &ToolDef) -> Option<ShelfKind> {
    crate::luts::lut_param(def).map(|_| ShelfKind::Luts)
}

pub(crate) fn manage_button(s: &State, kind: ShelfKind) -> El {
    panel_button(
        s,
        crate::strip::keys::manage(kind),
        UiIcon::Settings,
        &format!("Manage {}", kind.several()),
    )
    .on_press(move |s: &mut State| crate::settings_ui::open_at(s, kind.settings_page()))
}

pub(crate) fn instance_header(s: &State, def: &ToolDef, inst: &Instance) -> El {
    let t = tok::theme(true);
    let id = inst.id();
    let is_pending = s.session.doc.is_pending(id);
    let is_layer = panel_view(s) == PanelView::Layer(id);
    let tool_id = inst.tool().clone();
    let committed = s
        .session
        .doc
        .rec()
        .map_or(0, |rec| siblings(rec, place(s), inst).len());
    let title_text = match (s.session.doc.rec(), s.engine.get()) {
        (Some(rec), Some(eng)) if !is_pending => instance_name(eng, rec, inst),
        _ => def.name.clone(),
    };
    let title = text(title_text.clone())
        .key(keys::tool_header_title(id))
        .font(type_::TITLE)
        .color(t.text)
        .min_w(0.0)
        .shrink()
        .nowrap();
    let title = if committed > 0 {
        row()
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
            .into_button(
                keys::instance_dropdown(&inst.tool().0),
                format!(
                    "{title_text}, {committed} {} in the {}",
                    if committed == 1 {
                        "instance"
                    } else {
                        "instances"
                    },
                    if is_layer { "mask" } else { "stack" }
                ),
                ButtonFeel::Plain,
            )
            .el()
            .has_popup(HasPopup::Dialog)
            .expanded(s.instance_menu)
            .child(title.a11y_hidden())
            .child(icon(s, UiIcon::Chevron, 18.0).a11y_hidden())
            .on_press(|s: &mut State| s.instance_menu = !s.instance_menu)
    } else {
        title.pl(6.0)
    };
    let add_another = panel_button(
        s,
        keys::add_instance(id),
        UiIcon::Add,
        &format!("Add another {}", def.name),
    )
    .on_press(move |s: &mut State| {
        s.instance_menu = false;
        if is_layer {
            masks::add_layer(s, &tool_id, prism_core::edit::Combine::Add);
        } else {
            add_tool(s, &tool_id);
        }
    });
    let reset = panel_button(s, keys::reset(id), UiIcon::Reset, "Reset")
        .opacity(if is_pending { 0.38 } else { 1.0 })
        .on_press(move |s: &mut State| reset_entry(s, id));
    row()
        .key(keys::tool_header(id))
        .w_full()
        .h(PANEL_HEADER_H)
        .gap(2.0)
        .center_y()
        .child(
            icon(s, IconId::of_instance(def, inst), 24.0)
                .key(keys::tool_header_icon(id))
                .transition(Transition::none()),
        )
        .child(row().grow(1.0).min_w(0.0).center_y().child(title))
        .children(match shelf_of(def) {
            Some(kind) => vec![manage_button(s, kind)],
            None => vec![add_another, reset],
        })
        .child(
            panel_button(
                s,
                keys::toggle_tool(id),
                if inst.enabled() {
                    UiIcon::On
                } else {
                    UiIcon::Off
                },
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
) -> Option<PanelParts> {
    let inst = s.find_instance(id)?;
    let def = eng.registry().tool(inst.tool())?;
    if s.session.guides.open_instance() == Some(id) && guides_tab_open(s, id, def) {
        return Some(guided_panel(s, inst));
    }
    let ctl = Ctl::new(k, id, width, scale, s);
    let mut c = col().key(keys::panel_tool(id)).w_full();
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
                segment_button(keys::tab(id, &spec.key), &spec.label, selected).on_press(
                    move |s: &mut State| {
                        pending_guides::after_settled(s, move |s| {
                            s.session.picks.open_tab(id, n);
                            leave_guided(s);
                        });
                    },
                )
            })
            .collect();
        c = c.child(segmented_control(buttons));
    }
    for child in ctl.tool_params(def, inst) {
        c = c.child(child);
    }
    c = c.children(crate::framing::settings_row(s, id, def));
    Some(PanelParts::new(
        instance_header(s, def, inst),
        c.children(packed_tail(s)),
    ))
}

fn known_options_at<'a>(
    items: &'a [ParamItem<'_>],
    at: &ParamPath,
) -> Option<widgets::KnownOptions<'a>> {
    items
        .iter()
        .find_map(|item| match (item.kind, item.value.as_ref()) {
            (ParamKind::Enum { options, .. }, ParamValue::Enum(chosen)) if item.path == *at => {
                Some(widgets::KnownOptions {
                    path: &item.path,
                    options,
                    chosen,
                })
            }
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
        .tool_ctx_cached(inst)
        .and_then(|ctx| {
            s.hook_value(
                def,
                def.callbacks
                    .fill_blocked(Caller::Gesture, inst.params(), &ctx),
            )
        })
        .flatten();
    Some(widgets::toggle(
        id,
        path,
        label,
        on,
        blocked.is_some(),
        blocked.as_deref(),
    ))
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
        ParamKind::List {
            item, default_len, ..
        } => {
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
        K::HueZones { .. } => Some(widgets::hue_zones_rows_height()),
        _ => None,
    }
}

pub(crate) fn panel_rows(s: &State, view: PanelView) -> Option<Rows> {
    let key = (
        view,
        panel_width().to_bits(),
        s.session.doc.drawn_version(),
        s.bakes.rev,
        s.engine.epoch(),
        ShelfKind::ALL.map(|kind| crate::strip::has_tabs(s, kind)),
    );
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
        PanelView::Presets => return Some(crate::presets_ui::rows(s)),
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
        Some(
            rows + match k {
                ParamKind::Lut3d => Rows::fixed(crate::strip::height(s, ShelfKind::Luts)),
                k => control_rows(k, width)?,
            },
        )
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

fn slider_fit(s: &State) -> widgets::SliderFit {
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
        entries_rendered_before(rec, inst.id()),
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
        if let Some((k, sig)) = self.prefix_sig_cache.borrow().get(&inst.id())
            && *k == key
        {
            return *sig;
        }
        let sig = tool_prefix_sig(rec, inst);
        self.prefix_sig_cache
            .borrow_mut()
            .insert(inst.id(), (key, sig));
        sig
    }

    pub(crate) fn tool_ctx_cached(&self, inst: &Instance) -> Option<Ctx> {
        let crate::state::EngineAtEpoch { eng, epoch } = self.engine.with_epoch()?;
        let rec = self.session.doc.rec_with(inst.id(), eng.registry())?;
        let key = crate::state::ToolInputKey {
            session_id: self.session.id(),
            id: inst.id(),
            prefix_sig: self.open_record_prefix_sig(rec, inst),
            engine_epoch: epoch,
        };
        if let Some((cached, ctx)) = self.session.tool_ctx.borrow().get(&inst.id())
            && *cached == key
        {
            return Some(ctx.clone());
        }
        let ctx = tool_ctx_for(eng, rec, inst)?;
        self.session
            .tool_ctx
            .borrow_mut()
            .insert(inst.id(), (key, ctx.clone()));
        Some(ctx)
    }
}

pub(crate) mod keys {
    use prism_core::edit::InstanceId;

    pub(crate) const INSTANCE_LIST: &str = "instance-list";
    pub(crate) const INSTANCE_MENU: &str = "instance-menu";

    pub(crate) fn instance_dropdown(tool: &impl std::fmt::Display) -> String {
        format!("instance-dropdown-{tool}")
    }

    pub(crate) fn tab(id: InstanceId, section: &str) -> String {
        format!("tab-{}-{section}", id.number())
    }

    pub(crate) fn add_instance(id: InstanceId) -> String {
        format!("add-instance-{}", id.number())
    }

    pub(crate) fn guides_open(id: InstanceId) -> String {
        format!("guides-open-{}", id.number())
    }

    pub(crate) fn instance_delete(id: InstanceId) -> String {
        format!("instance-delete-{}", id.number())
    }

    pub(crate) fn instance_option(id: InstanceId) -> String {
        format!("instance-option-{}", id.number())
    }

    pub(crate) fn reset(id: InstanceId) -> String {
        format!("reset-{}", id.number())
    }

    pub(crate) fn panel_tool(id: InstanceId) -> String {
        format!("panel-tool-{}", id.number())
    }

    pub(crate) fn toggle_tool(id: InstanceId) -> String {
        format!("toggle-tool-{}", id.number())
    }

    pub(crate) fn tool_header(id: InstanceId) -> String {
        format!("tool-header-{}", id.number())
    }

    pub(crate) fn tool_header_icon(id: InstanceId) -> String {
        format!("tool-header-icon-{}", id.number())
    }

    pub(crate) fn guides_dot(id: InstanceId) -> String {
        format!("guides-dot-{}", id.number())
    }

    pub(crate) fn tool_header_title(id: InstanceId) -> String {
        format!("tool-header-title-{}", id.number())
    }
}
