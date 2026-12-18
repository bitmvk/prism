use super::*;
use crate::app_tests::{element_rect, idle, opened_then_switched_to, settle, tap};
use prism_core::geom::{Pt, Rect};
use prism_core::param_path;
use rune::Runtime;

type Rt = Runtime<State>;

const LANDSCAPE: (f32, f32) = (1210.0, 834.0);
const PORTRAIT: (f32, f32) = (834.0, 1210.0);
const ORIENTATIONS: [(f32, f32); 2] = [LANDSCAPE, PORTRAIT];
const NARROW_SPLIT_VIEW: (f32, f32) = (375.0, 1000.0);
const SMALLEST_FINGER_TARGET: f32 = 44.0;

fn photo_open_at(size: (f32, f32)) -> Rt {
    let mut rt = opened_then_switched_to(size, Layout::Tablet);
    rt.frame(1.0);
    close_everything(&mut rt);
    rt
}

fn close_everything(rt: &mut Rt) {
    rt.update(|s, _| close_the_drawer(s));
    at_rest(rt);
}

fn at_rest(rt: &mut Rt) {
    settle(rt, "idle", idle);
    rt.frame(1.0);
    rt.frame(1.0);
}

fn press(rt: &mut Rt, key: &str) {
    tap(rt, key);
    at_rest(rt);
}

fn press_group(rt: &mut Rt, group: ToolGroup) {
    press(rt, &keys::group(group));
}

fn shown(rt: &Rt, key: &str) -> bool {
    rt.elements()
        .into_iter()
        .any(|e| e.key.as_deref() == Some(key) && !e.exiting)
}

fn photo_rect(rt: &Rt) -> [f32; 4] {
    let photos = crate::app_tests::drawn_photos(rt);
    let ([x0, y0, x1, y1], _) = photos.first().expect("a photo is drawn");
    [*x0, *y0, *x1, *y1].map(|px| px / rt.env().scale)
}

fn overlap(a: [f32; 4], b: [f32; 4]) -> bool {
    a[0] < b[0] + b[2] && b[0] < a[0] + a[2] && a[1] < b[1] + b[3] && b[1] < a[1] + a[3]
}

fn rail_keys(size: (f32, f32)) -> Vec<&'static str> {
    let mut rails = vec![keys::BACK_RAIL, keys::HISTORY_RAIL, keys::TOOL_RAIL];
    if size.0 > size.1 {
        rails.push(keys::EXPORT_RAIL);
    }
    rails
}

#[test]
fn every_offered_tool_is_in_the_group_of_its_category_or_under_all_tools() {
    let rt = photo_open_at(LANDSCAPE);
    let eng = rt.state.engine.get().unwrap();
    for group in ToolGroup::ALL {
        assert!(
            !group.tools(&rt.state, eng).is_empty(),
            "{group:?} has no tool to open"
        );
    }
    for cell in crate::tool_row::offered(&rt.state, eng) {
        let crate::tool_row::Cell::Tool(def) = cell else {
            continue;
        };
        if ToolGroup::of(def).is_none() {
            assert!(
                matches!(def.category, None | Some(Category::Masking)),
                "{} is in no group",
                def.id
            );
        }
    }
}

#[test]
fn a_group_opens_one_panel_and_the_same_tap_closes_it() {
    for size in ORIENTATIONS {
        let mut rt = photo_open_at(size);
        assert!(!shown(&rt, keys::DRAWER));
        for group in ToolGroup::ALL {
            press_group(&mut rt, group);
            assert_eq!(Drawer::of(&rt.state), Some(Drawer::Tool(Some(group))));
            assert!(shown(&rt, keys::DRAWER));
        }
        press_group(&mut rt, ToolGroup::Effects);
        assert_eq!(Drawer::of(&rt.state), None);
        assert!(!shown(&rt, keys::DRAWER));
    }
}

#[test]
fn every_drawer_replaces_the_one_before_it() {
    let mut rt = photo_open_at(LANDSCAPE);
    for (key, drawer) in [
        (keys::LAYERS, Drawer::Layers),
        (keys::MASKS, Drawer::Masks),
        (keys::ALL_TOOLS, Drawer::AllTools),
        ("export", Drawer::Export),
        (keys::LAYERS, Drawer::Layers),
    ] {
        press(&mut rt, key);
        assert_eq!(Drawer::of(&rt.state), Some(drawer));
    }
    press(&mut rt, keys::LAYERS);
    assert_eq!(Drawer::of(&rt.state), None);
}

#[test]
fn a_group_reopens_the_tool_it_last_showed() {
    let mut rt = photo_open_at(LANDSCAPE);
    press_group(&mut rt, ToolGroup::Light);
    let eng = rt.state.engine.get().unwrap();
    let second = ToolGroup::Light.tools(&rt.state, eng)[1].id.clone();
    press(&mut rt, &keys::tool_chip(&second));
    press_group(&mut rt, ToolGroup::Light);
    press_group(&mut rt, ToolGroup::Light);
    let PanelView::Tool(open) = panel_view(&rt.state) else {
        panic!("no tool is open");
    };
    assert_eq!(rt.state.find_instance(open).unwrap().tool(), &second);
}

#[test]
fn the_photo_stays_clear_of_the_rails_and_the_drawer_in_every_group() {
    for size in ORIENTATIONS {
        let mut rt = photo_open_at(size);
        for group in ToolGroup::ALL {
            press_group(&mut rt, group);
            let [x, y, w, h] = photo_rect(&rt);
            assert!(w > 0.0 && h > 0.0);
            for key in rail_keys(size).into_iter().chain([keys::DRAWER]) {
                let floating = element_rect(&rt, key);
                assert!(
                    !overlap([x + 1.0, y + 1.0, w - 2.0, h - 2.0], floating),
                    "in {group:?} `{key}` at {floating:?} covers the photo at {:?}",
                    [x, y, w, h]
                );
            }
        }
    }
}

#[test]
fn a_crop_is_framed_in_the_room_the_controls_leave() {
    let left_over = Rect::new(Pt::new(0.1, 0.2), Pt::new(0.5, 0.5));
    for size in ORIENTATIONS {
        let mut rt = photo_open_at(size);
        press_group(&mut rt, ToolGroup::Crop);
        let PanelView::Tool(id) = panel_view(&rt.state) else {
            panic!("no tool is open");
        };
        rt.update(|s, _| {
            let set = |s: &mut State, path: &ParamPath, value| {
                crate::set_param_value(s, id, path, value, Progress::Completed)
            };
            set(
                s,
                param_path!("crop.aspect"),
                ParamValue::Enum("free".into()),
            );
            set(s, param_path!("crop.rect"), ParamValue::Rect(left_over));
        });
        at_rest(&mut rt);
        let zoom = rt.state.zoom();
        let stage = zoom.stage_size();
        let photo = zoom.image_rect(stage, rt.state.preview_aspect());
        let room = zoom.open_room(stage);
        let left = photo.origin.x + left_over.min.x * photo.size.width;
        let right = photo.origin.x + left_over.max.x * photo.size.width;
        assert!(zoom.is_zoomed(), "the crop fills its room");
        assert!(
            left >= room.origin.x - 1.0 && right <= room.origin.x + room.size.width + 1.0,
            "the crop from {left} to {right} leaves {room:?}"
        );
    }
}

#[test]
fn a_closed_drawer_gives_its_room_back_to_the_photo() {
    for size in ORIENTATIONS {
        let mut rt = photo_open_at(size);
        let room = |rt: &Rt| {
            let covers = covers(&rt.state);
            (size.0 - covers.left - covers.right) * (size.1 - covers.top - covers.bottom)
        };
        let closed = room(&rt);
        press(&mut rt, keys::ALL_TOOLS);
        assert!(room(&rt) < closed);
        press(&mut rt, keys::ALL_TOOLS);
        assert_eq!(room(&rt), closed);
    }
}

#[test]
fn tapping_the_photo_hides_every_control_and_tapping_again_brings_them_back() {
    let mut rt = photo_open_at(LANDSCAPE);
    let tap_the_photo = |rt: &mut Rt| {
        let at = (LANDSCAPE.0 * 0.5, LANDSCAPE.1 * 0.5);
        rt.pointer_down(at.0, at.1);
        rt.pointer_up(at.0, at.1);
        rt.frame(1.0);
        at_rest(rt);
    };
    tap_the_photo(&mut rt);
    for key in rail_keys(LANDSCAPE) {
        assert!(!shown(&rt, key), "`{key}` is still shown");
    }
    tap_the_photo(&mut rt);
    for key in rail_keys(LANDSCAPE) {
        assert!(shown(&rt, key), "`{key}` did not come back");
    }
}

#[test]
fn a_press_on_a_panel_never_reaches_the_photo_behind_it() {
    let mut rt = photo_open_at(LANDSCAPE);
    press(&mut rt, keys::LAYERS);
    let [x, y, w, _] = element_rect(&rt, keys::DRAWER);
    rt.pointer_down(x + w * 0.5, y + 3.0);
    rt.pointer_up(x + w * 0.5, y + 3.0);
    at_rest(&mut rt);
    assert!(!rt.state.session.stage.chrome_hidden);
    assert!(shown(&rt, keys::DRAWER));
}

#[test]
fn layers_hold_the_stack_the_history_and_every_scope_channel() {
    for size in ORIENTATIONS {
        let mut rt = photo_open_at(size);
        press(&mut rt, keys::LAYERS);
        for key in ["desk-section-stack", "desk-section-history"] {
            assert!(rt.find(key).is_some(), "no `{key}`");
        }
        let panel = element_rect(&rt, keys::DRAWER);
        let blue = element_rect(&rt, "desk-scope-channel-blue");
        assert!(blue[0] + blue[2] <= panel[0] + panel[2] - SIDE_PAD + 0.5);
    }
}

#[test]
fn every_floating_panel_stays_on_screen() {
    for size in [LANDSCAPE, PORTRAIT, NARROW_SPLIT_VIEW] {
        let mut rt = photo_open_at(size);
        for opener in [
            keys::group(ToolGroup::Light).as_str(),
            keys::LAYERS,
            "export",
        ] {
            close_everything(&mut rt);
            press(&mut rt, opener);
            for key in rail_keys(size).into_iter().chain([keys::DRAWER]) {
                let [x, y, w, h] = element_rect(&rt, key);
                assert!(
                    x >= 0.0 && y >= 0.0 && x + w <= size.0 + 0.5 && y + h <= size.1 + 0.5,
                    "`{key}` at {:?} leaves a {size:?} window after `{opener}`",
                    [x, y, w, h]
                );
            }
        }
    }
}

#[test]
fn every_rail_button_fits_a_finger() {
    let rt = photo_open_at(LANDSCAPE);
    let groups = ToolGroup::ALL.map(keys::group);
    let fixed = [
        "library",
        "undo",
        "redo",
        "export",
        keys::LAYERS,
        keys::MASKS,
        keys::ALL_TOOLS,
    ];
    for key in groups.iter().map(String::as_str).chain(fixed) {
        let [_, _, w, h] = element_rect(&rt, key);
        assert!(
            w >= SMALLEST_FINGER_TARGET && h >= SMALLEST_FINGER_TARGET,
            "`{key}` is {w} by {h}"
        );
    }
}
