//! Built-in tools: the basic set every editor has. Each tool is a package folder under
//! `tools/` (manifest + WGSL + icon), embedded at compile time. Rust only adds the CPU
//! callbacks that need code: geometry maps, on-canvas handles, brush strokes and upgrades of
//! params saved by older tool versions.

use prism_core::Params;
use prism_core::geom::{Pt, Rect, rotate};
use prism_core::params::{Stroke, StrokePoint, WheelVal};
use prism_core::registry::{Extension, RegisterError, Registry};
use prism_core::tool::{Handle, HandleShape, Phase, ToolDef};
use std::sync::Arc;

macro_rules! package {
    ($dir:literal, [$($file:literal),* $(,)?]) => {{
        let files: &[(&str, &[u8])] = &[$(($file, include_bytes!(concat!("../tools/", $dir, "/", $file)))),*];
        ToolDef::from_files(&|n| files.iter().find(|(f, _)| *f == n).map(|(_, b)| b.to_vec()))
            .unwrap_or_else(|e| panic!("built-in package {}: {e}", $dir))
    }};
}

/// Every built-in package, without callbacks attached.
fn packages() -> Vec<ToolDef> {
    vec![
        package!("exposure", ["tool.toml", "shader.wgsl", "icon.svg"]),
        package!("white_balance", ["tool.toml", "shader.wgsl", "icon.svg"]),
        package!("tone", ["tool.toml", "shader.wgsl", "icon.svg"]),
        package!("presence", ["tool.toml", "shader.wgsl", "icon.svg"]),
        package!("tone_curve", ["tool.toml", "shader.wgsl", "icon.svg"]),
        package!("hsl", ["tool.toml", "shader.wgsl", "icon.svg"]),
        package!("color_grading", ["tool.toml", "shader.wgsl", "icon.svg"]),
        package!("channel_mixer", ["tool.toml", "shader.wgsl", "icon.svg"]),
        package!("lut", ["tool.toml", "shader.wgsl", "icon.svg"]),
        package!("gradient_map", ["tool.toml", "shader.wgsl", "icon.svg"]),
        package!("vignette", ["tool.toml", "shader.wgsl", "icon.svg"]),
        package!("grain", ["tool.toml", "shader.wgsl", "icon.svg"]),
        package!("tonemap", ["tool.toml", "shader.wgsl", "icon.svg"]),
        package!(
            "sharpen",
            [
                "tool.toml",
                "blur_h.wgsl",
                "blur_v.wgsl",
                "combine.wgsl",
                "icon.svg"
            ]
        ),
        package!(
            "clarity",
            [
                "tool.toml",
                "down.wgsl",
                "blur_h.wgsl",
                "blur_v.wgsl",
                "combine.wgsl",
                "icon.svg"
            ]
        ),
        package!("crop", ["tool.toml", "inverse.wgsl", "icon.svg"]),
        package!("rotate", ["tool.toml", "inverse.wgsl", "icon.svg"]),
        package!("flip", ["tool.toml", "inverse.wgsl", "icon.svg"]),
        package!("mask/linear", ["tool.toml", "shader.wgsl", "icon.svg"]),
        package!("mask/radial", ["tool.toml", "shader.wgsl", "icon.svg"]),
        package!("mask/brush", ["tool.toml", "shader.wgsl", "icon.svg"]),
        package!("mask/luminance", ["tool.toml", "shader.wgsl", "icon.svg"]),
        package!("mask/color", ["tool.toml", "shader.wgsl", "icon.svg"]),
        package!(
            "mask/feather",
            ["tool.toml", "blur_h.wgsl", "blur_v.wgsl", "icon.svg"]
        ),
        package!(
            "raw/highlight_clip",
            ["tool.toml", "shader.wgsl", "icon.svg"]
        ),
        package!("demosaic/bilinear", ["tool.toml", "main.wgsl", "icon.svg"]),
        package!("demosaic/mhc", ["tool.toml", "main.wgsl", "icon.svg"]),
    ]
}

/// Crop rect clamped to the input frame.
fn crop_rect(p: &Params, frame: Rect) -> Rect {
    let r: Rect = p.get("rect").unwrap_or(frame);
    let c = |v: f32, lo: f32, hi: f32| v.clamp(lo, hi);
    let min = Pt::new(c(r.min.x, 0.0, frame.max.x), c(r.min.y, 0.0, frame.max.y));
    let max = Pt::new(
        c(r.max.x, min.x, frame.max.x),
        c(r.max.y, min.y, frame.max.y),
    );
    Rect::new(min, max)
}

/// CPU copy of `hue_srgb` in `color_grading/shader.wgsl`: the fully saturated sRGB colour at a
/// wheel hue, which is the HSV ramp with its 60° corners rounded over ±15°.
fn hue_srgb(hue: f32) -> [f32; 3] {
    // Red, green and blue peak at 0°, 120° and 240°.
    [0.0, 120.0, 240.0].map(|peak| {
        // Distance from the channel's peak in 60° sectors, 0..3. The plain ramp turns at 1 and 2.
        let away = ((hue - peak + 180.0).rem_euclid(360.0) - 180.0).abs() / 60.0;
        let near = |corner: f32| (1.0 - (away - corner).abs() * 4.0).max(0.0).powi(3);
        (2.0 - away).clamp(0.0, 1.0) + (near(2.0) - near(1.0)) / 24.0
    })
}

/// The OKLab angle, in degrees 0..360, that colour grading tints toward at a wheel hue: the CPU
/// side of `tint` in `color_grading/shader.wgsl`.
fn tint_angle(hue: f32) -> f32 {
    let [r, g, b] = hue_srgb(hue).map(|v| {
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    });
    // Björn Ottosson's linear sRGB → OKLab.
    let l = (0.412_221_46 * r + 0.536_332_55 * g + 0.051_445_995 * b).cbrt();
    let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
    let s = (0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b).cbrt();
    let a = 1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s;
    let b = 0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s;
    b.atan2(a).to_degrees().rem_euclid(360.0)
}

/// The wheel hue whose [`tint_angle`] is `angle`. One turn of the hue is one turn of the angle,
/// from red back to red and never backwards, so bisecting the angle travelled from red finds it.
fn hue_for_tint_angle(angle: f32) -> f32 {
    let red = tint_angle(0.0);
    let travel = |hue: f32| (tint_angle(hue) - red).rem_euclid(360.0);
    let wanted = (angle - red).rem_euclid(360.0);
    let (mut lo, mut hi) = (0.0f32, 360.0f32);
    for _ in 0..32 {
        let mid = (lo + hi) * 0.5;
        if travel(mid) < wanted {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    ((lo + hi) * 0.5).rem_euclid(360.0)
}

/// Colour grading v1 stored each wheel's `hue` as the OKLab hue angle of its tint; v2 stores the
/// HSV hue on the colour wheel. Converting keeps the tint direction, so an old edit renders the same. A wheel with no
/// saturation has no tint to preserve and stays as saved, so an untouched wheel stays at its
/// default.
fn migrate_color_grading(from: u32, mut p: Params) -> Params {
    if from < 2 {
        for key in ["shadows", "midtones", "highlights"] {
            if let Some(mut wheel) = p.get::<WheelVal>(key)
                && wheel.sat != 0.0
            {
                wheel.hue = hue_for_tint_angle(wheel.hue);
                p.set(key, wheel);
            }
        }
    }
    p
}

fn attach_callbacks(def: &mut ToolDef) {
    let cb = &mut def.callbacks;
    match def.id.0.as_str() {
        "builtin.color_grading" => cb.migrate = Some(Arc::new(migrate_color_grading)),
        "builtin.crop" => {
            cb.inverse = Some(Arc::new(|p, ctx, q| {
                let r = crop_rect(p, ctx.frame);
                Pt::new(q.x + r.min.x, q.y + r.min.y)
            }));
            cb.forward = Some(Arc::new(|p, ctx, q| {
                let r = crop_rect(p, ctx.frame);
                Pt::new(q.x - r.min.x, q.y - r.min.y)
            }));
            cb.bounds = Some(Arc::new(|p, _ctx, frame| crop_rect(p, frame)));
            cb.handles = Some(Arc::new(|p, ctx| {
                let r = crop_rect(p, ctx.frame);
                vec![
                    Handle {
                        id: "rect".into(),
                        shape: HandleShape::Rect(r),
                        at: r.center(),
                    },
                    Handle {
                        id: "tl".into(),
                        shape: HandleShape::Point,
                        at: r.min,
                    },
                    Handle {
                        id: "br".into(),
                        shape: HandleShape::Point,
                        at: r.max,
                    },
                ]
            }));
            cb.drag = Some(Arc::new(|p, ctx, id, pos| {
                let mut r = crop_rect(p, ctx.frame);
                match id {
                    "tl" => r.min = pos,
                    "br" => r.max = pos,
                    _ => {}
                }
                p.set("rect", r);
            }));
        }
        "builtin.rotate" => {
            let center = |ctx: &prism_core::tool::Ctx| ctx.frame.center();
            cb.inverse = Some(Arc::new(move |p, ctx, q| {
                rotate(q, -p.get::<f32>("angle").unwrap_or(0.0), center(ctx))
            }));
            cb.forward = Some(Arc::new(move |p, ctx, q| {
                rotate(q, p.get::<f32>("angle").unwrap_or(0.0), center(ctx))
            }));
            cb.handles = Some(Arc::new(move |p, ctx| {
                let c = center(ctx);
                let arm = Pt::new(c.x + ctx.frame.width() * 0.25, c.y);
                let at = rotate(arm, p.get::<f32>("angle").unwrap_or(0.0), c);
                vec![Handle {
                    id: "angle".into(),
                    shape: HandleShape::Line(c),
                    at,
                }]
            }));
            cb.drag = Some(Arc::new(move |p, ctx, id, pos| {
                if id == "angle" {
                    let c = center(ctx);
                    p.set("angle", (pos.y - c.y).atan2(pos.x - c.x).to_degrees());
                }
            }));
        }
        "builtin.flip" => {
            let mirror: prism_core::tool::MapFn = Arc::new(|p, ctx, q| {
                let mut q = q;
                if p.get::<bool>("horizontal").unwrap_or(false) {
                    q.x = ctx.frame.max.x - q.x;
                }
                if p.get::<bool>("vertical").unwrap_or(false) {
                    q.y = ctx.frame.max.y - q.y;
                }
                q
            });
            cb.inverse = Some(mirror.clone());
            cb.forward = Some(mirror);
        }
        "builtin.mask.linear" => {
            cb.handles = Some(Arc::new(|p, _| {
                let (s, e): (Pt, Pt) = (
                    p.get("start").unwrap_or_default(),
                    p.get("end").unwrap_or_default(),
                );
                vec![
                    Handle {
                        id: "start".into(),
                        shape: HandleShape::Line(e),
                        at: s,
                    },
                    Handle {
                        id: "end".into(),
                        shape: HandleShape::Point,
                        at: e,
                    },
                ]
            }));
            cb.drag = Some(Arc::new(|p, _, id, pos| {
                if id == "start" || id == "end" {
                    p.set(id, pos);
                }
            }));
        }
        "builtin.mask.radial" => {
            cb.handles = Some(Arc::new(|p, _| {
                let f = |k: &str| p.get::<f32>(k).unwrap_or(0.0);
                let shape = HandleShape::Ellipse {
                    rx: f("radius_x"),
                    ry: f("radius_y"),
                    angle: f("angle"),
                };
                vec![Handle {
                    id: "center".into(),
                    shape,
                    at: p.get("center").unwrap_or_default(),
                }]
            }));
            cb.drag = Some(Arc::new(|p, _, id, pos| {
                if id == "center" {
                    p.set("center", pos);
                }
            }));
        }
        "builtin.mask.brush" => {
            cb.stroke = Some(Arc::new(|p, _, ev| {
                let mut strokes: Vec<Stroke> = p.get("strokes").unwrap_or_default();
                let pt = StrokePoint {
                    at: ev.at,
                    pressure: ev.pressure,
                };
                match ev.phase {
                    Phase::Begin => strokes.push(Stroke {
                        points: vec![pt],
                        radius: p.get("size").unwrap_or(0.03),
                        hardness: p.get::<f32>("hardness").unwrap_or(50.0) / 100.0,
                        flow: p.get::<f32>("flow").unwrap_or(100.0) / 100.0,
                        erase: p.get("erase").unwrap_or(false),
                    }),
                    Phase::Move => {
                        if let Some(s) = strokes.last_mut() {
                            s.points.push(pt);
                        }
                    }
                    Phase::End => {}
                }
                p.set("strokes", strokes);
            }));
        }
        _ => {}
    }
}

/// All built-in tool definitions with their callbacks.
pub fn tools() -> Vec<ToolDef> {
    packages()
        .into_iter()
        .map(|mut d| {
            attach_callbacks(&mut d);
            d
        })
        .collect()
}

pub struct Builtins;

impl Extension for Builtins {
    fn register(&self, reg: &mut Registry) -> Result<(), RegisterError> {
        tools().into_iter().try_for_each(|t| reg.add_tool(t))
    }
}
