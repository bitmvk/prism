use crate::document::Progress;
use crate::eyedropper::{self, Pick};
use crate::widgets::{self, BeforeAndAfter};
use crate::{PanelView, State, ToastKind, haptics::Feel, panel_view};
use prism_core::Params;
use prism_core::color::{Primaries, WorkingSpace, rgb_matrix};
use prism_core::edit::InstanceId;
use prism_core::params::{ParamKind, ParamPath, ParamUnit, ParamValue};
use prism_core::tool::ToolDef;
use rune::Color;
use std::collections::BTreeMap;

mod area;
mod panel;

pub(crate) use area::{AREA_TOOL, area, area_shown, poll};
pub(crate) use panel::{PANEL_ROWS_H, button, panel};

const LIST: &str = "picked";
const COLOR: &str = "color";
const TOLERANCE: &str = "tolerance";
const FULL_CHANGE: f32 = 100.0;
const FURTHEST_TURN_DEGREES: f32 = 45.0;
const STOPS_OF_FULL_LUMINANCE: f32 = 2.0;
const OKLAB_OCTAVES_PER_STOP: f32 = 1.0 / 3.0;

const DARKEST_LIGHTNESS_WITH_A_HUE: f32 = 0.001;
const HUE_DEGREES_AT_FULL_TOLERANCE: f32 = 90.0;
const HUE_SHARE_OF_A_CHROMATICITY_APART: f32 = 0.3;
const WHOLE_SHARE_OF_THE_TOLERANCE: f32 = 0.5;
const FAINTEST_CHROMATICITY_PICKED: f32 = 0.005;
const CHROMATICITY_ALWAYS_COVERED_WHOLE: f32 = 0.06;
const SHARE_OF_THE_PICKED_CHROMATICITY_COVERED_WHOLE: f32 = 0.75;
const SHARE_OF_THE_WHOLE_CHROMATICITY_NOT_COVERED: f32 = 1.0 / 3.0;
const SHARE_THAT_SELECTS_A_PICKED_COLOR: f32 = 0.5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    Hue,
    Saturation,
    Luminance,
}

impl Part {
    const ALL: [Part; 3] = [Part::Hue, Part::Saturation, Part::Luminance];

    fn key(self) -> &'static str {
        match self {
            Part::Hue => "hue",
            Part::Saturation => "sat",
            Part::Luminance => "lum",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Part::Hue => "Hue",
            Part::Saturation => "Saturation",
            Part::Luminance => "Luminance",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Change([f32; Part::ALL.len()]);

impl Change {
    const NONE: Change = Change([0.0; Part::ALL.len()]);

    fn of(self, part: Part) -> f32 {
        self.0[part as usize]
    }

    fn share(self, part: Part) -> f32 {
        self.of(part) / FULL_CHANGE
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct PickedColor {
    color: [f32; 3],
    tolerance: f32,
    change: Change,
}

fn smoothstep(from: f32, to: f32, x: f32) -> f32 {
    let t = ((x - from) / (to - from)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn share_of_a_strength_beside_the_picked(strength: f32, picked: f32) -> f32 {
    let near_the_picked =
        picked.max(FAINTEST_CHROMATICITY_PICKED) * SHARE_OF_THE_PICKED_CHROMATICITY_COVERED_WHOLE;
    let whole = near_the_picked.min(CHROMATICITY_ALWAYS_COVERED_WHOLE);
    let none = whole * SHARE_OF_THE_WHOLE_CHROMATICITY_NOT_COVERED;
    smoothstep(none, whole, strength)
}

#[derive(Clone, Copy)]
struct Oklch {
    lightness: f32,
    chroma: f32,
    hue: f32,
}

impl Oklch {
    fn of(working: &WorkingSpace, rgb: [f32; 3]) -> Self {
        let [lightness, a, b, _] = widgets::linear_srgb(working, rgb).to_oklab();
        Self {
            lightness,
            chroma: a.hypot(b),
            hue: b.atan2(a).to_degrees().rem_euclid(360.0),
        }
    }

    fn chromaticity(self) -> f32 {
        self.chroma / self.lightness.max(DARKEST_LIGHTNESS_WITH_A_HUE)
    }

    fn is_grey(self) -> bool {
        self.chromaticity() < FAINTEST_CHROMATICITY_PICKED
    }
}

impl PickedColor {
    fn read(value: &ParamValue) -> Option<Self> {
        let ParamValue::Struct(fields) = value else {
            return None;
        };
        let float = |key: &str| match fields.get(key) {
            Some(ParamValue::Float(x)) => Some(*x),
            _ => None,
        };
        let Some(ParamValue::Color(color)) = fields.get(COLOR) else {
            return None;
        };
        let [hue, saturation, luminance] = Part::ALL.map(|part| float(part.key()));
        Some(Self {
            color: *color,
            tolerance: float(TOLERANCE)?,
            change: Change([hue?, saturation?, luminance?]),
        })
    }

    fn stored(self) -> ParamValue {
        let changes = Part::ALL.map(|part| (part.key(), ParamValue::Float(self.change.of(part))));
        let area = [
            (COLOR, ParamValue::Color(self.color)),
            (TOLERANCE, ParamValue::Float(self.tolerance)),
        ];
        let fields = area.into_iter().chain(changes);
        ParamValue::Struct(BTreeMap::from_iter(
            fields.map(|(key, value)| (key.to_string(), value)),
        ))
    }

    fn changes_the_photo(&self) -> bool {
        self.change != Change::NONE
    }

    fn share_of(&self, working: &WorkingSpace, rgb: [f32; 3]) -> f32 {
        let [touched, picked] = [rgb, self.color].map(|rgb| Oklch::of(working, rgb));
        let hue_apart =
            widgets::hue_delta(picked.hue, touched.hue).abs() / HUE_DEGREES_AT_FULL_TOLERANCE;
        let [strength, picked_strength] = [touched, picked].map(Oklch::chromaticity);
        let strength_apart = (strength - picked_strength) * HUE_SHARE_OF_A_CHROMATICITY_APART;
        let furthest = self.tolerance / 100.0;
        let apart = hue_apart.hypot(strength_apart);
        let within = 1.0 - smoothstep(furthest * WHOLE_SHARE_OF_THE_TOLERANCE, furthest, apart);
        within * share_of_a_strength_beside_the_picked(strength, picked_strength)
    }
}

fn after_every_change(colors: &[PickedColor], working: &WorkingSpace, rgb: [f32; 3]) -> Color {
    let (mut turn_degrees, mut gain, mut stops) = (0.0, 1.0, 0.0);
    for color in colors.iter().filter(|color| color.changes_the_photo()) {
        let share = color.share_of(working, rgb);
        turn_degrees += share * color.change.share(Part::Hue) * FURTHEST_TURN_DEGREES;
        gain *= (1.0 + share * color.change.share(Part::Saturation)).max(0.0);
        stops += share * color.change.share(Part::Luminance) * STOPS_OF_FULL_LUMINANCE;
    }
    if (turn_degrees, gain, stops) == (0.0, 1.0, 0.0) {
        return widgets::on_screen(working, rgb);
    }
    let [lightness, a, b, _] = widgets::linear_srgb(working, rgb).to_oklab();
    let (sin, cos) = f32::to_radians(turn_degrees).sin_cos();
    let turned = [a * cos - b * sin, a * sin + b * cos];
    let light = (stops * OKLAB_OCTAVES_PER_STOP).exp2();
    let [a, b] = turned.map(|v| v * gain * light);
    Color::from_oklab_mapped([lightness * light, a, b, 1.0])
}

#[derive(Clone, Debug, PartialEq)]
struct PickedList {
    fresh: PickedColor,
    max_len: usize,
}

impl PickedList {
    fn path() -> ParamPath {
        ParamPath::key(LIST)
    }

    fn path_of(index: usize, field: &str) -> ParamPath {
        Self::path().index(index).field(field)
    }

    fn of_the_tool(s: &State, id: InstanceId) -> Option<Self> {
        let tool = s.find_instance(id)?.tool();
        let def = s.engine.get()?.registry().tool(tool)?;
        let ParamKind::List { item, max_len, .. } = def.params.kind_at(&Self::path())? else {
            return None;
        };
        Some(Self {
            fresh: PickedColor::read(&item.default_value())?,
            max_len: (*max_len)?,
        })
    }
}

pub(crate) fn picks_colors(def: &ToolDef) -> bool {
    let list = def.params.kind_at(&PickedList::path());
    matches!(list, Some(ParamKind::List { .. }))
}

fn colors_in(params: &Params) -> Vec<PickedColor> {
    match params.at(&PickedList::path()) {
        Some(ParamValue::List(items)) => items.iter().filter_map(PickedColor::read).collect(),
        _ => Vec::new(),
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum AreaIs {
    #[default]
    Hidden,
    ShownUntilTheColorChanges,
    KeptOn,
}

impl AreaIs {
    fn shown_for_now(self) -> Self {
        match self {
            Self::Hidden => Self::ShownUntilTheColorChanges,
            shown => shown,
        }
    }

    fn after_the_color_changed(self) -> Self {
        match self {
            Self::ShownUntilTheColorChanges => Self::Hidden,
            other => other,
        }
    }

    fn after_its_button(self) -> Self {
        match self {
            Self::KeptOn => Self::Hidden,
            Self::Hidden | Self::ShownUntilTheColorChanges => Self::KeptOn,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Selection {
    index: Option<usize>,
    adds_the_next_touch: bool,
}

#[derive(Clone, Debug, PartialEq)]
struct Picks {
    colors: Vec<PickedColor>,
    selection: Selection,
}

#[derive(Clone, Debug, PartialEq)]
enum Touched {
    Picks(Picks),
    Grey,
    NoRoom,
}

impl Picks {
    fn selected_index(&self) -> Option<usize> {
        let last = self.colors.len().checked_sub(1)?;
        Some(self.selection.index?.min(last))
    }

    fn selected(&self) -> Option<&PickedColor> {
        self.colors.get(self.selected_index()?)
    }

    fn offers_a_new_color(&self, list: &PickedList) -> bool {
        self.colors.len() < list.max_len
            && self.selected().is_none_or(PickedColor::changes_the_photo)
    }

    fn touched(mut self, list: &PickedList, working: &WorkingSpace, rgb: [f32; 3]) -> Touched {
        if Oklch::of(working, rgb).is_grey() {
            return Touched::Grey;
        }
        let selected = self.selected_index();
        let is_untouched = |color: &PickedColor| {
            !color.changes_the_photo() && color.tolerance == list.fresh.tolerance
        };
        let already_picked = (self.colors.iter().enumerate())
            .filter(|(_, color)| !self.selection.adds_the_next_touch && !is_untouched(color))
            .map(|(i, color)| (i, color.share_of(working, rgb)))
            .filter(|(_, share)| *share > SHARE_THAT_SELECTS_A_PICKED_COLOR)
            .max_by(|(_, a), (_, b)| a.total_cmp(b));
        let index = match (already_picked, selected) {
            (Some((touched, _)), Some(left)) if is_untouched(&self.colors[left]) => {
                self.colors.remove(left);
                touched - usize::from(left < touched)
            }
            (Some((touched, _)), _) => touched,
            (None, Some(moved)) if !self.colors[moved].changes_the_photo() => {
                self.colors[moved].color = rgb;
                moved
            }
            (None, _) if self.colors.len() < list.max_len => {
                self.colors.push(PickedColor {
                    color: rgb,
                    ..list.fresh
                });
                self.colors.len() - 1
            }
            (None, _) => return Touched::NoRoom,
        };
        self.selection.index = Some(index);
        Touched::Picks(self)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Showing {
    FixedColors,
    PickedColors,
    PickedColorsWithTheEyedropper,
}

impl Showing {
    fn of(s: &State, id: InstanceId) -> Self {
        if eyedropper::instance_armed_with(s, &Pick::OneMorePickedColor) == Some(id) {
            Self::PickedColorsWithTheEyedropper
        } else if s.color_pick.open_on == Some(id) {
            Self::PickedColors
        } else {
            Self::FixedColors
        }
    }
}

pub(crate) struct ColorPick {
    open_on: Option<InstanceId>,
    selection: Selection,
    area_is: AreaIs,
    watched: Option<(InstanceId, usize, PickedColor)>,
    area: area::AreaOverlay,
}

impl ColorPick {
    pub(crate) fn new(wake: &crate::jobs::AppWake) -> Self {
        Self {
            open_on: None,
            selection: Selection::default(),
            area_is: AreaIs::default(),
            watched: None,
            area: area::AreaOverlay::new(wake),
        }
    }

    pub(crate) fn in_flight(&self) -> bool {
        self.area.in_flight()
    }
}

struct Shown {
    list: PickedList,
    working: WorkingSpace,
    picks: Picks,
    follows_the_finger: bool,
}

impl Shown {
    fn in_the_edit(s: &State, id: InstanceId) -> Option<Self> {
        Some(Self {
            list: PickedList::of_the_tool(s, id)?,
            working: s.session.doc.rec()?.working(),
            picks: Picks {
                colors: colors_in(s.find_instance(id)?.params()),
                selection: s.color_pick.selection,
            },
            follows_the_finger: false,
        })
    }

    fn now(s: &State, id: InstanceId) -> Option<Self> {
        let shown = Self::in_the_edit(s, id)?;
        let Some(rgb) = eyedropper::color_under_the_finger(s, id) else {
            return Some(shown);
        };
        let touched = (shown.picks.clone()).touched(&shown.list, &shown.working, rgb);
        Some(match touched {
            Touched::Picks(picks) => Self {
                picks,
                follows_the_finger: true,
                ..shown
            },
            Touched::Grey | Touched::NoRoom => shown,
        })
    }

    fn before_and_after(&self, color: &PickedColor) -> BeforeAndAfter {
        BeforeAndAfter {
            before: widgets::on_screen(&self.working, color.color),
            after: after_every_change(&self.picks.colors, &self.working, color.color),
        }
    }
}

fn tool_showing_its_picked_colors(s: &State) -> Option<InstanceId> {
    let open = s.color_pick.open_on?;
    (panel_view(s) == PanelView::Tool(open)).then_some(open)
}

fn close_with_its_tool(s: &mut State) {
    let is_open = |id| {
        let beside = s.session.doc.tools_beside_the_open_one();
        s.open_tool_id() == Some(id) || beside.iter().any(|tool| tool.id() == id)
    };
    if !s.color_pick.open_on.is_some_and(is_open) {
        s.color_pick.open_on = None;
    }
}

fn press_the_button(s: &mut State, id: InstanceId) {
    s.feel(Feel::Choice);
    match Showing::of(s, id) {
        Showing::FixedColors => {
            open_the_picked_colors(s, id);
            let any_is_picked = s.color_pick.selection.index.is_some();
            if !any_is_picked {
                take_the_eyedropper(s, id);
            }
        }
        Showing::PickedColors => take_the_eyedropper(s, id),
        Showing::PickedColorsWithTheEyedropper => {
            eyedropper::disarm(s);
        }
    }
}

fn shows_the_picked_colors(s: &State, id: InstanceId) -> bool {
    Showing::of(s, id) != Showing::FixedColors
}

pub(crate) fn go_back_to_the_fixed_colors(s: &mut State, id: InstanceId) {
    if shows_the_picked_colors(s, id) {
        eyedropper::disarm(s);
        s.color_pick.open_on = None;
    }
}

fn take_the_eyedropper(s: &mut State, id: InstanceId) {
    eyedropper::arm(s, id, Pick::OneMorePickedColor);
}

fn open_the_picked_colors(s: &mut State, id: InstanceId) {
    crate::desktop::tool_list::give_the_photo_to(s, id);
    s.color_pick.open_on = Some(id);
    let picked = s
        .find_instance(id)
        .map_or(0, |i| colors_in(i.params()).len());
    s.color_pick.selection = Selection {
        index: picked.checked_sub(1),
        adds_the_next_touch: false,
    };
    s.color_pick.area_is = AreaIs::Hidden;
    s.color_pick.watched = None;
}

pub(crate) fn changed(s: &State, id: InstanceId, rgb: [f32; 3]) -> Option<Color> {
    let shown = Shown::in_the_edit(s, id)?;
    Some(after_every_change(&shown.picks.colors, &shown.working, rgb))
}

pub(crate) fn pick(s: &mut State, id: InstanceId, rgb: [f32; 3]) {
    let Some(shown) = Shown::in_the_edit(s, id) else {
        return;
    };
    let before = shown.picks.colors.clone();
    match shown.picks.touched(&shown.list, &shown.working, rgb) {
        Touched::Grey => s.toast_what_happened("No color here", ToastKind::Info),
        Touched::NoRoom => {
            let most = shown.list.max_len;
            let message = format!("{most} colors at most. Remove one first.");
            s.toast_what_happened(message, ToastKind::Info);
        }
        Touched::Picks(picks) => {
            if picks.colors != before {
                store(s, id, &picks.colors);
            }
            s.color_pick.selection = picks.selection;
            s.color_pick.area_is = s.color_pick.area_is.shown_for_now();
        }
    }
}

fn store(s: &mut State, id: InstanceId, colors: &[PickedColor]) {
    let list = ParamValue::List(colors.iter().map(|color| color.stored()).collect());
    crate::set_param_value(s, id, &PickedList::path(), list, Progress::Completed);
}

fn select(s: &mut State, index: usize) {
    s.feel(Feel::Choice);
    s.color_pick.selection = Selection {
        index: Some(index),
        adds_the_next_touch: false,
    };
    s.color_pick.area_is = s.color_pick.area_is.shown_for_now();
}

fn add_the_next_touch(s: &mut State, id: InstanceId) {
    s.feel(Feel::Choice);
    s.color_pick.selection = Selection {
        index: None,
        adds_the_next_touch: true,
    };
    s.color_pick.area_is = AreaIs::Hidden;
    take_the_eyedropper(s, id);
}

fn remove_the_selected(s: &mut State, id: InstanceId) {
    let Some(shown) = Shown::in_the_edit(s, id) else {
        return;
    };
    let Some(index) = shown.picks.selected_index() else {
        return;
    };
    let mut colors = shown.picks.colors;
    colors.remove(index);
    store(s, id, &colors);
    s.color_pick.selection = Selection {
        index: colors.len().checked_sub(1).map(|last| index.min(last)),
        adds_the_next_touch: false,
    };
    s.color_pick.area_is = AreaIs::Hidden;
}

fn react_to_a_change_of_the_selected(s: &mut State, id: InstanceId) -> bool {
    let now = Shown::in_the_edit(s, id)
        .and_then(|shown| Some((id, shown.picks.selected_index()?, *shown.picks.selected()?)));
    let before = std::mem::replace(&mut s.color_pick.watched, now);
    let (Some((id_before, index_before, before)), Some((_, index, now))) = (before, now) else {
        return false;
    };
    if (id_before, index_before, before.color) != (id, index, now.color) || before == now {
        return false;
    }
    let pick = &mut s.color_pick;
    if before.change != now.change {
        pick.area_is = pick.area_is.after_the_color_changed();
        pick.selection.adds_the_next_touch = false;
    } else {
        pick.area_is = pick.area_is.shown_for_now();
    }
    true
}

fn params_before_the_gesture(s: &State, id: InstanceId) -> Option<&Params> {
    let before = match s.session.doc.history().before_the_gesture() {
        Some(before) => before.find(id)?,
        None => s.find_instance(id)?,
    };
    Some(before.params())
}

fn change_the_selected(
    s: &mut State,
    id: InstanceId,
    parts: &[Part],
    by: Change,
    progress: Progress,
) {
    let selected = Shown::in_the_edit(s, id).and_then(|shown| shown.picks.selected_index());
    let Some(index) = selected else { return };
    let before = params_before_the_gesture(s, id)
        .and_then(|params| colors_in(params).get(index).copied())
        .map_or(Change::NONE, |color| color.change);
    let range = (-FULL_CHANGE, FULL_CHANGE);
    let format = crate::value_format::ValueFormat::of(ParamUnit::Strength, range, 0.0);
    let now = s.find_instance(id).map(|i| i.params());
    let choices: Vec<_> = (parts.iter())
        .map(|part| {
            let to = format.as_a_drag_sets_it(before.of(*part) + by.of(*part), range);
            let path = PickedList::path_of(index, part.key());
            (path, ParamValue::Float(to))
        })
        .filter(|(path, to)| now.and_then(|p| p.at(path)) != Some(to))
        .collect();
    let ends_a_gesture = progress == Progress::Completed && s.session.doc.history().in_gesture();
    if choices.is_empty() && !ends_a_gesture {
        return;
    }
    crate::choose(s, id, choices, progress);
}

fn put_back_the_selected(s: &mut State, id: InstanceId, parts: &[Part]) {
    let selected = Shown::in_the_edit(s, id).and_then(|shown| shown.picks.selected_index());
    let Some(index) = selected else { return };
    let choices = (parts.iter())
        .map(|part| {
            let path = PickedList::path_of(index, part.key());
            (path, ParamValue::Float(0.0))
        })
        .collect();
    crate::choose(s, id, choices, Progress::Completed);
}

pub(crate) mod keys {
    use prism_core::edit::InstanceId;

    pub(crate) const AREA: &str = "color-pick-area";

    fn of(id: InstanceId, part: &str) -> String {
        format!("color-pick-{part}-{}", id.number())
    }

    pub(crate) fn button(id: InstanceId) -> String {
        of(id, "button")
    }

    pub(crate) fn field(id: InstanceId) -> String {
        of(id, "field")
    }

    pub(crate) fn strip(id: InstanceId) -> String {
        of(id, "strip")
    }

    pub(crate) fn swatch(id: InstanceId, index: usize) -> String {
        of(id, &format!("swatch-{index}"))
    }

    pub(crate) fn one_more(id: InstanceId) -> String {
        of(id, "one-more")
    }

    pub(crate) fn show_area(id: InstanceId) -> String {
        of(id, "show-area")
    }

    pub(crate) fn remove(id: InstanceId) -> String {
        of(id, "remove")
    }
}

pub(crate) fn scene(s: &mut State, id: InstanceId, hues: &[f32]) {
    let working = s.session.doc.rec().expect("a photo is open").working();
    let list = PickedList::of_the_tool(s, id).expect("a tool that picks colors");
    let to_working = rgb_matrix(&Primaries::REC709, &working.primaries);
    let colors: Vec<_> = (hues.iter().enumerate())
        .map(|(i, hue)| {
            let color = rune::color::oklch(0.6, 0.12, *hue);
            let srgb = [color.r, color.g, color.b].map(f64::from);
            let is_the_last = i + 1 == hues.len();
            PickedColor {
                color: to_working.apply(srgb).map(|v| v as f32),
                change: match is_the_last {
                    true => Change::NONE,
                    false => Change([60.0, 25.0, 0.0]),
                },
                ..list.fresh
            }
        })
        .collect();
    if !colors.is_empty() {
        store(s, id, &colors);
    }
    open_the_picked_colors(s, id);
    take_the_eyedropper(s, id);
    s.color_pick.area_is = AreaIs::ShownUntilTheColorChanges;
}

#[cfg(test)]
mod tests;
