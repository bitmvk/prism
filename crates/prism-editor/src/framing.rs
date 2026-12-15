use crate::geometry::{Aspect, StageRect, UvPt, UvRect};
use crate::stage::StageLayout;
use crate::{
    CropView, InstanceId, Look, Scrim, State, ToolDef, UiIcon, crop_frame, crop_view, dropdown,
    modal_layers, panel_button, settings, the_open_crop_tool, value_entry, widgets,
};
use rune::shape::Shape;
use rune::{Color, El, HasPopup, col, row};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::f32::consts::{FRAC_PI_2, GOLDEN_RATIO};

const GRID_CELLS_ALONG_THE_SHORT_SIDE: f32 = 6.0;
const SPIRAL_QUARTER_TURNS: usize = 9;
const SEGMENTS_PER_QUARTER_TURN: usize = 24;
const LINE_WIDTH_PT: f32 = 1.0;
const HALO_WIDTH_PT: f32 = 2.5;
const LINE_ALPHA: f32 = 0.75;
const HALO_ALPHA: f32 = 0.35;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum FramingLine {
    Thirds,
    Grid,
    GoldenRatio,
    GoldenSpiral,
    Diagonals,
    CenterCross,
}

type Polyline = Vec<UvPt>;

impl FramingLine {
    pub(crate) const ALL: [FramingLine; 6] = [
        Self::Thirds,
        Self::Grid,
        Self::GoldenRatio,
        Self::GoldenSpiral,
        Self::Diagonals,
        Self::CenterCross,
    ];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Thirds => "Rule of thirds",
            Self::Grid => "Grid",
            Self::GoldenRatio => "Golden ratio",
            Self::GoldenSpiral => "Golden spiral",
            Self::Diagonals => "Diagonals",
            Self::CenterCross => "Center cross",
        }
    }

    fn polylines(self, aspect: Aspect) -> Vec<Polyline> {
        match self {
            Self::Thirds => evenly_divided(3, 3),
            Self::Grid => {
                let [columns, rows] = near_square_cells(aspect);
                evenly_divided(columns, rows)
            }
            Self::GoldenRatio => {
                let far = 1.0 / GOLDEN_RATIO;
                let near = 1.0 - far;
                full_length_lines(&[near, far], &[near, far])
            }
            Self::GoldenSpiral => vec![golden_spiral(aspect)],
            Self::Diagonals => vec![
                vec![UvPt::new(0.0, 0.0), UvPt::new(1.0, 1.0)],
                vec![UvPt::new(1.0, 0.0), UvPt::new(0.0, 1.0)],
            ],
            Self::CenterCross => evenly_divided(2, 2),
        }
    }
}

fn full_length_lines(us: &[f32], vs: &[f32]) -> Vec<Polyline> {
    let upright = us
        .iter()
        .map(|&u| vec![UvPt::new(u, 0.0), UvPt::new(u, 1.0)]);
    let level = vs
        .iter()
        .map(|&v| vec![UvPt::new(0.0, v), UvPt::new(1.0, v)]);
    upright.chain(level).collect()
}

fn evenly_divided(columns: usize, rows: usize) -> Vec<Polyline> {
    let inner_edges = |n: usize| (1..n).map(|i| i as f32 / n as f32).collect::<Vec<_>>();
    full_length_lines(&inner_edges(columns), &inner_edges(rows))
}

fn near_square_cells(aspect: Aspect) -> [usize; 2] {
    let ratio = aspect.ratio();
    let short = GRID_CELLS_ALONG_THE_SHORT_SIDE;
    [short * ratio.max(1.0), short * (1.0 / ratio).max(1.0)].map(|cells| cells.round() as usize)
}

fn golden_spiral(aspect: Aspect) -> Polyline {
    let mut points = Vec::with_capacity(SPIRAL_QUARTER_TURNS * SEGMENTS_PER_QUARTER_TURN + 1);
    let mut start = [0.0f32, 1.0];
    let mut to_center = [1.0f32, 0.0];
    let mut to_end = [0.0f32, -1.0];
    let mut radius = 1.0f32;
    points.push(start);
    for _ in 0..SPIRAL_QUARTER_TURNS {
        let center = [0, 1].map(|i| start[i] + radius * to_center[i]);
        for step in 1..=SEGMENTS_PER_QUARTER_TURN {
            let turn = FRAC_PI_2 * step as f32 / SEGMENTS_PER_QUARTER_TURN as f32;
            let (sin, cos) = turn.sin_cos();
            points
                .push([0, 1].map(|i| center[i] + radius * (sin * to_end[i] - cos * to_center[i])));
        }
        start = [0, 1].map(|i| center[i] + radius * to_end[i]);
        (to_center, to_end) = (to_end.map(|axis| -axis), to_center);
        radius /= GOLDEN_RATIO;
    }
    let portrait = aspect.ratio() < 1.0;
    points
        .into_iter()
        .map(|[along_long_side, along_short_side]| {
            let (long, short) = (along_long_side / GOLDEN_RATIO, along_short_side);
            match portrait {
                true => UvPt::new(short, long),
                false => UvPt::new(long, short),
            }
        })
        .collect()
}

fn framing_shape(lines: &BTreeSet<FramingLine>, framed: StageRect) -> Shape {
    if framed.size.is_empty() {
        return Shape::new();
    }
    let aspect = Aspect::width_per_height(framed.size.width, framed.size.height);
    let drawn: Vec<Vec<[f32; 2]>> = lines
        .iter()
        .flat_map(|line| line.polylines(aspect))
        .map(|line| {
            line.into_iter()
                .map(|at| framed.at_uv(at).to_array())
                .collect()
        })
        .collect();
    let halos = drawn.iter().fold(Shape::new(), |shape, line| {
        shape.stroke(line.clone(), HALO_WIDTH_PT, Color::BLACK.alpha(HALO_ALPHA))
    });
    drawn.into_iter().fold(halos, |shape, line| {
        shape.stroke(line, LINE_WIDTH_PT, Color::WHITE.alpha(LINE_ALPHA))
    })
}

pub(crate) fn overlay(s: &State, lay: &StageLayout) -> Option<El> {
    if !s.settings.framing_lines_shown
        || s.settings.framing_lines.is_empty()
        || s.session.stage.chrome_hidden
    {
        return None;
    }
    let (id, _) = the_open_crop_tool(s)?;
    let view = crop_view(s);
    if !s.find_instance(id)?.enabled() || s.session.shown.fit.crop_view() != view {
        return None;
    }
    let framed = match view {
        Some(CropView::Crop(id)) => crop_frame::crop_uv(s, id)?,
        None => UvRect::WHOLE,
    };
    let lines = s.settings.framing_lines.clone();
    Some(widgets::photo_lines(
        keys::OVERLAY.into(),
        &s.line_layer(lay),
        move |img, _, _| framing_shape(&lines, img.part(framed)),
    ))
}

pub(crate) fn settings_row(s: &State, id: InstanceId, def: &ToolDef) -> Option<El> {
    def.crop_controls()?;
    let chosen: Vec<_> = s
        .settings
        .framing_lines
        .iter()
        .map(|line| line.label())
        .collect();
    let detail = match chosen.is_empty() {
        true => "No lines chosen".to_string(),
        false => chosen.join(", "),
    };
    let switch = widgets::switch_row(
        keys::SWITCH.into(),
        "Framing lines",
        s.settings.framing_lines_shown,
        false,
        Some(&detail),
    )
    .on_press(|s: &mut State| {
        s.settings.framing_lines_shown = !s.settings.framing_lines_shown;
        settings::save(s);
    });
    let choose = panel_button(s, keys::CHOOSE.into(), UiIcon::More, "Choose framing lines")
        .has_popup(HasPopup::Dialog)
        .expanded(s.framing_menu == Some(id))
        .on_press(move |s: &mut State| s.framing_menu = Some(id));
    Some(
        row()
            .key(keys::ROW)
            .w_full()
            .gap(4.0)
            .center_y()
            .child(col().grow(1.0).min_w(0.0).child(switch))
            .child(choose),
    )
}

fn toggle_line(s: &mut State, line: FramingLine) {
    let chosen = &mut s.settings.framing_lines;
    if !chosen.remove(&line) {
        chosen.insert(line);
        s.settings.framing_lines_shown = true;
    }
    settings::save(s);
}

pub(crate) fn close_menu(s: &mut State) -> bool {
    s.framing_menu.take().is_some()
}

pub(crate) fn menu(s: &State, avoid: crate::layers::Avoid) -> Option<[El; 2]> {
    const TITLE: &str = "Framing lines";
    let (open, _) = the_open_crop_tool(s)?;
    if s.framing_menu != Some(open) {
        return None;
    }
    let close = |s: &mut State| {
        close_menu(s);
    };
    let choices = col()
        .w_full()
        .role("group")
        .label(TITLE)
        .children(FramingLine::ALL.map(|line| {
            let chosen = s.settings.framing_lines.contains(&line);
            value_entry::dialog_checkbox(s, &keys::choice(line), line.label(), chosen)
                .w_full()
                .on_press(move |s: &mut State| toggle_line(s, line))
        }));
    if dropdown::opens_anchored(s) {
        return Some(dropdown::layer(dropdown::card(
            keys::MENU,
            TITLE.into(),
            dropdown::Anchor::below_end(keys::CHOOSE),
            close,
            choices,
        )));
    }
    let card = value_entry::popup_card(s, keys::MENU, TITLE.into(), TITLE.into(), close, choices);
    Some(modal_layers(
        Look::of(s),
        keys::MENU,
        Scrim::Sheet,
        card,
        avoid,
    ))
}

pub(crate) mod keys {
    use super::FramingLine;

    pub(crate) const OVERLAY: &str = "framing-lines";
    pub(crate) const ROW: &str = "framing-row";
    pub(crate) const SWITCH: &str = "framing-switch";
    pub(crate) const CHOOSE: &str = "framing-choose";
    pub(crate) const MENU: &str = "framing-menu";

    pub(crate) fn choice(line: FramingLine) -> String {
        format!("framing-choice-{line:?}")
    }
}

#[cfg(test)]
mod tests;
