//! Conformance of the built-in hooks ported to Luau (`docs/plans/luau-builtins.md`): each
//! tool's `tool.luau`, as the app attaches it ([`crate::tools`]), and the Rust hook it
//! replaced run on the same inputs, many random and the edge cases, and must give identical
//! outputs. The Rust hooks are test-only: in [`crate::reference`], or `#[cfg(test)]` next
//! to the app code they share helpers with (RAW Vignette's, the AI mask's). Numbers compare
//! by their bits (through `{:?}`, which tells -0 from 0), params after `migrate` once both
//! are filled with the defaults the app fills them with.
//!
//! The exception is maths Rust takes from the platform's f32 functions (`sinf`, `cosf`,
//! `exp2f`, `logf`, `expf`, `atan2f`), which aren't always correctly rounded, while Luau's
//! are (doubles, rounded to f32). Where they are, the answers are held exact; elsewhere
//! they only agree closely. See [`radial_handles_and_drag`], [`geometry_maps`] and
//! [`vignette_probe`].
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
    close_within(a, b, 1e-3)
}

/// [`close`] within `tol`.
fn close_within(a: &dyn std::fmt::Debug, b: &dyn std::fmt::Debug, tol: f64) -> bool {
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
            (Ok(x), Ok(y)) => (x - y).abs() <= tol * (1.0 + y.abs()),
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

/// The neutral eyedropper: the editor's Rust maths took the working-space colour, the hook
/// takes it as XYZ (D65) in f32, so the answers agree closely, not to the bit: within 0.001
/// mired and 0.001 of Tint, and with the same message. Colours within 1e-5 of a brightness
/// threshold may fall either side of it and are skipped.
#[test]
fn white_balance_pick() {
    let _turn = serial();
    use prism_core::color::{Cct, Primaries, WorkingSpace, rgb_matrix};
    let def = tool("builtin.white_balance");
    let pick = def.callbacks.pick.clone().expect("Luau pick");
    assert_eq!(def.pick.as_deref(), Some("temperature"));
    let working = WorkingSpace::default();
    let to_xyz = working.to_xyz_d65();
    let to_709 = rgb_matrix(&working.primaries, &Primaries::REC709);
    let mut rng = Rng(12);
    let (mut picked, mut refused, mut edge, mut worst) = (0, 0, 0, (0.0f64, 0.0f32));
    for i in 0..20_000 {
        let mut c = ctx(0.25);
        if !rng.chance(3) {
            c.as_shot = Some(Cct {
                kelvin: rng.value(2000.0, 50000.0, &[2000.0, 50000.0, 6500.0, 5003.7]) as f64,
                tint: rng.value(-150.0, 150.0, &[0.0, -150.0, 150.0]) as f64,
            });
        }
        let p = def
            .default_params()
            .with("mode", ParamValue::Enum(rng.below(2)))
            .with("temperature", rng.value(2000.0, 50000.0, &[6500.0]))
            .with("tint", rng.value(-150.0, 150.0, &[0.0]));
        // Mostly greys with a cast, then strong colours, the dark and bright ends, and a
        // colour outside the working space's gamut now and then.
        let grey = rng.value(0.001, 1.0, &[0.003, 0.0045, 0.9, 0.96]);
        let cast = [0.02, 0.2, 1.0][i % 3];
        let mut rgb = [0; 3].map(|_| grey * (1.0 + rng.f32(-cast, cast)));
        if rng.chance(40) {
            rgb[rng.below(3)] = rng.f32(-0.05, 0.0);
        }
        let raw = rng.chance(2);
        let want = rust::white_balance_pick(&def, &c, &working, rgb, raw);
        let xyz = to_xyz.apply(rgb.map(f64::from)).map(|v| v as f32);
        let got = pick(&p, &c, xyz, raw);
        let max = rgb.into_iter().fold(f32::MIN, f32::max);
        let max_709 = to_709.apply(rgb.map(f64::from)).into_iter().fold(f64::MIN, f64::max) as f32;
        let near = |v: f32, t: f32| (v - t).abs() <= 1e-5 * t.max(1.0);
        if near(max, 0.004) || near(max, 0.95) || (!raw && near(max_709, 0.99)) {
            edge += 1;
            continue;
        }
        match want {
            Err(msg) => {
                refused += 1;
                assert_eq!(got.params, None, "{rgb:?} raw {raw}: {msg}");
                assert_eq!(got.message.as_deref(), Some(msg), "{rgb:?} raw {raw}");
            }
            Ok((t, n)) => {
                picked += 1;
                assert_eq!(got.message, None, "{rgb:?}");
                let q = got.params.unwrap_or_else(|| panic!("{rgb:?} raw {raw}: no params"));
                let (qt, qn) = (q.get::<f32>("temperature").unwrap(), q.get::<f32>("tint").unwrap());
                let mired = (1e6 / f64::from(qt) - 1e6 / f64::from(t)).abs();
                worst = (worst.0.max(mired), worst.1.max((qn - n).abs()));
                assert!(mired < 1e-3 && (qn - n).abs() < 1e-3, "{rgb:?} {:?}: {qt} {qn} vs {t} {n}", c.as_shot);
                assert_eq!(q.value("mode"), p.value("mode"), "the mode is on_change's to switch");
            }
        }
    }
    println!("white balance pick: {picked} picked, {refused} refused, {edge} on an edge; worst {worst:?}");
    assert!(picked > 5000 && refused > 1000, "{picked} {refused}");
    no_hook_errors();
}

// ── geometry ────────────────────────────────────────────────────────

/// Geometry's input frames (Pt units): landscape, portrait, square, 16:9.
const FRAMES: [[f32; 2]; 4] = [[1.0, 2.0 / 3.0], [2.0 / 3.0, 1.0], [1.0, 1.0], [1.0, 0.5625]];

/// Sets field `key` of struct param `group`.
fn set_field(p: &mut Params, group: &str, key: &str, v: impl Into<ParamValue>) {
    assert!(crate::set_struct_field(p, group, key, v.into()), "{group}.{key}");
}

/// A guide as `geometry.guides` stores it; `enabled` None leaves the field out.
fn guide(start: Pt, end: Pt, enabled: Option<bool>) -> ParamValue {
    let mut m = BTreeMap::from([("start".to_string(), ParamValue::Point(start)), ("end".to_string(), ParamValue::Point(end))]);
    if let Some(e) = enabled {
        m.insert("enabled".into(), ParamValue::Bool(e));
    }
    ParamValue::Struct(m)
}

/// Random Geometry params for input frame `frame`: each field at its default half the time,
/// else random with its range's ends mixed in.
fn geometry_params(rng: &mut Rng, def: &ToolDef, frame: [f32; 2]) -> Params {
    let mut p = def.default_params();
    if !rng.chance(4) {
        // In the params' spec (finite): the app clamps or refuses anything else on write.
        let edges = [-0.1, 0.0, 1e-5, frame[0].min(frame[1]), 100.0];
        let (a, b) = (rng.value(-0.1, frame[0] + 0.1, &edges), rng.value(-0.1, frame[0] + 0.1, &edges));
        let (c, d) = (rng.value(-0.1, frame[1] + 0.1, &edges), rng.value(-0.1, frame[1] + 0.1, &edges));
        set_field(&mut p, "crop", "rect", Rect::new(Pt::new(a.min(b), c.min(d)), Pt::new(a.max(b), c.max(d))));
    }
    set_field(&mut p, "crop", "aspect", ParamValue::Enum(rng.below(8)));
    set_field(&mut p, "crop", "orientation", ParamValue::Enum(rng.below(3)));
    set_field(&mut p, "crop", "rotate90", ParamValue::Enum(rng.below(4)));
    set_field(&mut p, "crop", "flip_h", rng.chance(3));
    set_field(&mut p, "crop", "flip_v", rng.chance(3));
    let mut slider = |rng: &mut Rng, key: &str, lo: f32, hi: f32| {
        if !rng.chance(2) {
            set_field(&mut p, "geometry", key, rng.value(lo, hi, &[lo, hi, lo + 1e-3, hi - 0.5]));
        }
    };
    for key in ["distortion", "vertical", "horizontal", "aspect", "offset_x", "offset_y"] {
        slider(rng, key, -100.0, 100.0);
    }
    slider(rng, "rotate", -45.0, 45.0);
    slider(rng, "scale", 50.0, 400.0);
    for key in ["guide_vertical", "guide_horizontal", "guide_rotate"] {
        if rng.chance(4) {
            slider(rng, key, -20.0, 20.0);
        }
    }
    let straighten = p.get_at_as::<f32>("geometry.rotate").unwrap();
    set_field(&mut p, "crop", "straighten", straighten);
    set_field(&mut p, "geometry", "constrain", !rng.chance(4));
    set_field(&mut p, "geometry", "scale_manual", rng.chance(4));
    if rng.chance(3) {
        let guides = (0..1 + rng.below(5))
            .map(|_| {
                let (a, b) = (rng.pt(0.0, frame[0].min(frame[1])), rng.pt(0.0, frame[0].min(frame[1])));
                // Every field set: the app fills a missing one with its default when Luau
                // writes the list back, where Rust left it out (both read it as the default).
                guide(a, b, Some(!rng.chance(3)))
            })
            .collect();
        set_field(&mut p, "geometry", "guides", ParamValue::List(guides));
    }
    p
}

/// A context on input frame `frame`, sometimes with the lens's focal length and crop
/// factor (the keystone's focal length), sometimes with a lens warp the develop applies
/// (green barrel or pincushion distortion).
fn geometry_ctx(rng: &mut Rng, frame: [f32; 2]) -> Ctx {
    let mut c = Ctx::new(0.25, Size::new(6000, 4000), Rect::from_size(frame[0], frame[1]));
    if rng.chance(2) {
        c.lens = Some(std::sync::Arc::new(prism_core::io::LensInfo {
            focal_length: (!rng.chance(4)).then(|| rng.value(8.0, 600.0, &[24.0, 50.0, 0.0, f32::NAN])),
            crop_factor: Some(rng.value(0.5, 7.0, &[1.0, 1.5, 0.0])),
            ..Default::default()
        }));
    }
    if rng.chance(4) {
        let k = rng.f32(-0.06, 0.06);
        let n = 2 + rng.below(30);
        let plane: Vec<f32> = (0..n).map(|i| 1.0 + k * (i as f32 / (n - 1) as f32).powi(2)).collect();
        let centre = [rng.f32(0.4, 0.6), rng.f32(0.4, 0.6)];
        c.lens_warp = Some(std::sync::Arc::new(prism_core::io::LensWarp::for_tests(
            centre,
            [plane.clone(), plane.clone(), plane],
        )));
    }
    c
}

/// Rust's f32 `sin` and `cos` at `degrees` agree with the correctly rounded ones Luau has.
fn trig_exact(degrees: f32) -> bool {
    let a = degrees.to_radians();
    a.sin() == (a as f64).sin() as f32 && a.cos() == (a as f64).cos() as f32
}

/// Whether every transcendental Geometry's maps take of `p` is correctly rounded in Rust:
/// the keystone and rotation angles' sine and cosine, and Aspect's `exp2`. Then the Luau
/// maps give exactly Rust's answers.
fn geometry_exact(p: &Params) -> bool {
    let g = crate::GeomParams::from_params(p);
    let x = g.aspect / 200.0;
    trig_exact(g.total_vertical() / 100.0 * 22.0)
        && trig_exact(g.total_horizontal() / 100.0 * 22.0)
        && trig_exact(g.total_rotate())
        && trig_exact(-g.total_rotate())
        && x.exp2() == (x as f64).exp2() as f32
}

#[test]
fn geometry_maps() {
    let _turn = serial();
    let def = tool("builtin.geometry");
    let cb = &def.callbacks;
    let (inverse, forward, bounds) = (cb.inverse.clone().unwrap(), cb.forward.clone().unwrap(), cb.bounds.clone().unwrap());
    let rust_bounds = |p: &Params, frame: Rect| {
        let g = crate::GeomParams::from_params(p);
        crate::effective_crop(&g, g.pre_crop_frame([frame.width(), frame.height()]))
    };
    let mut rng = Rng(20);
    let mut inexact = 0;
    for i in 0..4000 {
        let frame = FRAMES[i % FRAMES.len()];
        let p = geometry_params(&mut rng, &def, frame);
        let c = geometry_ctx(&mut rng, frame);
        let exact = geometry_exact(&p);
        inexact += usize::from(!exact);
        let check = |a: &dyn std::fmt::Debug, b: &dyn std::fmt::Debug| if exact { format!("{a:?}") == format!("{b:?}") } else { close(a, b) };
        let out = bounds(&p, &c, c.frame);
        assert!(same(&out, &rust_bounds(&p, c.frame)), "bounds of {p:?}");
        let mut points = vec![Pt::new(0.0, 0.0), Pt::new(out.width(), out.height()), Pt::new(out.width() * 0.5, 0.0)];
        points.extend((0..8).map(|_| rng.pt(-0.2, 1.2)));
        for at in points {
            let (a, b) = (inverse(&p, &c, at), rust::geometry_inverse(&p, &c, at));
            assert!(check(&a, &b), "inverse {at:?} of {p:?} with {:?}: {a:?} vs {b:?}", c.lens);
            let (a, b) = (forward(&p, &c, at), rust::geometry_forward(&p, &c, at));
            assert!(check(&a, &b), "forward {at:?} of {p:?} with {:?}: {a:?} vs {b:?}", c.lens);
        }
    }
    println!("geometry maps: {inexact} of 4000 params compared loosely");
    assert!(inexact < 4000 / 4, "{inexact}");
    no_hook_errors();
}

#[test]
fn geometry_handles_and_drag() {
    let _turn = serial();
    let def = tool("builtin.geometry");
    let (handles, drag) = (def.callbacks.handles.clone().unwrap(), def.callbacks.drag.clone().unwrap());
    let mut rng = Rng(21);
    for i in 0..3000 {
        let frame = FRAMES[i % FRAMES.len()];
        let p = geometry_params(&mut rng, &def, frame);
        let c = geometry_ctx(&mut rng, frame);
        let rust_handles = rust::geometry_handles(&p, &c);
        let a = handles(&p, &c);
        assert!(same(&a, &rust_handles), "{p:?}: {a:?} vs {rust_handles:?}");
        for id in ["rect", "tl", "tr", "br", "bl", "nothing"] {
            let centre = a[0].at;
            for at in [rng.pt(-0.3, 1.3), centre, Pt::new(centre.x + 1e-6, centre.y), rng.pt(0.0, 0.01)] {
                let (mut x, mut y) = (p.clone(), p.clone());
                drag(&mut x, &c, id, at);
                rust::geometry_drag(&mut y, &c, id, at);
                assert!(same(&x, &y), "drag {id} to {at:?} on {p:?}: {x:?} vs {y:?}");
            }
        }
    }
    no_hook_errors();
}

/// How far `p`'s shown guides are from straight under its solved offsets (Rust's measure,
/// the manual sliders at zero as the solve has them): the sum of the squared residuals
/// Guided Upright minimises.
fn guide_cost(p: &Params, c: &Ctx) -> f64 {
    let mut g = crate::GeomParams::new(p, c);
    (g.vertical, g.horizontal, g.rotate) = (0.0, 0.0, 0.0);
    let frame = [c.frame.width(), c.frame.height()];
    (rust::guides_from(p).iter())
        .map(|guide| rust::guide_residual(&g, frame, guide, rust::guide_axis(guide)).powi(2))
        .sum()
}

#[test]
fn geometry_on_change() {
    let _turn = serial();
    let def = tool("builtin.geometry");
    let lua = def.callbacks.on_change.clone().unwrap();
    let paths = [
        "crop", "geometry", "crop.straighten", "geometry.rotate", "crop.rotate90", "crop.flip_h", "crop.flip_v",
        "crop.rect", "crop.aspect", "geometry.guides", "geometry.distortion", "geometry.constrain", "geometry.scale",
        "geometry.vertical", "geometry.horizontal", "geometry.aspect", "geometry.offset_x", "geometry.offset_y",
        "geometry.guides.0", "nothing",
    ]
    .map(prism_core::ParamPath::parse);
    let mut rng = Rng(22);
    let (mut inexact, mut loose, n) = (0, 0, 3000);
    for i in 0..n {
        let frame = FRAMES[i % FRAMES.len()];
        let p = geometry_params(&mut rng, &def, frame);
        let c = geometry_ctx(&mut rng, frame);
        let path = &paths[rng.below(paths.len())];
        let (mut a, mut b) = (p.clone(), p.clone());
        lua(&mut a, &c, path);
        rust::geometry_on_change(&mut b, &c, path);
        // A guide solve tries offsets of its own, whose sines Rust may round differently;
        // an ill-conditioned one (guides that disagree, strong Distortion) can then end a
        // little apart, so solves compare within 1e-2.
        let solves = (path.is("geometry.guides") || path.is("geometry.distortion")) && !rust::guides_from(&p).is_empty();
        let exact = geometry_exact(&p) && geometry_exact(&b) && !solves;
        inexact += usize::from(!exact);
        let ok = if exact {
            same(&a, &b)
        } else if solves && !close(&a, &b) {
            loose += 1;
            close_within(&a, &b, 1e-2) || {
                // A flat valley (a long lens leaves the keystone nearly free): both
                // solutions must straighten the guides equally well.
                let (ca, cb) = (guide_cost(&a, &c), guide_cost(&b, &c));
                (ca - cb).abs() <= 1e-9 + 1e-3 * cb
            }
        } else {
            close(&a, &b)
        };
        assert!(
            ok,
            "{path} on {p:?} with {:?} {:?}, guide costs {} vs {}, errors {:?}:\n{a:?}\nvs\n{b:?}",
            c.lens,
            c.lens_warp.is_some(),
            guide_cost(&a, &c),
            guide_cost(&b, &c),
            prism_luau::take_errors()
        );
    }
    println!("geometry on_change: {inexact} of {n} compared closely, {loose} solves of them by 1e-2 or their cost");
    no_hook_errors();
}

#[test]
fn geometry_migrate() {
    let _turn = serial();
    let def = tool("builtin.geometry");
    let mut rng = Rng(23);
    let group = |fields: Vec<(&str, ParamValue)>| {
        ParamValue::Struct(fields.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
    };
    for i in 0..1500 {
        // v1: `crop`, `rotate` and `perspective`, each field sometimes missing.
        let mut crop = vec![
            ("rect", ParamValue::Rect(Rect::new(rng.pt(0.0, 0.3), rng.pt(0.4, 0.66)))),
            ("aspect", ParamValue::Enum(rng.below(10))),
            ("portrait", ParamValue::Bool(rng.chance(2))),
        ];
        let mut rotate = vec![
            ("straighten", ParamValue::Float(rng.value(-45.0, 45.0, &[0.0, 45.0]))),
            ("rotate90", ParamValue::Enum(rng.below(6))),
            ("flip_h", ParamValue::Bool(rng.chance(2))),
            ("flip_v", ParamValue::Bool(rng.chance(2))),
        ];
        let mut perspective: Vec<(&str, ParamValue)> = ["vertical", "horizontal", "rotate", "aspect", "offset_x", "offset_y"]
            .into_iter()
            .map(|k| (k, ParamValue::Float(rng.value(-100.0, 100.0, &[0.0]))))
            .collect();
        perspective.push(("scale", ParamValue::Float(rng.value(10.0, 600.0, &[100.0, 50.0, 400.0]))));
        for list in [&mut crop, &mut rotate, &mut perspective] {
            list.retain(|_| !rng.chance(6));
        }
        let mut v1 = Params::default();
        for (key, fields) in [("crop", crop), ("rotate", rotate), ("perspective", perspective)] {
            if i % 13 != 0 || key != "rotate" {
                v1.set(key, group(fields));
            }
        }
        migrate_both(&def, &rust::migrate_geometry, 1, &v1);

        // v2 to v5: today's shape, with what each version lacked or had.
        let frame = FRAMES[i % FRAMES.len()];
        let current = geometry_params(&mut rng, &def, frame);
        migrate_both(&def, &rust::migrate_geometry, 6, &current);
        let mut p = current;
        if let Some(ParamValue::Struct(g)) = p.0.get_mut("geometry")
            && rng.chance(2)
        {
            g.remove("constrain");
        }
        for from in 2..=5 {
            // Only v2 had `crop.constrain`, and guides got `enabled` in v5.
            let mut p = p.clone();
            if let Some(ParamValue::Struct(g)) = p.0.get_mut("geometry")
                && let Some(ParamValue::List(guides)) = g.get_mut("guides")
                && from < 5
            {
                for v in guides {
                    if let ParamValue::Struct(m) = v {
                        m.remove("enabled");
                    }
                }
            }
            if let Some(ParamValue::Struct(c)) = p.0.get_mut("crop")
                && from == 2
                && rng.chance(2)
            {
                c.insert("constrain".into(), ParamValue::Bool(rng.chance(2)));
            }
            migrate_both(&def, &rust::migrate_geometry, from, &p);
        }
    }
    no_hook_errors();
}

// ── RAW vignette ────────────────────────────────────────────────────

/// A `w × h` linear RGB image of a scene of soft patches, darkened towards the corners by
/// falloff `k` (or not), with a few clipped and black pixels.
fn vignetted(rng: &mut Rng, w: u32, h: u32, k: [f32; 3]) -> CpuImage {
    let (cx, cy, half) = (w as f32 * 0.5, h as f32 * 0.5, 0.5 * ((w * w + h * h) as f32).sqrt());
    let base = rng.f32(0.05, 0.6);
    let tilt = rng.f32(-0.5, 0.5);
    let data = (0..h)
        .flat_map(|y| (0..w).map(move |x| (x, y)))
        .map(|(x, y)| {
            let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
            let r = ((px - cx).powi(2) + (py - cy).powi(2)).sqrt() / half;
            let scene = base * (1.0 + tilt * px / w as f32) * (1.0 + 0.2 * ((px * 0.3).sin() * (py * 0.21).cos()));
            let v = scene * crate::vignette_correction::falloff_at(k, r);
            [v, v * 0.9, v * 1.1, 1.0]
        })
        .map(|mut p| {
            if rng.chance(200) {
                p[..3].fill([0.0, 1.0, f32::NAN][rng.below(3)]);
            }
            p
        })
        .collect();
    CpuImage { size: Size::new(w, h), data }
}

/// A shading gain map of `period` with grids of random size and gains, sometimes unusable
/// (a gain out of range, a grid missing or short).
fn gain_map(rng: &mut Rng) -> prism_core::io::GainMap {
    let period = [[1, 1], [2, 2], [2, 1], [0, 1]][rng.below(4)];
    let cells = (period[0] * period[1]) as usize + usize::from(rng.chance(20));
    let grids = (0..cells)
        .map(|_| {
            let points = [1 + rng.below(40) as u32, 1 + rng.below(30) as u32];
            let n = (points[0] * points[1]) as usize - usize::from(rng.chance(30));
            prism_core::io::GainGrid {
                points,
                origin: [rng.f32(-0.1, 0.1), rng.f32(-0.1, 0.1)],
                spacing: [rng.f32(0.01, 0.5), rng.f32(0.01, 0.5)],
                gains: (0..n).map(|_| rng.value(0.9, 2.5, &[0.25, 8.0, 8.5, 0.2])).collect(),
            }
        })
        .collect();
    prism_core::io::GainMap { period, grids }
}

#[test]
fn vignette_probe() {
    let _turn = serial();
    use crate::vignette_correction as vc;
    let def = tool("builtin.raw.vignette");
    let probe = def.callbacks.frame_probe.clone().expect("Luau probe");
    let rust_probe = vc::frame_probe();
    let mut rng = Rng(24);
    let profiled = prism_core::io::LensInfo {
        camera_make: "Sony".into(),
        camera_model: "NEX-7".into(),
        lens_make: "Sony".into(),
        lens_model: "E 16mm F2.8".into(),
        focal_length: Some(16.0),
        f_number: Some(4.5),
        crop_factor: None,
    };
    let (mut estimates, mut inexact) = (0, 0);
    for i in 0..600 {
        let mut c = ctx(0.03);
        match i % 4 {
            0 => c.shading = Some(std::sync::Arc::new(gain_map(&mut rng))),
            1 => c.lens = Some(std::sync::Arc::new(profiled.clone())),
            2 => {
                let mut lens = profiled.clone();
                lens.focal_length = Some(rng.f32(10.0, 300.0));
                lens.lens_model = ["E 16mm F2.8", "unknown"][rng.below(2)].into();
                c.lens = Some(std::sync::Arc::new(lens));
            }
            _ => {}
        }
        let p = def
            .default_params()
            .with("vignetting", !rng.chance(5))
            .with("distortion", rng.chance(2))
            .with("chromatic_aberration", rng.chance(2));
        let needed = (probe.needed)(&p, &c);
        assert_eq!(needed, (rust_probe.needed)(&p, &c), "{p:?} {i}");
        let (w, h) = [(128, 85), (85, 128), (16, 16), (15, 40), (128, 128), (60, 17)][rng.below(6)];
        let k = [[0.0; 3], [-0.3, 0.05, 0.0], [-0.6, 0.2, -0.05], [0.1, 0.0, 0.0]][rng.below(4)];
        let pc = ProbeCtx { input: vignetted(&mut rng, w, h, k), working: Default::default(), ctx: c.clone() };
        let (lua, want) = ((probe.compute)(&p, &pc), (rust_probe.compute)(&p, &pc));
        // The estimate takes logarithms and angles (`ln`, `exp`, `atan2`), which Rust's f32
        // ones round differently now and then: compared closely, the rest exactly.
        let estimated = needed && want.data.is_empty();
        estimates += usize::from(estimated);
        if estimated && !same(&lua, &want) {
            inexact += 1;
            let (a, b) = (lua.stat, want.stat);
            assert!(a[3] == b[3] && (0..3).all(|j| (a[j] - b[j]).abs() <= 1e-4 * (1.0 + b[j].abs())), "{w}×{h} {k:?}: {lua:?} vs {want:?}");
        } else {
            assert!(same(&lua, &want), "{i} {p:?}: {lua:?} vs {want:?}");
        }
    }
    println!("vignette probe: {inexact} of {estimates} estimates compared loosely");
    no_hook_errors();
}

#[test]
fn vignette_switches_and_migrate() {
    let _turn = serial();
    use crate::vignette_correction as vc;
    let def = tool("builtin.raw.vignette");
    let (lens_warp, identity) = (def.callbacks.lens_warp.clone().unwrap(), def.callbacks.identity.clone().unwrap());
    for bits in 0..27u32 {
        // Each switch on, off or missing (on).
        let mut p = Params::default();
        for (i, key) in ["vignetting", "distortion", "chromatic_aberration"].into_iter().enumerate() {
            match bits / 3u32.pow(i as u32) % 3 {
                0 => p.set(key, true),
                1 => p.set(key, false),
                _ => {}
            }
        }
        assert_eq!(lens_warp(&p), vc::lens_warp_parts(&p), "{p:?}");
        assert_eq!(identity(&p), vc::pixels_unchanged(&p), "{p:?}");
        migrate_both(&def, &vc::migrate, 1, &p);
        migrate_both(&def, &vc::migrate, 2, &complete(&def, p));
    }
    no_hook_errors();
}

/// The panel's status line: the hook against what the panel showed with the Rust
/// `source`: its text, or nothing (the last line kept) while an estimate's probe is pending.
/// The panel passed no probe with Vignetting off; the hook gets it and ignores it.
#[test]
fn vignette_status() {
    let _turn = serial();
    use crate::vignette_correction::{Source, source};
    use prism_core::tool::ProbeValue;
    let def = tool("builtin.raw.vignette");
    let status = def.callbacks.status.clone().expect("Luau status");
    let mut rng = Rng(25);
    let profiled = prism_core::io::LensInfo {
        camera_make: "Sony".into(),
        camera_model: "NEX-7".into(),
        lens_make: "Sony".into(),
        lens_model: "E 16mm F2.8".into(),
        focal_length: Some(16.0),
        f_number: Some(4.5),
        crop_factor: None,
    };
    let mut seen = std::collections::BTreeSet::new();
    for i in 0..3000 {
        let mut c = ctx(0.03);
        match i % 4 {
            0 => c.shading = Some(std::sync::Arc::new(gain_map(&mut rng))),
            1 => c.lens = Some(std::sync::Arc::new(profiled.clone())),
            2 => {
                let mut lens = profiled.clone();
                lens.focal_length = Some(rng.f32(10.0, 300.0));
                lens.lens_model = ["E 16mm F2.8", "unknown"][rng.below(2)].into();
                c.lens = Some(std::sync::Arc::new(lens));
            }
            _ => {}
        }
        let on = !rng.chance(4);
        let p = def.default_params().with("vignetting", on).with("distortion", rng.chance(2));
        let probe: Option<ProbeValue> = match rng.below(4) {
            0 => None,
            1 => Some(ProbeValue::default()),
            2 => Some([-0.3, 0.05, 0.0, 1.0].into()),
            _ => Some(ProbeValue { stat: [0.0, 0.0, 0.0, 2.0], data: vec![1.0; 40] }),
        };
        let shown = probe.as_ref().filter(|_| on);
        let found = source(&c, true, shown);
        let want = if on && shown.is_none() && found == Source::Estimated {
            None
        } else {
            Some(found.to_string())
        };
        let got = status(&p, &c, probe.as_ref());
        assert_eq!(got, want, "{i} {p:?} {probe:?}");
        seen.insert(want.map(|w| w.split(':').next().unwrap().to_string()));
    }
    // Every source came up.
    assert_eq!(seen.len(), 5, "{seen:?}");
    no_hook_errors();
}

// ── AI mask ─────────────────────────────────────────────────────────

/// A subject model that thresholds the image's green at its own input size, with matting
/// files that answer a fixed alpha.
struct FakeModel {
    input: u32,
    matting: Vec<crate::ai_mask::MattingModel>,
}

impl crate::ai_mask::MaskRunner for FakeModel {
    fn input_size(&self, model: &str, quality: crate::ai_mask::Quality) -> Option<u32> {
        (model == "subject").then_some(self.input * (1 + quality.index() as u32))
    }

    fn run(
        &self,
        model: &str,
        quality: crate::ai_mask::Quality,
        image: &CpuImage,
        _: &prism_core::color::WorkingSpace,
    ) -> Result<crate::ai_mask::ModelMask, String> {
        let long = self.input_size(model, quality).ok_or(format!("`{model}` is not installed"))?;
        let s = long as f32 / image.size.w.max(image.size.h) as f32;
        let size = Size::new((image.size.w as f32 * s).round().max(1.0) as u32, (image.size.h as f32 * s).round().max(1.0) as u32);
        let values = (0..size.h)
            .flat_map(|y| (0..size.w).map(move |x| (x, y)))
            .map(|(x, y)| {
                let ix = (((x as f32 + 0.5) / s) as u32).min(image.size.w - 1);
                let iy = (((y as f32 + 0.5) / s) as u32).min(image.size.h - 1);
                let g = image.data[(iy * image.size.w + ix) as usize][1];
                (g * 2.0 - 0.3).clamp(0.0, 1.0)
            })
            .collect();
        Ok(crate::ai_mask::ModelMask { size, values })
    }

    fn subject_models(&self) -> Vec<String> {
        vec!["subject".into()]
    }

    fn matting_models(&self) -> Vec<crate::ai_mask::MattingModel> {
        self.matting.clone()
    }

    fn run_matting(
        &self,
        _: &str,
        image: &CpuImage,
        _: &prism_core::color::WorkingSpace,
        _: &[f32],
    ) -> Result<crate::ai_mask::MattedTile, String> {
        Ok(crate::ai_mask::MattedTile { alpha: vec![0.7; (image.size.w * image.size.h) as usize], trimap: true })
    }
}

#[test]
fn ai_mask_hooks() {
    let _turn = serial();
    use crate::ai_mask::{MaskModels, Refine};
    let def = tool("builtin.mask.subject");
    let cb = &def.callbacks;
    let (halo, identity, bake_size, bake) =
        (cb.halo.clone().unwrap(), cb.identity.clone().unwrap(), cb.bake_size.clone().unwrap(), cb.bake.clone().unwrap());
    let mut rng = Rng(25);
    for i in 0..20_000 {
        let scale = if i < 2000 { SCALES[i % SCALES.len()] } else { rng.f32(0.0, 4.0) };
        let p = def.default_params().with("feather", rng.value(0.0, 50.0, &[0.0, 50.0, 0.1, 33.3]));
        let c = ctx(scale);
        assert_eq!(halo(&p, &c), crate::ai_mask::halo(&p, &c), "{p:?} at {scale}");
    }
    let blob = prism_core::params::BlobRef("mask".into());
    for bitmap in [None, Some(blob)] {
        let p = def.default_params().with("bitmap", ParamValue::Blob(bitmap));
        assert_eq!(identity(&p), crate::ai_mask::unbaked(&p));
    }
    let image = |rng: &mut Rng, w: u32, h: u32| CpuImage {
        size: Size::new(w, h),
        data: (0..w * h)
            .map(|i| {
                let (x, y) = ((i % w) as f32 / w as f32, (i / w) as f32 / h as f32);
                let inside = (x - 0.5).powi(2) + (y - 0.45).powi(2) < 0.08;
                let g = if inside { 0.5 + rng.f32(0.0, 0.1) } else { rng.f32(0.0, 0.2) };
                [0.2, g, 0.3, 1.0]
            })
            .collect(),
    };
    for refine in Refine::ALL {
        for matting in [vec![], vec![crate::ai_mask::MattingModel { id: "matte".into(), tile: 64 }]] {
            let models = MaskModels { refine, ..MaskModels::new(std::sync::Arc::new(FakeModel { input: 48, matting: matting.clone() })) };
            for (model, quality) in [("subject", 0), ("subject", 1), ("subject", 2), ("", 1), ("other", 1)] {
                let p = def.default_params().with("model", ParamValue::Text(model.into())).with("quality", ParamValue::Enum(quality));
                let mut c = ctx(1.0);
                c.data = c.data.with(models.clone());
                let (a, b) = (bake_size(&p, &c), crate::ai_mask::bake_size(&p, &c));
                // An unknown model: Luau asks for the plain fallback, Rust for it times the
                // refinement's factors; the bake fails either way.
                assert!(a == b || (model != "subject" && a == 1024), "{refine:?} {model:?}: {a} vs {b}");
                let (w, h) = [(160, 120), (90, 200), (300, 280)][rng.below(3)];
                let cx = || prism_core::tool::BakeCtx {
                    input: image(&mut Rng(26), w, h),
                    working: Default::default(),
                    ctx: c.clone(),
                    params: p.clone(),
                    cancel: Default::default(),
                };
                let (a, b) = (pollster::block_on(bake(cx())), pollster::block_on(crate::ai_mask::bake(cx())));
                match (&a, &b) {
                    (Ok(a), Ok(b)) => assert!(same(a, b), "{refine:?} {model:?} {quality} {}", matting.len()),
                    (Err(_), Err(_)) => assert_ne!(model, "subject", "{a:?} vs {b:?}"),
                    _ => panic!("{refine:?} {model:?}: {a:?} vs {b:?}"),
                }
            }
        }
    }
    // Without the app's models (the engine has none set).
    let p = def.default_params().with("model", ParamValue::Text("subject".into()));
    assert_eq!(bake_size(&p, &ctx(1.0)), crate::ai_mask::bake_size(&p, &ctx(1.0)));
    prism_luau::take_errors();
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

    // The neutral eyedropper: its 60-step search calls `prism.cct_to_xy` 120 times.
    let pick = wb.callbacks.pick.clone().unwrap();
    let working = prism_core::color::WorkingSpace::default();
    let rgb = [0.4f32, 0.32, 0.25];
    let xyz = working.to_xyz_d65().apply(rgb.map(f64::from)).map(|v| v as f32);
    show(
        "white balance pick",
        per_call(2000, || { let _ = std::hint::black_box(rust::white_balance_pick(&wb, &shot, &working, rgb, true)); }),
        per_call(2000, || { std::hint::black_box(pick(&p, &shot, xyz, true)); }),
    );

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
        // Each move appends a point; taking it off again keeps the mask at `n` points.
        let unappend = |q: &mut Params| match q.0.get_mut("strokes") {
            Some(ParamValue::Strokes(s)) => drop(s[0].points.pop()),
            _ => unreachable!(),
        };
        let (mut q, mut r) = (p.clone(), p.clone());
        show(
            &format!("brush stroke move, {n} points"),
            per_call(2000, || {
                rust::brush_stroke(&mut q, &c, ev);
                unappend(&mut q);
            }),
            per_call(2000, || {
                stroke(&mut r, &c, ev);
                unappend(&mut r);
            }),
        );
    }

    let geometry = tool("builtin.geometry");
    let cb = &geometry.callbacks;
    let (inverse, forward) = (cb.inverse.clone().unwrap(), cb.forward.clone().unwrap());
    let (handles, drag) = (cb.handles.clone().unwrap(), cb.drag.clone().unwrap());
    let mut p = geometry.default_params();
    for (key, v) in [("vertical", 20.0f32), ("horizontal", -10.0), ("rotate", 5.0), ("distortion", 15.0), ("scale", 130.0)] {
        set_field(&mut p, "geometry", key, v);
    }
    set_field(&mut p, "crop", "rect", Rect::new(Pt::new(0.1, 0.1), Pt::new(0.8, 0.6)));
    let at = Pt::new(0.3, 0.4);
    show(
        "geometry inverse, per point",
        per_call(20_000, || { std::hint::black_box(rust::geometry_inverse(&p, &c, at)); }),
        per_call(20_000, || { std::hint::black_box(inverse(&p, &c, at)); }),
    );
    show(
        "geometry forward, per point",
        per_call(20_000, || { std::hint::black_box(rust::geometry_forward(&p, &c, at)); }),
        per_call(20_000, || { std::hint::black_box(forward(&p, &c, at)); }),
    );
    // A crop drag step: the handles, then a corner dragged.
    let mut i = 0u32;
    let (mut q, mut r) = (p.clone(), p.clone());
    let t_rust = per_call(20_000, || {
        i += 1;
        drop(std::hint::black_box(rust::geometry_handles(&q, &c)));
        rust::geometry_drag(&mut q, &c, "br", Pt::new(0.7 + (i % 100) as f32 * 0.001, 0.55));
    });
    let t_lua = per_call(20_000, || {
        i += 1;
        drop(std::hint::black_box(handles(&r, &c)));
        drag(&mut r, &c, "br", Pt::new(0.7 + (i % 100) as f32 * 0.001, 0.55));
    });
    show("geometry crop drag (handles + drag)", t_rust, t_lua);
    let on_change = cb.on_change.clone().unwrap();
    let path = prism_core::ParamPath::parse("geometry.vertical");
    let (mut q, mut r) = (p.clone(), p.clone());
    show(
        "geometry on_change (Constrain fit)",
        per_call(200, || rust::geometry_on_change(&mut q, &c, &path)),
        per_call(200, || on_change(&mut r, &c, &path)),
    );

    // Guided Upright's worst case met in the conformance run: three guides that disagree
    // under strong Distortion, which take the solve's whole 64 iterations, then the fit.
    let mut p = geometry.default_params();
    set_field(&mut p, "geometry", "distortion", 72.43039f32);
    set_field(&mut p, "geometry", "rotate", -42.816757f32);
    set_field(&mut p, "geometry", "offset_y", -99.999f32);
    let guides = [((0.1509797, 0.99527466), (0.9266524, 0.15361863)), ((0.77961403, 0.8033347), (0.0068434477, 0.8595406)), ((0.5386829, 0.8320712), (0.94304526, 0.25980955))];
    let guides = guides.map(|(a, b)| guide(Pt::new(a.0, a.1), Pt::new(b.0, b.1), Some(true)));
    set_field(&mut p, "geometry", "guides", ParamValue::List(guides.to_vec()));
    let square = Ctx::new(0.25, Size::new(4000, 4000), Rect::from_size(1.0, 1.0));
    let path = prism_core::ParamPath::parse("geometry.guides");
    show(
        "geometry on_change (guide solve, worst)",
        per_call(20, || rust::geometry_on_change(&mut p.clone(), &square, &path)),
        per_call(20, || on_change(&mut p.clone(), &square, &path)),
    );

    let vignette = tool("builtin.raw.vignette");
    let fp = vignette.callbacks.frame_probe.clone().unwrap();
    let rust_fp = crate::vignette_correction::frame_probe();
    let p = vignette.default_params();
    let pc = ProbeCtx {
        input: vignetted(&mut Rng(14), 128, 85, [-0.4, 0.1, 0.0]),
        working: Default::default(),
        ctx: ctx(0.03),
    };
    show(
        "vignette probe (estimate), 128×85",
        per_call(20, || drop(std::hint::black_box((rust_fp.compute)(&p, &pc)))),
        per_call(20, || drop(std::hint::black_box((fp.compute)(&p, &pc)))),
    );

    // The status line on a large gain map (one 64 × 48 grid per Bayer site): it checks the
    // map is usable, as `probe_needed` does.
    let status = vignette.callbacks.status.clone().unwrap();
    let mut shaded = ctx(0.03);
    let grid = prism_core::io::GainGrid { points: [64, 48], origin: [0.0, 0.0], spacing: [0.016, 0.021], gains: vec![1.5; 64 * 48] };
    shaded.shading = Some(std::sync::Arc::new(prism_core::io::GainMap { period: [2, 2], grids: vec![grid; 4] }));
    let probe = crate::vignette_correction::correction(&shaded, &CpuImage { size: Size::new(0, 0), data: vec![] });
    show(
        "vignette status, 4 × 64 × 48 gains",
        per_call(20, || { std::hint::black_box(crate::vignette_correction::source(&shaded, true, Some(&probe))); }),
        per_call(20, || { std::hint::black_box(status(&p, &shaded, Some(&probe))); }),
    );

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

/// The bitmap mask package (`tools/mask/bitmap`) is the Rust definition the core had
/// (`bitmap_mask_tool` in `prism-core`'s registry), field for field, so frozen masks in saved
/// edits load and render as before.
#[test]
fn bitmap_mask_package() {
    use prism_core::params::{ParamKind, ParamSpec};
    use prism_core::tool::*;
    let old = ToolDef {
        id: ToolId::new(prism_core::registry::BITMAP_MASK),
        version: 1,
        name: "Bitmap mask".into(),
        icon: Icon::Svg(r#"<svg viewBox="0 0 24 24"><rect x="4" y="4" width="16" height="16" fill="currentColor"/></svg>"#.into()),
        input: InputKind::Rgb,
        output: ToolOutput::Mask,
        placement: Placement::Middle,
        category: None,
        gesture: true,
        advisories: vec![],
        params: vec![ParamSpec { key: "bitmap".into(), label: "Bitmap".into(), kind: ParamKind::Blob, hidden: false, gesture: true }],
        identity_at_default: false,
        option_icons: Default::default(),
        icon_from: None,
        loop_budget: prism_core::wgsl::budget::DEFAULT_LOOP_BUDGET,
        luau: None,
        bake: None,
        bake_params: None,
        probe_params: None,
        pick: None,
        kind: ToolKind::Pixel {
            wgsl: "fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> f32 {\n\
                   \x20   if (p.bitmap == 0u) { return 0.0; }\n\
                   \x20   return core_sample_frame(blob_bitmap, ctx.pos, ctx.frame).r;\n}\n"
                .into(),
            reads_image: false,
        },
        callbacks: Callbacks::default(),
    };
    let mut new = tool(prism_core::registry::BITMAP_MASK);
    // The package loader marks where its WGSL came from, for shader errors.
    if let ToolKind::Pixel { wgsl, .. } = &mut new.kind {
        *wgsl = wgsl.strip_prefix("// #line 1 \"shader.wgsl\"\n").expect("a #line mark").into();
    }
    assert_eq!(format!("{new:?}"), format!("{old:?}"));
}
