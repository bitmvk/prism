//! Conformance of the built-in hooks ported to Luau (`docs/plans/luau-builtins.md`, part 1):
//! each tool's `tool.luau`, as the app attaches it ([`crate::tools`]), and the Rust hook it
//! replaced ([`crate::reference`]) run on the same inputs, many random and the edge cases,
//! and must give identical outputs. Numbers compare by their bits (through `{:?}`, which
//! tells -0 from 0), params after `migrate` once both are filled with the defaults the app
//! fills them with.
//!
//! One exception: Rust's f32 `sin` and `cos` (the platform's `sinf`, `cosf`) aren't
//! correctly rounded, and Luau's are (doubles, rounded to f32), so the radial mask's handles
//! are held exact only where the platform's are; see [`radial_handles_and_drag`].
//!
//! The tests take turns ([`serial`]): a hook error is reported to a queue every test reads.

use crate::reference as rust;
use prism_core::geom::{Pt, Rect, Size};
use prism_core::params::{Curve, ParamValue, Params, Stroke, StrokePoint, WheelVal};
use prism_core::tool::{CpuImage, Ctx, Phase, ProbeCtx, StrokeEvent, ToolDef};
use std::collections::BTreeMap;

/// A built-in with the hooks the app gives it.
fn tool(id: &str) -> ToolDef {
    prism_luau::take_errors();
    let def = crate::tools().into_iter().find(|t| t.id.0 == id);
    def.unwrap_or_else(|| panic!("{id} is a built-in"))
}

/// Held by each test: they share the hook error queue ([`no_hook_errors`]).
fn serial() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// Asserts no Luau hook failed: a failing hook falls back silently.
fn no_hook_errors() {
    let errors = prism_luau::take_errors();
    assert!(errors.is_empty(), "{errors:?}");
}

/// Equal down to the bits of every number.
fn same<T: std::fmt::Debug>(a: &T, b: &T) -> bool {
    format!("{a:?}") == format!("{b:?}")
}

/// `p` with every param it lacks at its default, as the app reads it (and as a Luau
/// `migrate`'s result comes back).
fn complete(def: &ToolDef, mut p: Params) -> Params {
    for (k, v) in def.default_params().0 {
        p.0.entry(k).or_insert(v);
    }
    p
}

/// xorshift64*: deterministic random inputs.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// In `0..n`.
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn chance(&mut self, n: usize) -> bool {
        self.below(n) == 0
    }

    /// Uniform in `lo..hi`.
    fn f32(&mut self, lo: f32, hi: f32) -> f32 {
        let u = (self.next() >> 40) as f32 / (1u64 << 24) as f32;
        lo + (hi - lo) * u
    }

    /// One of `edges` one time in four, else uniform in `lo..hi`.
    fn value(&mut self, lo: f32, hi: f32, edges: &[f32]) -> f32 {
        if !edges.is_empty() && self.chance(4) {
            edges[self.below(edges.len())]
        } else {
            self.f32(lo, hi)
        }
    }

    fn pt(&mut self, lo: f32, hi: f32) -> Pt {
        Pt::new(self.f32(lo, hi), self.f32(lo, hi))
    }
}

/// Render scales: tiny previews to zoom, with products on rounding edges.
const SCALES: [f32; 14] = [0.01, 0.05, 0.1, 0.125, 0.2, 0.25, 1.0 / 3.0, 0.5, 0.6, 0.75, 1.0, 1.5, 2.0, 4.0];

fn ctx(scale: f32) -> Ctx {
    Ctx::new(scale, Size::new(6000, 4000), Rect::from_size(1.0, 2.0 / 3.0))
}

// ── presence ────────────────────────────────────────────────────────

fn presence_params(def: &ToolDef, dehaze: f32, texture: f32, clarity: f32) -> Params {
    let mut p = def.default_params();
    let Some(ParamValue::Struct(s)) = p.0.get_mut("presence") else {
        panic!("presence is a struct")
    };
    for (k, v) in [("dehaze", dehaze), ("texture", texture), ("clarity", clarity)] {
        s.insert(k.into(), ParamValue::Float(v));
    }
    p
}

#[test]
fn presence_halo() {
    let _turn = serial();
    let def = tool("builtin.presence");
    let halo = def.callbacks.halo.clone().expect("Luau halo");
    let mut rng = Rng(1);
    let mut scales = SCALES.to_vec();
    scales.extend((1..=3000).map(|i| i as f32 * 0.00123));
    scales.extend((0..3000).map(|_| rng.f32(0.0, 8.0)));
    for scale in scales {
        let c = ctx(scale);
        for stages in 0..8u32 {
            let v = |bit: u32, rng: &mut Rng| {
                if stages & (1 << bit) != 0 { rng.value(-100.0, 100.0, &[-100.0, 100.0, 1e-6]) } else { 0.0 }
            };
            let p = presence_params(&def, v(0, &mut rng), v(1, &mut rng), v(2, &mut rng));
            assert_eq!(halo(&p, &c), rust::presence_halo(&p, &c), "scale {scale}, stages {stages:03b}");
        }
    }
    no_hook_errors();
}

/// A probe image: `w × h` random pixels, with the values that test the dark channel's edges
/// (negatives, both zeros, NaN, infinity) mixed in at `odd` of every 8.
fn probe_image(rng: &mut Rng, w: u32, h: u32, odd: usize, levels: usize) -> CpuImage {
    let special = [0.0, -0.0, -0.5, f32::NAN, f32::INFINITY, 1e30, 1.0, 0.02];
    let data = (0..w * h)
        .map(|_| {
            let mut px = [0.0f32; 4];
            for c in &mut px[..3] {
                *c = if rng.below(8) < odd {
                    special[rng.below(special.len())]
                } else if levels > 0 {
                    // Few levels: many ties in the dark channel.
                    rng.below(levels) as f32 / levels as f32
                } else {
                    rng.f32(-0.1, 1.5)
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
fn presence_probe() {
    let _turn = serial();
    let def = tool("builtin.presence");
    let probe = def.callbacks.frame_probe.clone().expect("Luau probe");
    let mut rng = Rng(2);
    let c = ctx(0.03);
    for dehaze in [0.0, 30.0, -30.0] {
        let p = presence_params(&def, dehaze, 0.0, 0.0);
        assert_eq!((probe.needed)(&p, &c), dehaze != 0.0);
    }
    let p = presence_params(&def, 30.0, 0.0, 0.0);
    let mut sizes = vec![(0, 0), (1, 1), (1, 7), (7, 1), (2, 2), (16, 16), (128, 85), (85, 128), (128, 128)];
    sizes.extend((0..150).map(|_| (1 + rng.below(128) as u32, 1 + rng.below(128) as u32)));
    for (i, (w, h)) in sizes.into_iter().enumerate() {
        let odd = [0, 0, 1, 4, 8][i % 5];
        let levels = [0, 3, 0, 1, 0, 50][i % 6];
        let input = probe_image(&mut rng, w, h, odd, levels);
        let pc = ProbeCtx {
            input,
            working: Default::default(),
            ctx: c.clone(),
        };
        let lua = (probe.compute)(&p, &pc);
        let want = rust::presence_airlight_probe(&pc);
        assert!(lua.data.is_empty());
        assert!(
            same(&lua.stat, &want),
            "{w}×{h} (odd {odd}, levels {levels}): {:?} vs {want:?} {:?}",
            lua.stat,
            prism_luau::take_errors()
        );
    }
    no_hook_errors();
}

// ── mask feather ────────────────────────────────────────────────────

#[test]
fn feather_halo() {
    let _turn = serial();
    let def = tool("builtin.mask.feather");
    let halo = def.callbacks.halo.clone().expect("Luau halo");
    let mut rng = Rng(3);
    for i in 0..20_000 {
        let scale = if i < 2000 { SCALES[i % SCALES.len()] } else { rng.f32(0.0, 4.0) };
        let radius = rng.value(0.0, 200.0, &[0.0, 200.0, 42.0, 42.000004, 10.5]);
        let p = def.default_params().with("radius", radius);
        let c = ctx(scale);
        assert_eq!(halo(&p, &c), rust::feather_halo(&p, &c), "radius {radius}, scale {scale}");
    }
    no_hook_errors();
}

// ── linear and radial masks ─────────────────────────────────────────

/// Runs `handles` and `drag` of the Luau tool and the Rust reference on `n` random params,
/// each dragged by every id at random positions (and an unknown id, which changes nothing).
#[allow(clippy::type_complexity, clippy::too_many_arguments)]
fn handles_and_drags(
    id: &str,
    ids: &[&str],
    n: usize,
    rng: &mut Rng,
    params: &dyn Fn(&mut Rng, Params) -> Params,
    positions: &dyn Fn(&mut Rng, &Params) -> Vec<Pt>,
    handles: fn(&Params, &Ctx) -> Vec<prism_core::tool::Handle>,
    drag: fn(&mut Params, &Ctx, &str, Pt),
    exact: &dyn Fn(&Params) -> bool,
) -> usize {
    let def = tool(id);
    let (lh, ld) = (def.callbacks.handles.clone().unwrap(), def.callbacks.drag.clone().unwrap());
    let c = ctx(0.25);
    let mut inexact = 0;
    for _ in 0..n {
        let p = params(rng, def.default_params());
        let check: &dyn Fn(&dyn std::fmt::Debug, &dyn std::fmt::Debug) -> bool =
            if exact(&p) { &|a, b| format!("{a:?}") == format!("{b:?}") } else { &close };
        inexact += usize::from(!exact(&p));
        let (a, b) = (lh(&p, &c), handles(&p, &c));
        assert!(check(&a, &b), "{p:?}: handles {a:?} vs {b:?}");
        for &hid in ids.iter().chain(&["nothing"]) {
            for at in positions(rng, &p) {
                let (mut a, mut b) = (p.clone(), p.clone());
                ld(&mut a, &c, hid, at);
                drag(&mut b, &c, hid, at);
                assert!(check(&a, &complete(&def, b.clone())), "{p:?}: drag {hid} to {at:?}: {a:?} vs {b:?}");
            }
        }
    }
    no_hook_errors();
    inexact
}

/// Whether every number in `a`'s and `b`'s `{:?}` is within 1e-3 of the other's, relative
/// to 1 + its size, and the rest of the text is the same.
fn close(a: &dyn std::fmt::Debug, b: &dyn std::fmt::Debug) -> bool {
    let split = |s: String| -> Vec<String> {
        let mut parts = Vec::new();
        let mut cur = String::new();
        let mut num = false;
        for ch in s.chars() {
            let n = ch.is_ascii_digit() || ch == '.' || ch == '-' || ch == 'e';
            if n != num && !cur.is_empty() {
                parts.push(std::mem::take(&mut cur));
            }
            num = n;
            cur.push(ch);
        }
        parts.push(cur);
        parts
    };
    let (a, b) = (split(format!("{a:?}")), split(format!("{b:?}")));
    a.len() == b.len()
        && a.iter().zip(&b).all(|(x, y)| match (x.parse::<f64>(), y.parse::<f64>()) {
            (Ok(x), Ok(y)) => (x - y).abs() <= 1e-3 * (1.0 + y.abs()),
            _ => x == y,
        })
}

#[test]
fn linear_handles_and_drag() {
    let _turn = serial();
    let mut rng = Rng(4);
    let inexact = handles_and_drags(
        "builtin.mask.linear",
        &["start", "end", "move"],
        3000,
        &mut rng,
        &|rng, p| {
            let edge = rng.chance(10);
            let start = if edge { Pt::new(0.5, 0.5) } else { rng.pt(-0.5, 1.5) };
            let end = if edge { start } else { rng.pt(-0.5, 1.5) };
            p.with("start", start).with("end", end)
        },
        &|rng, p| {
            let start: Pt = p.get("start").unwrap();
            vec![rng.pt(-1.0, 2.0), start, rng.pt(0.0, 1e-3)]
        },
        rust::linear_handles,
        rust::linear_drag,
        &|_| true,
    );
    assert_eq!(inexact, 0);
}

/// The radial mask turns points by its angle with `sin` and `cos`. Where Rust's f32 ones
/// (the platform's `sinf` and `cosf`) are correctly rounded for the angle, the Luau hooks
/// give exactly Rust's answers; elsewhere (about 1 % of angles with glibc 2.41) Rust's are
/// an ulp off, and the answers only agree closely. Rust's answers there differ between
/// platforms anyway (glibc, Android's bionic).
#[test]
fn radial_handles_and_drag() {
    let _turn = serial();
    let mut rng = Rng(5);
    let inexact = handles_and_drags(
        "builtin.mask.radial",
        &["center", "width", "height", "rotation", "feather"],
        3000,
        &mut rng,
        &|rng, p| {
            p.with("center", rng.pt(-0.5, 1.5))
                .with("radius_x", rng.value(0.001, 2.0, &[0.001, 2.0, 0.2]))
                .with("radius_y", rng.value(0.001, 2.0, &[0.001, 2.0, 0.15]))
                .with("angle", rng.value(-180.0, 180.0, &[-180.0, 180.0, 0.0, 90.0, -90.0, 45.0, 30.0]))
                .with("feather", rng.value(0.0, 100.0, &[0.0, 100.0, 50.0]))
        },
        &|rng, p| {
            let center: Pt = p.get("center").unwrap();
            vec![
                rng.pt(-1.0, 3.0),
                center,
                Pt::new(center.x + 1e-7, center.y),
                Pt::new(center.x, center.y - rng.f32(0.0, 0.5)),
            ]
        },
        rust::radial_handles,
        rust::radial_drag,
        &|p| {
            let a = p.get::<f32>("angle").unwrap().to_radians();
            a.sin() == (a as f64).sin() as f32 && a.cos() == (a as f64).cos() as f32
        },
    );
    println!("radial: {inexact} of 3000 angles compared loosely");
    assert!(inexact < 3000 / 20, "{inexact} of 3000 angles where Rust's sinf or cosf is off");
}

// ── brush ───────────────────────────────────────────────────────────

#[test]
fn brush_strokes() {
    let _turn = serial();
    let def = tool("builtin.mask.brush");
    let stroke = def.callbacks.stroke.clone().expect("Luau stroke");
    let mut rng = Rng(6);
    let c = ctx(0.25);
    for _ in 0..200 {
        let mut p = def
            .default_params()
            .with("size", rng.value(0.001, 0.3, &[0.001, 0.3, 0.03]))
            .with("feather", rng.value(0.0, 100.0, &[0.0, 100.0, 50.0, 33.3]))
            .with("flow", rng.value(1.0, 100.0, &[1.0, 100.0, 7.0]))
            .with("mode", ParamValue::Enum(rng.below(2)));
        let mut q = p.clone();
        for _ in 0..60 {
            let phase = match rng.below(6) {
                0 => Phase::Begin,
                1 => Phase::End,
                _ => Phase::Move,
            };
            let ev = StrokeEvent {
                phase,
                at: rng.pt(-0.2, 1.2),
                pressure: rng.value(0.0, 1.0, &[0.0, 1.0]),
            };
            if rng.chance(8) {
                // The brush's settings change between strokes.
                let feather = rng.f32(0.0, 100.0);
                p.set("feather", feather);
                q.set("feather", feather);
            }
            stroke(&mut p, &c, ev);
            rust::brush_stroke(&mut q, &c, ev);
            assert!(same(&p, &q), "{ev:?}: {p:?} vs {q:?}");
        }
    }
    no_hook_errors();
}

/// Runs the Luau and the Rust `migrate` of tool `id` on `old` from version `from`.
fn migrate_both(def: &ToolDef, rust: &dyn Fn(u32, Params) -> Params, from: u32, old: &Params) {
    let lua = (def.callbacks.migrate.as_ref().expect("Luau migrate"))(from, old.clone())
        .unwrap_or_else(|e| panic!("v{from} {old:?}: {e}"));
    let want = complete(def, rust(from, old.clone()));
    assert!(same(&lua, &want), "v{from} {old:?}:\n{lua:?}\nvs\n{want:?}");
}

/// Random strokes, as saved.
fn strokes(rng: &mut Rng) -> Vec<Stroke> {
    (0..rng.below(4))
        .map(|_| Stroke {
            points: (0..1 + rng.below(20))
                .map(|_| StrokePoint {
                    at: rng.pt(0.0, 1.0),
                    pressure: rng.f32(0.0, 1.0),
                })
                .collect(),
            radius: rng.f32(0.001, 0.3),
            hardness: rng.f32(0.0, 1.0),
            flow: rng.f32(0.01, 1.0),
            erase: rng.chance(2),
        })
        .collect()
}

#[test]
fn brush_migrate() {
    let _turn = serial();
    let def = tool("builtin.mask.brush");
    let mut rng = Rng(7);
    for i in 0..2000 {
        // v1: `erase` and `hardness`, sometimes missing.
        let mut v1 = Params::default().with("strokes", strokes(&mut rng)).with("size", rng.f32(0.001, 0.3));
        v1.set("flow", rng.f32(1.0, 100.0));
        if i % 7 != 0 {
            v1.set("erase", ParamValue::Bool(rng.chance(2)));
        }
        if i % 5 != 0 {
            v1.set("hardness", rng.value(0.0, 100.0, &[0.0, 100.0, 80.0]));
        }
        migrate_both(&def, &rust::migrate_brush, 1, &v1);
        // v2 params are left as they are.
        let mut v2 = def.default_params().with("strokes", strokes(&mut rng));
        v2.set("mode", ParamValue::Enum(rng.below(2)));
        v2.set("feather", rng.f32(0.0, 100.0));
        migrate_both(&def, &rust::migrate_brush, 2, &v2);
    }
    no_hook_errors();
}

// ── tone curve and colour grading ───────────────────────────────────

fn curve(rng: &mut Rng) -> Curve {
    let mut points: Vec<Pt> = (0..2 + rng.below(6)).map(|_| rng.pt(0.0, 1.0)).collect();
    points.sort_by(|a, b| a.x.total_cmp(&b.x));
    Curve { points }
}

#[test]
fn tone_curve_migrate() {
    let _turn = serial();
    let def = tool("builtin.tone_curve");
    let mut rng = Rng(8);
    let v2_only = ["luminance", "lum_sat", "hue_hue", "hue_sat", "hue_lum"];
    for i in 0..500 {
        let mut p = Params::default();
        for key in ["master", "red", "green", "blue"] {
            if !rng.chance(5) {
                p.set(key, curve(&mut rng));
            }
        }
        migrate_both(&def, &rust::migrate_tone_curve, 1, &p);
        // Some v2 curves already there (a record from a newer build saved as v1).
        for key in v2_only {
            if i % 3 == 0 && rng.chance(2) {
                p.set(key, curve(&mut rng));
            }
        }
        migrate_both(&def, &rust::migrate_tone_curve, 1, &p);
        let v2 = def.default_params().with("hue_sat", curve(&mut rng));
        migrate_both(&def, &rust::migrate_tone_curve, 2, &v2);
    }
    no_hook_errors();
}

#[test]
fn color_grading_migrate() {
    let _turn = serial();
    let def = tool("builtin.color_grading");
    let mut rng = Rng(9);
    let hue_edges = [0.0, -0.0, 360.0, 359.99, -30.0, 400.0, 720.0, 28.966, 264.06, 180.0, 120.0, 240.0];
    for i in 0..1500 {
        let mut p = Params::default();
        for key in ["shadows", "midtones", "highlights"] {
            let wheel = WheelVal {
                hue: rng.value(-720.0, 720.0, &hue_edges),
                sat: if rng.chance(4) { 0.0 } else { rng.f32(0.0, 1.0) },
                lum: rng.value(-1.0, 1.0, &[0.0]),
            };
            p.set(key, wheel);
        }
        p.set("balance", rng.f32(-100.0, 100.0));
        migrate_both(&def, &rust::migrate_color_grading, 1, &p);
        if i % 4 == 0 {
            p.set("global", WheelVal { hue: rng.f32(0.0, 360.0), sat: 0.5, lum: 0.0 });
        }
        migrate_both(&def, &rust::migrate_color_grading, 2, &p);
        p.set("global", WheelVal::default());
        migrate_both(&def, &rust::migrate_color_grading, 3, &p);
    }
    no_hook_errors();
}

// ── white balance ───────────────────────────────────────────────────

#[test]
fn white_balance_on_change() {
    let _turn = serial();
    use prism_core::color::Cct;
    let def = tool("builtin.white_balance");
    let lua = def.callbacks.on_change.clone().expect("Luau on_change");
    let rust = rust::white_balance_on_change(&def);
    let mut rng = Rng(10);
    let paths = ["mode", "temperature", "tint", "nothing"].map(prism_core::ParamPath::parse);
    for _ in 0..20_000 {
        let mut c = ctx(0.25);
        if !rng.chance(3) {
            c.as_shot = Some(Cct {
                kelvin: rng.value(2000.0, 50000.0, &[2000.0, 50000.0, 6500.0, 5003.7]) as f64 + rng.f32(0.0, 1.0) as f64 * 1e-3,
                tint: rng.value(-150.0, 150.0, &[0.0, -150.0, 150.0]) as f64,
            });
        }
        let p = def
            .default_params()
            .with("mode", ParamValue::Enum(rng.below(2)))
            .with("temperature", rng.value(2000.0, 50000.0, &[2000.0, 6500.0, 50000.0]))
            .with("tint", rng.value(-150.0, 150.0, &[-150.0, 0.0, 150.0]));
        let path = &paths[rng.below(paths.len())];
        let (mut a, mut b) = (p.clone(), p.clone());
        lua(&mut a, &c, path);
        rust(&mut b, &c, path);
        assert!(same(&a, &b), "{path} on {p:?} with {:?}: {a:?} vs {b:?}", c.as_shot);
    }
    no_hook_errors();
}

#[test]
fn white_balance_migrate() {
    let _turn = serial();
    let def = tool("builtin.white_balance");
    let rust_migrate = rust::white_balance_migrate(&def);
    let rust = |from, p| rust_migrate(from, p).unwrap();
    let mut rng = Rng(11);
    for i in 0..5000 {
        let mut v1 = Params(BTreeMap::new());
        if i % 9 != 0 {
            v1.set("temperature", rng.value(2000.0, 12000.0, &[6500.0, 2000.0, 12000.0]));
        }
        if i % 11 != 0 {
            v1.set("tint", rng.value(-150.0, 150.0, &[0.0, -0.0, -150.0, 150.0]));
        }
        migrate_both(&def, &rust, 1, &v1);
        let v2 = def
            .default_params()
            .with("mode", ParamValue::Enum(rng.below(2)))
            .with("temperature", rng.f32(2000.0, 50000.0))
            .with("tint", rng.f32(-150.0, 150.0));
        migrate_both(&def, &rust, 2, &v2);
    }
    no_hook_errors();
}

// ── timings ─────────────────────────────────────────────────────────

/// The best of 5 rounds of `n` calls of `f`, per call.
fn per_call(n: u32, mut f: impl FnMut()) -> std::time::Duration {
    (0..5)
        .map(|_| {
            let t = std::time::Instant::now();
            for _ in 0..n {
                f();
            }
            t.elapsed() / n
        })
        .min()
        .unwrap()
}

/// Per-call times of the ported hooks, Rust then Luau (`docs/plans/luau-builtins.md`,
/// "Speed"). Prints and checks nothing; run with
/// `cargo test --release -p prism-tools --lib timings -- --ignored --nocapture`.
#[test]
#[ignore = "prints timings"]
fn timings() {
    let _turn = serial();
    let c = ctx(0.25);
    let show = |what: &str, rust: std::time::Duration, lua: std::time::Duration| {
        println!("{what:<34} rust {rust:>10.2?}  luau {lua:>10.2?}");
    };

    let wb = tool("builtin.white_balance");
    let (lua, rust) = (wb.callbacks.on_change.clone().unwrap(), rust::white_balance_on_change(&wb));
    let mut shot = c.clone();
    shot.as_shot = Some(prism_core::color::Cct { kelvin: 5200.0, tint: 8.0 });
    let path = prism_core::ParamPath::parse("temperature");
    let p = wb.default_params().with("mode", ParamValue::Enum(1)).with("temperature", 4800.0f32);
    let mut q = p.clone();
    let t_rust = per_call(20_000, || rust(&mut q, &shot, &path));
    let mut q = p.clone();
    let t_lua = per_call(20_000, || lua(&mut q, &shot, &path));
    show("white balance on_change", t_rust, t_lua);

    let radial = tool("builtin.mask.radial");
    let p = radial.default_params().with("angle", 30.0f32);
    let (lh, ld) = (radial.callbacks.handles.clone().unwrap(), radial.callbacks.drag.clone().unwrap());
    show(
        "radial handles",
        per_call(20_000, || drop(std::hint::black_box(rust::radial_handles(&p, &c)))),
        per_call(20_000, || drop(std::hint::black_box(lh(&p, &c)))),
    );
    let mut i = 0u32;
    let mut q = p.clone();
    let t_rust = per_call(20_000, || {
        i += 1;
        rust::radial_drag(&mut q, &c, "width", Pt::new(0.5 + (i % 100) as f32 * 0.002, 0.4));
    });
    let mut q = p.clone();
    let t_lua = per_call(20_000, || {
        i += 1;
        ld(&mut q, &c, "width", Pt::new(0.5 + (i % 100) as f32 * 0.002, 0.4));
    });
    show("radial drag", t_rust, t_lua);

    let brush = tool("builtin.mask.brush");
    let stroke = brush.callbacks.stroke.clone().unwrap();
    for n in [100, 1000, 10_000] {
        let mut rng = Rng(12);
        let strokes = vec![Stroke {
            points: (0..n).map(|_| StrokePoint { at: rng.pt(0.0, 1.0), pressure: 1.0 }).collect(),
            radius: 0.03,
            hardness: 0.5,
            flow: 1.0,
            erase: false,
        }];
        let p = brush.default_params().with("strokes", strokes);
        let ev = StrokeEvent { phase: Phase::Move, at: Pt::new(0.5, 0.5), pressure: 1.0 };
        let rounds = (200_000 / n) as u32;
        show(
            &format!("brush stroke move, {n} points"),
            per_call(rounds, || rust::brush_stroke(&mut p.clone(), &c, ev)),
            per_call(rounds, || stroke(&mut p.clone(), &c, ev)),
        );
    }

    let presence = tool("builtin.presence");
    let fp = presence.callbacks.frame_probe.clone().unwrap();
    let p = presence_params(&presence, 30.0, 0.0, 0.0);
    for (w, h) in [(128, 85), (128, 128)] {
        let pc = ProbeCtx {
            input: probe_image(&mut Rng(13), w, h, 0, 0),
            working: Default::default(),
            ctx: ctx(0.03),
        };
        show(
            &format!("presence probe, {w}×{h}"),
            per_call(20, || { std::hint::black_box(rust::presence_airlight_probe(&pc)); }),
            per_call(20, || drop(std::hint::black_box((fp.compute)(&p, &pc)))),
        );
    }

    let grading = tool("builtin.color_grading");
    let migrate = grading.callbacks.migrate.clone().unwrap();
    let v1 = Params::default()
        .with("shadows", WheelVal { hue: 200.0, sat: 0.5, lum: 0.0 })
        .with("midtones", WheelVal { hue: 30.0, sat: 0.3, lum: 0.0 })
        .with("highlights", WheelVal { hue: 90.0, sat: 0.2, lum: 0.0 });
    show(
        "color grading migrate v1",
        per_call(200, || drop(std::hint::black_box(rust::migrate_color_grading(1, v1.clone())))),
        per_call(200, || drop(std::hint::black_box(migrate(1, v1.clone())))),
    );
    no_hook_errors();
}
