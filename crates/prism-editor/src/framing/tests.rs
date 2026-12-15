use super::*;
use crate::app_tests::{idle, open_geometry_tab, opened, opened_at, settle, tap};
use crate::params::param_key;
use crate::{add_tool, crop_view};
use prism_core::param_path;
use prism_core::tool::ToolId;
use rune::Runtime;

fn close_to(a: UvPt, b: UvPt) -> bool {
    (a.u - b.u).abs() < 1e-4 && (a.v - b.v).abs() < 1e-4
}

#[test]
fn every_line_stays_inside_the_frame_in_both_orientations() {
    let slack = 1e-4;
    for aspect in [1.5, 1.0, 0.5].map(Aspect::of_ratio) {
        for line in FramingLine::ALL {
            let polylines = line.polylines(aspect);
            assert!(!polylines.is_empty(), "{line:?} draws something");
            for at in polylines.into_iter().flatten() {
                assert!(
                    (-slack..=1.0 + slack).contains(&at.u)
                        && (-slack..=1.0 + slack).contains(&at.v),
                    "{line:?} at {aspect:?} leaves the frame at {at:?}"
                );
            }
        }
    }
}

#[test]
fn thirds_and_golden_ratio_divide_each_side_twice() {
    let upright = |line: FramingLine| -> Vec<f32> {
        (line.polylines(Aspect::SQUARE).into_iter())
            .filter(|l| l[0].u == l[1].u)
            .map(|l| l[0].u)
            .collect()
    };
    assert_eq!(upright(FramingLine::Thirds), [1.0 / 3.0, 2.0 / 3.0]);
    let golden = upright(FramingLine::GoldenRatio);
    assert!((golden[0] - 0.381_966).abs() < 1e-5 && (golden[1] - 0.618_034).abs() < 1e-5);
}

#[test]
fn grid_cells_stay_near_square_whatever_the_orientation() {
    assert_eq!(near_square_cells(Aspect::of_ratio(1.5)), [9, 6]);
    assert_eq!(near_square_cells(Aspect::of_ratio(0.5)), [6, 12]);
}

#[test]
fn the_golden_spiral_sweeps_the_first_square_and_turns_with_a_portrait_frame() {
    let across = golden_spiral(Aspect::of_ratio(1.5));
    let end_of_first_turn = across[SEGMENTS_PER_QUARTER_TURN];
    assert!(close_to(across[0], UvPt::new(0.0, 1.0)));
    assert!(close_to(
        end_of_first_turn,
        UvPt::new(1.0 / GOLDEN_RATIO, 0.0)
    ));
    let second = across[2 * SEGMENTS_PER_QUARTER_TURN];
    assert!(close_to(second, UvPt::new(1.0, 1.0 / GOLDEN_RATIO)));
    let down = golden_spiral(Aspect::of_ratio(0.5));
    for (a, d) in across.iter().zip(&down) {
        assert_eq!((a.u, a.v), (d.v, d.u));
    }
}

fn open_crop_tab(rt: &mut Runtime<State>) {
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.geometry")));
    settle(rt, "the crop view", |s| {
        idle(s) && s.session.shown.fit.crop_view() == crop_view(s)
    });
    rt.frame(1.0);
}

#[test]
fn the_switch_draws_the_lines_on_both_tabs_without_editing_the_photo() {
    let mut rt = opened();
    open_crop_tab(&mut rt);
    assert!(rt.find(keys::OVERLAY).is_none(), "off until asked for");
    let before = rt.state.session.doc.content_version();
    tap(&mut rt, keys::SWITCH);
    rt.frame(1.0);
    assert!(rt.state.settings.framing_lines_shown);
    assert!(rt.find(keys::OVERLAY).is_some(), "over the crop");
    assert!(
        rt.state.session.doc.content_version() == before,
        "lines are no edit"
    );

    let mut rt = opened();
    rt.update(|s, _| s.settings.framing_lines_shown = true);
    open_geometry_tab(&mut rt);
    rt.frame(1.0);
    assert!(rt.find(keys::OVERLAY).is_some(), "over the geometry tab");
    rt.update(|s, _| s.close_panels());
    settle(&mut rt, "the tool closed", idle);
    rt.frame(1.0);
    assert!(rt.find(keys::OVERLAY).is_none(), "only inside the tool");
}

#[test]
fn the_row_ends_the_panel_below_both_flips() {
    let mut rt = opened_at((1440.0, 900.0));
    rt.update(|s, _| crate::editor::set_layout(s, crate::Layout::Desktop));
    open_crop_tab(&mut rt);
    let id = rt.state.open_committed_tool().expect("geometry is open");
    let height_of = |key: &str| {
        rt.find(key)
            .unwrap_or_else(|| panic!("no element `{key}`"))
            .1
    };
    for flip in [param_path!("crop.flip_h"), param_path!("crop.flip_v")] {
        assert!(height_of(&param_key(id, &flip)) < height_of(keys::SWITCH));
    }
}

fn choose_lines_from_the_menu(rt: &mut Runtime<State>) {
    open_crop_tab(rt);
    tap(rt, keys::CHOOSE);
    rt.frame(1.0);
    assert!(
        !rt.state.settings.framing_lines_shown,
        "opening the menu leaves the switch alone"
    );
    for line in FramingLine::ALL {
        assert!(
            rt.find(&keys::choice(line)).is_some(),
            "{line:?} is offered"
        );
    }
    tap(rt, &keys::choice(FramingLine::GoldenSpiral));
    assert!(
        rt.state.settings.framing_lines_shown,
        "choosing a line shows it"
    );
    tap(rt, &keys::choice(FramingLine::Thirds));
    assert_eq!(
        rt.state.settings.framing_lines,
        BTreeSet::from([FramingLine::GoldenSpiral])
    );
    assert!(rt.state.framing_menu.is_some(), "several can be chosen");
    rt.update(|s, tx| {
        assert!(crate::layers::escape_in_the_editor(s, tx));
    });
    rt.frame(1.0);
    assert!(rt.find(keys::MENU).is_none(), "escape closes the menu");
    assert!(rt.find(keys::SWITCH).is_some(), "and leaves the panel open");
}

#[test]
fn lines_are_chosen_from_the_menu_beside_the_switch() {
    choose_lines_from_the_menu(&mut opened());
}

#[test]
fn lines_are_chosen_from_the_menu_on_the_desktop() {
    let mut rt = opened_at((1440.0, 900.0));
    rt.update(|s, _| crate::editor::set_layout(s, crate::Layout::Desktop));
    rt.frame(1.0);
    settle(&mut rt, "idle", idle);
    choose_lines_from_the_menu(&mut rt);
}
