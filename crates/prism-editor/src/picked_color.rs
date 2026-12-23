use crate::document::DrawnVersion;
use crate::eyedropper::{self, Pick};
use crate::fit_size::FitRoom;
use crate::gpu_image::GpuImage;
use crate::jobs::{AppWake, Background};
use crate::needs::Needs;
use crate::session::SessionId;
use crate::stage::StageLayout;
use crate::tool_panel::{Ctl, ParamItem};
use crate::widgets::{self, CONTROL_LABEL_H};
use crate::{
    ButtonFeel, IntoButton, PanelView, State, ToastKind, UiIcon, current_value, guard, masks,
    panel_view, type_,
};
use prism_core::Engine;
use prism_core::edit::{Combine, EditRecord, InstanceId, Mask, MaskLayer, StackEntry};
use prism_core::params::{ParamKind, ParamPath, ParamSpec, ParamValue};
use prism_core::render::Cancel;
use prism_core::tool::{ToolDef, ToolId};
use rune::{Color, El, Transition, Tx, col, el, row, text, tok};
use std::collections::BTreeMap;

const COLOR_RANGE_MASK: &str = "bitmvk.mask.color";
const COLOR: &str = "color";
const TOLERANCE: &str = "tolerance";
const FEATHER: &str = "feather";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum PickedColorView {
    #[default]
    Changes,
    Area,
}

pub(crate) struct PickedColor<'a> {
    path: &'a ParamPath,
    label: &'a str,
    fields: &'a [ParamSpec],
    values: &'a BTreeMap<String, ParamValue>,
}

fn fields_of_a_picked_color(kind: &ParamKind) -> Option<&[ParamSpec]> {
    let ParamKind::Struct { fields } = kind else {
        return None;
    };
    let has = |key: &str, is_right: fn(&ParamKind) -> bool| {
        fields.iter().any(|f| f.key == key && is_right(&f.kind))
    };
    let is_a_float = |kind: &ParamKind| matches!(kind, ParamKind::Float { .. });
    (has(COLOR, |kind| {
        matches!(kind, ParamKind::Color { picker: true, .. })
    }) && has(TOLERANCE, is_a_float)
        && has(FEATHER, is_a_float))
    .then_some(fields)
}

fn path_of_the_picked_color(def: &ToolDef) -> Option<ParamPath> {
    (def.params.iter())
        .find(|spec| !spec.hidden && fields_of_a_picked_color(&spec.kind).is_some())
        .map(|spec| ParamPath::key(&spec.key))
}

fn is_picked(kind: &ParamKind, color: &ParamValue) -> bool {
    !color.matches_default(&kind.default_value())
}

impl<'a> PickedColor<'a> {
    pub(crate) fn of(item: &'a ParamItem<'a>) -> Option<Self> {
        let fields = fields_of_a_picked_color(item.kind)?;
        let ParamValue::Struct(values) = item.value.as_ref() else {
            return None;
        };
        Some(Self {
            path: &item.path,
            label: &item.label,
            fields,
            values,
        })
    }

    pub(crate) fn is_at(&self, path: &ParamPath) -> bool {
        self.path == path
    }

    fn shown(&self) -> impl Iterator<Item = (&'a ParamSpec, &'a ParamValue)> {
        let values = self.values;
        (self.fields.iter())
            .filter(|f| !f.hidden)
            .filter_map(|f| Some((f, values.get(&f.key)?)))
    }

    fn color(&self) -> Option<[f32; 3]> {
        self.shown().find_map(|(f, value)| match value {
            ParamValue::Color(c) if is_picked(&f.kind, value) => Some(*c),
            _ => None,
        })
    }

    fn color_on_screen(&self, s: &State) -> Option<Color> {
        let working = s.session.doc.rec()?.working();
        Some(widgets::on_screen(&working, self.color()?))
    }

    fn changes_something(&self) -> bool {
        self.shown().any(|(f, value)| {
            widgets::hsl_field_kind(&f.key, &f.label).is_some()
                && !value.matches_default(&f.kind.default_value())
        })
    }

    pub(crate) fn swatch(&self, ctl: &Ctl) -> El {
        let (s, id) = (ctl.state, ctl.id);
        let t = tok::theme(true);
        let open = s.session.picks.picked_color(id).is_some();
        let color = self.color_on_screen(s);
        let disc = widgets::band_disc(color.unwrap_or(t.control_off), open).child(crate::icon(
            s,
            UiIcon::Pipette,
            14.0,
        ));
        let color_path = self.path.clone().field(COLOR);
        widgets::band_cell(
            keys::swatch(id),
            format!("Select {}", self.label.to_lowercase()),
            disc,
            self.changes_something() && !open,
        )
        .grow(1.0)
        .min_w(0.0)
        .on_press(move |s: &mut State, tx: &mut Tx| {
            tx.instant();
            s.session.picks.open_picked_color(id);
            if color.is_none() {
                eyedropper::arm(s, id, Pick::Param(color_path.clone()));
            }
        })
    }

    pub(crate) fn rows(&self, ctl: &Ctl, view: PickedColorView) -> El {
        let t = tok::theme(true);
        let (s, id) = (ctl.state, ctl.id);
        let color = self.color_on_screen(s);
        let color_field = self.fields.iter().find(|f| f.key == COLOR);
        let eyedropper = color_field.and_then(|f| {
            let path = self.path.clone().field(COLOR);
            ctl.eyedropper(&f.label, &f.kind, &path, eyedropper::Size::Label)
        });
        let heading = row()
            .key(keys::heading(id))
            .w_full()
            .h(CONTROL_LABEL_H)
            .gap(8.0)
            .center_y()
            .child(
                text(self.label.to_string())
                    .font(type_::TITLE)
                    .color(t.text)
                    .nowrap(),
            )
            .child(el().grow(1.0).h(1.0))
            .children(eyedropper)
            .children(color.map(|_| view_switch(id, view)));
        let body = col().key(keys::rows(id, view)).w_full().child(heading);
        let Some(color) = color else {
            return body.child(
                text("Tap a color on the photo.")
                    .font(type_::LABEL)
                    .color(t.text_secondary)
                    .py(12.0)
                    .wrap(),
            );
        };
        let [_, a, b, _] = color.to_oklab();
        let hue = b.atan2(a).to_degrees().rem_euclid(360.0);
        body.children(self.shown().filter_map(|(f, value)| {
            let changes = widgets::hsl_field_kind(&f.key, &f.label);
            let its_view = match changes {
                Some(_) => PickedColorView::Changes,
                None => PickedColorView::Area,
            };
            (its_view == view).then_some(())?;
            let track = widgets::hsl_track(ctl, changes, widgets::HueReach::Around(hue));
            widgets::float_slider(ctl, f, value, self.path.clone().field(&f.key), track)
        }))
    }
}

fn view_switch(id: InstanceId, shown: PickedColorView) -> El {
    const FACE_H: f32 = 28.0;
    const HIT_H: f32 = 48.0;
    let t = tok::theme(true);
    let trough = el()
        .absolute(0.0, (HIT_H - FACE_H) * 0.5)
        .w_full()
        .h(FACE_H)
        .radius(9.0)
        .fill(t.bg)
        .border(1.0, t.card_border)
        .a11y_hidden();
    let side = |view: PickedColorView, label: &'static str| {
        let on = view == shown;
        let face = el()
            .h(FACE_H - 6.0)
            .px(12.0)
            .radius(7.0)
            .center()
            .fill(if on {
                t.control_off
            } else {
                Color::TRANSPARENT
            })
            .child(
                text(label)
                    .font(type_::LABEL)
                    .color(if on { t.text } else { t.text_secondary })
                    .nowrap(),
            );
        row()
            .h(HIT_H)
            .center_y()
            .into_button(keys::view(id, view), label.to_string(), ButtonFeel::Plain)
            .selected(on)
            .el()
            .child(face)
            .on_press(move |s: &mut State, tx: &mut Tx| {
                tx.instant();
                s.session.picks.show_of_the_picked_color(id, view);
            })
    };
    let overhang = (CONTROL_LABEL_H - HIT_H) * 0.5;
    el().h(HIT_H).my(overhang).child(trough).child(
        row()
            .h(HIT_H)
            .px(3.0)
            .gap(3.0)
            .child(side(PickedColorView::Changes, "Color"))
            .child(side(PickedColorView::Area, "Area")),
    )
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Selection {
    color: [f32; 3],
    tolerance: f32,
    feather: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct OverlayKey {
    session: SessionId,
    tool: InstanceId,
    drawn: DrawnVersion,
    selection: Selection,
    long_edge: f32,
}

pub(crate) struct AreaOverlay {
    req: Background<(OverlayKey, Result<GpuImage, String>)>,
    image: GpuImage,
    shown: Option<OverlayKey>,
    failed: Option<OverlayKey>,
}

impl AreaOverlay {
    pub(crate) fn new(wake: &AppWake) -> Self {
        Self {
            req: wake.background(),
            image: GpuImage::new(),
            shown: None,
            failed: None,
        }
    }

    pub(crate) fn in_flight(&self) -> bool {
        self.req.in_flight()
    }
}

fn selection_to_show(s: &State, id: InstanceId) -> Option<Selection> {
    let def = s
        .engine
        .get()?
        .registry()
        .tool(s.find_instance(id)?.tool())?;
    let path = path_of_the_picked_color(def)?;
    let view = s.session.picks.picked_color(id)?;
    let at = |key: &str| current_value(s, id, &path.clone().field(key));
    let (Some(ParamValue::Float(tolerance)), Some(ParamValue::Float(feather))) =
        (at(TOLERANCE), at(FEATHER))
    else {
        return None;
    };
    let color = match eyedropper::color_under_the_finger(s, id) {
        Some(under_the_finger) => under_the_finger,
        None => {
            let color_path = path.clone().field(COLOR);
            let picked = current_value(s, id, &color_path)?;
            let is_shown = view == PickedColorView::Area
                && is_picked(def.params.kind_at(&color_path)?, picked);
            match picked {
                ParamValue::Color(c) if is_shown => *c,
                _ => return None,
            }
        }
    };
    Some(Selection {
        color,
        tolerance: *tolerance,
        feather: *feather,
    })
}

fn wanted(s: &State) -> Option<OverlayKey> {
    if s.open_in_flight() || !s.has_preview || s.session.original.holding() {
        return None;
    }
    let PanelView::Tool(tool) = panel_view(s) else {
        return None;
    };
    s.find_instance(tool).filter(|inst| inst.enabled())?;
    Some(OverlayKey {
        session: s.session.id(),
        tool,
        drawn: s.session.doc.drawn_version(),
        selection: selection_to_show(s, tool)?,
        long_edge: match s.session.doc.history().in_gesture() || eyedropper::is_sampling(s) {
            true => s.drag_long_edge(),
            false => s
                .fit_room()
                .develop_long_edge_of(s.session.shown.base_frame_px),
        },
    })
}

fn render_area(
    eng: &Engine,
    mut rec: EditRecord,
    key: OverlayKey,
    fit: FitRoom,
    binned: bool,
    stale: Cancel,
) -> Result<GpuImage, String> {
    let def = (eng.registry().tool(&ToolId::new(COLOR_RANGE_MASK)))
        .ok_or("The Color Range mask is not installed")?;
    let (place, at) =
        crate::stack::place_of(&rec, key.tool).ok_or("The tool is not in the stack")?;
    let mask = rec.edit(eng.registry(), |rec| {
        let mut source = rec.instance(def);
        let Selection {
            color,
            tolerance,
            feather,
        } = key.selection;
        source.write_param(def, &ParamPath::key(COLOR), color)?;
        source.write_param(def, &ParamPath::key(TOLERANCE), tolerance)?;
        source.write_param(def, &ParamPath::key(FEATHER), feather)?;
        let area = MaskLayer {
            source,
            combine: Combine::Add,
            density: 1.0,
            invert: false,
        };
        let mask = Mask {
            layers: vec![area],
            ..Mask::default()
        };
        let stack = rec.mask_stack("", mask);
        let id = stack.id();
        rec.insert(place, at, StackEntry::Masked(stack));
        Ok::<_, prism_core::params::ParamError>(id)
    });
    let mask = mask.map_err(|e| e.to_string())?;
    masks::render_at(eng, &rec, mask, key.long_edge, fit, binned, stale)
}

pub(crate) fn poll(s: &mut State) -> Needs {
    let mut changed = false;
    if let Some((key, area)) = s.picked_area.req.take() {
        changed = true;
        match area {
            Ok(image) => {
                s.picked_area.image = image;
                s.picked_area.shown = Some(key);
            }
            Err(_) if s.gpu_lost() => {
                s.engine_lost();
                return Needs::REBUILD;
            }
            Err(e) => {
                s.picked_area.failed = Some(key);
                s.toast_what_happened(format!("Could not show the area: {e}"), ToastKind::Error);
            }
        }
    }
    let Some(key) = wanted(s) else {
        s.picked_area.failed = None;
        if s.picked_area.shown.take().is_some() {
            s.picked_area.image = GpuImage::new();
            changed = true;
        }
        return Needs::rebuild_if(changed);
    };
    let area = &s.picked_area;
    if !area.req.is_pending() && area.shown != Some(key) && area.failed != Some(key) {
        request(s, key);
    }
    Needs::rebuild_if(changed)
}

fn request(s: &State, key: OverlayKey) {
    let Some(eng) = s.engine.cloned() else { return };
    let Some(rec) = s.session.doc.snapshot_with(key.tool, eng.registry()) else {
        return;
    };
    let (life, fit) = (s.session.life(), s.fit_room());
    let binned = s.session.shown.uses_binned_stage;
    s.picked_area.req.request(move || {
        let area = guard(
            move || render_area(&eng, (*rec).clone(), key, fit, binned, &|| life.ended()),
            |e| e,
        );
        (key, area)
    });
}

pub(crate) fn shown_area(s: &State) -> Option<&GpuImage> {
    let (now, shown) = (wanted(s)?, s.picked_area.shown?);
    (now.session == shown.session && now.tool == shown.tool).then_some(&s.picked_area.image)
}

pub(crate) fn overlay(s: &State, lay: &StageLayout) -> Option<El> {
    let [x, y, w, h] = lay.baked.image_rect(lay.size, lay.aspect).to_xywh();
    Some(
        shown_area(s)?.paint_over(
            el().key(keys::AREA)
                .absolute(x, y)
                .size(w, h)
                .transition(Transition::none())
                .a11y_hidden(),
        ),
    )
}

pub(crate) mod keys {
    use super::PickedColorView;
    use prism_core::edit::InstanceId;

    pub(crate) const AREA: &str = "picked-color-area";

    pub(crate) fn swatch(id: InstanceId) -> String {
        format!("picked-color-{}", id.number())
    }

    pub(crate) fn heading(id: InstanceId) -> String {
        format!("picked-color-heading-{}", id.number())
    }

    pub(crate) fn rows(id: InstanceId, view: PickedColorView) -> String {
        format!("picked-color-rows-{}-{view:?}", id.number())
    }

    pub(crate) fn view(id: InstanceId, view: PickedColorView) -> String {
        format!("picked-color-view-{}-{view:?}", id.number())
    }
}

#[cfg(test)]
mod tests;
