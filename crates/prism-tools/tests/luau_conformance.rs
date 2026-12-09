//! The Luau conformance port: `builtin.presence`'s halo, written in Luau
//! (`tests/luau/presence_halo.luau`), gives the compiled Rust hook's answers. It shows the
//! hook API can express a real tool (`docs/plans/tool-sources-luau.md`, section 7).

use prism_core::geom::{Rect, Size};
use prism_core::params::{ParamValue, Params};
use prism_core::tool::{Ctx, LuauScript, ToolDef};

fn presence() -> ToolDef {
    let def = prism_tools::tools().into_iter().find(|t| t.id.0 == "builtin.presence");
    def.expect("presence is a built-in")
}

#[test]
fn presence_halo_in_luau_matches_rust() {
    let rust = presence();
    let mut luau = presence();
    luau.callbacks = Default::default();
    luau.luau = Some(LuauScript {
        api: 1,
        source: include_str!("luau/presence_halo.luau").into(),
    });
    prism_luau::attach(&mut luau).unwrap();
    let (rh, lh) = (rust.callbacks.halo.clone().unwrap(), luau.callbacks.halo.unwrap());

    // Render scales from tiny previews to 2× zoom, including ones whose products land on
    // rounding edges (1/8, 1/3, 0.6) and arbitrary ones.
    let mut scales = vec![0.01, 0.05, 0.1, 0.125, 0.2, 0.25, 1.0 / 3.0, 0.5, 0.6, 0.75, 1.0, 1.5, 2.0];
    scales.extend((1..=2000).map(|i| i as f32 * 0.00123));
    let mut checked = 0;
    for scale in scales {
        let ctx = Ctx::new(scale, Size::new(6000, 4000), Rect::from_size(1.0, 0.667));
        for stages in 0..8u32 {
            let mut p: Params = rust.default_params();
            let ParamValue::Struct(s) = p.0.get_mut("presence").unwrap() else {
                panic!("presence is a struct")
            };
            for (bit, key) in ["dehaze", "texture", "clarity"].iter().enumerate() {
                let v = if stages & (1 << bit) != 0 { 35.0 - 70.0 * bit as f32 / 3.0 } else { 0.0 };
                s.insert(key.to_string(), ParamValue::Float(v));
            }
            assert_eq!(lh(&p, &ctx), rh(&p, &ctx), "scale {scale}, stages {stages:03b}");
            checked += 1;
        }
    }
    assert!(checked > 1000);
    assert!(prism_luau::take_errors().is_empty());
}
