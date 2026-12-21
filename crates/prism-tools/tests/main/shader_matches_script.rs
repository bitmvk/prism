use crate::common;
use common::*;
use prism_core::params::{ParamKind, ParamSpec};
use prism_core::render::{Render, Stage, WorkingAt};
use prism_core::tool::Caller;
use prism_core::tool::{Ctx, ToolDef, ToolKind};
use prism_core::{Engine, InstanceId, ParamValue, Params, Pt, RenderRequest, RenderScale, Size};

const RAMP: Size = Size::new(96, 64);
const SHARE_OF_THE_RANGE_EACH_VARIANT_MOVES: f32 = 0.3;
const TEXELS_F32_ROUNDING_MAY_SEPARATE_SHADER_AND_SCRIPT: f32 = 1e-3;
const TEXELS_THE_CENTROID_OF_A_WIDENED_FILTER_MAY_DRIFT: f32 = 0.01;
const TEXELS_KEPT_CLEAR_OF_THE_CLAMPED_BORDER: f32 = 1.5;

fn position_ramp(x: u32, y: u32) -> [f32; 3] {
    [x as f32 / RAMP.w as f32, y as f32 / RAMP.h as f32, 0.25]
}

struct Variant {
    name: String,
    params: Params,
}

fn moved_float(default: f32, min: f32, max: f32) -> f32 {
    let far_end = if max > default { max } else { min };
    default + SHARE_OF_THE_RANGE_EACH_VARIANT_MOVES * (far_end - default)
}

fn changed_values(spec: &ParamSpec) -> Vec<(String, ParamValue)> {
    match &spec.kind {
        ParamKind::Float {
            default, min, max, ..
        } => {
            vec![(
                format!("{}", moved_float(*default, *min, *max)),
                ParamValue::Float(moved_float(*default, *min, *max)),
            )]
        }
        ParamKind::Bool { default } => vec![(format!("{}", !default), ParamValue::Bool(!default))],
        ParamKind::Enum {
            default, options, ..
        } => (options.iter())
            .filter(|o| o.key != *default)
            .map(|o| (o.key.to_string(), ParamValue::Enum(o.key.clone())))
            .collect(),
        _ => Vec::new(),
    }
}

fn one_change_at_a_time(def: &ToolDef) -> Vec<Variant> {
    let defaults = def.default_params();
    let mut variants = vec![Variant {
        name: "defaults".into(),
        params: defaults.clone(),
    }];
    for spec in def.params.iter() {
        let fields: Vec<(Option<&str>, &ParamSpec)> = match &spec.kind {
            ParamKind::Struct { fields } => fields
                .iter()
                .map(|f| (Some(spec.key.as_str()), f))
                .collect(),
            _ => vec![(None, spec)],
        };
        for (group, field) in fields {
            for (shown, value) in changed_values(field) {
                let mut params = defaults.clone();
                match group {
                    Some(group) => set_field(&mut params, group, &field.key, value),
                    None => params.set(&field.key, value),
                }
                let path = group.map_or(field.key.clone(), |g| format!("{g}.{}", field.key));
                variants.push(Variant {
                    name: format!("{path} = {shown}"),
                    params,
                });
            }
        }
    }
    variants
}

fn working_pixels(eng: &Engine, rec: &prism_core::EditRecord, at: Stage) -> (Vec<[f32; 4]>, Size) {
    let full = Render::preview(
        RenderRequest::full(RenderScale::SOURCE),
        prism_core::render::NEVER_STALE,
    );
    let (px, _) = eng.render(rec, &full, WorkingAt(at)).unwrap();
    (px.data, px.size)
}

struct RampDecoder {
    origin: [f32; 3],
    per_texel_x: [f32; 3],
    per_texel_y: [f32; 3],
}

impl RampDecoder {
    fn of(before: &[[f32; 4]]) -> Self {
        let texel = |x: u32, y: u32| before[(y * RAMP.w + x) as usize];
        let (o, right, down) = (texel(0, 0), texel(1, 0), texel(0, 1));
        Self {
            origin: [o[0], o[1], o[2]],
            per_texel_x: [0, 1, 2].map(|c| right[c] - o[c]),
            per_texel_y: [0, 1, 2].map(|c| down[c] - o[c]),
        }
    }

    fn texel_position(&self, px: [f32; 4]) -> Pt {
        let d = [0, 1, 2].map(|c| px[c] - self.origin[c]);
        let dot = |a: [f32; 3], b: [f32; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
        let (gx, gy) = (self.per_texel_x, self.per_texel_y);
        let (xx, xy, yy) = (dot(gx, gx), dot(gx, gy), dot(gy, gy));
        let (dx, dy) = (dot(d, gx), dot(d, gy));
        let det = xx * yy - xy * xy;
        Pt::new((dx * yy - dy * xy) / det, (dy * xx - dx * xy) / det)
    }
}

fn clear_of_the_border(texel: Pt) -> bool {
    let margin = TEXELS_KEPT_CLEAR_OF_THE_CLAMPED_BORDER;
    texel.x >= margin
        && texel.y >= margin
        && texel.x <= RAMP.w as f32 - 1.0 - margin
        && texel.y <= RAMP.h as f32 - 1.0 - margin
}

fn worst_disagreement_in_texels(eng: &Engine, def: &ToolDef, variant: &Variant) -> (f32, usize) {
    let mut rec = add_photo(
        eng,
        rgb_source(&format!("ramp {}", variant.name), RAMP, position_ramp),
    );
    let id: InstanceId = push(eng, &mut rec, &def.id.0, |p| *p = variant.params.clone());
    let (before, _) = working_pixels(eng, &rec, Stage::Before(id));
    let (after, out) = working_pixels(eng, &rec, Stage::After(id));
    let decoder = RampDecoder::of(&before);
    let ctx: Ctx = eng.tool_ctx(Caller::Plan, &rec, id).unwrap();
    let texels_per_pt = RAMP.w.max(RAMP.h) as f32;
    let centres: Vec<Pt> = (0..out.h)
        .flat_map(|y| {
            (0..out.w).map(move |x| {
                Pt::new(
                    (x as f32 + 0.5) / texels_per_pt,
                    (y as f32 + 0.5) / texels_per_pt,
                )
            })
        })
        .collect();
    let scripted = value(
        def.callbacks
            .inverse_each(Caller::Plan, &variant.params, &ctx, &centres),
    );
    let (mut worst, mut compared) = (0.0f32, 0);
    for (i, script_pt) in scripted.into_iter().enumerate() {
        let script_texel = Pt::new(
            script_pt.x * texels_per_pt - 0.5,
            script_pt.y * texels_per_pt - 0.5,
        );
        if !clear_of_the_border(script_texel) {
            continue;
        }
        let shader_texel = decoder.texel_position(after[i]);
        worst = worst.max(shader_texel.dist(script_texel));
        compared += 1;
    }
    (worst, compared)
}

#[test]
fn every_geometry_tool_samples_where_its_script_says_its_inverse_lands() {
    let eng = engine();
    let geometry_tools: Vec<&ToolDef> = (prism_tools::builtins().iter())
        .map(|t| &**t.def())
        .filter(|def| matches!(def.kind, ToolKind::Geometry(_)))
        .collect();
    assert!(
        !geometry_tools.is_empty(),
        "the built-ins include a geometry tool"
    );
    for def in geometry_tools {
        for variant in one_change_at_a_time(def) {
            let (worst, compared) = worst_disagreement_in_texels(&eng, def, &variant);
            assert!(
                compared > 0,
                "{} with {}: no output pixel lands inside the input",
                def.id.0,
                variant.name
            );
            assert!(
                worst <= TEXELS_F32_ROUNDING_MAY_SEPARATE_SHADER_AND_SCRIPT,
                "{} with {}: the shader samples {worst} texels away from the script's inverse",
                def.id.0,
                variant.name
            );
        }
    }
}

#[test]
fn a_perspective_crop_samples_where_its_script_says_its_inverse_lands() {
    let eng = engine();
    let def = (eng.registry())
        .tool(&prism_core::ToolId::new("bitmvk.geometry"))
        .unwrap();
    let mut params = def.default_params();
    let perspective = prism_core::params::OptionKey::new("perspective");
    set_field(&mut params, "crop", "aspect", perspective);
    let corners = corners_within_the_crop(SKEWED_CORNERS);
    set_field(&mut params, "crop", "corners", corners);
    set_field(&mut params, "crop", "flip_h", true);
    set_field(&mut params, "geometry", "rotate", 6.0f32);
    let variant = Variant {
        name: "skewed corners".into(),
        params,
    };
    let (worst, compared) = worst_disagreement_in_texels(&eng, def, &variant);
    assert!(compared > 0, "output pixels land inside the input");
    assert!(
        worst <= TEXELS_THE_CENTROID_OF_A_WIDENED_FILTER_MAY_DRIFT,
        "the shader samples {worst} texels away from the script's inverse"
    );
}
