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
