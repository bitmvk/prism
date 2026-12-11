use prism_core::color::{Cct, Chromaticity, Primaries, WorkingSpace, bradford, rgb_matrix};
use prism_core::params::{ParamKind, ParamValue};
use prism_core::tool::{
    Ctx, MigrateFn, ToolDef,
};
use prism_core::{ParamPath, Params};
use std::sync::Arc;

option_enum!(pub(crate) enum WhiteBalanceMode default AsShot {
    AsShot = "as_shot",
    Custom = "custom",
});

pub(crate) struct WbSchema {
    defaults: Params,
}

impl WbSchema {
    fn of(def: &ToolDef) -> Self {
        Self {
            defaults: def.default_params(),
        }
    }

    fn is_custom(&self, p: &Params) -> bool {
        WhiteBalanceMode::chosen_at(p, param_path!("mode")) == Some(WhiteBalanceMode::Custom)
    }

    fn values(p: &Params) -> (f32, f32) {
        (
            p.at_as::<f32>(param_path!("temperature")).unwrap_or_default(),
            p.at_as::<f32>(param_path!("tint")).unwrap_or_default(),
        )
    }

    fn identity_defaults(&self) -> (f32, f32) {
        Self::values(&self.defaults)
    }

    fn as_shot(&self, ctx: &Ctx) -> (f32, f32) {
        ctx.as_shot
            .map(|c| (c.kelvin as f32, c.tint as f32))
            .unwrap_or_else(|| Self::values(&self.defaults))
    }
}

pub(crate) fn white_balance_on_change(def: &ToolDef) -> impl Fn(&mut Params, &Ctx, &ParamPath) + use<> {
    let wb = WbSchema::of(def);
    move |p, ctx, changed| {
        let custom = wb.is_custom(p);
        let as_shot = wb.as_shot(ctx);
        let (temperature, tint) = if changed == param_path!("mode") {
            if custom {
                as_shot
            } else {
                wb.identity_defaults()
            }
        } else if changed == param_path!("temperature") || changed == param_path!("tint") {
            let chosen = WbSchema::values(p);
            let next = match (custom, changed == param_path!("temperature")) {
                (true, _) => chosen,
                (false, true) => (chosen.0, as_shot.1),
                (false, false) => (as_shot.0, chosen.1),
            };
            if next == as_shot {
                p.set("mode", ParamValue::Enum(WhiteBalanceMode::AsShot.key().into()));
                wb.identity_defaults()
            } else if custom {
                return;
            } else {
                p.set("mode", ParamValue::Enum(WhiteBalanceMode::Custom.key().into()));
                next
            }
        } else {
            return;
        };
        p.set("temperature", temperature);
        p.set("tint", tint);
    }
}

pub(crate) fn white_balance_migrate(def: &ToolDef) -> MigrateFn {
    let wb = WbSchema::of(def);
    Arc::new(move |from, mut p| {
        if from < 2 {
            let (t0, n0) = WbSchema::values(&wb.defaults);
            let temperature = p.at_as::<f32>(param_path!("temperature")).unwrap_or(t0);
            const V1_MAGENTA_1E4_DUV_TO_LIGHTROOM_GREEN_3000_DUV: f32 = -0.3;
            let tint = p
                .at_as::<f32>(param_path!("tint"))
                .map_or(n0, |n| n * V1_MAGENTA_1E4_DUV_TO_LIGHTROOM_GREEN_3000_DUV);
            let at_v1_defaults = (temperature, tint) == (t0, n0);
            if at_v1_defaults {
                return Ok(wb.defaults.clone());
            }
            p.set("mode", ParamValue::Enum(WhiteBalanceMode::Custom.key().into()));
            p.set("temperature", temperature);
            p.set("tint", tint);
        }
        Ok(p)
    })
}

pub(crate) fn v1_light_on(
    light: Cct,
    as_shot: Cct,
) -> Option<Cct> {
    let xyz =
        prism_core::color::bradford(Cct::NEUTRAL.xy(), as_shot.xy()).apply(light.xy().to_xyz());
    let sum: f64 = xyz.iter().sum();
    Cct::from_xy(prism_core::color::Chromaticity::new(
        xyz[0] / sum,
        xyz[1] / sum,
    ))
}

pub(crate) fn white_balance_pick(
    def: &ToolDef,
    ctx: &Ctx,
    working: &WorkingSpace,
    rgb: [f32; 3],
    raw: bool,
) -> Result<(f32, f32), &'static str> {
    const NEUTRAL_MIN: f32 = 0.004;
    const NEUTRAL_MAX: f32 = 0.95;
    const NEUTRAL_MAX_709: f32 = 0.99;
    let range = |key: &str| match def.params.iter().find(|p| p.key == key).map(|p| &p.kind) {
        Some(ParamKind::Float { min, max, .. }) => (*min, *max),
        _ => unreachable!("{key} is a float"),
    };
    let (temps, tints) = (range("temperature"), range("tint"));
    let max = rgb[0].max(rgb[1]).max(rgb[2]);
    let max_709 = || {
        let c = rgb_matrix(&working.primaries, &Primaries::REC709).apply(rgb.map(f64::from));
        c.into_iter().fold(0.0, f64::max) as f32
    };
    if max < NEUTRAL_MIN {
        return Err("Too dark to pick");
    }
    if max > NEUTRAL_MAX || (!raw && max_709() > NEUTRAL_MAX_709) {
        return Err("Too bright to pick");
    }
    let defaults = def.default_params();
    let (as_shot_kelvin, as_shot_tint) = ctx.as_shot.map(|c| (c.kelvin as f32, c.tint as f32)).unwrap_or((
        defaults.at_as::<f32>(param_path!("temperature")).unwrap(),
        defaults.at_as::<f32>(param_path!("tint")).unwrap(),
    ));
    let as_shot = Cct { kelvin: as_shot_kelvin.into(), tint: as_shot_tint.into() }.xy();
    let xyz = working.to_xyz().apply(rgb.map(f64::from));
    let scene_light_xyz = bradford(working.primaries.white(), as_shot).apply(xyz);
    let sum: f64 = scene_light_xyz.iter().sum();
    if scene_light_xyz.iter().any(|v| !v.is_finite() || *v <= 0.0) {
        return Err("That color can't be made neutral");
    }
    let xy = Chromaticity::new(scene_light_xyz[0] / sum, scene_light_xyz[1] / sum);
    let c = Cct::from_xy_within(xy, (temps.0.into(), temps.1.into()))
        .ok_or("That color can't be made neutral")?;
    Ok((c.kelvin as f32, (c.tint as f32).clamp(tints.0, tints.1)))
}

mod tests {
    use super::*;

    #[test]
    fn mode_enums_match_the_manifest() {
        let mode_of = |id: &str| {
            let def = crate::builtin_variant(id);
            def.params.iter().find(|p| p.key == "mode").unwrap().kind.clone()
        };
        use crate::option_enum::assert_matches_manifest;
        assert_matches_manifest(
            &mode_of("builtin.white_balance"),
            WhiteBalanceMode::ALL,
            WhiteBalanceMode::key,
            WhiteBalanceMode::MANIFEST_DEFAULT,
            "white balance mode",
        );
    }

    #[test]
    fn v1_light_on_keeps_the_cone_ratio() {
        use prism_core::color::bradford;
        let light = Cct {
            kelvin: 4300.0,
            tint: -6.0,
        };
        let same = v1_light_on(light, Cct::NEUTRAL).unwrap();
        assert!((same.kelvin - 4300.0).abs() < 1.0 && (same.tint + 6.0).abs() < 0.05);
        for as_shot in [
            Cct {
                kelvin: 3100.0,
                tint: 4.0,
            },
            Cct {
                kelvin: 5600.0,
                tint: 12.0,
            },
        ] {
            let v1 = bradford(light.xy(), Cct::NEUTRAL.xy());
            let v2 = bradford(v1_light_on(light, as_shot).unwrap().xy(), as_shot.xy());
            let k = v2.0[1][1] / v1.0[1][1];
            for r in 0..3 {
                for c in 0..3 {
                    assert!(
                        (v2.0[r][c] - k * v1.0[r][c]).abs() < 1e-4,
                        "{as_shot:?}: {v2:?} vs {k} × {v1:?}"
                    );
                }
            }
            assert!((k - 1.0).abs() < 0.05, "brightness {k}");
        }
    }
}
