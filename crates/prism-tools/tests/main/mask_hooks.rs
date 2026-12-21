use crate::common;

use common::*;
use prism_core::Params;
use prism_core::geom::Pt;
use prism_core::params::{ParamValue, Stroke, StrokePoint};
use prism_core::tool::Caller;
use prism_core::tool::{Handle, HandleShape, Phase, ReachPx, StrokeEvent, ToolDef};

fn mask_tool(id: &str) -> ToolDef {
    common::builtin_variant(id)
}

fn feather_reach(def: &ToolDef, radius: f32, scale: f32) -> u32 {
    let ReachPx { x, y } = def
        .reach(
            Caller::Plan,
            &def.default_params().with("radius", radius),
            &hook_ctx(scale),
        )
        .unwrap();
    assert_eq!(x, y, "a feather reaches as far across as down");
    x
}

#[test]
fn a_feather_reaches_three_sigma_and_pads_three_coarse_steps_once_it_blurs_on_a_coarser_grid() {
    let def = mask_tool("bitmvk.mask.feather");
    for (radius, scale, reach) in [
        (0.0, 1.0, 2),
        (10.5, 0.25, 6),
        (15.99, 1.0, 26),
        (16.0, 1.0, 32),
        (31.99, 1.0, 56),
        (32.0, 1.0, 62),
        (100.0, 0.5, 89),
        (200.0, 4.0, 1226),
    ] {
        assert_eq!(
            feather_reach(&def, radius, scale),
            reach,
            "radius {radius} at {scale}"
        );
    }
}

#[test]
fn a_feather_reaches_no_less_as_its_radius_or_the_render_scale_grows() {
    let def = mask_tool("bitmvk.mask.feather");
    let mut rng = Rng(3);
    for _ in 0..2000 {
        let (radius, scale) = (rng.uniform(0.0, 200.0), rng.uniform(0.0, 4.0));
        let here = feather_reach(&def, radius, scale);
        assert!(
            feather_reach(&def, radius + rng.uniform(0.0, 20.0), scale) >= here,
            "radius {radius} at {scale}"
        );
        assert!(
            feather_reach(&def, radius, scale + rng.uniform(0.0, 1.0)) >= here,
            "radius {radius} at {scale}"
        );
    }
}

fn handles(def: &ToolDef, p: &Params) -> Vec<Handle> {
    value(def.callbacks.handles(Caller::Plan, p, &hook_ctx(0.25)))
}

fn handle(def: &ToolDef, p: &Params, id: &str) -> Handle {
    handles(def, p)
        .into_iter()
        .find(|h| h.id == id)
        .unwrap_or_else(|| panic!("no `{id}` handle"))
}

fn dragged(def: &ToolDef, p: &Params, id: &str, to: Pt) -> Params {
    let mut q = p.clone();
    value(def.drag(Caller::Plan, &mut q, &hook_ctx(0.25), id, to));
    q
}

fn point(p: &Params, key: &str) -> Pt {
    p.at_as(&prism_core::ParamPath::key(key))
        .unwrap_or_else(|| panic!("{key} is a point"))
}

#[track_caller]
fn assert_near(a: Pt, b: Pt, what: &str) {
    assert!(
        a.dist(b) <= 1e-5 * (1.0 + b.x.abs().max(b.y.abs())),
        "{what}: {a:?} vs {b:?}"
    );
}

#[test]
fn a_linear_gradient_has_a_handle_at_each_end_and_one_at_its_middle() {
    let def = mask_tool("bitmvk.mask.linear");
    let mut rng = Rng(4);
    for _ in 0..500 {
        let (start, end) = (rng.pt(-0.5, 1.5), rng.pt(-0.5, 1.5));
        let p = def.default_params().with("start", start).with("end", end);
        let at_start = handle(&def, &p, "start");
        assert_eq!(
            (at_start.at, at_start.shape),
            (start, HandleShape::Line(end)),
            "the start handle draws the line to the end"
        );
        assert_eq!(handle(&def, &p, "end").at, end);
        assert_near(
            handle(&def, &p, "move").at,
            Pt::new((start.x + end.x) * 0.5, (start.y + end.y) * 0.5),
            "the move handle",
        );
    }
}

#[test]
fn dragging_a_linear_gradients_handle_puts_it_where_it_is_dropped_and_move_carries_both_ends() {
    let def = mask_tool("bitmvk.mask.linear");
    let mut rng = Rng(5);
    for _ in 0..500 {
        let p = def
            .default_params()
            .with("start", rng.pt(-0.5, 1.5))
            .with("end", rng.pt(-0.5, 1.5));
        for id in ["start", "end"] {
            let to = rng.pt(-1.0, 2.0);
            let q = dragged(&def, &p, id, to);
            assert_eq!(point(&q, id), to, "{id}");
            assert_eq!(handle(&def, &q, id).at, to, "{id} lands under the finger");
        }
        let from = handle(&def, &p, "move").at;
        let to = rng.pt(-1.0, 2.0);
        let q = dragged(&def, &p, "move", to);
        let by = Pt::new(to.x - from.x, to.y - from.y);
        for end in ["start", "end"] {
            let was = point(&p, end);
            assert_near(point(&q, end), Pt::new(was.x + by.x, was.y + by.y), end);
        }
        assert_near(
            handle(&def, &q, "move").at,
            to,
            "the move handle lands under the finger",
        );
        assert_eq!(
            dragged(&def, &p, "nothing", to),
            p,
            "an unknown handle moves nothing"
        );
    }
}

fn manifest_range(def: &ToolDef, key: &str) -> (f32, f32) {
    match def.params.iter().find(|p| p.key == key).map(|p| &p.kind) {
        Some(prism_core::params::ParamKind::Float { min, max, .. }) => (*min, *max),
        other => panic!("{key}: {other:?}"),
    }
}

fn unit_from(c: Pt, to: Pt) -> Pt {
    let d = to.dist(c);
    Pt::new((to.x - c.x) / d, (to.y - c.y) / d)
}

fn along(c: Pt, unit: Pt, by: f32) -> Pt {
    Pt::new(c.x + unit.x * by, c.y + unit.y * by)
}

fn radial_params(def: &ToolDef, rng: &mut Rng) -> Params {
    def.default_params()
        .with("center", rng.pt(-0.5, 1.5))
        .with("radius_x", rng.uniform_or_edge(0.01, 2.0, &[2.0, 0.2]))
        .with("radius_y", rng.uniform_or_edge(0.01, 2.0, &[2.0, 0.15]))
        .with(
            "angle",
            rng.uniform_or_edge(
                -180.0,
                180.0,
                &[-180.0, 180.0, 0.0, 90.0, -90.0, 45.0, 30.0],
            ),
        )
        .with(
            "feather",
            rng.uniform_or_edge(0.0, 100.0, &[0.0, 100.0, 50.0]),
        )
}

fn float(p: &Params, key: &str) -> f32 {
    p.at_as(&prism_core::ParamPath::key(key))
        .unwrap_or_else(|| panic!("{key} is a float"))
}

#[track_caller]
fn assert_close(a: f32, b: f32, what: &str) {
    assert!(
        (a - b).abs() <= 1e-4 * (1.0 + b.abs()),
        "{what}: {a} vs {b}"
    );
}

#[test]
fn a_radial_gradients_handles_lie_on_its_axes_at_its_radii() {
    let def = mask_tool("bitmvk.mask.radial");
    let mut rng = Rng(6);
    for _ in 0..500 {
        let p = radial_params(&def, &mut rng);
        let (c, rx, ry, angle, feather) = (
            point(&p, "center"),
            float(&p, "radius_x"),
            float(&p, "radius_y"),
            float(&p, "angle"),
            float(&p, "feather"),
        );
        let centre = handle(&def, &p, "center");
        assert_eq!(
            (centre.at, centre.shape),
            (c, HandleShape::Ellipse { rx, ry, angle }),
            "the centre handle draws the ellipse"
        );
        let (width, height) = (handle(&def, &p, "width").at, handle(&def, &p, "height").at);
        assert_close(width.dist(c), rx, "the width handle sits on the x radius");
        assert_close(height.dist(c), ry, "the height handle sits on the y radius");
        let (along_x, along_y) = (unit_from(c, width), unit_from(c, height));
        assert_close(
            along_x.x * along_y.x + along_x.y * along_y.y,
            0.0,
            "the axes are perpendicular",
        );
        let rotation = handle(&def, &p, "rotation").at;
        assert!(
            rotation.dist(c) > ry,
            "the rotation handle sits beyond the ellipse"
        );
        assert_near(
            unit_from(c, rotation),
            Pt::new(-along_y.x, -along_y.y),
            "the rotation handle sits opposite the height handle",
        );
        let feathered = handle(&def, &p, "feather").at;
        assert_near(
            feathered,
            along(
                c,
                Pt::new(-along_x.x, -along_x.y),
                rx * (1.0 - feather / 100.0),
            ),
            "the feather handle marks where the fade starts",
        );
    }
}

#[test]
fn dragging_a_radial_gradients_handle_sets_the_value_whose_handle_lands_nearest_the_finger_along_its_axis()
 {
    let def = mask_tool("bitmvk.mask.radial");
    let (radius_min, radius_max) = manifest_range(&def, "radius_x");
    assert_eq!(manifest_range(&def, "radius_y"), (radius_min, radius_max));
    let mut rng = Rng(7);
    for _ in 0..500 {
        let p = radial_params(&def, &mut rng);
        let c = point(&p, "center");
        let to = rng.pt(-1.0, 2.0);
        assert_eq!(point(&dragged(&def, &p, "center", to), "center"), to);
        for (id, key) in [("width", "radius_x"), ("height", "radius_y")] {
            let axis = unit_from(c, handle(&def, &p, id).at);
            let across = Pt::new(-axis.y, axis.x);
            let wanted = rng.uniform(0.0, 3.0);
            let off_the_axis = along(along(c, axis, wanted), across, rng.uniform(-1.0, 1.0));
            let q = dragged(&def, &p, id, off_the_axis);
            assert_close(float(&q, key), wanted.clamp(radius_min, radius_max), id);
        }
        let toward = rng.pt(-1.0, 2.0);
        if toward.dist(c) > 1e-3 {
            let q = dragged(&def, &p, "rotation", toward);
            assert_near(
                unit_from(c, handle(&def, &q, "rotation").at),
                unit_from(c, toward),
                "the rotation handle turns toward the finger",
            );
        }
        const FEATHER_PERCENT_TOL: f32 = 0.01;
        let width = handle(&def, &p, "width").at;
        let on_the_ellipse = float(&dragged(&def, &p, "feather", width), "feather");
        assert!(
            on_the_ellipse.abs() <= FEATHER_PERCENT_TOL,
            "on the ellipse nothing is faded in: {on_the_ellipse}"
        );
        let at_the_centre = float(&dragged(&def, &p, "feather", c), "feather");
        assert!(
            (at_the_centre - 100.0).abs() <= FEATHER_PERCENT_TOL,
            "at the centre it all fades: {at_the_centre}"
        );
        assert_eq!(
            dragged(&def, &p, "nothing", to),
            p,
            "an unknown handle moves nothing"
        );
    }
}

fn strokes_of(p: &Params) -> Vec<Stroke> {
    let shared: Vec<prism_core::shared::Shared<Stroke>> = p
        .at_as(&prism_core::ParamPath::key("strokes"))
        .unwrap_or_default();
    shared.iter().map(|s| Stroke::clone(s)).collect()
}

fn stroked(def: &ToolDef, p: &Params, phase: Phase, at: Pt, pressure: f32) -> Params {
    let mut q = p.clone();
    value(def.callbacks.stroke(
        Caller::Plan,
        &mut q,
        &hook_ctx(0.25),
        StrokeEvent {
            phase,
            at,
            pressure,
        },
    ));
    q
}

#[test]
fn a_brush_stroke_begins_with_the_brush_settings_and_grows_by_each_move() {
    let def = mask_tool("bitmvk.mask.brush");
    for (size, feather, flow, mode) in [
        (0.03, 50.0, 100.0, "brush"),
        (0.2, 0.0, 7.0, "erase"),
        (0.001, 100.0, 1.0, "brush"),
    ] {
        let p = def
            .default_params()
            .with("size", size)
            .with("feather", feather)
            .with("flow", flow)
            .with("mode", ParamValue::Enum(mode.into()));
        let begun = stroked(&def, &p, Phase::Begin, Pt::new(0.2, 0.3), 0.5);
        let first = StrokePoint {
            at: Pt::new(0.2, 0.3),
            pressure: 0.5,
        };
        let want = Stroke {
            points: vec![first],
            radius: size,
            hardness: 1.0 - feather / 100.0,
            flow: flow / 100.0,
            erase: mode == "erase",
        };
        assert_eq!(
            strokes_of(&begun),
            vec![want.clone()],
            "{mode} at size {size}, feather {feather}, flow {flow}"
        );
        let moved = stroked(&def, &begun, Phase::Move, Pt::new(0.4, 0.1), 1.0);
        let mut grown = want.clone();
        grown.points.push(StrokePoint {
            at: Pt::new(0.4, 0.1),
            pressure: 1.0,
        });
        assert_eq!(strokes_of(&moved), vec![grown]);
        assert_eq!(
            stroked(&def, &moved, Phase::End, Pt::new(0.9, 0.9), 1.0),
            moved,
            "the end adds no point"
        );
        let restyled = moved
            .clone()
            .with("size", 0.3)
            .with("mode", ParamValue::Enum("erase".into()));
        let second = stroked(&def, &restyled, Phase::Begin, Pt::new(0.5, 0.5), 1.0);
        assert_eq!(
            strokes_of(&second)[0],
            strokes_of(&moved)[0],
            "a new stroke leaves the earlier ones as they were drawn"
        );
    }
}

#[test]
fn a_move_before_any_stroke_began_draws_nothing() {
    let def = mask_tool("bitmvk.mask.brush");
    let p = def.default_params();
    assert_eq!(
        strokes_of(&stroked(&def, &p, Phase::Move, Pt::new(0.5, 0.5), 1.0)),
        vec![]
    );
}

#[test]
fn a_second_begin_without_an_end_starts_a_new_stroke_and_leaves_the_first_as_drawn() {
    let def = mask_tool("bitmvk.mask.brush");
    let first = stroked(
        &def,
        &def.default_params(),
        Phase::Begin,
        Pt::new(0.1, 0.1),
        1.0,
    );
    let first = stroked(&def, &first, Phase::Move, Pt::new(0.2, 0.2), 1.0);
    let second = stroked(&def, &first, Phase::Begin, Pt::new(0.8, 0.8), 1.0);
    let strokes = strokes_of(&second);
    assert_eq!(strokes.len(), 2);
    assert_eq!(strokes[0], strokes_of(&first)[0]);
    assert_eq!(
        strokes[1].points,
        vec![StrokePoint {
            at: Pt::new(0.8, 0.8),
            pressure: 1.0
        }]
    );
}

#[test]
fn a_move_after_an_end_extends_the_last_stroke_because_the_hook_keeps_no_gesture_state() {
    let def = mask_tool("bitmvk.mask.brush");
    let begun = stroked(
        &def,
        &def.default_params(),
        Phase::Begin,
        Pt::new(0.1, 0.1),
        1.0,
    );
    let ended = stroked(&def, &begun, Phase::End, Pt::new(0.1, 0.1), 1.0);
    let moved = stroked(&def, &ended, Phase::Move, Pt::new(0.3, 0.3), 1.0);
    let strokes = strokes_of(&moved);
    assert_eq!(strokes.len(), 1, "no stroke is started by a move");
    assert_eq!(
        strokes[0].points.last(),
        Some(&StrokePoint {
            at: Pt::new(0.3, 0.3),
            pressure: 1.0
        })
    );
}

#[test]
fn a_strokes_points_keep_the_pressure_they_were_drawn_with_from_zero_to_one() {
    let def = mask_tool("bitmvk.mask.brush");
    let begun = stroked(
        &def,
        &def.default_params(),
        Phase::Begin,
        Pt::new(0.1, 0.1),
        0.0,
    );
    let moved = stroked(&def, &begun, Phase::Move, Pt::new(0.2, 0.1), 1.0);
    let pressures: Vec<f32> = strokes_of(&moved)[0]
        .points
        .iter()
        .map(|p| p.pressure)
        .collect();
    assert_eq!(pressures, vec![0.0, 1.0]);
}

fn migrated(def: &ToolDef, from: u32, p: Params) -> Params {
    value(def.callbacks.migrate(from, p))
}

#[test]
fn a_v1_brush_turns_erase_into_a_mode_and_hardness_into_feather() {
    let def = mask_tool("bitmvk.mask.brush");
    let v1 = |erase: Option<bool>, hardness: Option<f32>| {
        let mut p = Params::default().with("size", 0.05);
        if let Some(e) = erase {
            p.set("erase", ParamValue::Bool(e));
        }
        if let Some(h) = hardness {
            p.set("hardness", h);
        }
        p
    };
    let defaults = def.default_params();
    let default_mode = defaults.at(prism_core::param_path!("mode")).cloned();
    let enum_value = |key: &str| Some(ParamValue::Enum(key.into()));
    for (erase, hardness, mode, feather) in [
        (Some(true), Some(80.0), enum_value("erase"), 20.0),
        (Some(false), Some(0.0), enum_value("brush"), 100.0),
        (None, Some(100.0), default_mode.clone(), 0.0),
        (
            Some(true),
            None,
            enum_value("erase"),
            defaults
                .at_as::<f32>(prism_core::param_path!("feather"))
                .unwrap(),
        ),
    ] {
        let p = migrated(&def, 1, v1(erase, hardness));
        assert_eq!(
            p.at(prism_core::param_path!("mode")).cloned(),
            mode,
            "{erase:?} {hardness:?}"
        );
        assert_eq!(
            p.at_as::<f32>(prism_core::param_path!("feather")),
            Some(feather),
            "{erase:?} {hardness:?}"
        );
        assert!(
            p.at(prism_core::param_path!("erase")).is_none()
                && p.at(prism_core::param_path!("hardness")).is_none()
        );
        assert_eq!(
            p.at_as::<f32>(prism_core::param_path!("size")),
            Some(0.05),
            "other settings are kept"
        );
        assert_eq!(
            migrated(&def, 1, p.clone()),
            p,
            "migrating twice equals migrating once"
        );
    }
    let v2 = defaults
        .clone()
        .with("mode", ParamValue::Enum("erase".into()))
        .with("feather", 12.0);
    assert_eq!(
        migrated(&def, 2, v2.clone()),
        v2,
        "a v2 brush is left alone"
    );
}

#[test]
fn a_v1_brush_keeps_its_strokes_exactly_as_drawn() {
    let def = mask_tool("bitmvk.mask.brush");
    let point = |x: f32, pressure: f32| StrokePoint {
        at: Pt::new(x, 1.0 - x),
        pressure,
    };
    let drawn = vec![
        Stroke {
            points: vec![point(0.1, 0.5), point(0.2, 1.0)],
            radius: 0.04,
            hardness: 0.8,
            flow: 0.5,
            erase: false,
        },
        Stroke {
            points: vec![point(0.7, 0.25)],
            radius: 0.1,
            hardness: 0.0,
            flow: 1.0,
            erase: true,
        },
    ];
    let v1 = Params::default()
        .with("strokes", ParamValue::from(drawn.clone()))
        .with("erase", ParamValue::Bool(true))
        .with("hardness", 80.0);
    let p = migrated(&def, 1, v1);
    assert_eq!(
        strokes_of(&p),
        drawn,
        "the migration rewrites settings, never the strokes already drawn"
    );
}
