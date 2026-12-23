use crate::document::Progress;
use crate::eyedropper;
use crate::geometry::{Aspect, StagePt, StageSize};
use crate::jobs::{AppWake, Background};
use crate::masks::full;
use crate::needs::Needs;
use crate::photo_gesture::PhotoGestureEnd;
use crate::session::SessionId;
use crate::stage::StageLayout;
use crate::tool_panel::names_the_colors;
use crate::value_format::ValueFormat;
use crate::widgets::{self, HslTrackKind};
use crate::{PanelView, State, ToastKind, guard, panel_view, type_};
use prism_core::Params;
use prism_core::color::WorkingSpace;
use prism_core::edit::InstanceId;
use prism_core::params::{ParamKind, ParamPath, ParamSpec, ParamValue};
use prism_core::render::InputInItsFrame;
use rune::{Color, Drag, El, Phase, Shadow, Shape, Transition, Tx, el, row, text, tok};

mod panel;

pub(crate) use panel::{button, rows};

const STRENGTH_PER_PT_ON_THE_PHOTO: f32 = 100.0 / 120.0;
const STILL_A_TAP_WITHIN_PT: f32 = 6.0;
const SHARE_OF_THE_OTHER_WAY_TAKEN_OFF: f32 = 0.4;
const LEAST_SHARE_OF_A_BAND: f32 = 0.12;
const FAINTEST_CHROMA_PER_LIGHTNESS: f32 = 0.03;
const DARKEST_LIGHTNESS: f32 = 0.001;
const ON_THE_PHOTO: &str = "color-drag-on-the-photo";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Changes {
    #[default]
    Color,
    Luminance,
}

impl Changes {
    fn parts(self) -> &'static [HslTrackKind] {
        match self {
            Changes::Color => &[HslTrackKind::Hue, HslTrackKind::Sat],
            Changes::Luminance => &[HslTrackKind::Lum],
        }
    }

    fn by_a_drag_on_the_photo(self, [dx, dy]: [f32; 2]) -> Shift {
        let far = dx.hypot(dy);
        if far <= STILL_A_TAP_WITHIN_PT {
            return Shift::default();
        }
        let counted = (far - STILL_A_TAP_WITHIN_PT) / far * STRENGTH_PER_PT_ON_THE_PHOTO;
        let (across, up) = (dx * counted, -dy * counted);
        match self {
            Changes::Color => Shift {
                hue: mostly_along(across, up),
                saturation: mostly_along(up, across),
                luminance: 0.0,
            },
            Changes::Luminance => Shift {
                luminance: up,
                ..Shift::default()
            },
        }
    }
}

fn mostly_along(this_way: f32, the_other_way: f32) -> f32 {
    let left = this_way.abs() - SHARE_OF_THE_OTHER_WAY_TAKEN_OFF * the_other_way.abs();
    left.max(0.0).copysign(this_way)
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Shift {
    hue: f32,
    saturation: f32,
    luminance: f32,
}

impl Shift {
    fn of(self, part: HslTrackKind) -> f32 {
        match part {
            HslTrackKind::Hue => self.hue,
            HslTrackKind::Sat => self.saturation,
            HslTrackKind::Lum => self.luminance,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct ShareOfABand {
    band: usize,
    share: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TouchedColor {
    hue: f32,
    belongs_to: Vec<ShareOfABand>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Touched {
    Color(TouchedColor),
    Grey,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct ColorDragging {
    changes: Changes,
    touched: Option<Touched>,
}

impl ColorDragging {
    fn color(&self) -> Option<&TouchedColor> {
        match &self.touched {
            Some(Touched::Color(color)) => Some(color),
            Some(Touched::Grey) | None => None,
        }
    }

    pub(crate) fn touch(&mut self, touched: Touched) {
        self.touched = Some(touched);
    }

    pub(crate) fn change(&mut self, changes: Changes) {
        self.changes = changes;
    }

    pub(crate) fn leaves_alone(&self, band: usize) -> bool {
        (self.color()).is_some_and(|color| color.belongs_to.iter().all(|b| b.band != band))
    }
}

struct BandPart {
    key: String,
    range: (f32, f32),
    format: ValueFormat,
}

pub(crate) struct ColorBands {
    path: ParamPath,
    names: Vec<String>,
    hues: Vec<f32>,
    parts: [BandPart; HslTrackKind::ALL.len()],
}

impl ColorBands {
    pub(crate) fn in_the_list(path: &ParamPath, label: &str, kind: &ParamKind) -> Option<Self> {
        let ParamKind::List {
            item, default_len, ..
        } = kind
        else {
            return None;
        };
        let ParamKind::Struct { fields } = item.as_ref() else {
            return None;
        };
        let count = *default_len;
        if !names_the_colors(label, count) {
            return None;
        }
        let part = |part: HslTrackKind| {
            fields.iter().filter(|f| !f.hidden).find_map(|f| {
                let ParamKind::Float { min, max, unit, .. } = f.kind else {
                    return None;
                };
                let range = (min, max);
                (widgets::hsl_field_kind(&f.key, &f.label) == Some(part)).then(|| BandPart {
                    key: f.key.clone(),
                    range,
                    format: ValueFormat::of(unit, range, 0.0),
                })
            })
        };
        let [hue, saturation, luminance] = HslTrackKind::ALL.map(part);
        let names = crate::tool_panel::list_item_names(label, count);
        Some(Self {
            path: path.clone(),
            hues: (names.iter().enumerate())
                .map(|(i, name)| widgets::band_hue_deg(name, i, count))
                .collect(),
            names,
            parts: [hue?, saturation?, luminance?],
        })
    }

    fn of_the_tool(s: &State, id: InstanceId) -> Option<Self> {
        let tool = s.find_instance(id)?.tool();
        let def = s.engine.get()?.registry().tool(tool)?;
        let in_the_spec = |spec: &ParamSpec| {
            Self::in_the_list(&ParamPath::key(&spec.key), &spec.label, &spec.kind)
        };
        (def.params.iter())
            .filter(|spec| !spec.hidden)
            .find_map(in_the_spec)
    }

    fn part(&self, part: HslTrackKind) -> &BandPart {
        &self.parts[part as usize]
    }

    fn path_of(&self, band: usize, part: HslTrackKind) -> ParamPath {
        let key = &self.part(part).key;
        self.path.clone().index(band).field(key)
    }

    fn value(&self, params: Option<&Params>, band: usize, part: HslTrackKind) -> f32 {
        params
            .and_then(|p| p.at_as::<f32>(&self.path_of(band, part)))
            .unwrap_or(0.0)
    }

    fn value_of_the_color(&self, params: &Params, color: &TouchedColor, part: HslTrackKind) -> f32 {
        (color.belongs_to.iter())
            .map(|b| b.share * self.value(Some(params), b.band, part))
            .sum()
    }

    fn around(&self, band: usize) -> [f32; 3] {
        let n = self.hues.len();
        [n - 1, 0, 1].map(|away| self.hues[(band + away) % n])
    }

    fn hue_moved_by(&self, color: &TouchedColor, share_of_the_reach: f32) -> f32 {
        let turned: f32 = (color.belongs_to.iter())
            .map(|b| {
                let moved = widgets::band_hue_moved_to(self.around(b.band), share_of_the_reach);
                b.share * widgets::hue_delta(self.hues[b.band], moved)
            })
            .sum();
        (color.hue + turned).rem_euclid(360.0)
    }

    fn touched_at_hue(&self, hue: f32) -> TouchedColor {
        let n = self.hues.len();
        let past = |band: usize| (hue - self.hues[band]).rem_euclid(360.0);
        let below = (0..n)
            .min_by(|a, b| past(*a).total_cmp(&past(*b)))
            .expect("the colors have bands");
        let above = (below + 1) % n;
        let gap = (self.hues[above] - self.hues[below]).rem_euclid(360.0);
        let t = past(below) / gap;
        let share_above = t * t * (3.0 - 2.0 * t);
        let mut belongs_to = vec![
            ShareOfABand {
                band: below,
                share: 1.0 - share_above,
            },
            ShareOfABand {
                band: above,
                share: share_above,
            },
        ];
        belongs_to.retain(|b| b.share >= LEAST_SHARE_OF_A_BAND);
        let kept: f32 = belongs_to.iter().map(|b| b.share).sum();
        belongs_to.iter_mut().for_each(|b| b.share /= kept);
        TouchedColor { hue, belongs_to }
    }

    fn touched(&self, working: &WorkingSpace, rgb: [f32; 3]) -> Touched {
        let [lightness, a, b, _] = widgets::linear_srgb(working, rgb).to_oklab();
        if a.hypot(b) < FAINTEST_CHROMA_PER_LIGHTNESS * lightness.max(DARKEST_LIGHTNESS) {
            return Touched::Grey;
        }
        let hue = b.atan2(a).to_degrees().rem_euclid(360.0);
        Touched::Color(self.touched_at_hue(hue))
    }
}

struct Press {
    id: InstanceId,
    at: StagePt,
    by: [f32; 2],
    color_is_known: bool,
    lifted: bool,
}

type Sampled = (SessionId, InstanceId, Result<[f32; 3], String>);

pub(crate) struct ColorDrag {
    press: Option<Press>,
    sample: Background<Sampled>,
}

impl ColorDrag {
    pub(crate) fn new(wake: &AppWake) -> Self {
        Self {
            press: None,
            sample: wake.background(),
        }
    }

    pub(crate) fn in_flight(&self) -> bool {
        self.sample.in_flight()
    }

    pub(crate) fn forget_the_press(&mut self) {
        self.press = None;
        self.sample.cancel();
    }
}

fn tool_that_drags(s: &State) -> Option<InstanceId> {
    let PanelView::Tool(id) = panel_view(s) else {
        return None;
    };
    s.session.picks.color_dragging(id).map(|_| id)
}

pub(crate) fn takes_the_photo(s: &State) -> bool {
    tool_that_drags(s).is_some()
}

pub(crate) fn turn_off(s: &mut State) -> bool {
    let Some(id) = tool_that_drags(s) else {
        return false;
    };
    s.color_drag.forget_the_press();
    s.session.picks.stop_dragging_colors(id);
    true
}

fn turn_on(s: &mut State, id: InstanceId) {
    s.end_photo_gesture(PhotoGestureEnd::ItsDoubleTapAndTheViewsAnimation);
    crate::desktop::tool_list::give_the_photo_to(s, id);
    s.session.picks.start_dragging_colors(id);
}

fn params_before_the_gesture(s: &State, id: InstanceId) -> Option<&Params> {
    let before = match s.session.doc.history().before_the_gesture() {
        Some(before) => before.find(id)?,
        None => s.find_instance(id)?,
    };
    Some(before.params())
}

fn shift_the_touched_color(s: &mut State, id: InstanceId, by: Shift, progress: Progress) {
    let dragging = s.session.picks.color_dragging(id);
    let (Some(bands), Some(color)) = (
        ColorBands::of_the_tool(s, id),
        dragging.and_then(ColorDragging::color),
    ) else {
        return;
    };
    let before = params_before_the_gesture(s, id);
    let shifted = |band: usize, part: HslTrackKind| {
        let BandPart { range, format, .. } = bands.part(part);
        let to = bands.value(before, band, part) + by.of(part);
        let to = format.as_a_drag_sets_it(to, *range);
        (bands.path_of(band, part), ParamValue::Float(to))
    };
    let now = s.find_instance(id).map(|i| i.params());
    let choices: Vec<_> = (color.belongs_to.iter())
        .flat_map(|b| HslTrackKind::ALL.map(|part| shifted(b.band, part)))
        .filter(|(path, to)| now.and_then(|p| p.at(path)) != Some(to))
        .collect();
    let ends_a_gesture = progress == Progress::Completed && s.session.doc.history().in_gesture();
    if choices.is_empty() && !ends_a_gesture {
        return;
    }
    crate::choose(s, id, choices, progress);
}

fn follow_the_press(s: &mut State, progress: Progress) {
    let Some(press) = s.color_drag.press.as_ref().filter(|p| p.color_is_known) else {
        return;
    };
    let (id, by) = (press.id, press.by);
    let Some(dragging) = s.session.picks.color_dragging(id) else {
        return;
    };
    let shift = dragging.changes.by_a_drag_on_the_photo(by);
    if progress == Progress::Completed {
        s.drag_moved.remove(ON_THE_PHOTO);
    } else if shift != Shift::default() {
        widgets::note_the_drag_moved(s, ON_THE_PHOTO);
    }
    shift_the_touched_color(s, id, shift, progress);
}

fn drag(s: &mut State, d: &mut Drag, aspect: Aspect, tx: &mut Tx) {
    tx.instant();
    match d.phase {
        Phase::Down => press(s, d, aspect),
        Phase::Move => {
            if let Some(press) = &mut s.color_drag.press {
                press.by = [d.dx, d.dy];
                follow_the_press(s, Progress::GestureStep);
            }
        }
        Phase::Up if d.cancelled() => {
            s.color_drag.forget_the_press();
            widgets::take_back_a_drag(s, ON_THE_PHOTO);
        }
        Phase::Up => {
            let Some(press) = &mut s.color_drag.press else {
                return;
            };
            press.by = [d.dx, d.dy];
            press.lifted = true;
            if press.color_is_known {
                follow_the_press(s, Progress::Completed);
                s.color_drag.press = None;
            }
        }
    }
}

fn press(s: &mut State, d: &Drag, aspect: Aspect) {
    s.end_photo_gesture(PhotoGestureEnd::ItsDoubleTapAndTheViewsAnimation);
    s.color_drag.forget_the_press();
    crate::history::gesture_settled(s);
    let Some(id) = tool_that_drags(s) else { return };
    if (s.find_instance(id)).is_some_and(|inst| !inst.enabled()) {
        s.toast_what_happened("This is turned off", ToastKind::Info);
        return;
    }
    let at = StagePt::at_drag(d);
    let photo = s.zoom().image_rect(StageSize::of_dragged(d), aspect);
    let (Some(eng), Some(map)) = (s.engine.cloned(), eyedropper::mapping(s, id)) else {
        return;
    };
    let on_the_photo = Some(at).filter(|at| photo.contains(*at));
    let Some(pos) = on_the_photo.and_then(|at| map.to_tool(&eng, at, photo)) else {
        return;
    };
    let Some(rec) = s.session.doc.rec_with(id, eng.registry()).cloned() else {
        return;
    };
    let (life, fit) = (s.session.life(), s.fit_room());
    let binned = s.session.shown.uses_binned_stage;
    s.color_drag.press = Some(Press {
        id,
        at,
        by: [0.0; 2],
        color_is_known: false,
        lifted: false,
    });
    s.color_drag.sample.request(move || {
        let session = life.id();
        let ended = move || life.ended();
        let sampled = guard(
            move || {
                let input = InputInItsFrame(id);
                eyedropper::sample_color(&eng, &rec, input, pos, fit, binned, &ended)
            },
            |e| e,
        );
        (session, id, sampled)
    });
}

pub(crate) fn poll(s: &mut State) -> Needs {
    let Some((session, id, sampled)) = s.color_drag.sample.take() else {
        return Needs::NOTHING;
    };
    let is_pressed = s.color_drag.press.as_ref().is_some_and(|p| p.id == id);
    if session != s.session.id() || !is_pressed {
        return Needs::NOTHING;
    }
    let rgb = match sampled {
        Ok(rgb) => rgb,
        Err(_) if s.gpu_lost() => {
            s.engine_lost();
            return Needs::REBUILD;
        }
        Err(e) => {
            s.color_drag.press = None;
            s.toast_what_happened(format!("Could not read the color: {e}"), ToastKind::Error);
            return Needs::REBUILD;
        }
    };
    let working = s.session.doc.rec().map(|rec| rec.working());
    let (Some(bands), Some(working)) = (ColorBands::of_the_tool(s, id), working) else {
        return Needs::NOTHING;
    };
    (s.session.picks).touch_a_color(id, bands.touched(&working, rgb));
    let Some(press) = &mut s.color_drag.press else {
        return Needs::NOTHING;
    };
    press.color_is_known = true;
    if press.lifted {
        follow_the_press(s, Progress::Completed);
        s.color_drag.press = None;
    } else {
        follow_the_press(s, Progress::GestureStep);
    }
    Needs::REBUILD
}

pub(crate) fn input(s: &State, lay: &StageLayout) -> Option<El> {
    tool_that_drags(s)?;
    if s.session.shown.fit.crop_view() != crate::crop_view(s) {
        return None;
    }
    let aspect = lay.aspect;
    let input = full(el().key(keys::INPUT))
        .a11y_hidden()
        .touch_drags_at_once()
        .on_drag(move |s: &mut State, d: &mut Drag, tx| drag(s, d, aspect, tx));
    let press = s.color_drag.press.as_ref();
    Some(input.children(press.map(|press| crosshair(press.at))))
}

fn crosshair(StagePt { x, y }: StagePt) -> El {
    const FROM_THE_MIDDLE: f32 = 6.0;
    const TO: f32 = 14.0;
    full(el().key(keys::CROSSHAIR))
        .shape_with(move |_, _| {
            let ticks = [[1.0, 0.0], [-1.0, 0.0], [0.0, 1.0], [0.0, -1.0]]
                .map(|[dx, dy]| [FROM_THE_MIDDLE, TO].map(|far| [x + dx * far, y + dy * far]));
            let under = (ticks.iter()).fold(Shape::new(), |shape, tick| {
                shape.stroke(tick.to_vec(), 4.0, Color::BLACK.alpha(0.5))
            });
            (ticks.iter()).fold(under, |shape, tick| {
                shape.stroke(tick.to_vec(), 2.0, Color::WHITE)
            })
        })
        .transition(Transition::none())
        .a11y_hidden()
}

pub(crate) fn what_the_drag_changed(s: &State) -> Option<El> {
    const FROM_THE_TOP: f32 = 10.0;
    let press = s.color_drag.press.as_ref().filter(|p| p.color_is_known)?;
    let dragging = s.session.picks.color_dragging(press.id)?;
    let t = tok::theme(true);
    let (dot, message) = match dragging.touched.as_ref()? {
        Touched::Grey => (None, "No color here".to_string()),
        Touched::Color(color) => {
            let bands = ColorBands::of_the_tool(s, press.id)?;
            let params = s.find_instance(press.id)?.params();
            let changed = (dragging.changes.parts().iter())
                .map(|part| bands.values_of_the_color(params, color, *part));
            let names = color
                .belongs_to
                .iter()
                .map(|b| bands.names[b.band].as_str());
            let names = names.collect::<Vec<_>>().join(" + ");
            let message = std::iter::once(names).chain(changed).collect::<Vec<_>>();
            (Some(widgets::oklch_vivid(color.hue)), message.join("   "))
        }
    };
    let dot = dot.map(|color| {
        el().size(12.0, 12.0)
            .radius(6.0)
            .fill(color)
            .border(1.5, Color::WHITE)
    });
    let pill = row()
        .key(keys::PILL)
        .px(14.0)
        .py(7.0)
        .gap(8.0)
        .radius(15.0)
        .center_y()
        .fill(t.card.alpha(0.88))
        .border(1.0, t.card_border)
        .box_shadow(Shadow {
            blur: 10.0,
            y: 3.0,
            color: Color::BLACK.alpha(0.4),
            ..Shadow::default()
        })
        .children(dot)
        .child(text(message).font(type_::LABEL).color(t.text).wrap());
    Some(
        row()
            .key(keys::PILL_ROW)
            .pin(Some(12.0), Some(FROM_THE_TOP), Some(12.0), None)
            .justify_center()
            .paint_order(20)
            .transition(Transition::none())
            .a11y_hidden()
            .child(pill),
    )
}

impl ColorBands {
    fn values_of_the_color(
        &self,
        params: &Params,
        color: &TouchedColor,
        part: HslTrackKind,
    ) -> String {
        let format = self.part(part).format;
        let mut values: Vec<String> = (color.belongs_to.iter())
            .map(|b| format.label(self.value(Some(params), b.band, part)))
            .collect();
        values.dedup();
        format!("{} {}", part.name(), values.join(" / "))
    }
}

pub(crate) fn scene(s: &mut State, id: InstanceId, touched_hue: Option<f32>) -> Vec<usize> {
    let bands = ColorBands::of_the_tool(s, id).expect("a tool with color bands");
    turn_on(s, id);
    let Some(hue) = touched_hue else {
        return Vec::new();
    };
    let color = bands.touched_at_hue(hue);
    let touched = color.belongs_to.iter().map(|b| b.band).collect();
    s.session.picks.touch_a_color(id, Touched::Color(color));
    s.color_drag.press = Some(Press {
        id,
        at: StagePt::new(185.0, 270.0),
        by: [0.0; 2],
        color_is_known: true,
        lifted: false,
    });
    touched
}

pub(crate) mod keys {
    use super::Changes;
    use prism_core::edit::InstanceId;

    pub(crate) const INPUT: &str = "color-drag-input";
    pub(crate) const CROSSHAIR: &str = "color-drag-crosshair";
    pub(crate) const PILL_ROW: &str = "color-drag-pill-row";
    pub(crate) const PILL: &str = "color-drag-pill";

    pub(crate) fn button(id: InstanceId) -> String {
        format!("color-drag-{}", id.number())
    }

    pub(crate) fn field(id: InstanceId) -> String {
        format!("color-drag-field-{}", id.number())
    }

    pub(crate) fn strip(id: InstanceId) -> String {
        format!("color-drag-strip-{}", id.number())
    }

    pub(crate) fn changes(id: InstanceId, changes: Changes) -> String {
        format!("color-drag-changes-{}-{changes:?}", id.number())
    }
}

#[cfg(test)]
mod tests;
