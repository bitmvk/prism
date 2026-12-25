use super::*;
use crate::app_tests::{opened_at, settle, tap};
use prism_core::param_path;
use rune::{Key, KeyEvent, Mods, Runtime};

type Rt = Runtime<State>;

fn desk() -> Rt {
    let mut rt = opened_at((1440.0, 900.0));
    rt.update(|s, _| crate::editor::set_layout(s, crate::Layout::Desktop));
    rt.frame(1.0);
    settle(&mut rt, "idle", crate::app_tests::idle);
    rt
}

fn press(rt: &mut Rt, key: Key, mods: Mods) {
    rt.key(KeyEvent { key, mods });
    rt.frame(1.0 / 60.0);
    rt.frame(1.0);
}

fn ctrl(shift: bool) -> Mods {
    Mods {
        cmd: true,
        shift,
        ..Mods::default()
    }
}

fn open_tone(rt: &mut Rt) {
    tap(rt, "desk-add-bitmvk.tone");
    settle(rt, "idle", crate::app_tests::idle);
    rt.frame(1.0);
}

fn stack_len(rt: &Rt) -> usize {
    rt.state.session.doc.rec().unwrap().stack().len()
}

fn selected(rt: &Rt, key: &str) -> bool {
    rt.elements()
        .iter()
        .find(|e| e.key.as_deref() == Some(key) && !e.exiting)
        .expect("the element is shown")
        .fill
        == selected_fill()
}

fn shown(rt: &Rt, key: &str) -> bool {
    rt.find(key).is_some()
}

#[test]
fn undo_and_redo_follow_the_platform_chords_whatever_the_letter_case() {
    let ev = |key, mods| Shortcut::of(&KeyEvent { key, mods });
    assert_eq!(ev(Key::Command('z'), ctrl(false)), Some(Shortcut::Undo));
    assert_eq!(ev(Key::Command('z'), ctrl(true)), Some(Shortcut::Redo));
    assert_eq!(ev(Key::Command('Z'), ctrl(true)), Some(Shortcut::Redo));
    assert_eq!(ev(Key::Command('y'), ctrl(false)), Some(Shortcut::Redo));
    assert_eq!(
        ev(Key::Text("z".into()), Mods::default()),
        Some(Shortcut::Zoom)
    );
    assert_eq!(
        ev(
            Key::Text("z".into()),
            Mods {
                alt: true,
                ..Mods::default()
            }
        ),
        None
    );
}

#[test]
fn a_side_panel_resizes_only_within_its_bounds() {
    let mut sides = Sides::default();
    sides.resize(Side::Left, 10.0);
    assert_eq!(sides.width(Side::Left), SIDE_MIN_W);
    sides.resize(Side::Right, 5000.0);
    assert_eq!(sides.width(Side::Right), SIDE_MAX_W);
}

#[test]
fn the_editors_toast_is_centred_on_the_stage_not_the_window() {
    let mut rt = desk();
    rt.update(|s, _| {
        s.toast_what_happened("Saved", ToastKind::Info);
        s.toasts.keep_shown();
    });
    rt.frame(1.0 / 60.0);
    rt.frame(1.0);
    let crate::frame_metrics::Measured::Measured([x, y, w, _]) = rt.state.lib.toast_areas.stage()
    else {
        panic!("the stage was measured");
    };
    let toast = crate::app_tests::element_rect(&rt, crate::chrome::keys::TOAST);
    let centre = toast[0] + toast[2] / 2.0;
    assert!(
        (centre - (x + w / 2.0)).abs() < 1.0,
        "toast {toast:?} on the stage {x} {w}"
    );
    assert!((centre - 720.0).abs() > 1.0, "not on the window's centre");
    assert!(toast[1] >= y, "inside the stage");
}

#[test]
fn after_leaving_and_reentering_the_editor_in_a_smaller_window_the_toast_stays_inside_it() {
    let mut rt = desk();
    rt.update(|s, _| {
        s.toast_what_happened("Saved", ToastKind::Info);
        s.toasts.keep_shown();
    });
    rt.frame(1.0 / 60.0);
    rt.frame(1.0);
    rt.update(|s, _| s.lib.show(crate::library_ui::Screen::Settings));
    assert_eq!(
        rt.state.lib.toast_areas.stage(),
        crate::frame_metrics::Measured::Unmeasured,
        "leaving forgets the stage's rect"
    );
    rt.frame(1.0 / 60.0);
    let narrower = (800.0, 600.0);
    rt.set_viewport(narrower, 1.0);
    rt.frame(1.0 / 60.0);
    rt.update(|s, _| s.lib.show(crate::library_ui::Screen::Editor));
    for _ in 0..4 {
        rt.frame(1.0 / 60.0);
        let [x, _, w, _] = crate::app_tests::element_rect(&rt, crate::chrome::keys::TOAST_HOST);
        assert!(
            x >= 0.0 && x + w <= narrower.0,
            "toast host {x} {w} inside a window {} wide",
            narrower.0
        );
    }
}

fn settings_float(rt: &Rt) -> bool {
    crate::settings_ui::floats_over_the_screen(&rt.state)
        && shown(rt, crate::settings_ui::keys::SETTINGS_OVERLAY)
}

#[test]
fn settings_float_over_the_desktop_editor_which_stays_underneath() {
    let mut rt = desk();
    tap(&mut rt, keys::DESK_SETTINGS);
    assert!(settings_float(&rt));
    assert_eq!(
        rt.state.lib.screen(),
        crate::library_ui::Screen::Editor,
        "the photo stays open"
    );
    assert!(
        shown(&rt, keys::DESK_CENTER),
        "the editor is still drawn underneath"
    );
    tap(&mut rt, crate::settings_ui::keys::SETTINGS_BACK);
    assert!(!settings_float(&rt));
    assert_eq!(rt.state.lib.screen(), crate::library_ui::Screen::Editor);
    assert!(rt.state.session.doc.rec().is_some());
}

#[test]
fn ctrl_comma_opens_and_closes_settings_over_the_desktop_editor() {
    let mut rt = desk();
    press(&mut rt, Key::Command(','), ctrl(false));
    assert!(settings_float(&rt));
    assert_eq!(rt.state.lib.screen(), crate::library_ui::Screen::Editor);
    press(&mut rt, Key::Command(','), ctrl(false));
    assert!(!settings_float(&rt));
    assert_eq!(rt.state.lib.screen(), crate::library_ui::Screen::Editor);
}

#[test]
fn escape_closes_settings_over_the_editor_and_leaves_the_photo_open() {
    let mut rt = desk();
    press(&mut rt, Key::Command(','), ctrl(false));
    press(&mut rt, Key::Escape, Mods::default());
    assert!(!settings_float(&rt));
    assert_eq!(rt.state.lib.screen(), crate::library_ui::Screen::Editor);
}

#[test]
fn editor_shortcuts_wait_while_settings_float_over_it() {
    let mut rt = desk();
    open_tone(&mut rt);
    let entries = stack_len(&rt);
    let sides = rt.state.desk.sides;
    let tab = tabs::Tab::of(&rt.state);
    press(&mut rt, Key::Command(','), ctrl(false));
    press(&mut rt, Key::Function(7), Mods::default());
    press(&mut rt, Key::Text("m".into()), Mods::default());
    press(&mut rt, Key::Delete, Mods::default());
    press(&mut rt, Key::Command('z'), ctrl(false));
    assert_eq!(
        rt.state.desk.sides, sides,
        "F7 doesn't hide a panel under Settings"
    );
    assert_eq!(
        tabs::Tab::of(&rt.state),
        tab,
        "M doesn't switch tabs under Settings"
    );
    assert_eq!(
        stack_len(&rt),
        entries,
        "neither Delete nor Undo reach the stack"
    );
    press(&mut rt, Key::Command(','), ctrl(false));
    press(&mut rt, Key::Function(7), Mods::default());
    assert_ne!(rt.state.desk.sides, sides, "they do once Settings close");
}

#[test]
fn a_side_toggled_while_all_are_hidden_is_the_only_one_shown() {
    let mut sides = Sides::default();
    sides.toggle_all();
    assert!(!sides.shown(Side::Left) && !sides.shown(Side::Right));
    sides.toggle(Side::Right);
    assert!(!sides.shown(Side::Left) && sides.shown(Side::Right));
    sides.toggle(Side::Right);
    sides.toggle_all();
    sides.toggle_all();
    assert!(
        !sides.shown(Side::Left) && !sides.shown(Side::Right),
        "hiding all and back keeps both closed"
    );
}

#[test]
fn tab_hides_both_panels_and_brings_back_the_ones_that_were_open() {
    let mut rt = desk();
    press(&mut rt, Key::Function(7), Mods::default());
    assert!(!shown(&rt, "desk-left-scroll"), "F7 closes the left panel");
    assert!(
        shown(&rt, crate::chrome::keys::PANEL),
        "the right one stays"
    );

    press(&mut rt, Key::Tab, Mods::default());
    assert!(
        !shown(&rt, crate::chrome::keys::PANEL),
        "Tab hides the right panel too"
    );
    let photo_hidden = crate::app_tests::element_rect(&rt, crate::desktop::keys::DESK_CENTER)[2];

    press(&mut rt, Key::Tab, Mods::default());
    assert!(shown(&rt, crate::chrome::keys::PANEL));
    assert!(
        !shown(&rt, "desk-left-scroll"),
        "the left panel stays as it was"
    );
    let back = crate::app_tests::element_rect(&rt, crate::desktop::keys::DESK_CENTER)[2];
    assert!(back < photo_hidden, "{back} {photo_hidden}");
}

#[test]
fn ctrl_z_takes_back_an_added_tool_and_delete_removes_the_selected_one() {
    let mut rt = desk();
    let before = stack_len(&rt);
    open_tone(&mut rt);
    let crate::PanelView::Tool(id) = crate::panel_view(&rt.state) else {
        panic!("Tone opens")
    };
    let path = param_path!("tone.contrast");
    let track = crate::app_tests::element_rect(&rt, &crate::param_key(id, path));
    let (x, y) = (track[0] + track[2] * 0.9, track[1] + track[3] * 0.5);
    rt.pointer_down(x, y);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(x, y);
    settle(&mut rt, "idle", crate::app_tests::idle);
    assert_eq!(stack_len(&rt), before + 1, "the first edit adds Tone");

    press(&mut rt, Key::Command('z'), ctrl(false));
    settle(&mut rt, "idle", crate::app_tests::idle);
    assert_eq!(stack_len(&rt), before, "undone");

    press(&mut rt, Key::Command('z'), ctrl(true));
    settle(&mut rt, "idle", crate::app_tests::idle);
    assert_eq!(stack_len(&rt), before + 1, "redone");

    let id = rt
        .state
        .session
        .doc
        .rec()
        .unwrap()
        .stack()
        .last()
        .unwrap()
        .id();
    rt.update(|s, _| s.open_the_committed_tool(id));
    press(&mut rt, Key::Delete, Mods::default());
    settle(&mut rt, "idle", crate::app_tests::idle);
    assert_eq!(stack_len(&rt), before, "deleted");
}

#[test]
fn a_panel_edge_follows_the_pointer_for_the_whole_drag() {
    let mut rt = desk();
    let start = rt.state.desk.sides.width(Side::Right);
    let edge = crate::app_tests::element_rect(&rt, "desk-resize-right");
    let (x, y) = (edge[0] + edge[2] * 0.5, edge[1] + edge[3] * 0.5);
    rt.pointer_down(x, y);
    for i in 1..=8 {
        rt.pointer_move(x - 10.0 * i as f32, y);
        rt.frame(1.0 / 60.0);
    }
    rt.pointer_up(x - 80.0, y);
    rt.frame(1.0);
    assert_eq!(rt.state.desk.sides.width(Side::Right), start + 80.0);
}

#[test]
fn an_opened_tool_grows_open_under_its_row_and_its_row_collapses_it() {
    let mut rt = desk();
    let closed_h = crate::app_tests::element_rect(&rt, "desk-tool-bitmvk.tone")[3];
    tap(&mut rt, "desk-add-bitmvk.tone");
    rt.frame(1.0 / 60.0);
    let mid_h = crate::app_tests::element_rect(&rt, "desk-tool-bitmvk.tone")[3];
    settle(&mut rt, "idle", crate::app_tests::idle);
    rt.frame(1.0);
    let open_h = crate::app_tests::element_rect(&rt, "desk-tool-bitmvk.tone")[3];
    assert!(
        closed_h < mid_h && mid_h < open_h,
        "grows over frames: {closed_h} {mid_h} {open_h}"
    );
    assert!(matches!(
        crate::panel_view(&rt.state),
        crate::PanelView::Tool(_)
    ));
    let head = crate::app_tests::element_rect(&rt, "desk-add-bitmvk.tone");
    assert_eq!(head[3], ROW_H, "the header keeps the row's size");
    let open = crate::app_tests::element_rect(&rt, "desk-tool-bitmvk.tone");
    let next = crate::app_tests::element_rect(&rt, "desk-tool-bitmvk.presence");
    assert!(
        next[1] >= open[1] + open[3] - 0.5,
        "the next tool sits below it"
    );
    assert!(
        !shown(&rt, crate::desktop::keys::DESK_OPEN_PANEL),
        "nothing opens above the list"
    );

    tap(&mut rt, "desk-add-bitmvk.tone");
    settle(&mut rt, "idle", crate::app_tests::idle);
    assert_eq!(crate::panel_view(&rt.state), crate::PanelView::Hidden);
}

#[test]
fn the_tabs_switch_between_geometry_edit_masks_and_export() {
    let mut rt = desk();
    let tab = |rt: &mut Rt, key: &str| {
        tap(rt, key);
        settle(rt, "idle", crate::app_tests::idle);
        rt.frame(1.0);
        tabs::Tab::of(&rt.state)
    };
    assert_eq!(tabs::Tab::of(&rt.state), tabs::Tab::Edit);
    assert!(shown(&rt, crate::desktop::keys::DESK_TOOL_LIST));
    assert!(
        !shown(&rt, "desk-tool-bitmvk.geometry"),
        "geometry has its own tab"
    );

    assert_eq!(tab(&mut rt, "desk-tab-export"), tabs::Tab::Export);
    assert!(
        shown(&rt, crate::export_ui::keys::EXPORT_OPTIONS),
        "the export form sits in the panel"
    );
    assert!(
        !shown(&rt, crate::export_ui::keys::EXPORT_PANEL),
        "not as a dialog"
    );

    assert_eq!(tab(&mut rt, "desk-tab-geometry"), tabs::Tab::Geometry);
    assert!(!rt.state.export_form.is_open());

    assert_eq!(tab(&mut rt, "desk-tab-masks"), tabs::Tab::Masks);
    assert!(rt.state.masks.open());

    assert_eq!(tab(&mut rt, "desk-tab-edit"), tabs::Tab::Edit);
    assert!(!rt.state.masks.open());
    assert_eq!(crate::panel_view(&rt.state), crate::PanelView::Hidden);
}

#[test]
fn a_slider_shows_its_label_and_number_above_the_track() {
    let mut rt = desk();
    open_tone(&mut rt);
    let crate::PanelView::Tool(id) = crate::panel_view(&rt.state) else {
        panic!("Tone opens")
    };
    let key = crate::param_key(id, param_path!("tone.contrast"));
    let track = crate::app_tests::element_rect(&rt, &key);
    let value = crate::app_tests::element_rect(&rt, &crate::widgets::keys::value(&key));
    let label = crate::app_tests::element_rect(&rt, &crate::widgets::keys::label(&key));
    assert!(value[1] + value[3] <= track[1] + 0.5);
    assert!((label[1] - value[1]).abs() < 1.0, "on one line");
    assert!(value[0] > label[0], "the number at the end");
}

#[test]
fn the_tone_strip_picks_a_tone_on_a_click_and_moves_a_border_on_a_drag() {
    let mut rt = desk();
    tap(&mut rt, "desk-add-bitmvk.color_grading");
    settle(&mut rt, "idle", crate::app_tests::idle);
    rt.frame(1.0);
    let crate::PanelView::Tool(id) = crate::panel_view(&rt.state) else {
        panic!("Color Grading opens")
    };
    let picked = |rt: &Rt| rt.state.session.picks.wheel_pick(id, "", 4);
    let balance = |rt: &Rt| {
        crate::current_scalar(&rt.state, id, param_path!("shadow_balance")).expect("a balance")
    };
    let highlights = crate::widgets::wheel_swatch_key(id, None, 2);
    tap(&mut rt, &highlights);
    assert_eq!((picked(&rt), balance(&rt)), (2, 0.0));

    rt.frame(1.0);
    let border = crate::widgets::keys::tone_border(id, "shadow_balance");
    let (x, y) = rt.find(&border).unwrap();
    rt.pointer_down(x, y);
    for step in 1..=10 {
        rt.pointer_move(x + step as f32 * 2.0, y);
        rt.frame(1.0 / 60.0);
    }
    rt.pointer_up(x + 20.0, y);
    settle(&mut rt, "idle", crate::app_tests::idle);
    assert!(balance(&rt) > 20.0, "{}", balance(&rt));
    assert_eq!(picked(&rt), 2, "a drag picks nothing");
    for blending in ["shadow_blending", "highlight_blending"] {
        let slider = crate::param_key(id, &prism_core::ParamPath::key(blending));
        assert!(shown(&rt, &slider), "always listed beside the strip");
    }
}

#[test]
fn every_curve_chip_shows_without_sideways_scrolling_at_any_panel_width() {
    let mut rt = desk();
    let id = open_curves(&mut rt);
    let curves = shown_curve_keys(&rt, id);
    assert_eq!(curves.len(), 9);
    for width in [SIDE_MIN_W, RIGHT_W, SIDE_MAX_W] {
        rt.update(|s, _| s.desk.sides.resize(Side::Right, width));
        rt.frame(1.0);
        let panel = crate::app_tests::element_rect(&rt, "desk-open-bitmvk.tone_curve");
        assert!(panel[2] <= width, "{width}: the panel is {panel:?}");
        let mut before: Option<[f32; 4]> = None;
        for key in &curves {
            let chip = crate::app_tests::element_rect(&rt, key);
            assert!(
                chip[0] >= panel[0] && chip[0] + chip[2] <= panel[0] + panel[2],
                "{width}: {key} spans {chip:?}, the panel {panel:?}"
            );
            assert!(!scrolls_sideways(&rt, key), "{width}: {key}");
            if let Some(b) = before {
                assert!(
                    chip[0] >= b[0] + b[2] || chip[1] >= b[1] + b[3],
                    "{width}: {key} at {chip:?} overlaps {b:?}"
                );
            }
            before = Some(chip);
        }
    }
}

#[test]
fn clicking_the_last_curve_chip_in_the_narrowest_panel_selects_its_curve() {
    let mut rt = desk();
    rt.update(|s, _| s.desk.sides.resize(Side::Right, SIDE_MIN_W));
    let id = open_curves(&mut rt);
    let last = shown_curve_keys(&rt, id).pop().expect("curve chips");
    tap(&mut rt, &last);
    let hue_vs_lum = crate::param_key(id, param_path!("hue_lum"));
    assert!(shown(&rt, &crate::widgets::keys::graph(&hue_vs_lum)));
}

#[test]
fn at_the_default_panel_width_the_tone_curves_share_the_first_row() {
    let mut rt = desk();
    let id = open_curves(&mut rt);
    let tops: Vec<f32> = shown_curve_keys(&rt, id)
        .iter()
        .map(|key| crate::app_tests::element_rect(&rt, key)[1])
        .collect();
    let (tone, versus) = tops.split_at(5);
    assert!(tone.iter().all(|top| *top == tone[0]), "{tops:?}");
    assert!(
        versus.iter().all(|top| *top == versus[0] && *top > tone[0]),
        "{tops:?}"
    );
}

fn open_curves(rt: &mut Rt) -> crate::InstanceId {
    tap(rt, "desk-add-bitmvk.tone_curve");
    settle(rt, "idle", crate::app_tests::idle);
    rt.frame(1.0);
    let crate::PanelView::Tool(id) = crate::panel_view(&rt.state) else {
        panic!("the curves tool opens")
    };
    id
}

fn shown_curve_keys(rt: &Rt, id: crate::InstanceId) -> Vec<String> {
    (0..)
        .map(|i| crate::widgets::curve_tab_key(id, None, i))
        .take_while(|key| shown(rt, key))
        .collect()
}

fn scrolls_sideways(rt: &Rt, key: &str) -> bool {
    let elements = rt.elements();
    let mut at = elements.iter().position(|e| e.key.as_deref() == Some(key));
    while let Some(i) = at {
        if elements[i].scroll_axes[0] {
            return true;
        }
        at = elements[i].parent;
    }
    false
}

fn photo_centre(rt: &Rt) -> (f32, f32) {
    let p = crate::app_tests::element_rect(rt, crate::stage::keys::PREVIEW);
    (p[0] + p[2] * 0.5, p[1] + p[3] * 0.5)
}

fn settled_view(rt: &mut Rt) {
    for _ in 0..4 {
        rt.frame(1.0);
    }
    settle(rt, "idle", crate::app_tests::idle);
}

#[test]
fn scrolling_over_the_photo_zooms_and_ctrl_scrolling_moves_it() {
    let mut rt = desk();
    let (x, y) = photo_centre(&rt);
    rt.wheel_xy(x, y, 0.0, 120.0);
    settled_view(&mut rt);
    assert!(rt.state.zoom().is_zoomed(), "a scroll zooms in");
    for _ in 0..5 {
        rt.wheel_xy(x, y, 0.0, 120.0);
    }
    settled_view(&mut rt);
    let zoom = rt.state.zoom().zoom;
    let pan = rt.state.zoom().pan;

    rt.magnify_event(rune::MagnifyEvent::new(0.2).at(x, y).wheel(true));
    settled_view(&mut rt);
    assert_eq!(rt.state.zoom().zoom, zoom, "ctrl+scroll leaves the zoom");
    assert_ne!(rt.state.zoom().pan, pan, "and moves the photo");

    rt.wheel_xy(x, y, 0.0, -120.0);
    rt.wheel_xy(x, y, 0.0, -120.0);
    rt.wheel_xy(x, y, 0.0, -120.0);
    settled_view(&mut rt);
    assert!(rt.state.zoom().zoom < zoom, "scrolling back zooms out");
}

#[test]
fn scrolling_out_past_fit_reaches_the_minimum_zoom_and_the_navigator_returns_to_fit() {
    let mut rt = desk();
    let (x, y) = photo_centre(&rt);
    let tile_jobs = crate::test_seam::tile_batches_submitted();
    assert!(selected(&rt, "desk-nav-Fit"));
    rt.wheel_xy(x, y, 0.0, -120.0);
    settled_view(&mut rt);
    let one_notch_out = rt.state.zoom().zoom;
    assert!(
        (0.8..0.9).contains(&one_notch_out),
        "one notch: {one_notch_out}"
    );
    assert!(!selected(&rt, "desk-nav-Fit"), "below Fit is not at Fit");
    for _ in 0..20 {
        rt.wheel_xy(x, y, 0.0, -120.0);
    }
    settled_view(&mut rt);
    assert_eq!(rt.state.zoom().zoom, crate::stage::MIN_ZOOM);
    assert!(!shown(&rt, crate::desktop::keys::DESK_NAV_VIEWPORT));
    assert_eq!(
        crate::test_seam::tile_batches_submitted(),
        tile_jobs,
        "no tile is asked for below Fit"
    );

    tap(&mut rt, "desk-nav-Fit");
    assert!(
        rt.state.session.view.animation().is_some_and(|a| a.to_fit),
        "Fit animates back"
    );
    settled_view(&mut rt);
    assert_eq!(
        rt.state.session.view.transform(),
        crate::session::view::ViewTransform::FIT
    );
    assert!(selected(&rt, "desk-nav-Fit"));
}

#[test]
fn a_trackpad_pinch_shrinks_the_photo_below_fit() {
    let mut rt = desk();
    let (x, y) = photo_centre(&rt);
    let pinch = |delta: f32, phase| rune::MagnifyEvent::new(delta).at(x, y).phase(phase);
    rt.magnify_event(pinch(0.0, rune::GesturePhase::Began));
    for _ in 0..4 {
        rt.magnify_event(pinch(-0.3, rune::GesturePhase::Moved));
        rt.frame(1.0 / 60.0);
    }
    rt.magnify_event(pinch(0.0, rune::GesturePhase::Ended));
    settled_view(&mut rt);
    let zoom = rt.state.zoom().zoom;
    assert!((zoom - 0.7f32.powi(4)).abs() < 1e-3, "zoom {zoom}");
}

#[test]
fn minus_and_plus_zoom_by_a_notch_with_and_without_ctrl() {
    let mut rt = desk();
    let plain = |key: &str| (Key::Text(key.into()), Mods::default());
    for ((out, out_mods), (back, back_mods)) in [
        (plain("-"), plain("=")),
        (
            (Key::Command('-'), ctrl(false)),
            (Key::Command('='), ctrl(false)),
        ),
    ] {
        press(&mut rt, out.clone(), out_mods);
        press(&mut rt, out, out_mods);
        settled_view(&mut rt);
        let zoom = rt.state.zoom().zoom;
        assert!((0.65..0.75).contains(&zoom), "two notches out: {zoom}");
        press(&mut rt, back.clone(), back_mods);
        press(&mut rt, back, back_mods);
        settled_view(&mut rt);
        assert!(rt.state.zoom().is_at_fit(), "{}", rt.state.zoom().zoom);
    }
    for _ in 0..20 {
        press(&mut rt, Key::Text("-".into()), Mods::default());
    }
    settled_view(&mut rt);
    assert_eq!(rt.state.zoom().zoom, crate::stage::MIN_ZOOM);
    press(&mut rt, Key::Text("z".into()), Mods::default());
    settled_view(&mut rt);
    assert!(
        rt.state.zoom().is_at_fit(),
        "the zoom key returns a shrunk photo to Fit"
    );
}

#[test]
fn the_navigator_zooms_to_presets_and_its_frame_moves_the_view() {
    let mut rt = desk();
    assert!(
        !shown(&rt, crate::desktop::keys::DESK_NAV_VIEWPORT),
        "no viewport at fit"
    );
    tap(&mut rt, "desk-nav-100");
    settled_view(&mut rt);
    let one = rt
        .state
        .zoom()
        .one_to_one_zoom(rt.state.session.shown.frame_px);
    assert!(
        (rt.state.zoom().zoom - one).abs() < 0.01,
        "100% is one to one"
    );
    assert!(shown(&rt, crate::desktop::keys::DESK_NAV_VIEWPORT));

    let f = crate::app_tests::element_rect(&rt, crate::desktop::keys::DESK_NAVIGATOR_FRAME);
    rt.pointer_down(f[0] + f[2] * 0.5, f[1] + f[3] * 0.5);
    rt.pointer_move(f[0] + 1.0, f[1] + 1.0);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(f[0] + 1.0, f[1] + 1.0);
    settled_view(&mut rt);
    let aspect = rt.state.preview_aspect();
    let crate::geometry::UvRect { u0, v0, .. } = rt.state.zoom().visible_uv(aspect);
    assert!(
        u0 < 0.01 && v0 < 0.01,
        "dragged to the top-left corner: {u0} {v0}"
    );

    tap(&mut rt, "desk-nav-Fit");
    settled_view(&mut rt);
    assert!(!rt.state.zoom().is_zoomed());
}

#[test]
fn the_scope_switches_views_and_j_paints_clipping_on_the_photo() {
    let mut rt = desk();
    assert!(
        shown(&rt, "desk-scope-channel-luminance"),
        "channels for the histogram"
    );
    tap(&mut rt, "desk-scope-mode-wave");
    rt.frame(1.0);
    assert_eq!(rt.state.desk.scope.mode, scopes::Mode::Wave);
    assert!(
        !shown(&rt, "desk-scope-channel-luminance"),
        "no channels for a waveform"
    );
    tap(&mut rt, "desk-scope-mode-rgb");
    tap(&mut rt, "desk-scope-channel-red");
    assert_eq!(rt.state.desk.scope.channel, scopes::Channel::Red);

    assert!(!shown(&rt, crate::desktop::keys::DESK_CLIP_OVERLAY));
    press(&mut rt, Key::Text("j".into()), Mods::default());
    assert!(rt.state.desk.scope.show_shadows && rt.state.desk.scope.show_highlights);
    settle(
        &mut rt,
        "the overlay is built off the UI thread",
        crate::app_tests::idle,
    );
    rt.frame(1.0);
    assert!(shown(&rt, crate::desktop::keys::DESK_CLIP_OVERLAY));
    tap(&mut rt, "desk-clip-highlights");
    tap(&mut rt, "desk-clip-shadows");
    rt.frame(1.0);
    assert!(
        !shown(&rt, crate::desktop::keys::DESK_CLIP_OVERLAY),
        "both triangles off clears it"
    );
}

#[test]
fn r_d_and_m_switch_tabs_like_lightroom() {
    let mut rt = desk();
    press(&mut rt, Key::Text("m".into()), Mods::default());
    settle(&mut rt, "idle", crate::app_tests::idle);
    assert_eq!(tabs::Tab::of(&rt.state), tabs::Tab::Masks);
    press(&mut rt, Key::Text("r".into()), Mods::default());
    settle(&mut rt, "idle", crate::app_tests::idle);
    assert_eq!(tabs::Tab::of(&rt.state), tabs::Tab::Geometry);
    press(&mut rt, Key::Text("d".into()), Mods::default());
    settle(&mut rt, "idle", crate::app_tests::idle);
    assert_eq!(tabs::Tab::of(&rt.state), tabs::Tab::Edit);
}

fn step(rt: &mut Rt, key: &str) {
    tap(rt, key);
    settle(rt, "idle", crate::app_tests::idle);
    rt.frame(1.0);
}

fn choose(rt: &mut Rt, item: &str) {
    step(rt, &format!("desk-popup-item-{item}"));
}

fn masks_of(rt: &Rt) -> Vec<crate::InstanceId> {
    crate::masks::top_masks(rt.state.session.doc.rec().unwrap())
        .map(|m| m.id())
        .collect()
}

#[test]
fn the_plus_in_the_masks_header_makes_an_empty_mask_and_opens_it() {
    let mut rt = desk();
    step(&mut rt, "desk-tab-masks");
    assert!(masks_of(&rt).is_empty());
    step(&mut rt, "desk-mask-new");
    let made = masks_of(&rt);
    assert_eq!(made.len(), 1);
    let id = made[0];
    let rec = rt.state.session.doc.rec().unwrap();
    assert!(rec.find_mask_stack(id).unwrap().mask.layers.is_empty());
    assert_eq!(rt.state.masks.open_mask(), Some(id));
    assert!(
        shown(&rt, &crate::desktop::keys::desk_mask_add(id)),
        "the new mask opens with its parts"
    );
}

#[test]
fn deleting_the_last_part_keeps_the_mask_on_desktop() {
    let mut rt = desk();
    step(&mut rt, "desk-tab-masks");
    step(&mut rt, "desk-mask-new");
    let id = masks_of(&rt)[0];
    step(&mut rt, &crate::desktop::keys::desk_mask_add(id));
    choose(&mut rt, "bitmvk.mask.radial");
    let part = {
        let rec = rt.state.session.doc.rec().unwrap();
        rec.find_mask_stack(id).unwrap().mask.layers[0].source.id()
    };
    assert_eq!(
        crate::panel_view(&rt.state),
        crate::PanelView::Layer(part),
        "a new part opens to its settings"
    );
    step(&mut rt, &crate::desktop::keys::desk_mask_part_delete(part));
    assert_eq!(masks_of(&rt), [id]);
}

#[test]
fn the_plus_inside_a_mask_adds_a_part_and_a_part_opens_to_its_settings() {
    let mut rt = desk();
    step(&mut rt, "desk-tab-masks");
    step(&mut rt, "desk-mask-new");
    let id = masks_of(&rt)[0];
    step(&mut rt, &crate::desktop::keys::desk_mask_add(id));
    choose(&mut rt, "bitmvk.mask.radial");
    step(&mut rt, &crate::desktop::keys::desk_mask_add(id));
    choose(&mut rt, "bitmvk.mask.linear");
    let rec = rt.state.session.doc.rec().unwrap();
    let m = rec.find_mask_stack(id).unwrap();
    let tools: Vec<_> = m
        .mask
        .layers
        .iter()
        .map(|l| l.source.tool().0.clone())
        .collect();
    assert_eq!(tools, ["bitmvk.mask.radial", "bitmvk.mask.linear"]);
    let first = m.mask.layers[0].source.id();
    let first_key = crate::desktop::keys::desk_mask_part(first);
    step(&mut rt, &first_key);
    assert_eq!(crate::panel_view(&rt.state), crate::PanelView::Layer(first));
    let head = crate::app_tests::element_rect(&rt, &first_key)[3];
    let block =
        crate::app_tests::element_rect(&rt, &crate::desktop::keys::desk_mask_part_block(first))[3];
    assert!(
        block > head + 20.0,
        "the part's settings open under its row"
    );
    assert!(
        shown(&rt, crate::desktop::keys::DESK_TOOL_LIST),
        "the mask's adjustments sit below its parts"
    );
    step(&mut rt, &first_key);
    assert_ne!(crate::panel_view(&rt.state), crate::PanelView::Layer(first));
}

#[test]
fn a_slider_number_turns_into_a_field_in_place_that_steps_applies_and_cancels() {
    let mut rt = desk();
    open_tone(&mut rt);
    let crate::PanelView::Tool(id) = crate::panel_view(&rt.state) else {
        panic!("Tone opens")
    };
    let path = param_path!("tone.contrast");
    let cell = crate::widgets::keys::value(&crate::param_key(id, path));
    let contrast = |rt: &Rt| crate::current_scalar(&rt.state, id, path).unwrap();

    step(&mut rt, &cell);
    assert!(shown(&rt, crate::value_entry::keys::VALUE_ENTRY_INLINE));
    assert!(!shown(&rt, "value-entry-dialog"), "no modal dialog");
    let at = crate::app_tests::element_rect(&rt, &cell);
    let field = crate::app_tests::element_rect(&rt, crate::value_entry::keys::VALUE_ENTRY_INLINE);
    assert!(
        (field[1] - at[1]).abs() < 4.0 && (field[0] + field[2] - at[0] - at[2]).abs() < 1.0,
        "the field sits on the number: {field:?} over {at:?}"
    );
    crate::app_tests::type_value(&mut rt, "25");
    press(&mut rt, Key::Enter, Mods::default());
    assert_eq!(contrast(&rt), 25.0, "Enter applies");
    assert!(!shown(&rt, crate::value_entry::keys::VALUE_ENTRY_INLINE));

    step(&mut rt, &cell);
    press(&mut rt, Key::Up, Mods::default());
    assert_eq!(
        contrast(&rt),
        27.0,
        "up steps one slider notch, a hundredth of the range"
    );
    press(
        &mut rt,
        Key::Up,
        Mods {
            shift: true,
            ..Mods::default()
        },
    );
    assert_eq!(contrast(&rt), 47.0, "shift steps ten notches");
    press(&mut rt, Key::Escape, Mods::default());
    assert_eq!(contrast(&rt), 25.0, "Esc puts it back");
    assert!(!shown(&rt, crate::value_entry::keys::VALUE_ENTRY_INLINE));

    step(&mut rt, &cell);
    crate::app_tests::type_value(&mut rt, "-40");
    let (x, y) = photo_centre(&rt);
    rt.pointer_down(x, y);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(x, y);
    settle(&mut rt, "idle", crate::app_tests::idle);
    assert_eq!(contrast(&rt), -40.0, "clicking away applies");
    assert!(!shown(&rt, crate::value_entry::keys::VALUE_ENTRY_INLINE));
}

#[test]
fn a_typed_decimal_stays_on_the_label_until_the_slider_moves() {
    let mut rt = desk();
    open_tone(&mut rt);
    let crate::PanelView::Tool(id) = crate::panel_view(&rt.state) else {
        panic!("Tone opens")
    };
    let slider = crate::param_key(id, param_path!("tone.contrast"));
    let cell = crate::widgets::keys::value(&slider);
    let shows = |rt: &Rt, label: &str| crate::app_tests::texts(rt).iter().any(|t| t == label);

    step(&mut rt, &cell);
    crate::app_tests::type_value(&mut rt, "25.375");
    press(&mut rt, Key::Enter, Mods::default());
    settle(&mut rt, "idle", crate::app_tests::idle);
    assert!(shows(&rt, "25.375"), "{:?}", crate::app_tests::texts(&rt));

    let [x, y, w, h] = crate::app_tests::element_rect(&rt, &slider);
    let (x, y) = (x + w * 0.703, y + h * 0.5);
    rt.pointer_down(x, y);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(x, y);
    settle(&mut rt, "idle", crate::app_tests::idle);
    let moved = crate::current_scalar(&rt.state, id, param_path!("tone.contrast")).unwrap();
    assert_eq!(moved.fract(), 0.0, "the drag sets a whole number");
    assert!(shows(&rt, &format!("{moved:.0}")));
    assert!(!shows(&rt, "25.375"));

    rt.update(crate::editor::undo);
    settle(&mut rt, "idle", crate::app_tests::idle);
    assert!(shows(&rt, "25.375"), "undo brings the typed decimal back");
}

#[test]
fn escape_ends_the_shown_original_before_it_steps_back_from_the_panels() {
    let mut rt = desk();
    open_tone(&mut rt);
    assert!(matches!(panel_view(&rt.state), PanelView::Tool(_)));
    press(&mut rt, Key::Text("\\".into()), Mods::default());
    assert!(
        rt.state.session.original.holding(),
        "the shortcut shows the original"
    );
    press(&mut rt, Key::Escape, Mods::default());
    assert!(!rt.state.session.original.holding());
    assert!(
        matches!(panel_view(&rt.state), PanelView::Tool(_)),
        "the panel stays"
    );
    press(&mut rt, Key::Escape, Mods::default());
    assert_eq!(panel_view(&rt.state), PanelView::Hidden);
    assert_eq!(
        rt.state.lib.screen(),
        crate::library_ui::Screen::Editor,
        "still editing"
    );
}

#[test]
fn f2_and_double_click_rename_a_stack_row_in_place_over_the_name_it_reported() {
    let mut rt = desk();
    rt.update(|s, _| crate::add_tool(s, &crate::ToolId::new("bitmvk.tone")));
    settle(&mut rt, "idle", crate::app_tests::idle);
    let id = rt.state.open_committed_tool().expect("tone selected");
    let row = crate::desktop::keys::desk_entry(id);
    let name = |rt: &Rt| {
        rt.state
            .find_instance(id)
            .unwrap()
            .name()
            .map(str::to_string)
    };

    press(&mut rt, Key::Function(2), Mods::default());
    assert!(shown(&rt, crate::rename::keys::RENAME_INLINE));
    assert!(!shown(&rt, "rename-dialog"), "no modal dialog");
    let field = crate::app_tests::element_rect(&rt, crate::rename::keys::RENAME_INLINE);
    let at = crate::app_tests::element_rect(&rt, &row);
    let centre = |r: [f32; 4]| r[1] + r[3] * 0.5;
    assert!(
        (centre(field) - centre(at)).abs() < 1.0
            && field[0] > at[0]
            && field[0] + field[2] <= at[0] + at[2],
        "the field sits on the row: {field:?} in {at:?}"
    );
    let name_rect = crate::app_tests::element_rect(&rt, &crate::desktop::keys::desk_entry_name(id));
    assert_eq!(
        (field[0], field[2]),
        (name_rect[0], name_rect[2]),
        "it covers the name the row reported"
    );
    rt.update(|s, _| s.rename.type_name("Warm look"));
    press(&mut rt, Key::Enter, Mods::default());
    assert_eq!(name(&rt).as_deref(), Some("Warm look"), "Enter saves");
    assert!(!shown(&rt, crate::rename::keys::RENAME_INLINE));

    tap(&mut rt, &row);
    tap(&mut rt, &row);
    rt.frame(1.0);
    assert!(
        shown(&rt, crate::rename::keys::RENAME_INLINE),
        "a double-click renames"
    );
    rt.update(|s, _| s.rename.type_name("Other"));
    press(&mut rt, Key::Escape, Mods::default());
    assert_eq!(
        name(&rt).as_deref(),
        Some("Warm look"),
        "Esc keeps the old name"
    );
    assert!(!shown(&rt, crate::rename::keys::RENAME_INLINE));
}

fn click_held(rt: &mut Rt, key: &str) {
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("no element `{key}`"));
    rt.pointer_move(x, y);
    rt.frame(1.0 / 60.0);
    rt.pointer_down(x, y);
    for _ in 0..5 {
        rt.frame(1.0 / 60.0);
    }
    rt.pointer_up(x, y);
    settle(rt, "idle", crate::app_tests::idle);
    rt.frame(1.0);
}

#[test]
fn a_menu_item_takes_a_click_held_across_frames() {
    let mut rt = desk();
    step(&mut rt, "desk-tab-masks");
    step(&mut rt, "desk-mask-new");
    let id = masks_of(&rt)[0];
    click_held(&mut rt, &crate::desktop::keys::desk_mask_add(id));
    click_held(&mut rt, "desk-popup-item-bitmvk.mask.radial");
    let rec = rt.state.session.doc.rec().unwrap();
    let m = rec.find_mask_stack(id).unwrap();
    assert_eq!(m.mask.layers.len(), 1, "the held click picked the item");
    assert!(rt.state.desk.popup_request.is_none(), "the menu closed");
}

#[test]
fn a_hidden_mask_shows_its_eye_closed() {
    let mut rt = desk();
    step(&mut rt, "desk-tab-masks");
    step(&mut rt, "desk-mask-new");
    let id = masks_of(&rt)[0];
    let eye_says = |rt: &Rt, label: &str| {
        rt.accessibility_tree()
            .nodes
            .into_iter()
            .any(|(_, n)| n.label() == Some(label))
    };
    assert!(eye_says(&rt, "Hide this mask"));
    step(&mut rt, &crate::desktop::keys::desk_mask_eye(id));
    let rec = rt.state.session.doc.rec().unwrap();
    assert!(!rec.find_mask_stack(id).unwrap().enabled);
    assert!(
        eye_says(&rt, "Show this mask"),
        "the eye offers to show the hidden mask"
    );
}

fn secondary_click(rt: &mut Rt, key: &str) {
    rt.frame(0.0);
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("no element `{key}`"));
    rt.secondary_down(x, y);
    rt.secondary_up(x, y);
    rt.frame(1.0 / 60.0);
}

fn open_a_pending_tool_in_a_new_mask(rt: &mut Rt) -> crate::InstanceId {
    step(rt, "desk-tab-masks");
    step(rt, "desk-mask-new");
    let mask = masks_of(rt)[0];
    open_tone(rt);
    let pending = rt
        .state
        .session
        .doc
        .pending()
        .expect("the tool opens pending")
        .id();
    assert_eq!(
        rt.state
            .session
            .doc
            .find_pending(pending)
            .map(|p| p.place()),
        Some(crate::Place::Mask(mask))
    );
    mask
}

#[test]
fn deleting_the_open_mask_from_the_desktop_menu_drops_its_pending_tool_with_its_picks() {
    let mut rt = desk();
    let mask = open_a_pending_tool_in_a_new_mask(&mut rt);
    let pending = rt
        .state
        .session
        .doc
        .pending()
        .expect("the tool opens pending")
        .id();
    rt.state.session.picks.select_wheel(pending, "wheels", 2);
    secondary_click(&mut rt, &crate::desktop::keys::desk_mask(mask));
    choose(&mut rt, "delete");
    assert!(masks_of(&rt).is_empty());
    assert!(rt.state.session.doc.pending().is_none());
    assert_eq!(
        rt.state.session.picks.wheel_pick(pending, "wheels", 3),
        0,
        "its picks are forgotten"
    );
    rt.frame(1.0 / 60.0);
}

#[test]
fn the_pending_tools_record_follows_undo() {
    let mut rt = desk();
    open_a_pending_tool_in_a_new_mask(&mut rt);
    let pending = rt.state.open_tool_id().expect("the pending tool is open");
    press(&mut rt, Key::Command('z'), ctrl(false));
    settle(&mut rt, "idle", crate::app_tests::idle);
    assert!(masks_of(&rt).is_empty(), "undo takes back the mask");
    assert!(
        rt.state.session.doc.pending().is_none(),
        "its pending tool goes with it"
    );
    let eng = rt.state.engine.cloned().unwrap();
    assert_eq!(
        rt.state.session.doc.rec_with(pending, eng.registry()),
        rt.state.session.doc.rec()
    );
}

#[test]
fn letters_typed_into_a_focused_name_field_are_not_tab_shortcuts() {
    let mut rt = desk();
    rt.update(|s, _| crate::add_tool(s, &crate::ToolId::new("bitmvk.tone")));
    settle(&mut rt, "idle", crate::app_tests::idle);
    press(&mut rt, Key::Function(2), Mods::default());
    assert!(shown(&rt, crate::rename::keys::RENAME_INLINE));
    let before = tabs::Tab::of(&rt.state);
    for letter in ["r", "m", "j", "z"] {
        press(&mut rt, Key::Text(letter.into()), Mods::default());
    }
    assert_eq!(tabs::Tab::of(&rt.state), before, "no tab switched");
    assert!(
        shown(&rt, crate::rename::keys::RENAME_INLINE),
        "the field stays open"
    );
    assert!(
        rt.state.rename.typed().ends_with("rmjz"),
        "the field took the letters: {:?}",
        rt.state.rename.typed()
    );
}

#[test]
fn an_unavailable_control_has_one_look_on_the_desktop_and_the_phone() {
    let opacity_of = |rt: &Rt, key: &str| {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key))
            .map(|e| e.opacity)
            .expect(key)
    };
    let rt = desk();
    assert_eq!(
        opacity_of(&rt, "undo"),
        crate::UNAVAILABLE_OPACITY,
        "the desktop's undo with nothing to undo"
    );
    let phone = crate::app_tests::opened();
    assert_eq!(
        opacity_of(&phone, "undo"),
        crate::UNAVAILABLE_OPACITY,
        "the phone's undo with nothing to undo"
    );
}

#[test]
fn every_button_on_the_desktop_and_the_phone_has_a_key_and_a_label() {
    let unnamed = |rt: &Rt| -> Vec<String> {
        rt.elements()
            .into_iter()
            .filter(|e| e.role == "button" && !e.exiting)
            .filter(|e| e.key.is_none() || e.label.as_deref().is_none_or(str::is_empty))
            .map(|e| e.path)
            .collect()
    };
    let mut rt = desk();
    open_tone(&mut rt);
    assert_eq!(unnamed(&rt), Vec::<String>::new(), "desktop");
    let phone = crate::app_tests::opened();
    assert_eq!(unnamed(&phone), Vec::<String>::new(), "phone");
}

#[test]
fn a_frame_with_several_masks_names_them_once_and_a_second_frame_not_at_all() {
    use crate::test_seam::{Seen::MaskNamesComputed, count};
    let mut rt = desk();
    const MASKS: usize = 3;
    for _ in 0..MASKS {
        rt.update(|s, _| {
            crate::masks::create_empty_mask(s);
        });
    }
    settle(&mut rt, "the masks made", crate::app_tests::idle);
    let before = count(MaskNamesComputed);
    rt.update(|s, _| {
        crate::masks::create_empty_mask(s);
    });
    rt.frame(1.0 / 60.0);
    assert_eq!(masks_of(&rt).len(), MASKS + 1);
    assert_eq!(
        count(MaskNamesComputed),
        before + 1,
        "every row, title and panel of the frame reads one naming"
    );
    rt.update(|_, _| {});
    rt.frame(1.0 / 60.0);
    assert_eq!(
        count(MaskNamesComputed),
        before + 1,
        "a second frame reads the names it kept"
    );
}

#[test]
fn the_side_panels_list_history_and_shape_the_histogram_only_when_their_input_changes() {
    use crate::test_seam::{
        Seen::{DeskHistogramShaped, HistoryLabelsListed},
        count,
    };
    let mut rt = crate::app_tests::opened_then_switched_to((1440.0, 900.0), crate::Layout::Desktop);
    settle(&mut rt, "the look published", |s| {
        scopes::scopes(s).is_some() && crate::app_tests::idle(s)
    });
    rt.update(|_, _| {});
    rt.frame(1.0 / 60.0);
    assert!(
        count(HistoryLabelsListed) > 0 && count(DeskHistogramShaped) > 0,
        "both panels are shown"
    );
    let before = (count(HistoryLabelsListed), count(DeskHistogramShaped));
    rt.update(|_, _| {});
    rt.frame(1.0 / 60.0);
    assert_eq!(
        (count(HistoryLabelsListed), count(DeskHistogramShaped)),
        before,
        "a second frame reads what was kept"
    );
    rt.update(|s, _| {
        crate::masks::create_empty_mask(s);
    });
    settle(&mut rt, "the mask made", crate::app_tests::idle);
    assert!(
        count(HistoryLabelsListed) > before.0,
        "a new step lists the history again"
    );
}

#[test]
fn a_side_section_closes_and_opens_from_its_head_and_remembers_it_by_its_id() {
    let mut rt = desk();
    assert!(
        shown(&rt, crate::desktop::keys::DESK_HISTORY_LIST),
        "history starts open"
    );
    tap(&mut rt, "desk-section-history-head");
    assert!(!shown(&rt, crate::desktop::keys::DESK_HISTORY_LIST));
    assert_eq!(
        rt.state
            .desk
            .sections_open
            .get(&crate::desktop::SectionId::History),
        Some(&false)
    );
    assert!(
        shown(&rt, crate::desktop::keys::DESK_STACK_LIST),
        "the other sections stay as they were"
    );
    tap(&mut rt, "desk-section-history-head");
    assert!(shown(&rt, crate::desktop::keys::DESK_HISTORY_LIST));
}

#[test]
fn scrolling_the_desktop_stack_list_does_not_rebuild_the_view_for_the_name_rows_it_moves() {
    use crate::test_seam::{Seen::ViewBuilt, count};
    let mut rt = desk();
    rt.update(|s, _| crate::add_tool(s, &ToolId::new("bitmvk.tone")));
    let first = rt
        .state
        .open_committed_tool()
        .expect("the first tool is open");
    for _ in 0..24 {
        rt.update(|s, _| crate::add_tool(s, &ToolId::new("bitmvk.tone")));
    }
    settle(&mut rt, "the tools are in", crate::app_tests::idle);
    rt.frame(1.0);
    let list = crate::app_tests::element_rect(&rt, "desk-left-scroll");
    let (x, y) = (list[0] + list[2] * 0.5, list[1] + list[3] * 0.5);
    let row_before =
        crate::app_tests::element_rect(&rt, &crate::desktop::keys::desk_entry_name(first));
    let before = count(ViewBuilt);
    for _ in 0..20 {
        rt.wheel_xy(x, y, 0.0, -12.0);
        rt.frame(1.0 / 60.0);
    }
    let row_after =
        crate::app_tests::element_rect(&rt, &crate::desktop::keys::desk_entry_name(first));
    assert!(
        row_after[1] < row_before[1],
        "the list scrolled: {row_before:?} -> {row_after:?}"
    );
    assert!(
        count(ViewBuilt) - before <= 2,
        "{} view builds over 20 scrolled frames",
        count(ViewBuilt) - before
    );
}

#[test]
fn a_tool_with_crop_controls_whose_id_sorts_first_crops_on_the_stage_but_does_not_take_the_geometry_tab()
 {
    let mut rt = desk();
    let mut second = crate::app_tests::builtin_variant("bitmvk.geometry");
    second.id = ToolId::new("aaa.second_geometry");
    rt.update(|s, _| {
        s.engine
            .put(crate::app_tests::keyed_engine_with(vec![second]))
    });
    rt.frame(0.0);
    assert_eq!(
        crate::editor::cropping_tool_id(&rt.state),
        Some(ToolId::new("bitmvk.geometry")),
        "the built-in stays the cropping tool"
    );
    rt.update(|s, _| crate::add_tool(s, &ToolId::new("aaa.second_geometry")));
    settle(
        &mut rt,
        "the second crop tool is in",
        crate::app_tests::idle,
    );
    let open = rt
        .state
        .open_committed_tool()
        .expect("the second crop tool is open");
    let (cropping, _) = crate::stage::the_open_crop_tool(&rt.state)
        .expect("its crop controls give it the crop view");
    assert_eq!(cropping, open);
    assert_eq!(tabs::Tab::of(&rt.state), tabs::Tab::Edit);
}

#[test]
fn the_geometry_tab_and_the_phones_crop_view_name_the_same_open_crop_tool() {
    let mut rt = desk();
    tap(&mut rt, "desk-tab-geometry");
    settle(&mut rt, "idle", crate::app_tests::idle);
    assert_eq!(tabs::Tab::of(&rt.state), tabs::Tab::Geometry);
    let (open, _) = crate::stage::the_open_crop_tool(&rt.state).expect("the crop tool is open");
    assert_eq!(
        crate::crop_view(&rt.state),
        Some(crate::CropView::Crop(open)),
        "the stage crops with the tool the tab opened"
    );
    tap(&mut rt, "desk-tab-edit");
    settle(&mut rt, "idle", crate::app_tests::idle);
    assert!(crate::stage::the_open_crop_tool(&rt.state).is_none());
    assert_eq!(
        (tabs::Tab::of(&rt.state), crate::crop_view(&rt.state)),
        (tabs::Tab::Edit, None)
    );
}

fn height_of(rt: &Rt, key: &str) -> f32 {
    crate::app_tests::element_rect(rt, key)[3]
}

fn frames(rt: &mut Rt, seconds: f32) {
    for _ in 0..(seconds * 60.0).round() as usize {
        rt.frame(1.0 / 60.0);
    }
}

#[test]
fn a_desktop_tool_folds_open_and_shut_within_a_quarter_second() {
    let mut rt = desk();
    let tool = "desk-tool-bitmvk.tone";
    let closed_h = height_of(&rt, tool);
    open_tone(&mut rt);
    let open_h = height_of(&rt, tool);
    tap(&mut rt, "desk-add-bitmvk.tone");
    settle(&mut rt, "idle", crate::app_tests::idle);
    rt.frame(1.0);

    tap(&mut rt, "desk-add-bitmvk.tone");
    frames(&mut rt, 0.25);
    assert!(
        (height_of(&rt, tool) - open_h).abs() < 1.0,
        "open by a quarter second: {} of {open_h}",
        height_of(&rt, tool)
    );
    tap(&mut rt, "desk-add-bitmvk.tone");
    frames(&mut rt, 0.25);
    assert!(
        (height_of(&rt, tool) - closed_h).abs() < 1.0,
        "shut by a quarter second: {} of {closed_h}",
        height_of(&rt, tool)
    );
}

#[test]
fn desktop_folds_glide_on_a_short_spring_behind_a_hard_edge() {
    let spec = fold::stack();
    assert!(spec.spring.duration < rune::GROWTH.duration, "{spec:?}");
    assert_eq!(spec.edge.mask_max, 0.0, "no feathered wipe");
    assert!(spec.edge.clip, "the folding row clips at its edge");
}

fn add_second_tone(rt: &mut Rt) -> (crate::InstanceId, crate::InstanceId) {
    let tone = crate::ToolId::new("bitmvk.tone");
    rt.update(|s, _| crate::add_tool(s, &tone));
    settle(rt, "idle", crate::app_tests::idle);
    let first = rt.state.open_committed_tool().expect("tone is open");
    tap(rt, &crate::tool_panel::keys::add_instance(first));
    settle(rt, "idle", crate::app_tests::idle);
    rt.frame(1.0);
    let second = rt
        .state
        .open_committed_tool()
        .expect("the new tone is open");
    assert_ne!(first, second);
    (first, second)
}

fn no_scrim(rt: &Rt, key: &str) -> bool {
    let scrim = format!("{key}-scrim");
    !rt.elements()
        .iter()
        .any(|e| e.key.as_deref() == Some(scrim.as_str()))
}

#[test]
fn the_desktop_instance_switcher_drops_down_under_its_button_and_switches() {
    let mut rt = desk();
    let (first, second) = add_second_tone(&mut rt);
    let dropdown = crate::tool_panel::keys::instance_dropdown(&"bitmvk.tone");
    step(&mut rt, &dropdown);
    assert!(rt.state.instance_menu);
    let menu = crate::tool_panel::keys::INSTANCE_MENU;
    assert!(no_scrim(&rt, menu), "nothing dims the editor");
    crate::app_tests::hangs_below(&rt, menu, &dropdown, crate::app_tests::LinesUp::End);
    assert_eq!(
        height_of(&rt, &crate::tool_panel::keys::instance_option(first)),
        crate::dropdown::ROW_H
    );
    assert!(shown(&rt, &crate::tool_panel::keys::instance_delete(first)));
    step(&mut rt, &crate::tool_panel::keys::instance_option(first));
    assert_eq!(rt.state.open_committed_tool(), Some(first));
    assert!(!rt.state.instance_menu, "picking closes it");

    step(&mut rt, &dropdown);
    press(&mut rt, Key::Escape, Mods::default());
    assert!(!rt.state.instance_menu, "Escape closes it");
    assert_eq!(rt.state.open_committed_tool(), Some(first));

    step(&mut rt, &dropdown);
    let [x, y, _, h] = crate::app_tests::element_rect(&rt, crate::desktop::keys::DESK_TOOL_LIST);
    rt.pointer_down(x + 4.0, y + h + 40.0);
    rt.pointer_up(x + 4.0, y + h + 40.0);
    settle(&mut rt, "idle", crate::app_tests::idle);
    assert!(!rt.state.instance_menu, "a click outside closes it");
    assert!(
        rt.state.find_instance(second).is_some(),
        "and does nothing else"
    );
}

const TONE: &str = "bitmvk.tone";
const PRESENCE: &str = "bitmvk.presence";
const CURVES: &str = "bitmvk.tone_curve";

fn press_head(rt: &mut Rt, tool: &str) {
    tap(rt, &format!("desk-add-{tool}"));
    settle(rt, "idle", crate::app_tests::idle);
    rt.frame(1.0);
}

fn unfolded(rt: &Rt, tool: &str) -> bool {
    shown(rt, &format!("desk-open-{tool}"))
}

fn instance_in(rt: &Rt, tool: &str) -> crate::InstanceId {
    tool_list::instance_shown_for(&rt.state, &crate::ToolId::new(tool))
        .unwrap_or_else(|| panic!("{tool} shows an instance"))
}

fn set_contrast(rt: &mut Rt, id: crate::InstanceId, to: f32) {
    let contrast = param_path!("tone.contrast");
    rt.update(|s, _| crate::set_param(s, id, contrast, to, crate::Progress::Completed));
    settle(rt, "idle", crate::app_tests::idle);
    rt.frame(1.0);
}

fn contrast_of(rt: &Rt, id: crate::InstanceId) -> Option<f32> {
    crate::params::current_scalar(&rt.state, id, param_path!("tone.contrast"))
}

#[test]
fn each_tool_section_opens_and_folds_without_touching_the_others() {
    let mut rt = desk();
    for tool in [TONE, PRESENCE, CURVES] {
        press_head(&mut rt, tool);
    }
    assert!(unfolded(&rt, TONE) && unfolded(&rt, PRESENCE) && unfolded(&rt, CURVES));
    press_head(&mut rt, PRESENCE);
    assert!(unfolded(&rt, TONE) && !unfolded(&rt, PRESENCE) && unfolded(&rt, CURVES));
    press_head(&mut rt, CURVES);
    assert!(unfolded(&rt, TONE) && !unfolded(&rt, CURVES));
    assert_eq!(stack_len(&rt), 0, "opening and folding adds no tool");
}

#[test]
fn dragging_a_slider_in_an_unused_section_beside_the_active_one_adds_that_tool() {
    let mut rt = desk();
    press_head(&mut rt, TONE);
    press_head(&mut rt, PRESENCE);
    let (tone, presence) = (instance_in(&rt, TONE), instance_in(&rt, PRESENCE));
    assert_eq!(rt.state.open_tool_id(), Some(presence));
    let key = crate::param_key(tone, param_path!("tone.contrast"));
    let track = crate::app_tests::element_rect(&rt, &key);
    let (x, y) = (track[0] + track[2] * 0.5, track[1] + track[3] * 0.5);
    rt.pointer_down(x, y);
    for i in 1..=6 {
        rt.pointer_move(x + 8.0 * i as f32, y);
        rt.frame(1.0 / 60.0);
    }
    rt.pointer_up(x + 48.0, y);
    settle(&mut rt, "idle", crate::app_tests::idle);
    rt.frame(1.0);
    assert!(contrast_of(&rt, tone).expect("tone keeps its instance") > 0.0);
    assert_eq!(stack_len(&rt), 1, "only the tool that was edited is added");
    assert_eq!(
        rt.state.open_committed_tool(),
        Some(tone),
        "the tool last edited is the one shortcuts act on"
    );
    assert!(unfolded(&rt, TONE) && unfolded(&rt, PRESENCE));
    assert_eq!(instance_in(&rt, PRESENCE), presence);
}

#[test]
fn undo_and_redo_of_a_section_beside_the_active_one_leave_every_section_open() {
    let mut rt = desk();
    press_head(&mut rt, TONE);
    let tone = instance_in(&rt, TONE);
    set_contrast(&mut rt, tone, 0.5);
    press_head(&mut rt, PRESENCE);
    press(&mut rt, Key::Command('z'), ctrl(false));
    settle(&mut rt, "idle", crate::app_tests::idle);
    assert_eq!(stack_len(&rt), 0);
    assert!(unfolded(&rt, TONE) && unfolded(&rt, PRESENCE));
    assert_eq!(contrast_of(&rt, instance_in(&rt, TONE)), Some(0.0));
    press(&mut rt, Key::Command('z'), ctrl(true));
    settle(&mut rt, "idle", crate::app_tests::idle);
    assert_eq!(
        instance_in(&rt, TONE),
        tone,
        "redo shows the tool it restored"
    );
    assert_eq!(contrast_of(&rt, tone), Some(0.5));
    assert!(unfolded(&rt, TONE) && unfolded(&rt, PRESENCE));
}

#[test]
fn escape_folds_only_the_active_section() {
    let mut rt = desk();
    press_head(&mut rt, TONE);
    press_head(&mut rt, PRESENCE);
    press(&mut rt, Key::Escape, Mods::default());
    assert!(unfolded(&rt, TONE) && !unfolded(&rt, PRESENCE));
    assert_eq!(rt.state.lib.screen(), crate::library_ui::Screen::Editor);
}

#[test]
fn the_edit_tab_and_mask_adjustments_each_remember_their_own_sections() {
    let mut rt = desk();
    press_head(&mut rt, TONE);
    step(&mut rt, "desk-tab-masks");
    step(&mut rt, "desk-mask-new");
    assert!(!unfolded(&rt, TONE), "the mask's Tone was never opened");
    press_head(&mut rt, PRESENCE);
    step(&mut rt, "desk-mask-new");
    assert!(
        unfolded(&rt, PRESENCE),
        "another mask keeps the section open"
    );
    let presence = instance_in(&rt, PRESENCE);
    let open_mask = rt.state.masks.open_mask().expect("the new mask is open");
    let pending = rt.state.session.doc.find_pending(presence);
    assert_eq!(
        pending.map(|p| p.place()),
        Some(crate::Place::Mask(open_mask)),
        "and edits the mask that is open"
    );
    step(&mut rt, "desk-tab-edit");
    assert!(unfolded(&rt, TONE) && !unfolded(&rt, PRESENCE));
}

#[test]
fn a_mask_part_stays_open_while_tool_sections_open_and_are_edited() {
    let mut rt = desk();
    step(&mut rt, "desk-tab-masks");
    step(&mut rt, "desk-mask-new");
    let mask = masks_of(&rt)[0];
    click_held(&mut rt, &crate::desktop::keys::desk_mask_add(mask));
    click_held(&mut rt, "desk-popup-item-bitmvk.mask.radial");
    settle(&mut rt, "idle", crate::app_tests::idle);
    let part = rt.state.masks.open_layer().expect("the new part is open");
    press_head(&mut rt, TONE);
    assert!(unfolded(&rt, TONE));
    assert_eq!(rt.state.masks.open_layer(), Some(part));
    let tone = instance_in(&rt, TONE);
    set_contrast(&mut rt, tone, 0.5);
    assert_eq!(contrast_of(&rt, tone), Some(0.5));
    assert_eq!(rt.state.masks.open_layer(), Some(part));
}

#[test]
fn the_instance_switcher_of_a_section_beside_the_active_one_switches_that_section() {
    let mut rt = desk();
    let (first, second) = add_second_tone(&mut rt);
    press_head(&mut rt, PRESENCE);
    assert_eq!(instance_in(&rt, TONE), second);
    step(&mut rt, &crate::tool_panel::keys::instance_dropdown(&TONE));
    step(&mut rt, &crate::tool_panel::keys::instance_option(first));
    assert_eq!(instance_in(&rt, TONE), first);
    press_head(&mut rt, CURVES);
    assert_eq!(instance_in(&rt, TONE), first, "it keeps the one picked");
    assert!(unfolded(&rt, TONE) && unfolded(&rt, PRESENCE));
}

#[test]
fn a_curve_section_beside_the_active_one_gets_its_histogram() {
    let mut rt = desk();
    press_head(&mut rt, CURVES);
    press_head(&mut rt, TONE);
    let (curves, tone) = (instance_in(&rt, CURVES), instance_in(&rt, TONE));
    let drawn = |rt: &Rt| rt.state.curve_histogram_for(curves).cloned();
    let before = drawn(&rt).expect("the open curves have a histogram");
    set_contrast(&mut rt, tone, 0.8);
    let after = drawn(&rt).expect("it is still there");
    assert!(
        !std::sync::Arc::ptr_eq(&before, &after),
        "it follows an edit made below it"
    );
}

#[test]
fn deleting_the_tool_of_an_open_section_leaves_the_section_open_and_unused() {
    let mut rt = desk();
    press_head(&mut rt, TONE);
    let tone = instance_in(&rt, TONE);
    set_contrast(&mut rt, tone, 0.5);
    press_head(&mut rt, PRESENCE);
    rt.update(|s, _| crate::remove_entry(s, tone));
    settle(&mut rt, "idle", crate::app_tests::idle);
    rt.frame(1.0);
    assert!(unfolded(&rt, TONE) && unfolded(&rt, PRESENCE));
    assert_eq!(contrast_of(&rt, instance_in(&rt, TONE)), Some(0.0));
    assert_eq!(stack_len(&rt), 0);
}

fn desk_with_a_raw() -> Rt {
    let mut rt = desk();
    crate::app_tests::open_via(&mut rt, "raw.dng", crate::app_tests::synthetic_dng(96, 64));
    settle(&mut rt, "raw open", |s| {
        s.has_preview && crate::app_tests::idle(s)
    });
    rt.frame(1.0);
    rt
}

const RAW_HEAD: &str = "desk-add-raw";

#[test]
fn a_photo_opens_with_every_tool_folded_and_the_side_sections_as_they_were() {
    let mut rt = desk_with_a_raw();
    tap(&mut rt, "desk-section-history-head");
    press_head(&mut rt, TONE);
    press_head(&mut rt, PRESENCE);
    for head in [RAW_HEAD, "desk-add-presets"] {
        tap(&mut rt, head);
    }
    assert!(unfolded(&rt, TONE) && unfolded(&rt, PRESENCE));
    assert!(SectionId::Raw.is_open(&rt.state) && SectionId::Presets.is_open(&rt.state));
    let first = rt.state.session.photo.key.clone();
    crate::app_tests::open_via(&mut rt, "next.dng", crate::app_tests::synthetic_dng(64, 96));
    settle(&mut rt, "the next photo is open", |s| {
        s.session.photo.key != first && s.has_preview && crate::app_tests::idle(s)
    });
    rt.frame(1.0);
    assert!(!unfolded(&rt, TONE) && !unfolded(&rt, PRESENCE));
    assert!(!SectionId::Raw.is_open(&rt.state) && !SectionId::Presets.is_open(&rt.state));
    assert_eq!(rt.state.open_tool_id(), None);
    assert!(!SectionId::History.is_open(&rt.state));
}

fn raw_block(rt: &Rt) -> &prism_core::edit::RawBlock {
    rt.state.session.doc.rec().unwrap().raw().unwrap()
}

#[test]
fn raw_is_the_first_tool_of_a_raw_photo_and_no_tool_of_a_picture() {
    assert!(!shown(&desk(), RAW_HEAD));
    let rt = desk_with_a_raw();
    let top = |key: &str| crate::app_tests::element_rect(&rt, key)[1];
    assert!(top(RAW_HEAD) < top("desk-add-presets"));
}

#[test]
fn the_raw_section_opens_from_its_head_and_from_the_stack() {
    let mut rt = desk_with_a_raw();
    tap(&mut rt, RAW_HEAD);
    assert!(shown(&rt, crate::desktop::keys::DESK_OPEN_RAW));
    tap(&mut rt, RAW_HEAD);
    rt.frame(1.0);
    assert!(!SectionId::Raw.is_open(&rt.state));
    press(&mut rt, Key::Text("r".into()), Mods::default());
    tap(&mut rt, "desk-entry-raw");
    assert_eq!(tabs::Tab::of(&rt.state), tabs::Tab::Edit);
    assert!(shown(&rt, crate::desktop::keys::DESK_OPEN_RAW));
    assert!(
        !shown(&rt, crate::desktop::keys::DESK_OPEN_PANEL),
        "the phone's raw panel is not shown beside it"
    );
}

#[test]
fn the_raw_section_picks_the_demosaic_from_a_dropdown() {
    let mut rt = desk_with_a_raw();
    tap(&mut rt, RAW_HEAD);
    tap(&mut rt, crate::option_dropdown::keys::DEMOSAIC);
    let bilinear = ToolId::new("bitmvk.demosaic.bilinear");
    assert_ne!(raw_block(&rt).demosaic.tool(), &bilinear);
    let option = crate::option_dropdown::keys::option_of(
        &crate::option_dropdown::OptionsOf::TheDemosaic,
        &bilinear,
    );
    frames(&mut rt, 0.5);
    let heights = |key: &str| crate::app_tests::element_rect(&rt, key)[3];
    let options = 3.0 * heights(&option);
    assert!(
        heights(crate::option_dropdown::keys::MENU) < options + heights(&option),
        "the list is as tall as its options"
    );
    tap(&mut rt, &option);
    settle(&mut rt, "developed again", crate::app_tests::idle);
    assert_eq!(raw_block(&rt).demosaic.tool(), &bilinear);
    assert!(rt.state.open_options.is_none(), "a pick closes the list");
}

#[test]
fn raw_noise_reduction_slides_beside_an_open_tool_and_leaves_both_open() {
    let mut rt = desk_with_a_raw();
    tap(&mut rt, RAW_HEAD);
    let noise_reduction = raw_block(&rt).tools[0].id();
    let strength = param_path!("strength");
    let before = crate::current_scalar(&rt.state, noise_reduction, strength).unwrap();
    open_tone(&mut rt);
    let key = crate::param_key(noise_reduction, strength);
    let (x, y) = rt.find(&key).expect("the slider is shown");
    rt.pointer_down(x, y);
    rt.pointer_move(x + 40.0, y);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(x + 40.0, y);
    settle(&mut rt, "slid", crate::app_tests::idle);
    let after = crate::current_scalar(&rt.state, noise_reduction, strength).unwrap();
    assert!(after > before, "{before} became {after}");
    assert!(unfolded(&rt, "bitmvk.tone"));
    assert!(SectionId::Raw.is_open(&rt.state));
}

#[test]
fn lens_profiles_unfold_inside_the_raw_section() {
    let mut rt = desk_with_a_raw();
    tap(&mut rt, RAW_HEAD);
    frames(&mut rt, 0.5);
    assert!(shown(&rt, crate::raw_panel::keys::ADD_LENS_PROFILE));
    tap(&mut rt, crate::raw_panel::keys::RAW_LENS_PROFILES);
    frames(&mut rt, 0.5);
    assert!(shown(&rt, crate::raw_panel::keys::LENS_PROFILES_EMPTY));
    assert!(shown(&rt, crate::raw_panel::keys::RAW_VIGNETTE));
}

#[test]
fn a_wheel_nudge_leaves_alone_a_value_that_undo_or_typing_set_since() {
    let mut rt = desk();
    open_tone(&mut rt);
    let crate::PanelView::Tool(id) = crate::panel_view(&rt.state) else {
        panic!("Tone opens")
    };
    let path = param_path!("tone.contrast");
    let slider = crate::param_key(id, path);
    let contrast = |rt: &Rt| crate::current_scalar(&rt.state, id, path).unwrap();
    let type_in = |rt: &mut Rt, value: &str| {
        tap(rt, &crate::widgets::keys::value(&slider));
        crate::app_tests::type_value(rt, value);
        rt.key(KeyEvent::from(Key::Enter));
        rt.frame(1.0 / 60.0);
    };
    let wheel = |rt: &mut Rt| {
        let (x, y) = rt.find(&slider).unwrap();
        rt.wheel_xy(x, y, 0.0, 100.0);
        rt.frame(1.0 / 60.0);
    };
    let wait_out_the_nudge = |rt: &mut Rt| {
        for _ in 0..60 {
            rt.frame(1.0 / 60.0);
        }
        settle(rt, "idle", crate::app_tests::idle);
    };
    type_in(&mut rt, "25.375");
    wait_out_the_nudge(&mut rt);
    wheel(&mut rt);
    assert_ne!(contrast(&rt), 25.375);
    rt.update(crate::editor::undo);
    assert_eq!(contrast(&rt), 25.375);
    wait_out_the_nudge(&mut rt);
    assert_eq!(contrast(&rt), 25.375, "undone");

    wheel(&mut rt);
    type_in(&mut rt, "31.625");
    assert_eq!(contrast(&rt), 31.625);
    wait_out_the_nudge(&mut rt);
    assert_eq!(contrast(&rt), 31.625, "typed");
}
