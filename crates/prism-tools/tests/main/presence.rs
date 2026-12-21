use crate::common;
mod presence_reference;

use common::*;
use prism_core::Params;
use prism_core::geom::Size;
use prism_core::params::ParamValue;
use prism_core::tool::Caller;
use prism_core::tool::{CpuImage, ProbeCtx, ReachPx, ToolDef};

fn presence() -> ToolDef {
    common::builtin_variant("bitmvk.presence")
}

fn presence_params(def: &ToolDef, dehaze: f32, texture: f32, clarity: f32) -> Params {
    let mut p = def.default_params();
    let Some(ParamValue::Struct(s)) = p.value_mut("presence") else {
        panic!("presence is a struct")
    };
    for (k, v) in [
        ("dehaze", dehaze),
        ("texture", texture),
        ("clarity", clarity),
    ] {
        s.insert(k.into(), ParamValue::Float(v));
    }
    p
}

fn halo(def: &ToolDef, dehaze: f32, texture: f32, clarity: f32, scale: f32) -> u32 {
    let ReachPx { x, y } = def
        .reach(
            Caller::Plan,
            &presence_params(def, dehaze, texture, clarity),
            &hook_ctx(scale),
        )
        .unwrap();
    assert_eq!(x, y, "presence reaches as far across as down");
    x
}

#[test]
fn each_spatial_stage_reaches_as_far_as_its_kernel_at_the_render_scale() {
    let def = presence();
    for (scale, dehaze, texture, clarity) in [
        (1.0, 0, 22, 68),
        (0.25, 0, 9, 26),
        (4.0, 0, 36, 236),
        (0.01, 0, 6, 14),
    ] {
        assert_eq!(
            halo(&def, 30.0, 0.0, 0.0, scale),
            dehaze,
            "dehaze at {scale}"
        );
        assert_eq!(
            halo(&def, 0.0, -30.0, 0.0, scale),
            texture,
            "texture at {scale}"
        );
        assert_eq!(
            halo(&def, 0.0, 0.0, 30.0, scale),
            clarity,
            "clarity at {scale}"
        );
    }
}

#[test]
fn the_halo_adds_the_stages_that_run_and_is_zero_when_none_does() {
    let def = presence();
    let mut rng = Rng(1);
    for _ in 0..500 {
        let scale = rng.uniform(0.0, 8.0);
        let slider = |rng: &mut Rng| {
            if rng.chance(2) {
                0.0
            } else {
                rng.uniform_or_edge(-100.0, 100.0, &[-100.0, 100.0, 1e-6])
            }
        };
        let (d, t, c) = (slider(&mut rng), slider(&mut rng), slider(&mut rng));
        let alone = halo(&def, d, 0.0, 0.0, scale)
            + halo(&def, 0.0, t, 0.0, scale)
            + halo(&def, 0.0, 0.0, c, scale);
        assert_eq!(halo(&def, d, t, c, scale), alone, "{d} {t} {c} at {scale}");
        assert_eq!(
            halo(&def, d.abs(), t.abs(), c.abs(), scale),
            alone,
            "the halo does not depend on a slider's sign"
        );
    }
    assert_eq!(halo(&def, 0.0, 0.0, 0.0, 1.0), 0);
}

#[test]
fn the_halo_never_shrinks_as_the_render_scale_grows() {
    let def = presence();
    let scales: Vec<f32> = (1..=800).map(|i| i as f32 * 0.01).collect();
    for pair in scales.windows(2) {
        assert!(
            halo(&def, 20.0, 20.0, 20.0, pair[0]) <= halo(&def, 20.0, 20.0, 20.0, pair[1]),
            "{pair:?}"
        );
    }
}

fn probe_image(rng: &mut Rng, w: u32, h: u32, specials_per_8: usize, levels: usize) -> CpuImage {
    let special = [0.0, -0.0, -0.5, f32::NAN, f32::INFINITY, 1e30, 1.0, 0.02];
    let data = (0..w * h)
        .map(|_| {
            let mut px = [0.0f32; 4];
            for c in &mut px[..3] {
                *c = if rng.below(8) < specials_per_8 {
                    special[rng.below(special.len())]
                } else if levels > 0 {
                    rng.below(levels) as f32 / levels as f32
                } else {
                    rng.uniform(-0.1, 1.5)
                };
            }
            px[3] = 1.0;
            px
        })
        .collect();
    CpuImage {
        size: Size::new(w, h),
        data,
    }
}

#[test]
fn the_haze_probe_runs_only_for_dehaze_and_its_airlight_equals_the_dark_channel_reference() {
    let def = presence();
    let probe = def
        .callbacks
        .frame_probe()
        .expect("presence probes its haze")
        .clone();
    let mut rng = Rng(2);
    let c = hook_ctx(0.03);
    for dehaze in [0.0, 30.0, -30.0] {
        let p = presence_params(&def, dehaze, 0.0, 0.0);
        assert_eq!(value(probe.needed(&p, &c)), dehaze != 0.0);
    }
    let p = presence_params(&def, 30.0, 0.0, 0.0);
    let mut sizes = vec![
        (0, 0),
        (1, 1),
        (1, 7),
        (7, 1),
        (2, 2),
        (16, 16),
        (128, 85),
        (85, 128),
        (128, 128),
    ];
    sizes.extend((0..150).map(|_| (1 + rng.below(128) as u32, 1 + rng.below(128) as u32)));
    for (i, (w, h)) in sizes.into_iter().enumerate() {
        let odd = [0, 0, 1, 4, 8][i % 5];
        let levels = [0, 3, 0, 1, 0, 50][i % 6];
        let pc = ProbeCtx {
            input: probe_image(&mut rng, w, h, odd, levels),
            working: Default::default(),
            ctx: c.clone(),
        };
        let probed = probe
            .compute(&p, &pc)
            .value
            .unwrap_or_else(|e| panic!("the probe failed: {e}"));
        let want = presence_reference::dark_channel_airlight(&pc);
        let map = &probed.data;
        assert!(map.iter().all(|v| v.is_finite()), "{w}×{h} (odd {odd})");
        if w * h > 0 {
            let [cells_w, cells_h] = [w, h].map(|side| side.div_ceil(2));
            assert_eq!([map[0], map[1]], [cells_w as f32, cells_h as f32]);
            assert_eq!(
                map.len() as u32,
                2 + 2 * cells_w * cells_h,
                "a slope and an offset per cell"
            );
        }
        assert_eq!(
            format!("{:?}", probed.stat),
            format!("{want:?}"),
            "{w}×{h} (odd {odd}, levels {levels})"
        );
    }
}
