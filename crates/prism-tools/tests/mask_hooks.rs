mod common;

use common::*;
use prism_core::tool::{ReachPx, ToolDef};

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
