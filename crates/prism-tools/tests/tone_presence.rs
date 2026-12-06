//! `builtin.tone` and `builtin.presence` against the Basic tool they replaced: on the main
//! stack, inside a mask, with Tone hidden, tiled, and with the preview proxy.
//! `fixtures/basic_reference/README.md` says how the references were made.

mod common;
use common::*;
use prism_core::edit::{EditRecord, InstanceId, SourceId, StackEntry};
use prism_core::io::{SourceImage, SourcePixels};
use prism_core::{BitDepth, Combine, Engine, ParamPath, ParamValue, Primaries, RenderRequest, Size};

const RW: u32 = 48;
const RH: u32 = 32;

/// Settings rendered by the old `builtin.basic` (v4) into `fixtures/basic_reference/`.
/// Keys are Basic's param paths; `tone.*` / `levels.*` now belong to Tone, `presence.*` to
/// Presence.
const CASES: &[(&str, &[(&str, f32)])] = &[
    (
        "fused",
        &[
            ("tone.exposure", 0.45),
            ("tone.contrast", 22.0),
            ("tone.shadows", 30.0),
            ("tone.whites", -12.0),
            ("levels.black_point", 2.0),
            ("presence.vibrance", 20.0),
            ("presence.saturation", -10.0),
        ],
    ),
    (
        "levels",
        &[
            ("levels.black_point", 4.0),
            ("levels.white_point", 85.0),
            ("tone.blacks", 15.0),
        ],
    ),
    (
        "spatial",
        &[
            ("tone.exposure", -0.3),
            ("tone.highlights", -40.0),
            ("presence.texture", 35.0),
            ("presence.clarity", 25.0),
            ("presence.saturation", 15.0),
        ],
    ),
    ("presence_only", &[("presence.clarity", -30.0), ("presence.vibrance", 40.0)]),
    (
        "dehaze",
        &[
            ("tone.exposure", 0.2),
            ("tone.contrast", 15.0),
            ("presence.dehaze", 45.0),
            ("presence.texture", -20.0),
        ],
    ),
    ("haze", &[("presence.dehaze", -35.0), ("presence.clarity", 20.0)]),
];

fn scene(eng: &Engine, name: &str) -> EditRecord {
    scene_at(eng, name, RW, RH)
}

/// The reference scene at `w × h` (the references are 48 × 32).
fn scene_at(eng: &Engine, name: &str, w: u32, h: u32) -> EditRecord {
    let data = (0..h)
        .flat_map(|y| {
            (0..w).map(move |x| {
                let fx = x as f32 / w as f32;
                let fy = y as f32 / h as f32;
                let wave = 0.72 + 0.28 * (x as f32 * 0.9).sin() * (y as f32 * 0.7).cos();
                let block = if (x / 7 + y / 5).is_multiple_of(2) { 1.0 } else { 0.42 };
                let d = wave * block;
                [
                    (0.04 + 0.85 * fx) * d,
                    (0.06 + 0.70 * fy) * d,
                    (0.75 - 0.65 * fx) * d,
                    1.0,
                ]
            })
        })
        .collect();
    let mut rec = eng
        .add_source(SourceImage::new(
            SourceId(name.into()),
            prism_core::util::hash_bytes(name.as_bytes()),
            Size::new(w, h),
            Primaries::REC709,
            SourcePixels::Rgb(data),
        ))
        .unwrap();
    rec.output.bit_depth = BitDepth::F16;
    rec
}

fn set(eng: &Engine, rec: &mut EditRecord, id: prism_core::InstanceId, path: &str, v: f32) {
    eng.set_param(rec, id, &ParamPath::parse(path), ParamValue::Float(v))
        .unwrap_or_else(|e| panic!("set {path} = {v}: {e}"));
}

fn reference_path(case: &str) -> String {
    format!(
        "{}/tests/fixtures/basic_reference/{case}.f32",
        env!("CARGO_MANIFEST_DIR")
    )
}

fn reference(case: &str) -> Vec<f32> {
    let bytes = std::fs::read(reference_path(case)).expect("reference output");
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b))
        .collect()
}

/// Sets `edits` (Basic's param paths) on Tone and Presence.
fn apply(eng: &Engine, rec: &mut EditRecord, tone: InstanceId, presence: InstanceId, edits: &[(&str, f32)]) {
    for &(k, v) in edits {
        let id = if k.starts_with("presence.") { presence } else { tone };
        set(eng, rec, id, k, v);
    }
}

/// Asserts `out` is case `case`'s reference: identical without Dehaze; with it, within
/// float rounding, which Dehaze's guided filter magnifies (its airlight is measured on
/// Tone's GPU output, not a CPU port; Mesa 26.2's lavapipe differs by 0.0032).
fn assert_reference(case: &str, edits: &[(&str, f32)], out: &prism_core::engine::Pixels, how: &str) {
    let reference = reference(case);
    assert_eq!(reference.len(), out.data.len() * 4, "{case}: size");
    let d = out
        .data
        .iter()
        .flatten()
        .zip(&reference)
        .map(|(a, b)| (a - b).abs())
        .fold(0.0f32, f32::max);
    let dehaze = edits.iter().any(|(k, _)| *k == "presence.dehaze");
    let tol = if dehaze { 5e-3 } else { FLOAT_TOL };
    assert!(d <= tol, "{case} {how}: max difference {d} (allowed {tol})");
}

/// A mask that selects the whole of the scene: a luminance range over everything.
fn everything(eng: &Engine, rec: &mut EditRecord) -> prism_core::MaskLayer {
    let src = inst(eng, rec, "builtin.mask.luminance", |p| {
        p.set(
            "range",
            prism_core::params::RangeVal {
                lo: 0.0,
                hi: 1.0,
                feather: 0.0,
            },
        )
    });
    layer(src, Combine::Add)
}

/// Tone followed by Presence renders what Basic rendered for the same values: the reference
/// outputs were captured from `builtin.basic` (v4) before it was split.
#[test]
fn tone_then_presence_matches_the_old_basic() {
    let eng = engine();
    for (case, edits) in CASES {
        let mut rec = scene(&eng, case);
        let tone = push(&eng, &mut rec, "builtin.tone", |_| {});
        let presence = push(&eng, &mut rec, "builtin.presence", |_| {});
        apply(&eng, &mut rec, tone, presence, edits);
        assert_reference(case, edits, &render(&eng, &rec), "on the stack");
    }
}

/// Inside a mask that covers everything, Tone then Presence still render what Basic did:
/// Dehaze's airlight probe sees the mask's Tone before it, as Basic's saw its own.
#[test]
fn tone_then_presence_in_a_mask_matches_the_old_basic() {
    let eng = engine();
    for (case, edits) in CASES {
        let mut rec = scene(&eng, &format!("masked-{case}"));
        let t = inst(&eng, &mut rec, "builtin.tone", |_| {});
        let p = inst(&eng, &mut rec, "builtin.presence", |_| {});
        let (tone, presence) = (t.id, p.id);
        let all = everything(&eng, &mut rec);
        let ms = masked(&mut rec, "all", vec![all], vec![StackEntry::Tool(t), StackEntry::Tool(p)]);
        rec.stack.push(StackEntry::Masked(ms));
        apply(&eng, &mut rec, tone, presence, edits);
        assert_reference(case, edits, &render(&eng, &rec), "in a mask");
    }

    // A strong masked Tone under masked Dehaze: the mask's result is the stack's.
    let strong: &[(&str, f32)] = &[("tone.exposure", 1.5), ("presence.dehaze", 40.0)];
    let mut main = scene(&eng, "strong-main");
    let tone = push(&eng, &mut main, "builtin.tone", |_| {});
    let presence = push(&eng, &mut main, "builtin.presence", |_| {});
    apply(&eng, &mut main, tone, presence, strong);
    let mut rec = scene(&eng, "strong-masked");
    let t = inst(&eng, &mut rec, "builtin.tone", |_| {});
    let p = inst(&eng, &mut rec, "builtin.presence", |_| {});
    let (tone, presence) = (t.id, p.id);
    let all = everything(&eng, &mut rec);
    let ms = masked(&mut rec, "all", vec![all], vec![StackEntry::Tool(t), StackEntry::Tool(p)]);
    rec.stack.push(StackEntry::Masked(ms));
    apply(&eng, &mut rec, tone, presence, strong);
    let d = max_diff(&render(&eng, &main), &render(&eng, &rec));
    assert!(d < 1e-5, "masked Tone + Dehaze differs from the stack's by {d}");
}

/// A hidden Tone changes nothing, Dehaze's airlight included: Presence alone renders the
/// Presence-only references.
#[test]
fn presence_under_a_hidden_tone_matches_the_old_basic() {
    let eng = engine();
    for (case, edits) in CASES {
        if edits.iter().any(|(k, _)| !k.starts_with("presence.")) {
            continue;
        }
        let mut rec = scene(&eng, &format!("hidden-{case}"));
        let tone = push(&eng, &mut rec, "builtin.tone", |_| {});
        let presence = push(&eng, &mut rec, "builtin.presence", |_| {});
        apply(&eng, &mut rec, tone, presence, edits);
        set(&eng, &mut rec, tone, "tone.exposure", 1.5);
        rec.find_mut(tone).unwrap().enabled = false;
        assert_reference(case, edits, &render(&eng, &rec), "under a hidden Tone");
    }
}

/// Tone then Presence render the same tiled as whole, with the halos of Texture, Clarity and
/// Dehaze crossing the tool boundary.
#[test]
fn tone_then_presence_tile_like_the_whole() {
    let render_with = |tile: Option<u32>, case: &str, edits: &[(&str, f32)]| {
        let eng = engine();
        eng.set_proxy_enabled(false);
        if let Some(t) = tile {
            eng.set_max_tile(t);
        }
        let mut rec = scene_at(&eng, &format!("tiled-{case}"), 640, 400);
        let tone = push(&eng, &mut rec, "builtin.tone", |_| {});
        let presence = push(&eng, &mut rec, "builtin.presence", |_| {});
        apply(&eng, &mut rec, tone, presence, edits);
        eng.render_pixels(&rec, RenderRequest::full(1.0)).unwrap()
    };
    for (case, edits) in CASES {
        let (whole, s1) = render_with(None, case, edits);
        let (tiled, s2) = render_with(Some(384), case, edits);
        assert_eq!(s1.tiles, 1, "{case}");
        assert!(s2.tiles > 1, "{case}: {s2:?}");
        let d = max_diff(&whole, &tiled);
        assert!(d < DRIVER_TOL, "{case}: tiled differs from whole by {d}");
    }
}

/// Dehaze measures its airlight on Tone's output developed at the fixed probe size, never on
/// the preview proxy: the same value with the proxy on and off.
#[test]
fn dehaze_after_tone_probes_the_same_with_the_proxy() {
    let edits: &[(&str, f32)] = &[("tone.exposure", 0.6), ("presence.dehaze", 45.0)];
    let probe = |proxy: bool| {
        let eng = engine();
        eng.set_proxy_enabled(proxy);
        let mut rec = scene_at(&eng, &format!("proxy-{proxy}"), 384, 256);
        let tone = push(&eng, &mut rec, "builtin.tone", |_| {});
        let presence = push(&eng, &mut rec, "builtin.presence", |_| {});
        apply(&eng, &mut rec, tone, presence, edits);
        eng.render_pixels(&rec, RenderRequest::full(0.5).develop_at(0.5))
            .unwrap();
        eng.frame_probe_value(&rec, presence).unwrap().expect("airlight").data.clone()
    };
    assert_eq!(probe(true), probe(false));
}

/// A new Presence goes right after Tone, and a new White Balance below Tone.
#[test]
fn presence_is_added_right_after_tone() {
    let eng = engine();
    let mut rec = scene(&eng, "order");
    for tool in ["builtin.tone", "builtin.tone_curve"] {
        let i = inst(&eng, &mut rec, tool, |_| {});
        let at = eng.insert_index(&rec, &i.tool);
        rec.stack.insert(at, prism_core::edit::StackEntry::Tool(i));
    }
    for tool in ["builtin.presence", "builtin.white_balance"] {
        let i = inst(&eng, &mut rec, tool, |_| {});
        let at = eng.insert_index(&rec, &i.tool);
        rec.stack.insert(at, prism_core::edit::StackEntry::Tool(i));
    }
    let order: Vec<String> = rec
        .stack
        .iter()
        .map(|e| match e {
            prism_core::edit::StackEntry::Tool(i) => i.tool.0.clone(),
            prism_core::edit::StackEntry::Masked(_) => "mask".into(),
        })
        .collect();
    assert_eq!(
        order,
        [
            "builtin.white_balance",
            "builtin.tone",
            "builtin.presence",
            "builtin.tone_curve"
        ]
    );
}
