use crate::document::Progress;
use crate::eyedropper;
use crate::geometry::{Aspect, StagePt, StageSize};
use crate::jobs::{AppWake, Background};
use crate::masks::{Mapping, full};
use crate::needs::Needs;
use crate::photo_gesture::PhotoGestureEnd;
use crate::session::SessionId;
use crate::stage::StageLayout;
use crate::tool_panel::names_the_colors;
use crate::value_format::ValueFormat;
use crate::widgets::{self, HslTrackKind};
use crate::{PanelView, State, ToastKind, guard, panel_view};
use prism_core::Params;
use prism_core::color::WorkingSpace;
use prism_core::edit::InstanceId;
use prism_core::geom::Pt;
use prism_core::params::{ParamKind, ParamPath, ParamSpec, ParamValue};
use prism_core::render::InputInItsFrame;
use rune::{Color, Drag, El, Phase, Tx, el};
use std::time::Duration;

mod panel;

pub(crate) use panel::{button, rows};

const LEAST_SHARE_OF_A_BAND: f32 = 0.12;
const FAINTEST_CHROMA_PER_LIGHTNESS: f32 = 0.03;
const DARKEST_LIGHTNESS: f32 = 0.001;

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
pub(crate) struct PickedColor {
    hue: f32,
    belongs_to: Vec<ShareOfABand>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) enum Picked {
    #[default]
    NothingYet,
    Grey,
    Color(PickedColor),
}

impl Picked {
    fn color(&self) -> Option<&PickedColor> {
        match self {
            Picked::Color(color) => Some(color),
            Picked::NothingYet | Picked::Grey => None,
        }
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

    fn value_of_the_color(&self, params: &Params, color: &PickedColor, part: HslTrackKind) -> f32 {
        (color.belongs_to.iter())
            .map(|b| b.share * self.value(Some(params), b.band, part))
            .sum()
    }

    fn around(&self, band: usize) -> [f32; 3] {
        let n = self.hues.len();
        [n - 1, 0, 1].map(|away| self.hues[(band + away) % n])
    }

    fn hue_moved_by(&self, color: &PickedColor, share_of_the_reach: f32) -> f32 {
        let turned: f32 = (color.belongs_to.iter())
            .map(|b| {
                let moved = widgets::band_hue_moved_to(self.around(b.band), share_of_the_reach);
                b.share * widgets::hue_delta(self.hues[b.band], moved)
            })
            .sum();
        (color.hue + turned).rem_euclid(360.0)
    }

    fn color_at_hue(&self, hue: f32) -> PickedColor {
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
        PickedColor { hue, belongs_to }
    }

    fn picked(&self, working: &WorkingSpace, rgb: [f32; 3]) -> Picked {
        let [lightness, a, b, _] = widgets::linear_srgb(working, rgb).to_oklab();
        if a.hypot(b) < FAINTEST_CHROMA_PER_LIGHTNESS * lightness.max(DARKEST_LIGHTNESS) {
            return Picked::Grey;
        }
        let hue = b.atan2(a).to_degrees().rem_euclid(360.0);
        Picked::Color(self.color_at_hue(hue))
    }
}

struct Press {
    id: InstanceId,
    map: Mapping,
    at: StagePt,
    on_the_photo: Option<Pt>,
    is_unread: bool,
    is_lifted: bool,
    picked_before: Picked,
}

type ColorRead = (SessionId, InstanceId, Result<[f32; 3], String>);

pub(crate) struct ColorPick {
    press: Option<Press>,
    read: Background<ColorRead>,
    under_the_finger: Option<Color>,
}

impl ColorPick {
    pub(crate) fn new(wake: &AppWake) -> Self {
        Self {
            press: None,
            read: wake.background(),
            under_the_finger: None,
        }
    }

    pub(crate) fn in_flight(&self) -> bool {
        self.read.in_flight()
    }

    pub(crate) fn forget_the_press(&mut self) {
        self.press = None;
        self.under_the_finger = None;
        self.read.cancel();
    }
}

fn tool_that_picks(s: &State) -> Option<InstanceId> {
    let PanelView::Tool(id) = panel_view(s) else {
        return None;
    };
    s.session.picks.picked_color(id).map(|_| id)
}

pub(crate) fn takes_the_photo(s: &State) -> bool {
    tool_that_picks(s).is_some()
}

pub(crate) fn turn_off(s: &mut State) -> bool {
    let Some(id) = tool_that_picks(s) else {
        return false;
    };
    s.color_pick.forget_the_press();
    s.session.picks.stop_picking_colors(id);
    true
}

fn turn_on(s: &mut State, id: InstanceId) {
    s.end_photo_gesture(PhotoGestureEnd::ItsDoubleTapAndTheViewsAnimation);
    crate::desktop::tool_list::give_the_photo_to(s, id);
    s.session.picks.pick_a_color(id, Picked::NothingYet);
}

fn params_before_the_gesture(s: &State, id: InstanceId) -> Option<&Params> {
    let before = match s.session.doc.history().before_the_gesture() {
        Some(before) => before.find(id)?,
        None => s.find_instance(id)?,
    };
    Some(before.params())
}

fn shift_the_picked_color(s: &mut State, id: InstanceId, by: Shift, progress: Progress) {
    let picked = s.session.picks.picked_color(id);
    let (Some(bands), Some(color)) = (
        ColorBands::of_the_tool(s, id),
        picked.and_then(Picked::color),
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

fn drag(s: &mut State, d: &mut Drag, aspect: Aspect, tx: &mut Tx) {
    tx.instant();
    if d.phase == Phase::Down {
        press(s);
    }
    if d.cancelled() {
        return take_back_the_pick(s);
    }
    let at = StagePt::at_drag(d);
    let photo = s.zoom().image_rect(StageSize::of_dragged(d), aspect);
    let (Some(eng), Some(press)) = (s.engine.cloned(), &mut s.color_pick.press) else {
        return;
    };
    press.at = at;
    press.on_the_photo = (press.map.to_tool(&eng, at, photo)).filter(|_| photo.contains(at));
    press.is_unread = press.on_the_photo.is_some();
    press.is_lifted = d.phase == Phase::Up;
    tx.wake_after(Duration::ZERO);
}

fn press(s: &mut State) {
    s.end_photo_gesture(PhotoGestureEnd::ItsDoubleTapAndTheViewsAnimation);
    s.color_pick.forget_the_press();
    let Some(id) = tool_that_picks(s) else { return };
    let (Some(map), Some(picked)) = (eyedropper::mapping(s, id), s.session.picks.picked_color(id))
    else {
        return;
    };
    s.color_pick.press = Some(Press {
        id,
        map,
        at: StagePt::new(0.0, 0.0),
        on_the_photo: None,
        is_unread: false,
        is_lifted: false,
        picked_before: picked.clone(),
    });
}

fn take_back_the_pick(s: &mut State) {
    if let Some(press) = s.color_pick.press.take() {
        (s.session.picks).pick_a_color(press.id, press.picked_before);
    }
    s.color_pick.forget_the_press();
}

fn read_the_color(s: &State, id: InstanceId, at: Pt) {
    let Some(eng) = s.engine.cloned() else { return };
    let Some(rec) = s.session.doc.rec_with(id, eng.registry()).cloned() else {
        return;
    };
    let (life, fit) = (s.session.life(), s.fit_room());
    let binned = s.session.shown.uses_binned_stage;
    s.color_pick.read.request(move || {
        let session = life.id();
        let ended = move || life.ended();
        let rgb = guard(
            move || {
                let input = InputInItsFrame(id);
                eyedropper::sample_color(&eng, &rec, input, at, fit, binned, &ended)
            },
            |e| e,
        );
        (session, id, rgb)
    });
}

pub(crate) fn poll(s: &mut State) -> Needs {
    let answered = match s.color_pick.read.take() {
        Some(read) => take_the_answer(s, read),
        None => Needs::NOTHING,
    };
    if s.color_pick.read.is_pending() {
        return answered;
    }
    let Some(press) = &mut s.color_pick.press else {
        return answered;
    };
    let id = press.id;
    match press.on_the_photo.filter(|_| press.is_unread) {
        Some(at) => {
            press.is_unread = false;
            read_the_color(s, id, at);
        }
        None if press.is_lifted => s.color_pick.forget_the_press(),
        None => {}
    }
    answered
}

fn take_the_answer(s: &mut State, (session, id, rgb): ColorRead) -> Needs {
    let is_pressed = s.color_pick.press.as_ref().is_some_and(|p| p.id == id);
    if session != s.session.id() || !is_pressed {
        return Needs::NOTHING;
    }
    let rgb = match rgb {
        Ok(rgb) => rgb,
        Err(_) if s.gpu_lost() => {
            s.engine_lost();
            return Needs::REBUILD;
        }
        Err(e) => {
            take_back_the_pick(s);
            s.toast_what_happened(format!("Could not pick: {e}"), ToastKind::Error);
            return Needs::REBUILD;
        }
    };
    let working = s.session.doc.rec().map(|rec| rec.working());
    let (Some(bands), Some(working)) = (ColorBands::of_the_tool(s, id), working) else {
        return Needs::NOTHING;
    };
    s.color_pick.under_the_finger = Some(widgets::on_screen(&working, rgb));
    (s.session.picks).pick_a_color(id, bands.picked(&working, rgb));
    Needs::REBUILD
}

pub(crate) fn input(s: &State, lay: &StageLayout) -> Option<El> {
    tool_that_picks(s)?;
    if s.session.shown.fit.crop_view() != crate::crop_view(s) {
        return None;
    }
    let aspect = lay.aspect;
    let input = full(el().key(keys::INPUT))
        .a11y_hidden()
        .touch_drags_at_once()
        .on_drag(move |s: &mut State, d: &mut Drag, tx| drag(s, d, aspect, tx));
    let held = (s.color_pick.press.as_ref()).filter(|p| !p.is_lifted && p.on_the_photo.is_some());
    Some(input.children(held.map(|p| eyedropper::loupe(p.at, s.color_pick.under_the_finger))))
}

pub(crate) fn scene(s: &mut State, id: InstanceId, picked_hue: Option<f32>) -> Vec<usize> {
    let bands = ColorBands::of_the_tool(s, id).expect("a tool with color bands");
    turn_on(s, id);
    let Some(hue) = picked_hue else {
        return Vec::new();
    };
    let color = bands.color_at_hue(hue);
    let belongs_to = color.belongs_to.iter().map(|b| b.band).collect();
    s.session.picks.pick_a_color(id, Picked::Color(color));
    belongs_to
}

pub(crate) mod keys {
    use prism_core::edit::InstanceId;

    pub(crate) const INPUT: &str = "color-pick-input";

    pub(crate) fn button(id: InstanceId) -> String {
        format!("color-pick-{}", id.number())
    }

    pub(crate) fn field(id: InstanceId) -> String {
        format!("color-pick-field-{}", id.number())
    }

    pub(crate) fn strip(id: InstanceId) -> String {
        format!("color-pick-strip-{}", id.number())
    }
}

#[cfg(test)]
mod tests;
