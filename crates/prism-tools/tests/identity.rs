mod common;
use prism_core::RenderScale;
use prism_core::render::{Encoded, Render};
use common::*;
use prism_core::edit::StackEntry;
use prism_core::engine::RenderStats;
use prism_core::geom::Mat3;
use prism_core::params::{BlobRef, Curve, ParamValue, WheelVal};
use prism_core::{Combine, Engine, Params, RenderRequest, ToolId};

type FlaggedTool = (&'static str, &'static str, fn() -> ParamValue);

const FLAGGED: &[FlaggedTool] = &[
    ("builtin.channel_mixer", "matrix", || {
        ParamValue::Matrix3(Mat3::diag([1.2, 1.0, 1.0]))
    }),
    ("builtin.color_grading", "shadows", || {
        ParamValue::Wheel(WheelVal {
            hue: 30.0,
            sat: 0.5,
            lum: 0.0,
        })
    }),
    ("builtin.geometry", "geometry", geometry_rotate),
    ("builtin.grain", "amount", || ParamValue::Float(30.0)),
    ("builtin.hsl", "bands", hsl_band),
    ("builtin.lut", "lut", || {
        ParamValue::Blob(Some(BlobRef("missing".into())))
    }),
    ("builtin.presence", "presence", presence_clarity),
    ("builtin.sharpen", "amount", || ParamValue::Float(80.0)),
    ("builtin.tone", "tone", tone_exposure),
    ("builtin.tone_curve", "master", || {
        ParamValue::Curve(Curve {
            points: vec![
                prism_core::Pt::new(0.0, 0.0),
                prism_core::Pt::new(0.5, 0.7),
                prism_core::Pt::new(1.0, 1.0),
            ],
        })
    }),
    ("builtin.vignette", "amount", || ParamValue::Float(-30.0)),
    ("builtin.white_balance", "temperature", || {
        ParamValue::Float(5200.0)
    }),
];

fn presence_clarity() -> ParamValue {
    ParamValue::Struct(
        [
            ("texture", 0.0f32),
            ("clarity", 30.0),
            ("dehaze", 0.0),
            ("vibrance", 0.0),
            ("saturation", 0.0),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), ParamValue::Float(v)))
        .collect(),
    )
}

fn tone_exposure() -> ParamValue {
    ParamValue::Struct(
        [
            ("exposure", 1.0f32),
            ("contrast", 0.0),
            ("highlights", 0.0),
            ("shadows", 0.0),
            ("whites", 0.0),
            ("blacks", 0.0),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), ParamValue::Float(v)))
        .collect(),
    )
}

fn geometry_rotate() -> ParamValue {
    ParamValue::Struct(
        [
            ("distortion", 0.0f32),
            ("vertical", 0.0),
            ("horizontal", 0.0),
            ("rotate", 5.0),
            ("aspect", 0.0),
            ("scale", 100.0),
            ("offset_x", 0.0),
            ("offset_y", 0.0),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), ParamValue::Float(v)))
        .chain([
            ("constrain".to_string(), ParamValue::Bool(false)),
            ("scale_manual".to_string(), ParamValue::Bool(false)),
            ("guides".to_string(), ParamValue::List(Vec::new())),
            ("guide_vertical".to_string(), ParamValue::Float(0.0)),
            ("guide_horizontal".to_string(), ParamValue::Float(0.0)),
            ("guide_rotate".to_string(), ParamValue::Float(0.0)),
        ])
        .collect(),
    )
}

fn hsl_band() -> ParamValue {
    let band = |sat: f32| {
        ParamValue::Struct(
            [("hue", 0.0f32), ("sat", sat), ("lum", 0.0)]
                .into_iter()
                .map(|(k, v)| (k.to_string(), ParamValue::Float(v)))
                .collect(),
        )
    };
    ParamValue::List(
        (0..8)
            .map(|i| band(if i == 0 { 40.0 } else { 0.0 }))
            .collect(),
    )
}

fn stats(
    eng: &Engine,
    name: &str,
    build: impl Fn(&Engine, &mut prism_core::EditRecord),
) -> RenderStats {
    let mut rec = pattern_record(eng, name);
    build(eng, &mut rec);
    eng.render(&rec, &Render::preview(RenderRequest::full(RenderScale::SOURCE), prism_core::render::NEVER_STALE), Encoded)
        .unwrap_or_else(|e| panic!("{e}"))
        .1
}

fn tools_that_declare_identity_at_defaults() -> Vec<String> {
    let reg = registry();
    reg.tools()
        .filter(|d| d.identity == prism_core::tool::Identity::AtDefaults)
        .map(|d| d.id.0.clone())
        .collect()
}

#[test]
fn every_tool_declaring_identity_at_defaults_has_a_changed_value_to_run_with() {
    let flagged: Vec<String> = FLAGGED.iter().map(|(t, _, _)| t.to_string()).collect();
    assert_eq!(tools_that_declare_identity_at_defaults(), flagged);
}

#[test]
fn every_tool_declaring_identity_at_defaults_leaves_the_pixels_at_its_defaults() {
    let eng = engine();
    let running_every_tool = Render::preview(RenderRequest::full(RenderScale::SOURCE), prism_core::render::NEVER_STALE)
        .running_identity_tools();
    let render_running = |rec: &prism_core::EditRecord| eng.render(rec, &running_every_tool, Encoded).unwrap_or_else(|e| panic!("{e}"));
    let (base, base_stats) = render_running(&pattern_record(&eng, "identity-base"));
    for tool in &tools_that_declare_identity_at_defaults() {
        let mut rec = pattern_record(&eng, "identity-base");
        push(&eng, &mut rec, tool, |_| {});
        let (out, stats) = render_running(&rec);
        assert!(stats.dispatches > base_stats.dispatches, "{tool} ran its shader ({stats:?} vs {base_stats:?})");
        assert_eq!(out.data, base.data, "{tool} at defaults changed the output");
    }
}

#[test]
fn untouched_tool_does_not_run() {
    let eng = engine();
    for (tool, key, off) in FLAGGED {
        let empty = stats(&eng, &format!("cost-empty-{tool}"), |_, _| {});
        let untouched = stats(&eng, &format!("cost-default-{tool}"), |eng, rec| {
            push(eng, rec, tool, |_| {});
        });
        assert_eq!(
            (
                untouched.dispatches,
                untouched.pixel_units,
                untouched.resamples
            ),
            (empty.dispatches, empty.pixel_units, empty.resamples),
            "{tool} at defaults must not dispatch ({untouched:?} vs empty {empty:?})"
        );

        let touched = stats(&eng, &format!("cost-changed-{tool}"), |eng, rec| {
            push(eng, rec, tool, |p| p.set(key, off()));
        });
        assert!(
            touched.dispatches > untouched.dispatches,
            "{tool} with `{key}` changed must run ({touched:?} vs {untouched:?})"
        );
    }
}

#[test]
fn resetting_a_tool_reuses_the_cache_below_it() {
    let eng = engine();
    let mut rec = pattern_record(&eng, "reset");
    push(&eng, &mut rec, "builtin.tone", |p| {
        set_field(p, "tone", "exposure", 0.5f32)
    });
    let sharpen = push(&eng, &mut rec, "builtin.sharpen", |p| {
        p.set("amount", 50.0f32)
    });
    let (first, _) = eng.render(&rec, &Render::preview(RenderRequest::full(RenderScale::SOURCE), prism_core::render::NEVER_STALE), Encoded).unwrap();

    let def = eng
        .registry()
        .tool(&ToolId::new("builtin.sharpen"))
        .unwrap()
        .clone();
    rec.find_mut(sharpen).unwrap().params = def.default_params();
    let (reset, s) = eng.render(&rec, &Render::preview(RenderRequest::full(RenderScale::SOURCE), prism_core::render::NEVER_STALE), Encoded).unwrap();
    assert_eq!(
        s.dispatches, 0,
        "reset tool must reuse cached results: {s:?}"
    );
    assert_eq!(s.cache_hits, 1, "{s:?}");
    assert!(
        max_diff(&reset, &first) > 0.0,
        "sharpen 50 must have changed pixels"
    );

    let mut plain = pattern_record(&eng, "reset-plain");
    push(&eng, &mut plain, "builtin.tone", |p| {
        set_field(p, "tone", "exposure", 0.5f32)
    });
    let (plain_out, _) = eng.render(&plain, &Render::preview(RenderRequest::full(RenderScale::SOURCE), prism_core::render::NEVER_STALE), Encoded).unwrap();
    assert_eq!(
        reset.data, plain_out.data,
        "reset sharpen must be invisible"
    );

    rec.find_mut(sharpen).unwrap().params.set("amount", 10.0f32);
    let (_, s) = eng.render(&rec, &Render::preview(RenderRequest::full(RenderScale::SOURCE), prism_core::render::NEVER_STALE), Encoded).unwrap();
    assert!(s.dispatches > 0, "edited tool must rerun: {s:?}");
}

#[test]
fn unchanged_entries_are_not_cached_twice() {
    let eng = engine();
    let mut plain = pattern_record(&eng, "once");
    push(&eng, &mut plain, "builtin.tone", |p| {
        set_field(p, "tone", "exposure", 0.5f32)
    });
    let (plain_out, _) = eng.render(&plain, &Render::preview(RenderRequest::full(RenderScale::SOURCE), prism_core::render::NEVER_STALE), Encoded).unwrap();
    let plain_bytes = eng.cache_bytes();

    let eng = engine();
    let mut rec = pattern_record(&eng, "once");
    push(&eng, &mut rec, "builtin.sharpen", |_| {});
    push(&eng, &mut rec, "builtin.tone", |p| {
        set_field(p, "tone", "exposure", 0.5f32)
    });
    push(&eng, &mut rec, "builtin.sharpen", |_| {});
    let disabled = push(&eng, &mut rec, "builtin.tone", |p| {
        set_field(p, "tone", "exposure", 1.0f32)
    });
    rec.find_mut(disabled).unwrap().enabled = false;
    let untouched = inst(&eng, &mut rec, "builtin.tone", |_| {});
    let ms = masked(&mut rec, "noop", vec![], vec![StackEntry::Tool(untouched)]);
    rec.stack.push(StackEntry::Masked(ms));
    push(&eng, &mut rec, "builtin.grain", |_| {});
    let (out, _) = eng.render(&rec, &Render::preview(RenderRequest::full(RenderScale::SOURCE), prism_core::render::NEVER_STALE), Encoded).unwrap();
    assert_eq!(out.data, plain_out.data);
    assert_eq!(
        eng.cache_bytes(),
        plain_bytes,
        "unchanged entries must not be counted again"
    );

    let (again, s) = eng.render(&rec, &Render::preview(RenderRequest::full(RenderScale::SOURCE), prism_core::render::NEVER_STALE), Encoded).unwrap();
    assert_eq!((s.dispatches, s.cache_hits), (0, 1), "{s:?}");
    assert_eq!(again.data, out.data);
}

#[test]
fn skipped_filter_halo_does_not_grow_tiles() {
    let eng = engine();
    eng.set_max_tile(40);
    let tiles = |name: &str, build: &dyn Fn(&Engine, &mut prism_core::EditRecord)| {
        let mut rec = pattern_record(&eng, name);
        build(&eng, &mut rec);
        eng.render(&rec, &Render::preview(RenderRequest::full(RenderScale::SOURCE), prism_core::render::NEVER_STALE), Encoded)
            .unwrap()
            .1
            .tiles
    };
    let base = tiles("halo-base", &|_, _| {});
    assert!(base > 1, "the 64×48 test image must tile at max_tile 40");
    let untouched = tiles("halo-default", &|eng, rec| {
        push(eng, rec, "builtin.sharpen", |_| {});
    });
    assert_eq!(untouched, base, "a skipped blur must not enlarge tiles");
    let touched = tiles("halo-changed", &|eng, rec| {
        push(eng, rec, "builtin.sharpen", |p| p.set("amount", 80.0f32));
    });
    assert!(
        touched > untouched,
        "a running sharpen's halo must enlarge tiles ({touched} vs {untouched})"
    );
}

#[test]
fn noop_ministack_skips_the_mask_and_mix() {
    let eng = engine();
    let base = pattern_record(&eng, "mini-base");
    let (base_out, base_stats) = eng.render(&base, &Render::preview(RenderRequest::full(RenderScale::SOURCE), prism_core::render::NEVER_STALE), Encoded).unwrap();

    let mut rec = pattern_record(&eng, "mini-noop");
    let src = inst(&eng, &mut rec, "builtin.mask.radial", |p| {
        p.set("feather", 10.0f32)
    });
    let exposure = inst(&eng, &mut rec, "builtin.tone", |_| {});
    let exposure_id = exposure.id();
    let mut ms = masked(
        &mut rec,
        "noop",
        vec![layer(src, Combine::Add)],
        vec![StackEntry::Tool(exposure)],
    );
    ms.mask
        .modifiers
        .push(inst(&eng, &mut rec, "builtin.mask.feather", |p| {
            p.set("radius", 6.0f32)
        }));
    rec.stack.push(StackEntry::Masked(ms));
    let (out, s) = eng.render(&rec, &Render::preview(RenderRequest::full(RenderScale::SOURCE), prism_core::render::NEVER_STALE), Encoded).unwrap();
    assert_eq!(out.data, base_out.data, "no-op ministack must be invisible");
    assert_eq!(
        (s.dispatches, s.pixel_units),
        (base_stats.dispatches, base_stats.pixel_units),
        "no-op ministack must cost no mask/mix pass: {s:?} vs {base_stats:?}"
    );

    set_field(
        &mut rec.find_mut(exposure_id).unwrap().params,
        "tone",
        "exposure",
        1.0f32,
    );
    let (out, s) = eng.render(&rec, &Render::preview(RenderRequest::full(RenderScale::SOURCE), prism_core::render::NEVER_STALE), Encoded).unwrap();
    assert!(s.dispatches > base_stats.dispatches, "{s:?}");
    assert!(max_diff(&out, &base_out) > 0.01);
}

#[test]
fn opacity_and_blend_keep_an_untouched_tool_running() {
    let eng = engine();
    let mut rec = pattern_record(&eng, "opacity");
    let id = push(&eng, &mut rec, "builtin.tone", |_| {});
    let (_, s) = eng.render(&rec, &Render::preview(RenderRequest::full(RenderScale::SOURCE), prism_core::render::NEVER_STALE), Encoded).unwrap();
    assert_eq!(s.pixel_units, 0, "flat default must be skipped: {s:?}");

    rec.find_mut(id).unwrap().opacity = 0.5;
    let (_, s) = eng.render(&rec, &Render::preview(RenderRequest::full(RenderScale::SOURCE), prism_core::render::NEVER_STALE), Encoded).unwrap();
    assert_eq!(s.pixel_units, 1, "partial opacity must run: {s:?}");

    rec.find_mut(id).unwrap().opacity = 1.0;
    rec.find_mut(id).unwrap().blend = prism_core::Blend::Multiply;
    let (_, s) = eng.render(&rec, &Render::preview(RenderRequest::full(RenderScale::SOURCE), prism_core::render::NEVER_STALE), Encoded).unwrap();
    assert_eq!(s.pixel_units, 1, "a non-normal blend must run: {s:?}");

    rec.find_mut(id).unwrap().blend = prism_core::Blend::Normal;
    let (_, s) = eng.render(&rec, &Render::preview(RenderRequest::full(RenderScale::SOURCE), prism_core::render::NEVER_STALE), Encoded).unwrap();
    assert_eq!(s.pixel_units, 0, "back to defaults is skipped: {s:?}");
}

#[test]
fn defaults_roundtrip_through_serialization() {
    for def in registry().tools() {
        let defaults = def.default_params();
        let json = serde_json::to_string(&defaults).unwrap();
        let back: Params = serde_json::from_str(&json).unwrap();
        assert_eq!(
            back, defaults,
            "{}: JSON roundtrip changed defaults",
            def.id
        );

        let mut reset = Params::default();
        for spec in &def.params {
            reset.set(&spec.key, spec.kind.default_value());
        }
        assert_eq!(reset, defaults, "{}: per-param reset differs", def.id);
    }
}

#[test]
fn skipped_tools_do_not_break_fusion() {
    let eng = engine();
    let mut rec = pattern_record(&eng, "fuse-geo");
    push(&eng, &mut rec, "builtin.geometry", |p| {
        set_field(p, "geometry", "rotate", 5.0f32);
    });
    push(&eng, &mut rec, "builtin.geometry", |_| {});
    push(&eng, &mut rec, "builtin.geometry", |p| {
        set_field(p, "crop", "aspect", prism_core::params::OptionKey::new("free"));
        set_field(
            p,
            "crop",
            "rect",
            prism_core::Rect::new(prism_core::Pt::new(0.1, 0.1), prism_core::Pt::new(0.6, 0.4)),
        );
    });
    let (_, s) = eng.render(&rec, &Render::preview(RenderRequest::full(RenderScale::SOURCE), prism_core::render::NEVER_STALE), Encoded).unwrap();
    assert_eq!(
        s.resamples, 1,
        "skipped geometry stays in the same group: {s:?}"
    );

    let mut rec = pattern_record(&eng, "fuse-pixel");
    push(&eng, &mut rec, "builtin.tone", |p| {
        set_field(p, "tone", "exposure", 0.5f32)
    });
    push(&eng, &mut rec, "builtin.tone_curve", |_| {});
    push(&eng, &mut rec, "builtin.vignette", |p| {
        p.set("amount", -30.0f32)
    });
    let (_, s) = eng.render(&rec, &Render::preview(RenderRequest::full(RenderScale::SOURCE), prism_core::render::NEVER_STALE), Encoded).unwrap();
    assert_eq!(
        s.pixel_units, 1,
        "skipped pixel tool stays in the group: {s:?}"
    );
}

#[test]
fn skipped_tool_inside_a_ministack_runs_nothing() {
    let eng = engine();
    let build = |name: &str, with_exposure: bool| {
        let mut rec = pattern_record(&eng, name);
        let src = inst(&eng, &mut rec, "builtin.mask.radial", |p| {
            p.set("feather", 10.0f32)
        });
        let mut entries = vec![];
        if with_exposure {
            entries.push(StackEntry::Tool(inst(
                &eng,
                &mut rec,
                "builtin.tone",
                |_| {},
            )));
        }
        entries.push(StackEntry::Tool(inst(
            &eng,
            &mut rec,
            "builtin.tone",
            |p| set_field(p, "tone", "contrast", 20.0f32),
        )));
        let ms = masked(&mut rec, "m", vec![layer(src, Combine::Add)], entries);
        rec.stack.push(StackEntry::Masked(ms));
        rec
    };
    let with = build("mini-skip-with", true);
    let without = build("mini-skip-without", false);
    let (a, sa) = eng.render(&with, &Render::preview(RenderRequest::full(RenderScale::SOURCE), prism_core::render::NEVER_STALE), Encoded).unwrap();
    let (b, sb) = eng
        .render(&without, &Render::preview(RenderRequest::full(RenderScale::SOURCE), prism_core::render::NEVER_STALE), Encoded)
        .unwrap();
    assert_eq!(a.data, b.data, "skipped inner tool must be invisible");
    assert_eq!(
        (sa.pixel_units, sa.dispatches),
        (sb.pixel_units, sb.dispatches),
        "skipped inner tool must not cost a pass"
    );
}

#[test]
fn probes_see_a_skipped_tool_as_a_noop() {
    let eng = engine();
    let mut rec = pattern_record(&eng, "probe-skip");
    let id = push(&eng, &mut rec, "builtin.tone", |_| {});
    let at = prism_core::Pt::new(0.4, 0.3);
    let before = sample_working(&eng, &rec, common::Stage::Before(id), at)
        .unwrap();
    let after = sample_working(&eng, &rec, common::Stage::After(id), at)
        .unwrap();
    assert_eq!(
        before, after,
        "Before/After of a skipped tool are the same image"
    );

    let plain = pattern_record(&eng, "probe-skip-plain");
    let want = sample_encoded(&eng, &plain, at)
        .unwrap();
    let got = sample_encoded(&eng, &rec, at)
        .unwrap();
    assert_eq!(
        got, want,
        "the skipped tool does not change the final probe"
    );
}

#[test]
fn a_record_saved_before_a_param_or_struct_field_existed_is_still_identity() {
    let reg = registry();
    for (tool, _, _) in FLAGGED {
        let def = reg.tool(&ToolId::new(tool)).unwrap();
        for spec in def.params.iter() {
            let mut without_param = def.default_params();
            without_param.remove(&prism_core::ParamPath::key(&spec.key));
            assert!(def.reports_identity(&without_param).unwrap(), "{tool} saved before `{}`", spec.key);
            let Some(ParamValue::Struct(fields)) = def.default_params().remove(&prism_core::ParamPath::key(&spec.key)) else {
                continue;
            };
            for field in fields.keys() {
                let mut without_field = def.default_params();
                if let Some(ParamValue::Struct(f)) = without_field.value_mut(&spec.key) {
                    f.remove(field);
                }
                assert!(
                    def.reports_identity(&without_field).unwrap(),
                    "{tool} saved before `{}.{field}`",
                    spec.key
                );
            }
        }
    }
}
