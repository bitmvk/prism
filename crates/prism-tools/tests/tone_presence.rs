//! `builtin.tone` and `builtin.presence` against the Basic tool they replaced.

mod common;
use common::*;
use prism_core::edit::{EditRecord, SourceId};
use prism_core::io::{SourceImage, SourcePixels};
use prism_core::{BitDepth, Engine, ParamPath, ParamValue, Primaries, Size};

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
    let data = (0..RH)
        .flat_map(|y| {
            (0..RW).map(move |x| {
                let fx = x as f32 / RW as f32;
                let fy = y as f32 / RH as f32;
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
            Size::new(RW, RH),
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

/// Tone followed by Presence renders what Basic rendered for the same values: the reference
/// outputs were captured from `builtin.basic` (v4) before it was split. Without Dehaze the
/// pixels are identical (the fused pass, and the filter path through a full-float
/// intermediate). Dehaze's airlight is now measured on Tone's GPU output instead of a CPU
/// port of Tone, so it may differ by float rounding.
#[test]
fn tone_then_presence_matches_the_old_basic() {
    let eng = engine();
    for (case, edits) in CASES {
        let mut rec = scene(&eng, case);
        let tone = push(&eng, &mut rec, "builtin.tone", |_| {});
        let presence = push(&eng, &mut rec, "builtin.presence", |_| {});
        for &(k, v) in *edits {
            let id = if k.starts_with("presence.") { presence } else { tone };
            set(&eng, &mut rec, id, k, v);
        }
        let out = render(&eng, &rec);
        let bytes = std::fs::read(reference_path(case)).expect("reference output");
        let reference: Vec<f32> = bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| f32::from_le_bytes(*b))
            .collect();
        assert_eq!(reference.len(), out.data.len() * 4, "{case}: size");
        let d = out
            .data
            .iter()
            .flatten()
            .zip(&reference)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0f32, f32::max);
        let dehaze = edits.iter().any(|(k, _)| *k == "presence.dehaze");
        let tol = if dehaze { 2e-3 } else { 0.0 };
        assert!(d <= tol, "{case}: max difference {d} (allowed {tol})");
    }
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
