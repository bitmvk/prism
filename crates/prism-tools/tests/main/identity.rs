use crate::common;
use common::*;
use prism_core::RenderScale;
use prism_core::edit::{Instance, StackEntry};
use prism_core::engine::RenderStats;
use prism_core::geom::Mat3;
use prism_core::params::{BlobRef, Curve, ParamKind, ParamValue, WheelVal};
use prism_core::render::{Encoded, Render};
use prism_core::tool::ToolDef;
use prism_core::{Combine, Engine, Params, RenderRequest, ToolId};

const SHARE_OF_THE_RANGE_A_CHANGE_MOVES: f32 = 0.3;

fn changed(kind: &ParamKind) -> Option<ParamValue> {
    let toward_the_far_end = |default: f32, min: f32, max: f32| match max - default >= default - min
    {
        true => default + (max - default) * SHARE_OF_THE_RANGE_A_CHANGE_MOVES,
        false => default - (default - min) * SHARE_OF_THE_RANGE_A_CHANGE_MOVES,
    };
    Some(match kind {
        ParamKind::Float {
            default, min, max, ..
        } => ParamValue::Float(toward_the_far_end(*default, *min, *max)),
        ParamKind::Int { default, min, max } => ParamValue::Int(if default < max {
            default + 1
        } else {
            (default - 1).max(*min)
        }),
        ParamKind::Bool { default } => ParamValue::Bool(!default),
        ParamKind::Enum {
            default, options, ..
        } => ParamValue::Enum(options.iter().find(|o| o.key != *default)?.key.clone()),
        ParamKind::Wheel { .. } => ParamValue::Wheel(WheelVal {
            hue: 30.0,
            sat: 0.5,
            lum: 0.0,
        }),
        ParamKind::Curve { .. } => ParamValue::Curve(Curve {
            points: vec![
                prism_core::Pt::new(0.0, 0.0),
                prism_core::Pt::new(0.5, 0.7),
                prism_core::Pt::new(1.0, 1.0),
            ],
        }),
        ParamKind::Matrix3 { .. } => ParamValue::Matrix3(Mat3::diag([1.2, 1.0, 1.0])),
        ParamKind::Blob => ParamValue::Blob(Some(BlobRef("missing".into()))),
        ParamKind::Lut3d => srgb_lut(&cube_blob(2, |rgb| rgb)),
        ParamKind::Struct { fields } => ParamValue::Struct(
            (fields.iter())
                .map(|f| {
                    (
                        f.key.clone(),
                        changed(&f.kind).unwrap_or_else(|| f.kind.default_value()),
                    )
                })
                .collect(),
        ),
        ParamKind::List {
            item, default_len, ..
        } if *default_len > 0 => ParamValue::List(
            (0..*default_len)
                .map(|_| changed(item).unwrap_or_else(|| item.default_value()))
                .collect(),
        ),
        _ => return None,
    })
}

fn changed_params(def: &ToolDef) -> prism_core::Params {
    let mut p = def.default_params();
    for spec in def.params.iter() {
        if let Some(v) = changed(&spec.kind) {
            p.set(&spec.key, v);
        }
    }
    p
}

fn stats(
    eng: &Engine,
    name: &str,
    build: impl Fn(&Engine, &mut prism_core::EditRecord),
) -> RenderStats {
    let mut rec = pattern_record(eng, name);
    build(eng, &mut rec);
    eng.render(
        &rec,
        &Render::preview(
            RenderRequest::full(RenderScale::SOURCE),
            prism_core::render::NEVER_STALE,
        ),
        Encoded,
    )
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
fn every_tool_declaring_identity_at_defaults_leaves_the_pixels_at_its_defaults() {
    let eng = engine_whose_renders_repeat_bit_for_bit();
    let running_every_tool = Render::preview(
        RenderRequest::full(RenderScale::SOURCE),
        prism_core::render::NEVER_STALE,
    )
    .running_identity_tools();
    let render_running = |rec: &prism_core::EditRecord| {
        eng.render(rec, &running_every_tool, Encoded)
            .unwrap_or_else(|e| panic!("{e}"))
    };
    let (base, base_stats) = render_running(&pattern_record(&eng, "identity-base"));
    for tool in &tools_that_declare_identity_at_defaults() {
        let mut rec = pattern_record(&eng, "identity-base");
        push(&eng, &mut rec, tool, |_| {});
        let (out, stats) = render_running(&rec);
        assert!(
            stats.dispatches > base_stats.dispatches,
            "{tool} ran its shader ({stats:?} vs {base_stats:?})"
        );
        assert_eq!(out.data, base.data, "{tool} at defaults changed the output");
    }
}

#[test]
fn untouched_tool_does_not_run() {
    let eng = engine();
    let reg = registry();
    for tool in &tools_that_declare_identity_at_defaults() {
        let changed = changed_params(reg.tool(&ToolId::new(tool)).unwrap());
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
            push(eng, rec, tool, |p| *p = changed.clone());
        });
        assert!(
            touched.dispatches > untouched.dispatches,
            "{tool} with every param changed must run ({touched:?} vs {untouched:?})"
        );
    }
}

#[test]
fn resetting_a_tool_reuses_the_cache_below_it() {
    let eng = engine_whose_renders_repeat_bit_for_bit();
    let mut rec = pattern_record(&eng, "reset");
    push(&eng, &mut rec, "bitmvk.tone", |p| {
        set_field(p, "tone", "exposure", 0.5f32)
    });
    let sharpen = push(&eng, &mut rec, "bitmvk.sharpen", |p| {
        p.set("amount", 50.0f32);
        p.set("noise", 0.0f32);
    });
    let (first, _) = eng
        .render(
            &rec,
            &Render::preview(
                RenderRequest::full(RenderScale::SOURCE),
                prism_core::render::NEVER_STALE,
            ),
            Encoded,
        )
        .unwrap();

    let def = eng
        .registry()
        .tool(&ToolId::new("bitmvk.sharpen"))
        .unwrap()
        .clone();
    rec.edit(eng.registry(), |rec| {
        *rec.find_mut(sharpen)
            .unwrap()
            .params_checked_on_drop(eng.registry()) = def.default_params()
    });
    let (reset, s) = eng
        .render(
            &rec,
            &Render::preview(
                RenderRequest::full(RenderScale::SOURCE),
                prism_core::render::NEVER_STALE,
            ),
            Encoded,
        )
        .unwrap();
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
    push(&eng, &mut plain, "bitmvk.tone", |p| {
        set_field(p, "tone", "exposure", 0.5f32)
    });
    let (plain_out, _) = eng
        .render(
            &plain,
            &Render::preview(
                RenderRequest::full(RenderScale::SOURCE),
                prism_core::render::NEVER_STALE,
            ),
            Encoded,
        )
        .unwrap();
    assert_eq!(
        reset.data, plain_out.data,
        "reset sharpen must be invisible"
    );

    rec.edit(eng.registry(), |rec| {
        rec.find_mut(sharpen)
            .unwrap()
            .params_checked_on_drop(eng.registry())
            .set("amount", 10.0f32)
    });
    let (_, s) = eng
        .render(
            &rec,
            &Render::preview(
                RenderRequest::full(RenderScale::SOURCE),
                prism_core::render::NEVER_STALE,
            ),
            Encoded,
        )
        .unwrap();
    assert!(s.dispatches > 0, "edited tool must rerun: {s:?}");
}

#[test]
fn unchanged_entries_are_not_cached_twice() {
    let eng = engine_whose_renders_repeat_bit_for_bit();
    let mut plain = pattern_record(&eng, "once");
    push(&eng, &mut plain, "bitmvk.tone", |p| {
        set_field(p, "tone", "exposure", 0.5f32)
    });
    let (plain_out, _) = eng
        .render(
            &plain,
            &Render::preview(
                RenderRequest::full(RenderScale::SOURCE),
                prism_core::render::NEVER_STALE,
            ),
            Encoded,
        )
        .unwrap();
    let plain_bytes = eng.cache_bytes();

    let eng = engine_whose_renders_repeat_bit_for_bit();
    let mut rec = pattern_record(&eng, "once");
    push(&eng, &mut rec, "bitmvk.sharpen", |_| {});
    push(&eng, &mut rec, "bitmvk.tone", |p| {
        set_field(p, "tone", "exposure", 0.5f32)
    });
    push(&eng, &mut rec, "bitmvk.sharpen", |_| {});
    let disabled = push(&eng, &mut rec, "bitmvk.tone", |p| {
        set_field(p, "tone", "exposure", 1.0f32)
    });
    rec.edit(eng.registry(), |rec| {
        rec.find_mut(disabled).unwrap().set_enabled(false)
    });
    let untouched = inst(&eng, &mut rec, "bitmvk.tone", |_| {});
    let ms = masked(&mut rec, "noop", vec![], vec![StackEntry::Tool(untouched)]);
    rec.edit(eng.registry(), |rec| {
        rec.push(prism_core::Place::Stack, StackEntry::Masked(ms))
    });
    push(&eng, &mut rec, "bitmvk.grain", |_| {});
    let (out, _) = eng
        .render(
            &rec,
            &Render::preview(
                RenderRequest::full(RenderScale::SOURCE),
                prism_core::render::NEVER_STALE,
            ),
            Encoded,
        )
        .unwrap();
    assert_eq!(out.data, plain_out.data);
    assert_eq!(
        eng.cache_bytes(),
        plain_bytes,
        "unchanged entries must not be counted again"
    );

    let (again, s) = eng
        .render(
            &rec,
            &Render::preview(
                RenderRequest::full(RenderScale::SOURCE),
                prism_core::render::NEVER_STALE,
            ),
            Encoded,
        )
        .unwrap();
    assert_eq!((s.dispatches, s.cache_hits), (0, 1), "{s:?}");
    assert_eq!(again.data, out.data);
}

#[test]
fn skipped_filter_halo_does_not_grow_tiles() {
    let eng = engine_whose_renders_repeat_bit_for_bit();
    eng.set_max_tile(36);
    let tiles = |name: &str, build: &dyn Fn(&Engine, &mut prism_core::EditRecord)| {
        let mut rec = pattern_record(&eng, name);
        build(&eng, &mut rec);
        eng.render(
            &rec,
            &Render::preview(
                RenderRequest::full(RenderScale::SOURCE),
                prism_core::render::NEVER_STALE,
            ),
            Encoded,
        )
        .unwrap()
        .1
        .tiles
    };
    let base = tiles("halo-base", &|_, _| {});
    assert!(base > 1, "the 64×48 test image must tile at max_tile 36");
    let untouched = tiles("halo-default", &|eng, rec| {
        push(eng, rec, "bitmvk.sharpen", |_| {});
    });
    assert_eq!(untouched, base, "a skipped blur must not enlarge tiles");
    let touched = tiles("halo-changed", &|eng, rec| {
        push(eng, rec, "bitmvk.sharpen", |p| p.set("amount", 80.0f32));
    });
    assert!(
        touched > untouched,
        "a running sharpen's halo must enlarge tiles ({touched} vs {untouched})"
    );
}

#[test]
fn noop_ministack_skips_the_mask_and_mix() {
    let eng = engine_whose_renders_repeat_bit_for_bit();
    let base = pattern_record(&eng, "mini-base");
    let (base_out, base_stats) = eng
        .render(
            &base,
            &Render::preview(
                RenderRequest::full(RenderScale::SOURCE),
                prism_core::render::NEVER_STALE,
            ),
            Encoded,
        )
        .unwrap();

    let mut rec = pattern_record(&eng, "mini-noop");
    let src = inst(&eng, &mut rec, "bitmvk.mask.radial", |p| {
        p.set("feather", 10.0f32)
    });
    let exposure = inst(&eng, &mut rec, "bitmvk.tone", |_| {});
    let exposure_id = exposure.id();
    let mut ms = masked(
        &mut rec,
        "noop",
        vec![layer(src, Combine::Add)],
        vec![StackEntry::Tool(exposure)],
    );
    ms.mask
        .modifiers
        .push(inst(&eng, &mut rec, "bitmvk.mask.feather", |p| {
            p.set("radius", 6.0f32)
        }));
    rec.edit(eng.registry(), |rec| {
        rec.push(prism_core::Place::Stack, StackEntry::Masked(ms))
    });
    let (out, s) = eng
        .render(
            &rec,
            &Render::preview(
                RenderRequest::full(RenderScale::SOURCE),
                prism_core::render::NEVER_STALE,
            ),
            Encoded,
        )
        .unwrap();
    assert_eq!(out.data, base_out.data, "no-op ministack must be invisible");
    assert_eq!(
        (s.dispatches, s.pixel_units),
        (base_stats.dispatches, base_stats.pixel_units),
        "no-op ministack must cost no mask/mix pass: {s:?} vs {base_stats:?}"
    );

    rec.edit(eng.registry(), |rec| {
        set_field(
            &mut rec
                .find_mut(exposure_id)
                .unwrap()
                .params_checked_on_drop(eng.registry()),
            "tone",
            "exposure",
            1.0f32,
        )
    });
    let (out, s) = eng
        .render(
            &rec,
            &Render::preview(
                RenderRequest::full(RenderScale::SOURCE),
                prism_core::render::NEVER_STALE,
            ),
            Encoded,
        )
        .unwrap();
    assert!(s.dispatches > base_stats.dispatches, "{s:?}");
    assert!(max_diff(&out, &base_out) > 0.01);
}

#[test]
fn opacity_and_blend_keep_an_untouched_tool_running() {
    let eng = engine();
    let mut rec = pattern_record(&eng, "opacity");
    let id = push(&eng, &mut rec, "bitmvk.tone", |_| {});
    let (_, s) = eng
        .render(
            &rec,
            &Render::preview(
                RenderRequest::full(RenderScale::SOURCE),
                prism_core::render::NEVER_STALE,
            ),
            Encoded,
        )
        .unwrap();
    assert_eq!(s.pixel_units, 0, "flat default must be skipped: {s:?}");

    rec.edit(eng.registry(), |rec| {
        rec.find_mut(id).unwrap().set_opacity(0.5)
    });
    let (_, s) = eng
        .render(
            &rec,
            &Render::preview(
                RenderRequest::full(RenderScale::SOURCE),
                prism_core::render::NEVER_STALE,
            ),
            Encoded,
        )
        .unwrap();
    assert_eq!(s.pixel_units, 1, "partial opacity must run: {s:?}");

    rec.edit(eng.registry(), |rec| {
        rec.find_mut(id).unwrap().set_opacity(1.0)
    });
    rec.edit(eng.registry(), |rec| {
        rec.find_mut(id)
            .unwrap()
            .set_blend(prism_core::Blend::Multiply)
    });
    let (_, s) = eng
        .render(
            &rec,
            &Render::preview(
                RenderRequest::full(RenderScale::SOURCE),
                prism_core::render::NEVER_STALE,
            ),
            Encoded,
        )
        .unwrap();
    assert_eq!(s.pixel_units, 1, "a non-normal blend must run: {s:?}");

    rec.edit(eng.registry(), |rec| {
        rec.find_mut(id)
            .unwrap()
            .set_blend(prism_core::Blend::Normal)
    });
    let (_, s) = eng
        .render(
            &rec,
            &Render::preview(
                RenderRequest::full(RenderScale::SOURCE),
                prism_core::render::NEVER_STALE,
            ),
            Encoded,
        )
        .unwrap();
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
    push(&eng, &mut rec, "bitmvk.geometry", |p| {
        set_field(p, "geometry", "rotate", 5.0f32);
    });
    push(&eng, &mut rec, "bitmvk.geometry", |_| {});
    push(&eng, &mut rec, "bitmvk.geometry", |p| {
        set_field(
            p,
            "crop",
            "aspect",
            prism_core::params::OptionKey::new("free"),
        );
        set_field(
            p,
            "crop",
            "rect",
            prism_core::Rect::new(prism_core::Pt::new(0.1, 0.1), prism_core::Pt::new(0.6, 0.4)),
        );
    });
    let (_, s) = eng
        .render(
            &rec,
            &Render::preview(
                RenderRequest::full(RenderScale::SOURCE),
                prism_core::render::NEVER_STALE,
            ),
            Encoded,
        )
        .unwrap();
    assert_eq!(
        s.resamples, 1,
        "skipped geometry stays in the same group: {s:?}"
    );

    let mut rec = pattern_record(&eng, "fuse-pixel");
    push(&eng, &mut rec, "bitmvk.tone", |p| {
        set_field(p, "tone", "exposure", 0.5f32)
    });
    push(&eng, &mut rec, "bitmvk.tone_curve", |_| {});
    push(&eng, &mut rec, "bitmvk.vignette", |p| {
        p.set("amount", -30.0f32)
    });
    let (_, s) = eng
        .render(
            &rec,
            &Render::preview(
                RenderRequest::full(RenderScale::SOURCE),
                prism_core::render::NEVER_STALE,
            ),
            Encoded,
        )
        .unwrap();
    assert_eq!(
        s.pixel_units, 1,
        "skipped pixel tool stays in the group: {s:?}"
    );
}

#[test]
fn skipped_tool_inside_a_ministack_runs_nothing() {
    let eng = engine_whose_renders_repeat_bit_for_bit();
    let build = |name: &str, with_exposure: bool| {
        let mut rec = pattern_record(&eng, name);
        let src = inst(&eng, &mut rec, "bitmvk.mask.radial", |p| {
            p.set("feather", 10.0f32)
        });
        let mut entries = vec![];
        if with_exposure {
            entries.push(StackEntry::Tool(inst(
                &eng,
                &mut rec,
                "bitmvk.tone",
                |_| {},
            )));
        }
        entries.push(StackEntry::Tool(inst(&eng, &mut rec, "bitmvk.tone", |p| {
            set_field(p, "tone", "contrast", 20.0f32)
        })));
        let ms = masked(&mut rec, "m", vec![layer(src, Combine::Add)], entries);
        rec.edit(eng.registry(), |rec| {
            rec.push(prism_core::Place::Stack, StackEntry::Masked(ms))
        });
        rec
    };
    let with = build("mini-skip-with", true);
    let without = build("mini-skip-without", false);
    let (a, sa) = eng
        .render(
            &with,
            &Render::preview(
                RenderRequest::full(RenderScale::SOURCE),
                prism_core::render::NEVER_STALE,
            ),
            Encoded,
        )
        .unwrap();
    let (b, sb) = eng
        .render(
            &without,
            &Render::preview(
                RenderRequest::full(RenderScale::SOURCE),
                prism_core::render::NEVER_STALE,
            ),
            Encoded,
        )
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
    let eng = engine_whose_renders_repeat_bit_for_bit();
    let mut rec = pattern_record(&eng, "probe-skip");
    let id = push(&eng, &mut rec, "bitmvk.tone", |_| {});
    let at = prism_core::Pt::new(0.4, 0.3);
    let before = sample_working(&eng, &rec, common::Stage::Before(id), at).unwrap();
    let after = sample_working(&eng, &rec, common::Stage::After(id), at).unwrap();
    assert_eq!(
        before, after,
        "Before/After of a skipped tool are the same image"
    );

    let plain = pattern_record(&eng, "probe-skip-plain");
    let want = sample_encoded(&eng, &plain, at).unwrap();
    let got = sample_encoded(&eng, &rec, at).unwrap();
    assert_eq!(
        got, want,
        "the skipped tool does not change the final probe"
    );
}

#[test]
fn a_record_saved_before_a_param_or_struct_field_existed_is_still_identity() {
    let reg = registry();
    let is_identity_once_opened = |def: &ToolDef, saved: Params| {
        let mut inst = Instance::for_test(prism_core::InstanceId::for_test(1), def.id.clone())
            .as_saved_at_version(def.version, |params| *params = saved);
        reg.upgrade_instance(&mut inst);
        inst.is_identity(def).unwrap()
    };
    for tool in &tools_that_declare_identity_at_defaults() {
        let def = reg.tool(&ToolId::new(tool)).unwrap();
        for spec in def.params.iter() {
            let mut without_param = def.default_params();
            without_param.remove(&prism_core::ParamPath::key(&spec.key));
            assert!(
                is_identity_once_opened(def, without_param),
                "{tool} saved before `{}`",
                spec.key
            );
            let Some(ParamValue::Struct(fields)) = def
                .default_params()
                .remove(&prism_core::ParamPath::key(&spec.key))
            else {
                continue;
            };
            for field in fields.keys() {
                let mut without_field = def.default_params();
                if let Some(ParamValue::Struct(f)) = without_field.value_mut(&spec.key) {
                    f.remove(field);
                }
                assert!(
                    is_identity_once_opened(def, without_field),
                    "{tool} saved before `{}.{field}`",
                    spec.key
                );
            }
        }
    }
}
