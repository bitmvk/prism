mod common;

use common::*;
use prism_core::Params;
use prism_core::geom::Pt;
use prism_core::tool::{Handle, HandleShape, ReachPx, ToolDef};

fn mask_tool(id: &str) -> ToolDef {
    prism_tools::builtin_variant(id)
}

fn feather_reach(def: &ToolDef, radius: f32, scale: f32) -> u32 {
    let ReachPx { x, y } = def.reach(&def.default_params().with("radius", radius), &hook_ctx(scale)).unwrap();
    assert_eq!(x, y, "a feather reaches as far across as down");
    x
}

#[test]
fn a_feather_reaches_three_sigma_and_pads_more_once_it_works_at_an_eighth_of_the_size() {
    let def = mask_tool("builtin.mask.feather");
    for (radius, scale, reach) in [(0.0, 1.0, 2), (10.5, 0.25, 6), (42.0, 1.0, 65), (42.000_004, 1.0, 88), (100.0, 0.5, 99), (200.0, 4.0, 1224)] {
        assert_eq!(feather_reach(&def, radius, scale), reach, "radius {radius} at {scale}");
    }
}

#[test]
fn a_feather_reaches_no_less_as_its_radius_or_the_render_scale_grows() {
    let def = mask_tool("builtin.mask.feather");
    let mut rng = Rng(3);
    for _ in 0..2000 {
        let (radius, scale) = (rng.uniform(0.0, 200.0), rng.uniform(0.0, 4.0));
        let here = feather_reach(&def, radius, scale);
        assert!(feather_reach(&def, radius + rng.uniform(0.0, 20.0), scale) >= here, "radius {radius} at {scale}");
        assert!(feather_reach(&def, radius, scale + rng.uniform(0.0, 1.0)) >= here, "radius {radius} at {scale}");
    }
}

fn handles(def: &ToolDef, p: &Params) -> Vec<Handle> {
    value(def.callbacks.handles(p, &hook_ctx(0.25)))
}

fn handle(def: &ToolDef, p: &Params, id: &str) -> Handle {
    handles(def, p).into_iter().find(|h| h.id == id).unwrap_or_else(|| panic!("no `{id}` handle"))
}

fn dragged(def: &ToolDef, p: &Params, id: &str, to: Pt) -> Params {
    let mut q = p.clone();
    value(def.drag(&mut q, &hook_ctx(0.25), id, to));
    q
}

fn point(p: &Params, key: &str) -> Pt {
    p.at_as(&prism_core::ParamPath::key(key)).unwrap_or_else(|| panic!("{key} is a point"))
}

#[track_caller]
fn assert_near(a: Pt, b: Pt, what: &str) {
    assert!(a.dist(b) <= 1e-5 * (1.0 + b.x.abs().max(b.y.abs())), "{what}: {a:?} vs {b:?}");
}

#[test]
fn a_linear_gradient_has_a_handle_at_each_end_and_one_at_its_middle() {
    let def = mask_tool("builtin.mask.linear");
    let mut rng = Rng(4);
    for _ in 0..500 {
        let (start, end) = (rng.pt(-0.5, 1.5), rng.pt(-0.5, 1.5));
        let p = def.default_params().with("start", start).with("end", end);
        let at_start = handle(&def, &p, "start");
        assert_eq!((at_start.at, at_start.shape), (start, HandleShape::Line(end)), "the start handle draws the line to the end");
        assert_eq!(handle(&def, &p, "end").at, end);
        assert_near(handle(&def, &p, "move").at, Pt::new((start.x + end.x) * 0.5, (start.y + end.y) * 0.5), "the move handle");
    }
}

#[test]
fn dragging_a_linear_gradients_handle_puts_it_where_it_is_dropped_and_move_carries_both_ends() {
    let def = mask_tool("builtin.mask.linear");
    let mut rng = Rng(5);
    for _ in 0..500 {
        let p = def.default_params().with("start", rng.pt(-0.5, 1.5)).with("end", rng.pt(-0.5, 1.5));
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
        assert_near(handle(&def, &q, "move").at, to, "the move handle lands under the finger");
        assert_eq!(dragged(&def, &p, "nothing", to), p, "an unknown handle moves nothing");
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
        .with("angle", rng.uniform_or_edge(-180.0, 180.0, &[-180.0, 180.0, 0.0, 90.0, -90.0, 45.0, 30.0]))
        .with("feather", rng.uniform_or_edge(0.0, 100.0, &[0.0, 100.0, 50.0]))
}

fn float(p: &Params, key: &str) -> f32 {
    p.at_as(&prism_core::ParamPath::key(key)).unwrap_or_else(|| panic!("{key} is a float"))
}

#[track_caller]
fn assert_close(a: f32, b: f32, what: &str) {
    assert!((a - b).abs() <= 1e-4 * (1.0 + b.abs()), "{what}: {a} vs {b}");
}

#[test]
fn a_radial_gradients_handles_lie_on_its_axes_at_its_radii() {
    let def = mask_tool("builtin.mask.radial");
    let mut rng = Rng(6);
    for _ in 0..500 {
        let p = radial_params(&def, &mut rng);
        let (c, rx, ry, angle, feather) = (point(&p, "center"), float(&p, "radius_x"), float(&p, "radius_y"), float(&p, "angle"), float(&p, "feather"));
        let centre = handle(&def, &p, "center");
        assert_eq!((centre.at, centre.shape), (c, HandleShape::Ellipse { rx, ry, angle }), "the centre handle draws the ellipse");
        let (width, height) = (handle(&def, &p, "width").at, handle(&def, &p, "height").at);
        assert_close(width.dist(c), rx, "the width handle sits on the x radius");
        assert_close(height.dist(c), ry, "the height handle sits on the y radius");
        let (along_x, along_y) = (unit_from(c, width), unit_from(c, height));
        assert_close(along_x.x * along_y.x + along_x.y * along_y.y, 0.0, "the axes are perpendicular");
        let rotation = handle(&def, &p, "rotation").at;
        assert!(rotation.dist(c) > ry, "the rotation handle sits beyond the ellipse");
        assert_near(unit_from(c, rotation), Pt::new(-along_y.x, -along_y.y), "the rotation handle sits opposite the height handle");
        let feathered = handle(&def, &p, "feather").at;
        assert_near(feathered, along(c, Pt::new(-along_x.x, -along_x.y), rx * (1.0 - feather / 100.0)), "the feather handle marks where the fade starts");
    }
}

#[test]
fn dragging_a_radial_gradients_handle_sets_the_value_whose_handle_lands_under_the_finger() {
    let def = mask_tool("builtin.mask.radial");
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
            let wanted = rng.uniform(0.0, 3.0);
            let q = dragged(&def, &p, id, along(c, axis, wanted));
            assert_close(float(&q, key), wanted.clamp(radius_min, radius_max), id);
        }
        let toward = rng.pt(-1.0, 2.0);
        if toward.dist(c) > 1e-3 {
            let q = dragged(&def, &p, "rotation", toward);
            assert_near(unit_from(c, handle(&def, &q, "rotation").at), unit_from(c, toward), "the rotation handle turns toward the finger");
        }
        const FEATHER_PERCENT_TOL: f32 = 0.01;
        let width = handle(&def, &p, "width").at;
        let on_the_ellipse = float(&dragged(&def, &p, "feather", width), "feather");
        assert!(on_the_ellipse.abs() <= FEATHER_PERCENT_TOL, "on the ellipse nothing is faded in: {on_the_ellipse}");
        let at_the_centre = float(&dragged(&def, &p, "feather", c), "feather");
        assert!((at_the_centre - 100.0).abs() <= FEATHER_PERCENT_TOL, "at the centre it all fades: {at_the_centre}");
        assert_eq!(dragged(&def, &p, "nothing", to), p, "an unknown handle moves nothing");
    }
}
