use prism_core::color::{Cct, Chromaticity, Primaries, WorkingSpace, bradford, rgb_matrix};
use prism_core::param_path;
use prism_core::params::ParamKind;
use prism_core::tool::{Ctx, ToolDef};

pub fn white_balance_pick(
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
    let (as_shot_kelvin, as_shot_tint) = ctx
        .as_shot
        .map(|c| (c.kelvin as f32, c.tint as f32))
        .unwrap_or((
            defaults.at_as::<f32>(param_path!("temperature")).unwrap(),
            defaults.at_as::<f32>(param_path!("tint")).unwrap(),
        ));
    let as_shot = Cct {
        kelvin: as_shot_kelvin.into(),
        tint: as_shot_tint.into(),
    }
    .xy();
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
