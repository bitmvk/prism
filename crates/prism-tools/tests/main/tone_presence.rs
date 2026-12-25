use crate::common;
use common::*;
use prism_core::RenderScale;
use prism_core::edit::{EditRecord, InstanceId, StackEntry};
use prism_core::render::{Encoded, Render};
use prism_core::tool::Caller;
use prism_core::{BitDepth, Combine, Engine, ParamPath, ParamValue, RenderRequest, Size};

const RW: u32 = 48;
const RH: u32 = 32;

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
    (
        "presence_only",
        &[("presence.clarity", -30.0), ("presence.vibrance", 40.0)],
    ),
    (
        "dehaze",
        &[
            ("tone.exposure", 0.2),
            ("tone.contrast", 15.0),
            ("presence.dehaze", 45.0),
            ("presence.texture", -20.0),
        ],
    ),
    (
        "haze",
        &[("presence.dehaze", -35.0), ("presence.clarity", 20.0)],
    ),
];

fn scene(eng: &Engine, name: &str) -> Photo {
    scene_at(eng, name, RW, RH)
}

fn scene_at(eng: &Engine, name: &str, w: u32, h: u32) -> Photo {
    let data = (0..h)
        .flat_map(|y| {
            (0..w).map(move |x| {
                let fx = x as f32 / w as f32;
                let fy = y as f32 / h as f32;
                let wave = 0.72 + 0.28 * (x as f32 * 0.9).sin() * (y as f32 * 0.7).cos();
                let block = if (x / 7 + y / 5).is_multiple_of(2) {
                    1.0
                } else {
                    0.42
                };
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
    let mut rec = add_photo(eng, rgba_texels_source(name, Size::new(w, h), data));
    let output = prism_core::OutputTarget {
        bit_depth: BitDepth::F16,
        ..rec.output().clone()
    };
    rec.edit(eng.registry(), |r| r.set_output(output));
    rec
}

fn set(eng: &Engine, rec: &mut EditRecord, id: prism_core::InstanceId, path: &str, v: f32) {
    eng.set_param(
        Caller::Plan,
        rec,
        id,
        &ParamPath::parse(path).unwrap(),
        ParamValue::Float(v),
    )
    .unwrap_or_else(|e| panic!("set {path} = {v}: {e}"));
}

fn apply(
    eng: &Engine,
    rec: &mut EditRecord,
    tone: InstanceId,
    presence: InstanceId,
    edits: &[(&str, f32)],
) {
    for &(k, v) in edits {
        let id = if k.starts_with("presence.") {
            presence
        } else {
            tone
        };
        set(eng, rec, id, k, v);
    }
}

fn everything(eng: &Engine, rec: &mut EditRecord) -> prism_core::MaskLayer {
    let src = inst(eng, rec, "bitmvk.mask.luminance", |p| {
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

#[test]
fn tone_then_presence_in_a_mask_over_everything_render_like_on_the_stack() {
    const STRONG: (&str, &[(&str, f32)]) = (
        "strong",
        &[("tone.exposure", 1.5), ("presence.dehaze", 40.0)],
    );
    let eng = engine();
    for (case, edits) in CASES.iter().chain([&STRONG]) {
        let mut on_the_stack = scene(&eng, case);
        let tone = push(&eng, &mut on_the_stack, "bitmvk.tone", |_| {});
        let presence = push(&eng, &mut on_the_stack, "bitmvk.presence", |_| {});
        apply(&eng, &mut on_the_stack, tone, presence, edits);

        let mut in_a_mask = scene(&eng, &format!("masked-{case}"));
        let t = inst(&eng, &mut in_a_mask, "bitmvk.tone", |_| {});
        let p = inst(&eng, &mut in_a_mask, "bitmvk.presence", |_| {});
        let (tone, presence) = (t.id(), p.id());
        let all = everything(&eng, &mut in_a_mask);
        let ms = masked(
            &mut in_a_mask,
            "all",
            vec![all],
            vec![StackEntry::Tool(t), StackEntry::Tool(p)],
        );
        in_a_mask.edit(eng.registry(), |rec| {
            rec.push(prism_core::Place::Stack, StackEntry::Masked(ms))
        });
        apply(&eng, &mut in_a_mask, tone, presence, edits);

        let d = max_diff(
            &developed(&eng, &on_the_stack),
            &developed(&eng, &in_a_mask),
        );
        assert!(d < 1e-5, "{case}: masked differs from the stack's by {d}");
    }
}

#[test]
fn presence_under_a_hidden_tone_renders_as_if_tone_were_not_there() {
    let eng = engine_whose_renders_repeat_bit_for_bit();
    for (case, edits) in CASES {
        let mut alone = scene(&eng, &format!("alone-{case}"));
        let presence = push(&eng, &mut alone, "bitmvk.presence", |_| {});
        let of_presence = || edits.iter().filter(|(k, _)| k.starts_with("presence."));
        for &(k, v) in of_presence() {
            set(&eng, &mut alone, presence, k, v);
        }

        let mut under_tone = scene(&eng, &format!("hidden-{case}"));
        let tone = push(&eng, &mut under_tone, "bitmvk.tone", |_| {});
        let presence = push(&eng, &mut under_tone, "bitmvk.presence", |_| {});
        apply(&eng, &mut under_tone, tone, presence, edits);
        set(&eng, &mut under_tone, tone, "tone.exposure", 1.5);
        under_tone.edit(eng.registry(), |rec| {
            rec.find_mut(tone).unwrap().set_enabled(false)
        });
        assert_eq!(
            developed(&eng, &alone).data,
            developed(&eng, &under_tone).data,
            "{case}"
        );
    }
}

#[test]
fn tone_then_presence_tile_like_the_whole() {
    let render_with = |tile: Option<u32>, case: &str, edits: &[(&str, f32)]| {
        let eng = engine();
        eng.set_proxy_enabled(false);
        if let Some(t) = tile {
            eng.set_max_tile(t);
        }
        let mut rec = scene_at(&eng, &format!("tiled-{case}"), 640, 400);
        let tone = push(&eng, &mut rec, "bitmvk.tone", |_| {});
        let presence = push(&eng, &mut rec, "bitmvk.presence", |_| {});
        apply(&eng, &mut rec, tone, presence, edits);
        eng.render(
            &rec,
            &Render::preview(
                RenderRequest::full(RenderScale::SOURCE),
                prism_core::render::NEVER_STALE,
            ),
            Encoded,
        )
        .unwrap()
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

#[test]
fn dehaze_after_tone_probes_the_same_with_the_proxy() {
    let edits: &[(&str, f32)] = &[("tone.exposure", 0.6), ("presence.dehaze", 45.0)];
    let probe = |proxy: bool| {
        let eng = engine_whose_renders_repeat_bit_for_bit();
        eng.set_proxy_enabled(proxy);
        let mut rec = scene_at(&eng, &format!("proxy-{proxy}"), 384, 256);
        let tone = push(&eng, &mut rec, "bitmvk.tone", |_| {});
        let presence = push(&eng, &mut rec, "bitmvk.presence", |_| {});
        apply(&eng, &mut rec, tone, presence, edits);
        eng.render(
            &rec,
            &Render::preview(
                RenderRequest::full(RenderScale::new(0.5)).develop_at(RenderScale::new(0.5)),
                prism_core::render::NEVER_STALE,
            ),
            Encoded,
        )
        .unwrap();
        eng.frame_probe_value(&rec, presence)
            .unwrap()
            .expect("airlight")
            .data
            .clone()
    };
    assert_eq!(probe(true), probe(false));
}

#[test]
fn presence_is_added_right_after_tone() {
    let eng = engine();
    let mut rec = scene(&eng, "order");
    for tool in ["bitmvk.tone", "bitmvk.tone_curve"] {
        let i = inst(&eng, &mut rec, tool, |_| {});
        let at = eng.insert_index(&rec, i.tool());
        rec.edit(eng.registry(), |rec| {
            rec.insert(
                prism_core::Place::Stack,
                at,
                prism_core::edit::StackEntry::Tool(i),
            )
        });
    }
    for tool in ["bitmvk.presence", "bitmvk.white_balance"] {
        let i = inst(&eng, &mut rec, tool, |_| {});
        let at = eng.insert_index(&rec, i.tool());
        rec.edit(eng.registry(), |rec| {
            rec.insert(
                prism_core::Place::Stack,
                at,
                prism_core::edit::StackEntry::Tool(i),
            )
        });
    }
    let order: Vec<String> = rec
        .stack()
        .iter()
        .map(|e| match e {
            prism_core::edit::StackEntry::Tool(i) => i.tool().0.clone(),
            prism_core::edit::StackEntry::Masked(_) => "mask".into(),
        })
        .collect();
    assert_eq!(
        order,
        [
            "bitmvk.white_balance",
            "bitmvk.tone",
            "bitmvk.presence",
            "bitmvk.tone_curve"
        ]
    );
}
